use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio::time::Instant;
use keel_host::api::{Host, HostExecutor, Origin, SoftwarePhase, SoftwarePresence};
use keel_system::cron::api::CronJob;
use keel_system::notify::api::{Problem, ProblemSource, Problems, Raise, Severity};

use crate::component::COMPONENT;
use crate::verdict::Verdict;
use crate::{PRODUCT, PROGRAM};

const JOB: &str = "hosting.access.check";
const EVERY_MINUTE: &str = "* * * * *";
const SOURCE: &str = "hosting.access.problem";
const UNMANAGED: &str = "hosting.access.problem.unmanaged";
const UNKNOWN: &str = "hosting.access.problem.unknown";
const SUBJECT: &str = "sshd";
const DETACHED: &str = "hosting.access.error.detached";
const UNLISTED: &str = "the host agent does not know how to prepare SSH";
const CONFIRMED: u32 = 2;
const KEPT_FOR: Duration = Duration::from_secs(15 * 60);
const ASKED_AGAIN: Duration = Duration::from_secs(5 * 60);
const TRUSTED_FOR: Duration = Duration::from_secs(30 * 60);
const DOUBTED_FOR: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub(crate) struct Watch {
    host: OnceLock<Arc<dyn HostExecutor>>,
    parts: OnceLock<Arc<dyn Components>>,
    known: Mutex<Option<Known>>,
}

#[derive(Clone)]
struct Known {
    verdict: Verdict,
    presence: Option<SoftwarePresence>,
    at: Instant,
    doubted: Option<Instant>,
    times: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum Standing {
    Good,
    Broken(String),
    Doubted(String),
    Undecided,
}

impl Known {
    fn is_due(&self, presence: SoftwarePresence, now: Instant) -> bool {
        if self.presence != Some(presence) {
            return true;
        }
        let age = now.duration_since(self.at);
        match self.verdict {
            Verdict::Unprepared => true,
            Verdict::Kept => age >= KEPT_FOR,
            Verdict::Broken(_) => self.times < CONFIRMED || age >= ASKED_AGAIN,
            Verdict::Unknown(_) => age >= ASKED_AGAIN,
        }
    }

    fn is_trusted(&self, now: Instant) -> bool {
        now.duration_since(self.at) < TRUSTED_FOR
    }

    fn standing(&self, now: Instant) -> Standing {
        match &self.verdict {
            Verdict::Unknown(reason) => {
                let since = self.doubted.unwrap_or(self.at);
                if now.duration_since(since) >= DOUBTED_FOR {
                    Standing::Doubted(reason.clone())
                } else {
                    Standing::Undecided
                }
            }
            _ if !self.is_trusted(now) => Standing::Undecided,
            Verdict::Unprepared | Verdict::Kept => Standing::Good,
            Verdict::Broken(reason) if self.times >= CONFIRMED => Standing::Broken(reason.clone()),
            Verdict::Broken(_) => Standing::Undecided,
        }
    }
}

impl Watch {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.host.set(ctx.require::<dyn HostExecutor>()?);
        let _ = self.parts.set(ctx.require::<dyn Components>()?);
        Ok(())
    }

    pub(crate) fn verdict(&self) -> Option<Verdict> {
        let known = self.known()?;
        known.is_trusted(Instant::now()).then_some(known.verdict)
    }

    fn known(&self) -> Option<Known> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.clone()
    }

    fn standing(&self) -> Standing {
        self.known()
            .map_or(Standing::Undecided, |known| known.standing(Instant::now()))
    }

    async fn check(&self) -> Result<()> {
        let detached = || KeelError::unavailable(DETACHED);
        let parts = self.parts.get().ok_or_else(detached)?;
        if parts.paused(COMPONENT) {
            self.forget();
            return Ok(());
        }
        let host = self.host.get().ok_or_else(detached)?;
        let request = Id::generate().to_string();
        self.look(&host.on(Origin::installation(PRODUCT, &request)))
            .await;
        Ok(())
    }

    async fn look(&self, host: &Host<'_>) {
        let software = host.software();
        let list = match software.list().await {
            Ok(list) => list,
            Err(error) => return self.learn(None, Verdict::unread(&error)),
        };
        let Some(program) = list.programs.iter().find(|known| known.id == PROGRAM) else {
            return self.learn(None, Verdict::Unknown(UNLISTED.to_owned()));
        };
        let presence = program.state;
        if presence == SoftwarePresence::Absent {
            return self.learn(Some(presence), Verdict::Unprepared);
        }
        if let Some(job) = &list.job {
            match software.progress(job, 0).await {
                Ok(change)
                    if change.program == PROGRAM && change.state == SoftwarePhase::Running =>
                {
                    return;
                }
                Ok(_) => {}
                Err(error) => return self.learn(None, Verdict::unread(&error)),
            }
        }
        let known = self.known();
        if known.is_some_and(|known| !known.is_due(presence, Instant::now())) {
            return;
        }
        let verdict = match software.preview(PROGRAM).await {
            Ok(offer) => Verdict::of(&offer),
            Err(error) => Verdict::unread(&error),
        };
        self.learn(Some(presence), verdict);
    }

    fn forget(&self) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        *known = None;
    }

    fn learn(&self, presence: Option<SoftwarePresence>, verdict: Verdict) {
        let now = Instant::now();
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let before = known.as_ref();
        let is_doubt = matches!(verdict, Verdict::Unknown(_));
        let is_broken = matches!(verdict, Verdict::Broken(_));
        if before.is_none_or(|before| before.verdict != verdict) {
            match &verdict {
                Verdict::Broken(reason) => {
                    tracing::warn!(reason, "the rules of sshd are not as the setup left them");
                }
                Verdict::Unknown(reason) => {
                    tracing::warn!(reason, "the state of the rules of sshd is not known");
                }
                Verdict::Kept | Verdict::Unprepared => {}
            }
        }
        let doubted = before.and_then(|before| before.doubted).unwrap_or(now);
        let times = before
            .filter(|before| matches!(before.verdict, Verdict::Broken(_)))
            .map_or(0, |before| before.times);
        *known = Some(Known {
            verdict,
            presence,
            at: now,
            doubted: is_doubt.then_some(doubted),
            times: if is_broken {
                times.saturating_add(1)
            } else {
                0
            },
        });
    }
}

pub(crate) fn job(watch: Arc<Watch>) -> CronJob {
    CronJob::new(JOB, EVERY_MINUTE, move |_| {
        let watch = Arc::clone(&watch);
        async move { watch.check().await }
    })
}

pub(crate) fn problems(watch: Arc<Watch>) -> ProblemSource {
    ProblemSource::new(SOURCE, move |db| {
        let watch = Arc::clone(&watch);
        async move {
            let standing = watch.standing();
            let open = match standing {
                Standing::Good | Standing::Broken(_) => Vec::new(),
                Standing::Doubted(_) | Standing::Undecided => Problems::open(&db, SOURCE).await?,
            };
            raised(standing, open)
        }
    })
}

fn raised(standing: Standing, open: Vec<Problem>) -> Result<Vec<Raise>> {
    let raise = |key: &str, severity: Severity, reason: &str| {
        Raise::new(key, SUBJECT, severity).params(json!({ "reason": reason }))
    };
    let (keeps_all, doubt) = match standing {
        Standing::Good => return Ok(Vec::new()),
        Standing::Broken(reason) => {
            return Ok(vec![raise(UNMANAGED, Severity::Critical, &reason)?]);
        }
        Standing::Undecided => (true, None),
        Standing::Doubted(reason) => (false, Some(raise(UNKNOWN, Severity::Warning, &reason)?)),
    };
    let mut raises = Vec::new();
    for problem in open {
        if keeps_all || problem.key != UNKNOWN {
            let again = Raise::new(&problem.key, &problem.subject, problem.severity);
            raises.push(again.params(problem.params)?);
        }
    }
    raises.extend(doubt);
    Ok(raises)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use keel::sdk::serde_json;
    use keel::sdk::system::ServiceOwner;
    use tokio::time::advance;

    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[derive(Default)]
    struct Agent {
        answers: Mutex<VecDeque<Result<Value>>>,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl HostExecutor for Agent {
        async fn execute(&self, _: &Origin, op: &str, _: Value) -> Result<Value> {
            self.calls.lock().unwrap().push(op.to_owned());
            let answer = self.answers.lock().unwrap().pop_front();
            answer.expect("an answer is left for the call")
        }
    }

    struct Parts {
        is_off: bool,
    }

    #[async_trait]
    impl Components for Parts {
        fn shown(&self, _: &str) -> bool {
            !self.is_off
        }

        fn paused(&self, key: &str) -> bool {
            assert_eq!(key, COMPONENT);
            self.is_off
        }

        fn owner_of(&self, _: &str) -> Option<ServiceOwner> {
            None
        }

        async fn recorded_off(&self, _: &Db, _: &str) -> Result<bool> {
            Ok(self.is_off)
        }
    }

    struct Bench {
        agent: Arc<Agent>,
        watch: Watch,
    }

    impl Bench {
        fn new(is_off: bool) -> Self {
            let agent = Arc::new(Agent::default());
            let watch = Watch::default();
            let _ = watch.host.set(agent.clone());
            let _ = watch.parts.set(Arc::new(Parts { is_off }));
            Self { agent, watch }
        }

        async fn check(&self, answers: Vec<Result<Value>>) -> Standing {
            let asked = answers.len();
            self.agent.answers.lock().unwrap().extend(answers);
            self.agent.calls.lock().unwrap().clear();
            self.watch.check().await.unwrap();
            assert_eq!(self.agent.calls.lock().unwrap().len(), asked);
            self.watch.standing()
        }
    }

    fn silent() -> Result<Value> {
        Err(KeelError::unavailable("host.error.unreachable").param("detail", "no answer"))
    }

    fn listed(state: &str, job: Option<&str>) -> Result<Value> {
        Ok(json!({ "job": job, "programs": [{
            "id": PROGRAM, "title": "SSH access", "release": "10.0", "state": state,
            "version": null, "packages": [], "services": [], "installable": true,
            "removable": false, "allowed": true, "missing": null, "modules": [],
        }] }))
    }

    fn running(program: &str) -> Result<Value> {
        Ok(json!({
            "job": "1", "action": "install", "program": program, "modules": [],
            "state": "running", "started": 1_790_000_000, "elapsed": 4, "steps": [],
            "waiting": null, "space": null, "error": null,
            "log": { "lines": [], "next": 0, "more": false },
        }))
    }

    fn offer(changes: Option<&[&str]>) -> Result<Value> {
        Ok(json!({
            "program": PROGRAM, "state": "installed", "allowed": true, "missing": null,
            "system": { "id": "debian", "version": "13", "fits": true },
            "packages": [], "download": 0, "disk": 0,
            "facts": changes.map(|changes| json!({ "changes": changes })), "refusal": null,
        }))
    }

    fn whole() -> Vec<Result<Value>> {
        vec![listed("installed", None), offer(Some(&[]))]
    }

    fn torn() -> Vec<Result<Value>> {
        vec![listed("installed", None), offer(Some(&["the rules"]))]
    }

    fn broken() -> Standing {
        let said = "the setup would have to do this again: the rules";
        Standing::Broken(said.to_owned())
    }

    #[tokio::test(start_paused = true)]
    async fn whole_rules_are_asked_about_rarely_and_broken_ones_twice_before_it_is_told() {
        let bench = Bench::new(false);
        let list = || vec![listed("installed", None)];
        assert_eq!(bench.watch.standing(), Standing::Undecided);
        assert_eq!(bench.check(whole()).await, Standing::Good);
        advance(KEPT_FOR - MINUTE).await;
        assert_eq!(bench.check(list()).await, Standing::Good);
        advance(MINUTE).await;
        assert_eq!(bench.check(torn()).await, Standing::Undecided);
        advance(MINUTE).await;
        assert_eq!(bench.check(torn()).await, broken());
        advance(MINUTE).await;
        assert_eq!(bench.check(list()).await, broken());
        let partial = vec![listed("partial", None), offer(Some(&["the rules"]))];
        assert_eq!(bench.check(partial).await, broken());
        advance(ASKED_AGAIN).await;
        assert_eq!(bench.check(whole()).await, Standing::Good);
        let absent = vec![listed("absent", None)];
        assert_eq!(bench.check(absent).await, Standing::Good);
        assert_eq!(bench.watch.verdict(), Some(Verdict::Unprepared));
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_agent_never_means_good_and_is_told_about_after_a_while() {
        let bench = Bench::new(false);
        bench.check(whole()).await;
        assert_eq!(bench.check(vec![silent()]).await, Standing::Undecided);
        let doubt = Verdict::Unknown("no answer".to_owned());
        assert_eq!(bench.watch.verdict(), Some(doubt));
        advance(DOUBTED_FOR).await;
        let doubted = Standing::Doubted("no answer".to_owned());
        assert_eq!(bench.check(vec![silent()]).await, doubted);
        let unclear = vec![listed("installed", None), offer(None)];
        assert!(matches!(bench.check(unclear).await, Standing::Doubted(_)));
        advance(ASKED_AGAIN).await;
        assert_eq!(bench.check(whole()).await, Standing::Good);
        advance(TRUSTED_FOR).await;
        assert_eq!(bench.watch.standing(), Standing::Undecided);
        assert_eq!(bench.watch.verdict(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn rules_that_are_being_set_up_and_a_part_that_is_off_are_not_judged() {
        let bench = Bench::new(false);
        let mid = vec![listed("partial", Some("1")), running(PROGRAM)];
        assert_eq!(bench.check(mid).await, Standing::Undecided);
        let mut beside = vec![listed("installed", Some("1")), running("php")];
        beside.push(offer(Some(&[])));
        assert_eq!(bench.check(beside).await, Standing::Good);
        let off = Bench::new(true);
        assert_eq!(off.check(Vec::new()).await, Standing::Undecided);
        assert_eq!(off.watch.verdict(), None);
    }

    fn open(key: &str) -> Problem {
        let at = "2027-01-02T10:00:00Z";
        serde_json::from_value(json!({
            "id": Id::generate(), "key": key, "subject": SUBJECT, "severity": "critical",
            "params": { "reason": "before" }, "accountId": null, "source": SOURCE, "count": 3,
            "open": true, "raisedAt": at, "updatedAt": at, "clearedAt": null,
        }))
        .unwrap()
    }

    #[test]
    fn a_problem_goes_away_only_when_the_rules_are_known_to_be_good() {
        let both = || vec![open(UNMANAGED), open(UNKNOWN)];
        let now = || "now".to_owned();
        for (standing, expected) in [
            (Standing::Good, vec![]),
            (Standing::Broken(now()), vec![(UNMANAGED, "now")]),
            (
                Standing::Undecided,
                vec![(UNMANAGED, "before"), (UNKNOWN, "before")],
            ),
            (
                Standing::Doubted(now()),
                vec![(UNMANAGED, "before"), (UNKNOWN, "now")],
            ),
        ] {
            let told = format!("{standing:?}");
            let raises = raised(standing, both()).unwrap();
            let raises: Vec<(&str, &str)> = raises
                .iter()
                .map(|raise| {
                    let reason = raise.params["reason"].as_str().unwrap();
                    (raise.key.as_str(), reason)
                })
                .collect();
            assert_eq!(raises, expected, "{told}");
        }
    }
}
