use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_host::api::{HostExecutor, Origin};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::ID;
use crate::ops::{LOOK, State};
use crate::told::{POLICY, Told};

const SOURCE: &str = "guard.problem";
const CONFLICT: &str = "guard.problem.conflict";
const NOT_LOADED: &str = "guard.problem.not_loaded";
const BROKEN: &str = "guard.problem.broken";
const UNREAD_POLICY: &str = "guard.problem.policy";
const SUBJECT: &str = "firewall";
const DETACHED: &str = "guard.error.detached";
const DETAIL: &str = "detail";
const FORBIDDEN: &str = "host.error.policy";
const BROKEN_FILES: [&str; 2] = ["guard.refused.broken", "guard.refused.disk"];
const WATCH_IS_LATE: u64 = 120;

#[derive(Default)]
pub(crate) struct Eye {
    host: OnceLock<Arc<dyn HostExecutor>>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Seen {
    state: State,
    is_on: bool,
    policy: Option<Told>,
    conflict: Vec<Found>,
    problems: Vec<Told>,
    watch: Option<Watched>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Watched {
    ago: u64,
    problems: Vec<Told>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Found {
    found: String,
    family: Option<String>,
    table: Option<String>,
    chain: Option<String>,
}

impl Found {
    fn name(&self) -> String {
        let place = [&self.family, &self.table, &self.chain];
        let place: Vec<&str> = place.into_iter().flatten().map(String::as_str).collect();
        if place.is_empty() {
            self.found.clone()
        } else {
            place.join(" ")
        }
    }
}

impl Eye {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.host.set(ctx.require::<dyn HostExecutor>()?);
        Ok(())
    }

    async fn look(&self) -> Result<Vec<Raise>> {
        let host = self
            .host
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))?;
        let request = Id::generate().to_string();
        let origin = Origin::installation(ID, &request);
        match host.execute(&origin, LOOK, json!({})).await {
            Ok(answer) => found(&serde_json::from_value(answer)?),
            Err(error) => unseen(error),
        }
    }
}

pub(crate) fn source(eye: Arc<Eye>) -> ProblemSource {
    ProblemSource::new(SOURCE, move |_| {
        let eye = Arc::clone(&eye);
        async move { eye.look().await }
    })
}

fn raise(key: &str, severity: Severity, params: Value) -> Result<Raise> {
    Raise::new(key, SUBJECT, severity).params(params)
}

fn unseen(error: KeelError) -> Result<Vec<Raise>> {
    let detail = error.params().get(DETAIL).and_then(Value::as_str);
    let detail = detail.unwrap_or_default();
    let raised = if error.key() == FORBIDDEN {
        raise(
            UNREAD_POLICY,
            Severity::Warning,
            json!({ "reason": detail }),
        )
    } else if BROKEN_FILES.contains(&error.key()) {
        let told: Value = serde_json::from_str(detail)?;
        raise(BROKEN, Severity::Critical, told["params"].clone())
    } else {
        return Err(error);
    };
    Ok(vec![raised?])
}

fn found(seen: &Seen) -> Result<Vec<Raise>> {
    let mut raises = Vec::new();
    let watched = seen.watch.as_ref().map(|watch| watch.problems.as_slice());
    let watched = watched.unwrap_or_default();
    if let Some(told) = &seen.policy {
        let params = told.params.clone();
        raises.push(raise(UNREAD_POLICY, Severity::Warning, params)?);
    }
    let broken = seen
        .problems
        .iter()
        .chain(watched)
        .find(|told| BROKEN_FILES.contains(&told.key.as_str()));
    if let Some(told) = broken {
        raises.push(raise(BROKEN, Severity::Critical, told.params.clone())?);
    }
    if seen.state == State::NotLoaded && !is_being_put_back(seen) {
        let told = watched.iter().find(|told| told.key != POLICY);
        let reason = told.and_then(|told| told.params["reason"].as_str());
        let params = json!({ "reason": reason.unwrap_or_default() });
        raises.push(raise(NOT_LOADED, Severity::Critical, params)?);
    }
    if seen.is_on && !seen.conflict.is_empty() {
        let names: Vec<String> = seen.conflict.iter().map(Found::name).collect();
        let params = json!({ "names": names.join(", ") });
        raises.push(raise(CONFLICT, Severity::Warning, params)?);
    }
    Ok(raises)
}

fn is_being_put_back(seen: &Seen) -> bool {
    seen.watch.as_ref().is_some_and(|watch| {
        watch.ago <= WATCH_IS_LATE && watch.problems.iter().all(|told| told.key == POLICY)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::World;

    fn raised(seen: Value) -> Vec<(String, Severity, Value)> {
        found(&serde_json::from_value(seen).unwrap())
            .unwrap()
            .into_iter()
            .map(|one| (one.key, one.severity, one.params))
            .collect()
    }

    #[test]
    fn a_good_firewall_and_one_that_is_off_beside_another_raise_nothing() {
        let world = World::new();
        let manage = json!({ "firewall": "manage" });
        let look = || world.ask(&manage, LOOK, json!({})).unwrap();
        world.meet_another_firewall();
        assert!(raised(look()).is_empty());
        let world = World::new();
        world.turn_on();
        world.tend(&manage);
        let seen = world.ask(&manage, LOOK, json!({})).unwrap();
        assert!(raised(seen).is_empty());
    }

    #[test]
    fn another_firewall_and_a_class_that_is_not_understood_are_warnings() {
        let world = World::new();
        world.turn_on();
        world.meet_another_firewall();
        let seen = world.ask(&json!({ "firewall": "on" }), LOOK, json!({}));
        let problems = raised(seen.unwrap());
        let keys: Vec<_> = problems
            .iter()
            .map(|(key, severity, _)| (key.as_str(), *severity))
            .collect();
        assert_eq!(
            keys,
            [
                (UNREAD_POLICY, Severity::Warning),
                (CONFLICT, Severity::Warning)
            ]
        );
        assert_eq!(problems[1].2, json!({ "names": "ufw" }));
    }

    #[test]
    fn rules_the_watch_could_not_put_back_are_a_problem_and_a_moment_without_them_is_not() {
        let world = World::new();
        let manage = json!({ "firewall": "manage" });
        world.turn_on();
        world.tend(&manage);
        world.flush();
        let look = || raised(world.ask(&manage, LOOK, json!({})).unwrap());
        assert!(look().is_empty());
        world.refuse_to_load();
        world.tend(&manage);
        let problems = look();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].0, NOT_LOADED);
        assert_eq!(problems[0].1, Severity::Critical);
        assert!(
            problems[0].2["reason"]
                .as_str()
                .unwrap()
                .contains("not today")
        );
    }

    #[test]
    fn a_version_that_cannot_be_read_is_a_problem_also_when_nothing_else_is_seen() {
        let refused = |key: &str, detail: &str| {
            let error = KeelError::internal(key).param(DETAIL, detail);
            unseen(error).map(|raises| raises[0].clone())
        };
        let broken = refused("guard.refused.broken", r#"{"params":{"reason":"torn"}}"#).unwrap();
        assert_eq!(broken.key, BROKEN);
        assert_eq!(broken.params, json!({ "reason": "torn" }));
        assert_eq!(refused(FORBIDDEN, "no section").unwrap().key, UNREAD_POLICY);
        assert!(refused("host.error.unavailable", "gone").is_err());
    }
}
