use std::any::Any;
use std::collections::BTreeSet;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use keel_host_agent::Hold;
use keel_sdk::serde_json::{self, Map, Value};
use keel_sdk::{
    AgentCaller, AgentCheck, AgentChecks, AgentContact, AgentOpError, AgentScope, CheckContext,
    CheckStage,
};

use super::server::told;
use super::{CHECKS, Grounds, Host, Row, cut};
use crate::privileged::Catalogue;

const THREAD: &str = "keel-check";
const ROWS_LIMIT: usize = 64;
const ID_LIMIT: usize = 64;
const PARAMS_LIMIT: usize = 4096;
const PANEL_LIMIT: Duration = Duration::from_secs(4);

type Told = Result<Vec<AgentCheck>, String>;

pub(super) fn asked(
    host: &Host,
    stage: CheckStage,
    grounds: &Grounds,
    checks: Vec<AgentChecks>,
    named: &[String],
    limit: Duration,
) -> Vec<Row> {
    if named.is_empty() && matches!(grounds.policy, Ok(None)) {
        if is_installed(stage) {
            return Vec::new();
        }
        return vec![Row {
            product: None,
            check: AgentCheck::ok(
                CHECKS,
                format!(
                    "the products are not asked: {} is not there and --product names none",
                    host.policy.display()
                ),
            ),
        }];
    }
    let began = Instant::now();
    let answers: Vec<(String, Asked)> = checks
        .into_iter()
        .filter(|checks| named.is_empty() || is_named(named, checks))
        .map(|checks| {
            let product = checks.product().to_owned();
            let is_named = !named.is_empty();
            (
                product,
                ask(host, stage, grounds, checks, is_named, (began, limit)),
            )
        })
        .collect();
    answers
        .into_iter()
        .flat_map(|(product, asked)| {
            let told = match asked {
                Asked::LeftOut(check) => Ok(vec![check]),
                Asked::Unasked(reason) => Err(reason),
                Asked::Waiting(answer) => answer
                    .recv_timeout(limit.saturating_sub(began.elapsed()))
                    .unwrap_or_else(|error| {
                        Err(match error {
                            RecvTimeoutError::Timeout => format!("no answer within {limit:?}"),
                            RecvTimeoutError::Disconnected => "it ended without an answer".into(),
                        })
                    }),
            };
            rows(&product, told)
        })
        .collect()
}

pub(super) fn depends_on_the_panel(
    stage: CheckStage,
    grounds: &Grounds,
    checks: &[AgentChecks],
) -> bool {
    let is_granted = |checks: &AgentChecks| {
        grounds
            .known()
            .is_some_and(|policy| policy.class(checks.product(), checks.class()).is_some())
    };
    matches!(stage, CheckStage::Start | CheckStage::Running)
        && matches!(grounds.node, Ok(None))
        && checks.iter().any(is_granted)
}

pub(super) async fn enabled(host: &Host) -> Option<BTreeSet<String>> {
    let keel = host.opt.join("bin").join("current");
    match told(&keel, &["ctl", "keel.product.list"], PANEL_LIMIT).await {
        Ok((true, answer)) => enabled_in(&answer),
        Ok((false, _)) | Err(_) => None,
    }
}

fn enabled_in(answer: &str) -> Option<BTreeSet<String>> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let mut enabled = BTreeSet::new();
    for row in answer["data"]["data"].as_array()? {
        let id = row["id"].as_str()?;
        if !row.get("enabledAt")?.is_null() {
            enabled.insert(id.to_owned());
        }
    }
    Some(enabled)
}

pub(super) fn without_checks(named: &[String], checks: &[AgentChecks]) -> Vec<Row> {
    let silent: BTreeSet<&String> = named
        .iter()
        .filter(|id| !checks.iter().any(|checks| checks.product() == id.as_str()))
        .collect();
    silent
        .into_iter()
        .map(|id| Row {
            product: Some(id.clone()),
            check: AgentCheck::ok(
                CHECKS,
                format!("the product {id} has no checks of a server"),
            ),
        })
        .collect()
}

fn is_installed(stage: CheckStage) -> bool {
    !matches!(stage, CheckStage::Bare | CheckStage::Ready)
}

fn is_named(named: &[String], checks: &AgentChecks) -> bool {
    named.iter().any(|id| id == checks.product())
}

enum Asked {
    LeftOut(AgentCheck),
    Unasked(String),
    Waiting(Receiver<Told>),
}

fn ask(
    host: &Host,
    stage: CheckStage,
    grounds: &Grounds,
    checks: AgentChecks,
    is_named: bool,
    (began, limit): (Instant, Duration),
) -> Asked {
    let (product, class) = (checks.product().to_owned(), checks.class().to_owned());
    let granted = grounds
        .known()
        .filter(|policy| policy.class(&product, &class).is_some());
    if granted.is_none() && grounds.policy.is_ok() {
        let reason = match grounds.unread(&host.policy) {
            Some(reason) => reason,
            None => format!(
                "{} grants the product {product} no class {class}",
                host.policy.display()
            ),
        };
        if !is_named {
            return Asked::LeftOut(AgentCheck::ok(CHECKS, format!("left out, {reason}")));
        }
        if is_installed(stage) {
            return Asked::Unasked(reason);
        }
    }
    let is_off = |enabled: &BTreeSet<String>| !enabled.contains(&product);
    if !is_named && grounds.enabled.as_ref().is_some_and(is_off) {
        return Asked::LeftOut(AgentCheck::ok(
            CHECKS,
            format!("left out, the product {product} is not enabled on this server"),
        ));
    }
    let agent = match granted.map(|policy| host.agent(policy.clone(), grounds.node().cloned())) {
        Some(Ok(agent)) => Some(agent),
        Some(Err(reason)) if is_installed(stage) => return Asked::Unasked(reason),
        Some(Err(_)) | None => None,
    };
    let context = move || CheckContext::new(stage, limit.saturating_sub(began.elapsed()));
    let (sender, answer) = mpsc::channel();
    let started = match agent {
        None => started(move || {
            let _ = sender.send(guarded(|| checks.run(&context())));
        }),
        Some(agent) => {
            let contact = contact(host, grounds);
            started(move || {
                let refused = sender.clone();
                let hold = Hold::new(&product, &class, move |call| {
                    let told = Catalogue::scoped(call, |scope| {
                        let scope = Reading {
                            scope,
                            contact: contact.clone(),
                        };
                        guarded(|| checks.run(&context().scoped(&scope)))
                    });
                    let _ = sender.send(told);
                    Ok(Vec::new())
                });
                let reasons = agent.held_by(vec![hold]).holds(limit);
                if !reasons.is_empty() {
                    let _ = refused.send(Err(reasons.join("; ")));
                }
            })
        }
    };
    match started {
        Ok(()) => Asked::Waiting(answer),
        Err(error) => Asked::Unasked(format!("there is no thread to ask it: {error}")),
    }
}

fn started(work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name(THREAD.to_owned())
        .spawn(work)
        .map(drop)
}

fn guarded(run: impl FnOnce() -> Vec<AgentCheck>) -> Told {
    catch_unwind(AssertUnwindSafe(run))
        .map_err(|panic| format!("it panicked: {}", message(&*panic)))
}

fn message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("without a word")
}

fn rows(product: &str, told: Told) -> Vec<Row> {
    let checks = match told {
        Ok(mut checks) => {
            let answered = checks.len();
            if answered > ROWS_LIMIT {
                checks.truncate(ROWS_LIMIT);
                checks.push(AgentCheck::fail(
                    CHECKS,
                    format!(
                        "the product {product} answered {answered} checks, and the first {ROWS_LIMIT} are shown"
                    ),
                ));
            }
            checks
        }
        Err(reason) => vec![AgentCheck::fail(
            CHECKS,
            format!("the product {product} could not tell about this server: {reason}"),
        )],
    };
    checks
        .into_iter()
        .map(|check| Row {
            product: Some(product.to_owned()),
            check: limited(check),
        })
        .collect()
}

fn limited(mut check: AgentCheck) -> AgentCheck {
    check.id = check.id.chars().take(ID_LIMIT).collect();
    check.detail = cut(&check.detail);
    let size = serde_json::to_vec(&check.params).map_or(usize::MAX, |params| params.len());
    if size > PARAMS_LIMIT {
        check.params = Map::new();
    }
    check
}

fn contact(host: &Host, grounds: &Grounds) -> Option<AgentContact> {
    let known = keel_host_agent::last_contact(&host.state)
        .ok()
        .flatten()
        .map(|contact| {
            let known = AgentContact::new(contact.recorded_at, contact.age, contact.revoked_at);
            if contact.this_boot {
                known.of_this_boot()
            } else {
                known
            }
        });
    match grounds.node() {
        Some(_) => Some(known.unwrap_or_default()),
        None => known,
    }
}

struct Reading<'a> {
    scope: &'a dyn AgentScope,
    contact: Option<AgentContact>,
}

impl AgentScope for Reading<'_> {
    fn product(&self) -> &str {
        self.scope.product()
    }

    fn policy(&self) -> &Value {
        self.scope.policy()
    }

    fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
        self.scope.resolve(root, name)
    }

    fn caller_uid(&self) -> u32 {
        self.scope.caller_uid()
    }

    fn system_root(&self) -> &Path {
        self.scope.system_root()
    }

    fn timeout(&self, tool: &str) -> Duration {
        self.scope.timeout(tool)
    }

    fn caller(&self) -> AgentCaller {
        self.scope.caller()
    }

    fn contact(&self) -> Option<AgentContact> {
        self.contact.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use keel_sdk::CheckStatus::{Fail, Ok as Fine};

    use super::super::testing::Site;
    use super::*;

    fn answers(site: &Site, limit: Duration, checks: Vec<AgentChecks>) -> Vec<Row> {
        let grounds = Grounds::of(&site.host);
        asked(
            &site.host,
            CheckStage::Running,
            &grounds,
            checks,
            &[],
            limit,
        )
    }

    fn healthy() -> AgentChecks {
        AgentChecks::new("dns", |context| {
            vec![match context.scope() {
                Some(scope) => AgentCheck::ok(
                    "scope",
                    format!(
                        "{} {} {}",
                        scope.policy()["root"],
                        scope.contact().is_some(),
                        scope.authenticate("a", b"b").is_err()
                    ),
                ),
                None => AgentCheck::ok("scope", "none"),
            }]
        })
    }

    const BOTH: &str = "policy:\n  products:\n    dns: { classes: { dns: { root: zones } } }\n    vm: { classes: { vm: {} } }\n";

    #[test]
    fn a_product_that_panics_or_hangs_fails_alone_and_delays_nobody() {
        let site = Site::new();
        for policy in [BOTH, "policy: 7\n"] {
            site.write("etc/keel/agent.yaml", policy);
            let (release, released) = mpsc::channel::<()>();
            let released = Mutex::new(released);
            let hanging = AgentChecks::new("vm", move |_| {
                let _ = released.lock().unwrap().recv();
                Vec::new()
            });
            let panicking = AgentChecks::new("vm", |_| panic!("no disk {}", 7));
            let limit = Duration::from_secs(2);
            let rows = answers(&site, limit, vec![hanging, panicking, healthy()]);
            drop(release);
            let shown: Vec<_> = rows
                .iter()
                .map(|row| (row.product.as_deref().unwrap(), row.check.status))
                .collect();
            assert_eq!(shown, [("vm", Fail), ("vm", Fail), ("dns", Fine)]);
            assert!(
                rows[0].check.detail.contains("no answer within 2s"),
                "{rows:?}"
            );
            assert!(
                rows[1].check.detail.contains("it panicked: no disk 7"),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn a_product_has_its_policy_and_the_contact_of_the_node_and_no_key_of_the_agent() {
        let site = Site::new();
        let detail = |policy: &str| {
            site.write("etc/keel/agent.yaml", policy);
            let rows = answers(&site, Duration::from_secs(10), vec![healthy()]);
            assert_eq!((rows.len(), rows[0].check.status), (1, Fine), "{rows:?}");
            rows[0].check.detail.clone()
        };
        assert_eq!(detail(BOTH), r#""zones" true true"#);
        assert_eq!(detail("policy: 7\n"), "none");
        assert!(detail("policy: {}\n").starts_with("left out, "));
    }

    #[test]
    fn a_named_product_is_asked_alone_and_fails_without_a_section_once_keel_is_installed() {
        let site = Site::new();
        let ask = |stage: CheckStage, id: &str| {
            let vm = AgentChecks::new("vm", |_| vec![AgentCheck::ok("kvm", "")]);
            let named = [id.to_owned()];
            let grounds = Grounds::of(&site.host);
            let limit = Duration::from_secs(10);
            let rows = asked(
                &site.host,
                stage,
                &grounds,
                vec![vm, healthy()],
                &named,
                limit,
            );
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].product.as_deref(), Some(id));
            (rows[0].check.status, rows[0].check.detail.clone())
        };
        let granted = "policy:\n  products:\n    dns: { classes: { dns: { root: zones } } }\n";
        site.write("etc/keel/agent.yaml", granted);
        assert_eq!(ask(CheckStage::Running, "dns").0, Fine);
        for stage in [CheckStage::Start, CheckStage::Empty, CheckStage::Running] {
            let (status, detail) = ask(stage, "vm");
            assert_eq!(status, Fail);
            assert!(
                detail.contains("grants the product vm no class vm"),
                "{detail}"
            );
        }
        assert_eq!(ask(CheckStage::Ready, "vm").0, Fine);
        std::fs::remove_file(&site.host.policy).unwrap();
        assert_eq!(ask(CheckStage::Running, "dns").0, Fail);
        assert_eq!(ask(CheckStage::Bare, "dns"), (Fine, "none".to_owned()));
        assert!(answers(&site, Duration::from_secs(10), vec![healthy()]).is_empty());

        let silent = without_checks(&["mail".to_owned(), "dns".to_owned()], &[healthy()]);
        assert_eq!(silent.len(), 1);
        assert_eq!(silent[0].product.as_deref(), Some("mail"));
    }

    #[test]
    fn a_policy_left_behind_without_the_account_of_keel_fails_only_once_keel_is_installed() {
        let mut site = Site::new();
        site.write("etc/keel/agent.yaml", BOTH);
        site.host.user = "keel-is-not-installed".to_owned();
        let grounds = Grounds::of(&site.host);
        for (stage, status, detail) in [
            (CheckStage::Bare, Fine, "none"),
            (CheckStage::Ready, Fine, "none"),
            (CheckStage::Running, Fail, "keel-is-not-installed"),
        ] {
            let limit = Duration::from_secs(10);
            let rows = asked(&site.host, stage, &grounds, vec![healthy()], &[], limit);
            assert_eq!((rows.len(), rows[0].check.status), (1, status), "{rows:?}");
            assert!(rows[0].check.detail.contains(detail), "{rows:?}");
        }
    }

    #[test]
    fn every_product_hears_what_is_left_of_the_common_deadline() {
        let site = Site::new();
        site.write("etc/keel/agent.yaml", BOTH);
        let limit = Duration::from_secs(10);
        let timed = |product: &str| {
            AgentChecks::new(product, move |context| {
                let left = context.deadline();
                assert!(left > Duration::ZERO && left < limit, "{left:?}");
                vec![AgentCheck::ok("left", "")]
            })
        };
        for row in answers(&site, limit, vec![timed("vm"), timed("dns")]) {
            assert_eq!(row.check.status, Fine, "{row:?}");
        }
    }

    #[test]
    fn an_answer_is_cut_to_what_a_table_holds() {
        let long = "\u{44f}".repeat(100_000);
        let check = AgentCheck::ok(&long, long.clone()).param("text", long.clone());
        let rows = rows("vm", Ok(vec![check; ROWS_LIMIT + 1]));
        assert_eq!(rows.len(), ROWS_LIMIT + 1);
        let first = &rows[0].check;
        assert_eq!(first.id.chars().count(), ID_LIMIT);
        assert!(first.detail.len() < 1100 && first.detail.ends_with("..."));
        assert!(first.params.is_empty());
        assert_eq!(rows[ROWS_LIMIT].check.status, Fail);
    }
}
