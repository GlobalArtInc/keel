use std::borrow::Cow;
use std::collections::BTreeSet;
use std::num::NonZeroU16;

use ipnet::IpNet;
use keel::prelude::*;
use keel::sdk::schemars::{Schema, SchemaGenerator, json_schema};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel_guard_agent::{
    Arrival, Change, Guard, Keep, Listener, Look, Party, Refused, Release, RolledBack,
    ServicePorts, System, TrialLook, WayIn,
};
use keel_guard_rules::foreign::Conflict;
use keel_guard_rules::rules::{Rule, Rules};
use keel_guard_rules::table::VersionId;

use crate::ID;
use crate::duty::{Watch, Watched};
use crate::policy::{Firewall, Policy, PolicyError};
use crate::told::Told;

pub(crate) const LOOK: &str = "guard.firewall.look";
pub(crate) const CHANGE: &str = "guard.firewall.change";
pub(crate) const KEEP: &str = "guard.firewall.keep";
pub(crate) const REVERT: &str = "guard.firewall.revert";
pub(crate) const OFF: &str = "guard.firewall.off";
const FIREWALL: &str = "firewall";
const SWITCH: &str = "firewall.off";
pub(crate) const BAD_ANSWER: &str = "guard.refused.answer";

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", transparent)]
pub(crate) struct Given<T>(pub(crate) T);

impl<T> JsonSchema for Given<T> {
    fn schema_name() -> Cow<'static, str> {
        "GuardRequest".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "object" })
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct Asked {
    #[serde(default)]
    pub(crate) arrival: Option<Arrival>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Wanted {
    id: VersionId,
    #[serde(default)]
    over: Option<VersionId>,
    rules: Vec<Rule>,
    #[serde(default)]
    arrival: Option<Arrival>,
    #[serde(default)]
    accept: BTreeSet<Party>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct One {
    id: VersionId,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct Nothing {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardState")]
pub enum State {
    Off,
    On,
    Trial,
    NotLoaded,
}

impl State {
    pub fn of(look: &Look) -> Self {
        if look.trial.is_some() {
            Self::Trial
        } else if !look.is_loaded {
            Self::NotLoaded
        } else if look.is_on {
            Self::On
        } else {
            Self::Off
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Ssh {
    pub(crate) is_installed: bool,
    pub(crate) ports: BTreeSet<NonZeroU16>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Seen {
    pub(crate) state: State,
    pub(crate) is_on: bool,
    pub(crate) is_manageable: bool,
    pub(crate) policy: Option<Told>,
    pub(crate) always_from: BTreeSet<IpNet>,
    pub(crate) system: Option<Release>,
    pub(crate) is_proven: bool,
    pub(crate) current: Option<VersionId>,
    pub(crate) rules: Option<Rules>,
    pub(crate) trial: Option<TrialLook>,
    pub(crate) rolled_back: Option<RolledBack>,
    pub(crate) way: WayIn,
    pub(crate) conflict: BTreeSet<Conflict>,
    pub(crate) listeners: Vec<Listener>,
    pub(crate) services: Vec<ServicePorts>,
    pub(crate) ssh: Ssh,
    pub(crate) panel: BTreeSet<NonZeroU16>,
    pub(crate) nodes: BTreeSet<NonZeroU16>,
    pub(crate) is_ftp_silent: bool,
    pub(crate) problems: Vec<Told>,
    pub(crate) watch: Option<Watched>,
}

pub(crate) fn all<S: System + 'static>(
    guards: fn(BTreeSet<IpNet>) -> Guard<S>,
    watch: &Arc<Watch>,
) -> Vec<AgentOp> {
    let watch = Arc::clone(watch);
    let look = move |scope: &dyn AgentScope, Given(asked): Given<Asked>| {
        let policy = Policy::parse(scope.policy());
        let look = guards(BTreeSet::new()).look(asked.arrival);
        let look = look.map_err(|refused| told(&refused))?;
        answer(&Seen::new(look, policy, watch.last()))
    };
    let change = AgentOp::on_object::<Given<Wanted>, Value>(
        CHANGE,
        |_| FIREWALL.to_owned(),
        move |scope, Given(wanted)| {
            let policy = manages(scope)?;
            let rules = Rules::new(wanted.rules).map_err(|error| told(&error.into()))?;
            let change = Change {
                id: wanted.id,
                over: wanted.over,
                rules,
                arrival: wanted.arrival,
                accept: wanted.accept,
            };
            done(guards(policy.always_from).change(&change))
        },
    );
    vec![
        AgentOp::read::<Given<Asked>, Value>(LOOK, look),
        change,
        step(KEEP, FIREWALL, manages, move |policy, keep: &Keep| {
            done(guards(policy.always_from).keep(keep))
        }),
        step(REVERT, FIREWALL, read, move |policy, one: &One| {
            done(guards(policy.always_from).revert(&one.id))
        }),
        step(OFF, SWITCH, read, move |policy, _: &Nothing| {
            done(guards(policy.always_from).off())
        }),
    ]
    .into_iter()
    .map(|op| op.policy(ID))
    .collect()
}

pub(crate) fn step<A: DeserializeOwned + 'static>(
    name: &str,
    object: &'static str,
    admits: fn(&dyn AgentScope) -> Result<Policy, AgentOpError>,
    run: impl Fn(Policy, &A) -> Result<Value, AgentOpError> + Send + Sync + 'static,
) -> AgentOp {
    AgentOp::on_object::<Given<A>, Value>(
        name,
        move |_| object.to_owned(),
        move |scope, Given(asked)| run(admits(scope)?, &asked),
    )
}

pub(crate) fn read(scope: &dyn AgentScope) -> Result<Policy, AgentOpError> {
    Policy::parse(scope.policy()).map_err(|error| Told::from(&error).into())
}

pub(crate) fn manages(scope: &dyn AgentScope) -> Result<Policy, AgentOpError> {
    let policy = read(scope)?;
    match policy.firewall {
        Firewall::Manage => Ok(policy),
        Firewall::Watch => Err(Told::watch_only().into()),
    }
}

pub(crate) fn told(refused: &Refused) -> AgentOpError {
    Told::from(refused).into()
}

pub(crate) fn done(ended: Result<impl Serialize, Refused>) -> Result<Value, AgentOpError> {
    answer(&ended.map_err(|refused| told(&refused))?)
}

pub(crate) fn answer(answer: &impl Serialize) -> Result<Value, AgentOpError> {
    serde_json::to_value(answer).map_err(|error| AgentOpError::new(BAD_ANSWER, error.to_string()))
}

impl Seen {
    fn new(look: Look, policy: Result<Policy, PolicyError>, watch: Option<Watched>) -> Self {
        Self {
            state: State::of(&look),
            is_on: look.is_on,
            is_manageable: policy
                .as_ref()
                .is_ok_and(|policy| policy.firewall == Firewall::Manage),
            policy: policy.as_ref().err().map(Told::from),
            always_from: policy.map(|policy| policy.always_from).unwrap_or_default(),
            system: look.release,
            is_proven: look.is_proven,
            current: look.current,
            rules: look.rules,
            trial: look.trial,
            rolled_back: look.rolled_back,
            way: look.way,
            conflict: look.conflicts,
            listeners: look.listeners,
            services: look.services,
            ssh: Ssh {
                is_installed: look.is_ssh_installed,
                ports: look.ssh,
            },
            panel: look.panel,
            nodes: look.nodes,
            is_ftp_silent: look.is_ftp_silent,
            problems: look.problems.iter().map(Told::from).collect(),
            watch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Scope, World};

    const ADMIN: &str = "198.51.100.10:50000";

    fn everyone(ports: &[u16]) -> Value {
        ports
            .iter()
            .map(|port| {
                json!({
                    "id": format!("port-{port}"),
                    "what": { "ports": { "protocol": "tcp", "ports": [{ "from": port, "to": port }] } },
                    "from": "everyone",
                })
            })
            .collect()
    }

    fn change(id: &str, rules: Value) -> Value {
        json!({ "id": id, "rules": rules, "arrival": { "peer": ADMIN } })
    }

    fn params(error: &AgentOpError) -> Value {
        let detail: Value = serde_json::from_str(error.detail()).unwrap();
        detail["params"].clone()
    }

    #[test]
    fn every_operation_is_of_the_class_guard_and_turning_off_waits_for_no_change() {
        let world = World::new();
        let ops = all(World::guards(), &Arc::default());
        let objects: Vec<_> = ops
            .iter()
            .map(|op| {
                assert_eq!(op.class(), ID, "{op:?}");
                let args = match op.name() {
                    CHANGE => change("a", json!([])),
                    KEEP | REVERT => json!({ "id": "a" }),
                    _ => json!({}),
                };
                (op.name().to_owned(), op.access(&args).unwrap())
            })
            .collect();
        let object = |name: &str| AgentAccess::Object(name.to_owned());
        assert_eq!(
            objects,
            [
                (LOOK.to_owned(), AgentAccess::Read),
                (CHANGE.to_owned(), object(FIREWALL)),
                (KEEP.to_owned(), object(FIREWALL)),
                (REVERT.to_owned(), object(FIREWALL)),
                (OFF.to_owned(), object(SWITCH)),
            ]
        );
        drop(world);
    }

    #[test]
    fn a_change_that_closes_reaches_the_panel_with_every_loss() {
        let world = World::new();
        let ask = |op: &str, args: Value| world.ask(&json!({ "firewall": "manage" }), op, args);
        let refused = ask(CHANGE, change("a", everyone(&[80]))).unwrap_err();
        assert_eq!(refused.key(), "guard.refused.locks_out");
        let losses = params(&refused)["losses"].clone();
        let who: Vec<_> = losses.as_array().unwrap().iter().collect();
        assert_eq!(
            who,
            [
                &json!({ "who": "panel", "address": "198.51.100.10" }),
                &json!({ "who": "ssh", "address": null }),
                &json!({ "who": "ssh", "address": "198.51.100.20" }),
            ]
        );
        let mut accepted = change("a", everyone(&[80, 1500]));
        accepted["accept"] = json!(["ssh"]);
        let tried = ask(CHANGE, accepted).unwrap();
        assert_eq!(tried, json!({ "state": "trial", "left": 120 }));
        let early = ask(KEEP, json!({ "id": "a", "arrival": { "peer": ADMIN } }));
        assert_eq!(early.unwrap_err().key(), "guard.refused.not_entered");
        let seen = ask(LOOK, json!({ "arrival": { "peer": ADMIN } })).unwrap();
        assert_eq!(seen["state"], "trial");
        assert_eq!(seen["trial"]["id"], "a");
        assert_eq!(seen["way"]["way"], "direct");
        assert_eq!(ask(REVERT, json!({ "id": "a" })), Ok(Value::Null));
    }

    #[test]
    fn rules_that_are_not_valid_are_refused_by_their_own_key() {
        let world = World::new();
        let mut twice = everyone(&[80]);
        let one = twice[0].clone();
        twice.as_array_mut().unwrap().push(one);
        let refused = world.ask(&json!({ "firewall": "manage" }), CHANGE, change("a", twice));
        assert_eq!(refused.unwrap_err().key(), "guard.refused.rules");
    }

    #[test]
    fn a_watched_firewall_is_only_seen_put_back_and_turned_off() {
        let world = World::new();
        let manage = json!({ "firewall": "manage", "always_from": [] });
        let watch = json!({ "firewall": "watch" });
        let keep = json!({ "id": "a", "arrival": { "peer": ADMIN } });
        let mut closing = change("a", everyone(&[1500]));
        closing["accept"] = json!(["ssh"]);
        world.ask(&manage, CHANGE, closing).unwrap();
        for (op, args) in [(CHANGE, change("b", json!([]))), (KEEP, keep)] {
            let refused = world.ask(&watch, op, args).unwrap_err();
            assert_eq!(refused.key(), "guard.refused.watch_only", "{op}");
        }
        let seen = world.ask(&watch, LOOK, json!({})).unwrap();
        assert_eq!(seen["is_manageable"], false);
        assert_eq!(seen["policy"], Value::Null);
        assert_eq!(seen["state"], "trial");
        let back = world.ask(&watch, REVERT, json!({ "id": "a" }));
        assert_eq!(back, Ok(Value::Null));
        assert_eq!(world.ask(&watch, LOOK, json!({})).unwrap()["state"], "off");
        assert_eq!(world.ask(&watch, OFF, json!({})), Ok(Value::Null));
        assert!(!world.is_filtered());
    }

    #[test]
    fn a_class_that_is_not_understood_refuses_everything_but_the_look() {
        for class in [
            json!(null),
            json!({}),
            json!({ "firewall": "on" }),
            json!({ "firewall": "manage", "always_from": ["::ffff:192.0.2.0/120"] }),
        ] {
            let world = World::new();
            for (op, args) in [
                (CHANGE, change("a", json!([]))),
                (KEEP, json!({ "id": "a" })),
                (REVERT, json!({ "id": "a" })),
                (OFF, json!({})),
            ] {
                let refused = world.ask(&class, op, args).unwrap_err();
                assert_eq!(refused.key(), "guard.refused.policy", "{op} {class}");
                assert!(params(&refused)["reason"].is_string(), "{class}");
            }
            assert_eq!(world.loads(), 0, "{class}");
            let seen = world.ask(&class, LOOK, json!({})).unwrap();
            assert_eq!(seen["is_manageable"], false);
            assert_eq!(seen["policy"]["key"], "guard.refused.policy");
        }
    }

    #[test]
    fn a_request_with_a_field_nobody_knows_is_not_taken() {
        let scope = Scope(json!({ "firewall": "manage" }));
        for op in all(World::guards(), &Arc::default()) {
            let refused = op.run(&scope, json!({ "id": "a", "force": true }));
            assert_eq!(refused.unwrap_err().key(), "host.error.args", "{op:?}");
        }
    }
}
