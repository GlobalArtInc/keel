use std::fs;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::apt::{self, Action};
use super::catalogue::{Inventory, Kind, Presence, Program, Recipe};
use super::grant::Grant;
use super::recipe::check;
use super::{
    Order, access, clients_server, dns_unprepared, has_guard, inventory_within, known,
    mail_unfinished, mariadb_unfinished, missing, names_containers, supported, worker,
};
use crate::node;
use crate::policy::Policy;
use crate::protocol::{ERROR_EXEC_FAILED, ERROR_FOREIGN, ERROR_TIMEOUT, Failure};

const LIMIT: Duration = Duration::from_secs(15);
const OS_RELEASE: &str = "etc/os-release";
const DISTRIBUTION: &str = "debian";
const RELEASE: &str = "13";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    program: String,
}

pub(super) fn preview(policy: &Policy, args: &Args) -> Result<Value, Failure> {
    previewed(policy, &args.program, LIMIT)
}

pub(super) fn previewed(policy: &Policy, id: &str, limit: Duration) -> Result<Value, Failure> {
    let program = known(id)?;
    let clock = Clock {
        started: Instant::now(),
        limit,
    };
    let missing = missing(policy, &Grant::of(policy), program);
    let (inventory, foreign) = surveyed(policy, program, &clock)?;
    let mut seen = Seen {
        state: program.presence(&inventory),
        refusal: foreign.filter(|_| missing.is_none()),
        ..Seen::default()
    };
    if missing.is_none() && seen.refusal.is_none() {
        seen.look(policy, program, &inventory, &clock);
    }
    Ok(json!({
        "program": program.id,
        "state": seen.state,
        "allowed": missing.is_none(),
        "missing": missing,
        "system": system(policy),
        "packages": seen.packages,
        "download": seen.download,
        "disk": seen.disk,
        "facts": seen.facts,
        "refusal": seen.refusal,
    }))
}

struct Clock {
    started: Instant,
    limit: Duration,
}

impl Clock {
    fn left(&self) -> Result<Duration, Failure> {
        self.limit
            .checked_sub(self.started.elapsed())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| {
                Failure::new(
                    ERROR_TIMEOUT,
                    format!("the preview was not ready within {:?}", self.limit),
                )
            })
    }
}

#[derive(Default)]
struct Seen {
    state: Presence,
    facts: Option<Value>,
    refusal: Option<Failure>,
    packages: Vec<Value>,
    download: Option<u64>,
    disk: Option<u64>,
}

impl Seen {
    fn look(
        &mut self,
        policy: &Policy,
        program: &'static Program,
        inventory: &Inventory,
        clock: &Clock,
    ) {
        if let Err(refusal) = supported(Action::Install, program, &[]) {
            self.refusal = Some(refusal);
            return;
        }
        let mut order = Order::of(program, Vec::new(), program.release.to_owned());
        if let Kind::Setup(recipe) = program.kind {
            if self.state == Presence::Installed {
                self.state = Presence::Partial;
            }
            let checked = match clock.left().and_then(|left| check(policy, recipe, left)) {
                Ok(checked) => checked,
                Err(failure) if failure.key == ERROR_TIMEOUT => {
                    unknown(program, "the check of the server", &failure);
                    return;
                }
                Err(failure) => {
                    self.refusal = Some(failure);
                    return;
                }
            };
            let held = program.presence(inventory);
            self.state = match (recipe, checked.presence()) {
                (Recipe::Ssh, Presence::Partial | Presence::Absent) if held == Presence::Absent => {
                    Presence::Absent
                }
                (Recipe::Ssh, Presence::Absent) => Presence::Partial,
                (_, presence) => presence,
            };
            match checked.packages(program) {
                Ok(packages) => order.packages = packages,
                Err(failure) => self.refusal = Some(failure),
            }
            self.refusal = checked.refusal.or(self.refusal.take());
            self.facts = Some(checked.facts);
            if self.refusal.is_some() {
                return;
            }
        }
        self.measure(policy, &order, inventory, clock);
    }

    fn measure(&mut self, policy: &Policy, order: &Order, inventory: &Inventory, clock: &Clock) {
        let request = worker::request(Action::Install, order, inventory);
        if !worker::unfinished(order, &request, inventory) {
            (self.download, self.disk) = (Some(0), Some(0));
            return;
        }
        let asked = |flag: &str| {
            let argv = apt::change(Action::Install, &[flag], &request);
            worker::dry(policy, &argv, clock.left()?)
        };
        let not_read = |detail: String| Failure::new(ERROR_EXEC_FAILED, detail);
        match asked(apt::SIMULATE).and_then(|text| apt::plan(&text).map_err(not_read)) {
            Ok(plan) => {
                self.packages = plan
                    .unpacked
                    .iter()
                    .map(|package| json!({ "name": package.name, "version": package.to }))
                    .collect();
            }
            Err(failure) => {
                unknown(order.program, "the packages", &failure);
                self.packages = request
                    .packages
                    .iter()
                    .map(|name| json!({ "name": name, "version": null }))
                    .collect();
                return;
            }
        }
        match asked(apt::PRINT_URIS).and_then(|text| apt::sizes(&text).map_err(not_read)) {
            Ok(sizes) => {
                (self.download, self.disk) = (Some(sizes.download), Some(sizes.unpacked));
            }
            Err(failure) => unknown(order.program, "the size", &failure),
        }
    }
}

fn unknown(program: &Program, what: &str, failure: &Failure) {
    tracing::warn!(
        program = program.id,
        what,
        key = %failure.key,
        detail = ?failure.detail,
        "the preview of a program goes without a part that is not known"
    );
}

fn surveyed(
    policy: &Policy,
    program: &Program,
    clock: &Clock,
) -> Result<(Inventory, Option<Failure>), Failure> {
    let inventory = inventory_within(policy, clock.left()?)?;
    Ok(match program.kind {
        Kind::Cluster => {
            let (cluster, reason) = clients_server(policy)?;
            let foreign = reason.map(|reason| Failure::new(ERROR_FOREIGN, reason));
            (inventory.with_cluster(cluster), foreign)
        }
        Kind::Mariadb => (
            inventory.with_mariadb_unfinished(mariadb_unfinished(policy)?),
            None,
        ),
        Kind::Setup(_) => (
            inventory
                .with_containers(names_containers(policy))
                .with_guard(has_guard(policy))
                .with_dns_unprepared(dns_unprepared(policy))
                .with_mail_unfinished(mail_unfinished(policy))
                .with_access(access(policy)),
            None,
        ),
        Kind::Packages | Kind::Php => (inventory, None),
    })
}

fn system(policy: &Policy) -> Value {
    let path = policy.tools().system_root.join(OS_RELEASE);
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        tracing::warn!(path = %path.display(), %error, "the release of the system is not known");
        String::new()
    });
    let value = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(|value| node::plain(value.trim().trim_matches(['"', '\''])))
    };
    let (id, version) = (value("ID"), value("VERSION_ID"));
    let fits = id.as_deref() == Some(DISTRIBUTION) && version.as_deref() == Some(RELEASE);
    json!({ "id": id, "version": version, "fits": fits })
}
