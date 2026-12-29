use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::LazyLock;

use keel::prelude::*;
use keel::sdk::schemars::{Schema, SchemaGenerator, json_schema};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel_containers_agent::{
    Adopt, Create, Edit, EngineRestart, FilePut, FileRead, FileRemove, FolderCreate, ImagePull,
    ImageRemove, LogsRequest, Machine, NetworkCreate, NetworkRemove, One, OperationView, Outcome,
    Paths, Recreate, Refused, Remove, Samples, Server, Start, Stop, TerminalOpen, UpdateRevert,
    UpdateStart, VolumeCreate, VolumeRemove,
};
use keel_containers_rules::names::{Digest, OperationId};
use keel_containers_rules::policy::{Policy, PolicyError, SITE_USERS};

use crate::jobs::{End, Failed, Hand, Jobs, Layers, View};
use crate::terminal_relay::Relay;

pub(crate) const ENGINE_INFO: &str = "containers.engine.info";
pub(crate) const USAGE: &str = "containers.usage";
pub(crate) const LIST: &str = "containers.list";
pub(crate) const GET: &str = "containers.get";
pub(crate) const LOGS: &str = "containers.logs";
pub(crate) const SAMPLES: &str = "containers.samples";
pub(crate) const START: &str = "containers.start";
pub(crate) const STOP: &str = "containers.stop";
pub(crate) const RESTART: &str = "containers.restart";
pub(crate) const REMOVE: &str = "containers.remove";
pub(crate) const IMAGE_LIST: &str = "containers.image.list";
pub(crate) const IMAGE_PULL: &str = "containers.image.pull";
pub(crate) const IMAGE_REMOVE: &str = "containers.image.remove";
pub(crate) const VOLUME_LIST: &str = "containers.volume.list";
pub(crate) const VOLUME_CREATE: &str = "containers.volume.create";
pub(crate) const VOLUME_REMOVE: &str = "containers.volume.remove";
pub(crate) const NETWORK_LIST: &str = "containers.network.list";
pub(crate) const ADDRESSES: &str = "containers.addresses";
pub(crate) const NETWORK_CREATE: &str = "containers.network.create";
pub(crate) const NETWORK_REMOVE: &str = "containers.network.remove";
pub(crate) const FILE_READ: &str = "containers.file.read";
pub(crate) const FOLDER_CREATE: &str = "containers.folder.create";
pub(crate) const ENGINE_RESTART: &str = "containers.engine.restart";
pub(crate) const PROBLEMS: &str = "containers.problems";
pub(crate) const UPDATE_START: &str = "containers.update.start";
pub(crate) const UPDATE_REVERT: &str = "containers.update.revert";
pub(crate) const UPDATE_STATE: &str = "containers.update.state";
pub(crate) const OP_WAIT: &str = "containers.op.wait";
pub(crate) const OP_CANCEL: &str = "containers.op.cancel";
pub(crate) const CREATE: &str = "containers.create";
const ADOPT: &str = "containers.adopt";
pub(crate) const RECREATE: &str = "containers.recreate";
pub(crate) const CHANGE: &str = "containers.change";
pub(crate) const TERMINAL: &str = "containers.terminal";
const IN_THE_BACKGROUND: [&str; 12] = [
    ADOPT,
    CHANGE,
    CREATE,
    ENGINE_RESTART,
    IMAGE_PULL,
    RECREATE,
    REMOVE,
    RESTART,
    START,
    STOP,
    UPDATE_REVERT,
    UPDATE_START,
];

pub(crate) const CLASS: &str = "containers";
pub(crate) const BAD_POLICY: &str = "containers.failed.policy";
pub(crate) const BAD_ANSWER: &str = "containers.failed.state";
const NOT_FOUND: &str = "containers.failed.not_found";
const RAW: &str = "message";
const NO_SITE_USERS: &str = "containers.failed.no_site_users";
const SETUP: &str = "keel containers setup";
const ROOT: &str = "/";
const STATE: &str = "state";

static JOBS: LazyLock<Arc<Jobs>> = LazyLock::new(Arc::default);

trait Numbered {
    fn number(&self) -> &OperationId;
}

macro_rules! numbered {
    ($($request:ty),+ $(,)?) => {
        $(
            impl Numbered for $request {
                fn number(&self) -> &OperationId {
                    &self.op
                }
            }
        )+
    };
}

numbered!(
    Adopt,
    Create,
    Edit,
    EngineRestart,
    ImagePull,
    Recreate,
    Remove,
    Start,
    Stop,
    UpdateRevert,
    UpdateStart,
);

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", transparent)]
struct Given<T>(T);

impl<T> JsonSchema for Given<T> {
    fn schema_name() -> Cow<'static, str> {
        "ContainersRequest".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "object" })
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Asked {
    op: OperationId,
}

pub(crate) fn all() -> Vec<AgentOp> {
    vec![
        read(ENGINE_INFO, |server, _: &Nothing| server.engine_info()),
        read(USAGE, |server, _: &Nothing| server.usage()),
        read(LIST, |server, _: &Nothing| server.list()),
        read(GET, |server, one: &One| server.get(one)),
        read(SAMPLES, |server, asked: &Samples| server.samples(asked)),
        read(LOGS, |server, asked: &LogsRequest| server.logs(asked)),
        read("containers.env.read", |server, one: &One| {
            server.env_read(one)
        }),
        job(CREATE, |server, asked: &Create, _| server.create(asked)),
        job(START, |server, asked: &Start, _| server.start(asked)),
        job(STOP, |server, asked: &Stop, _| server.stop(asked)),
        job(RESTART, |server, asked: &Stop, _| server.restart(asked)),
        job(REMOVE, |server, asked: &Remove, _| server.remove(asked)),
        job(ADOPT, |server, asked: &Adopt, _| server.adopt(asked)),
        job(RECREATE, |server, asked: &Recreate, _| {
            server.recreate(asked)
        }),
        job(CHANGE, |server, asked: &Edit, _| server.change(asked)),
        job(UPDATE_START, |server, asked: &UpdateStart, _| {
            server.update_start(asked)
        }),
        job(UPDATE_REVERT, |server, asked: &UpdateRevert, _| {
            server.update_revert(asked)
        }),
        read(UPDATE_STATE, |server, asked: &Asked| {
            server.update_state(&asked.op)
        }),
        read("containers.op.state", |server, asked: &Asked| {
            server.op_state(&asked.op)
        }),
        wait(),
        cancel(),
        read(PROBLEMS, |server, _: &Nothing| server.problems()),
        read(IMAGE_LIST, |server, _: &Nothing| server.image_list()),
        job(IMAGE_PULL, |server, asked: &ImagePull, hand| {
            let mut layers = Layers::default();
            server.image_pull(asked, &mut |said| {
                if hand.is_stopped() {
                    return ControlFlow::Break(());
                }
                if let Some(percent) = layers.heard(&said) {
                    hand.reached(percent);
                }
                ControlFlow::Continue(())
            })
        }),
        change(IMAGE_REMOVE, |server, asked: &ImageRemove| {
            server.image_remove(asked)
        }),
        read(VOLUME_LIST, |server, _: &Nothing| server.volume_list()),
        change(VOLUME_CREATE, |server, asked: &VolumeCreate| {
            server.volume_create(asked)
        }),
        change(VOLUME_REMOVE, |server, asked: &VolumeRemove| {
            server.volume_remove(asked)
        }),
        read(NETWORK_LIST, |server, _: &Nothing| server.network_list()),
        read(ADDRESSES, |server, _: &Nothing| server.addresses()),
        change(NETWORK_CREATE, |server, asked: &NetworkCreate| {
            server.network_create(asked)
        }),
        change(NETWORK_REMOVE, |server, asked: &NetworkRemove| {
            server.network_remove(asked)
        }),
        read(FILE_READ, |server, asked: &FileRead| {
            server.file_read(asked)
        }),
        change("containers.file.put", |server, asked: &FilePut| {
            server.file_put(asked)
        }),
        change("containers.file.remove", |server, asked: &FileRemove| {
            server.file_remove(asked)
        }),
        change(FOLDER_CREATE, |server, asked: &FolderCreate| {
            server.folder_create(asked)
        }),
        job(ENGINE_RESTART, |server, asked: &EngineRestart, _| {
            server.engine_restart(asked)
        }),
        AgentOp::stream::<Given<TerminalOpen>, Value>(TERMINAL, terminal).policy(CLASS),
    ]
}

fn read<A, R>(name: &'static str, run: fn(&Server, &A) -> Result<R, Refused>) -> AgentOp
where
    A: DeserializeOwned + 'static,
    R: Serialize + 'static,
{
    AgentOp::read::<Given<A>, Value>(name, answering(name, run)).policy(CLASS)
}

fn change<A, R>(name: &'static str, run: fn(&Server, &A) -> Result<R, Refused>) -> AgentOp
where
    A: DeserializeOwned + 'static,
    R: Serialize + 'static,
{
    AgentOp::on_object::<Given<A>, Value>(name, |_| STATE.to_owned(), answering(name, run))
        .policy(CLASS)
}

fn answering<A, R>(
    name: &'static str,
    run: fn(&Server, &A) -> Result<R, Refused>,
) -> impl Fn(&dyn AgentScope, Given<A>) -> Result<Value, AgentOpError> + Send + Sync + 'static
where
    A: 'static,
    R: Serialize + 'static,
{
    debug_assert!(!is_in_the_background(name), "{name}");
    move |scope: &dyn AgentScope, Given(asked)| {
        let server = open(scope)?;
        let answer = run(&server, &asked).map_err(|refused| told(name, &refused))?;
        written(name, &answer).ok_or_else(|| refused(&Failed::plain(BAD_ANSWER)))
    }
}

fn job<A, R>(name: &'static str, run: fn(&Server, &A, &Hand) -> Result<R, Refused>) -> AgentOp
where
    A: DeserializeOwned + Numbered + Send + Serialize + 'static,
    R: Serialize + 'static,
{
    debug_assert!(is_in_the_background(name), "{name}");
    let begin = move |scope: &dyn AgentScope, Given(asked): Given<A>| {
        let server = open(scope)?;
        let number = asked.number().clone();
        let seal = sealed(name, &asked).ok_or_else(|| refused(&Failed::plain(BAD_ANSWER)))?;
        let begun = JOBS.begin(
            name,
            name == IMAGE_PULL,
            number,
            seal,
            move |hand| match run(&server, &asked, hand) {
                Ok(answer) => match written(name, &answer) {
                    Some(answer) => End::Done(answer),
                    None => End::Refused {
                        failure: Failed::plain(BAD_ANSWER),
                        is_passing: false,
                    },
                },
                Err(refused) => End::Refused {
                    failure: failed(name, &refused),
                    is_passing: refused.is_passing(),
                },
            },
        );
        let view = begun.map_err(|key| refused(&Failed::plain(key)))?;
        written(name, &view).ok_or_else(|| refused(&Failed::plain(BAD_ANSWER)))
    };
    AgentOp::on_object::<Given<A>, Value>(name, |_| STATE.to_owned(), begin).policy(CLASS)
}

fn sealed(name: &str, asked: &impl Serialize) -> Option<Digest> {
    match serde_json::to_vec(asked) {
        Ok(text) => Some(Digest::of(&text)),
        Err(error) => {
            tracing::error!(operation = name, %error, "a request of the containers was not written down");
            None
        }
    }
}

fn wait() -> AgentOp {
    AgentOp::read::<Given<Asked>, Value>(OP_WAIT, told_of(OP_WAIT, |op| Ok(JOBS.view(op))))
        .policy(CLASS)
}

fn cancel() -> AgentOp {
    AgentOp::on_object::<Given<Asked>, Value>(
        OP_CANCEL,
        |Given(asked)| asked.op.to_string(),
        told_of(OP_CANCEL, |op| JOBS.stop(op)),
    )
    .policy(CLASS)
}

fn terminal(
    scope: &dyn AgentScope,
    Given(asked): Given<TerminalOpen>,
) -> Result<(Value, AgentStream), AgentOpError> {
    let relay = Relay::prepare().map_err(|failure| refused(&failure))?;
    let server = open(scope)?;
    let opened = server
        .terminal(&asked)
        .map_err(|refusal| told(TERMINAL, &refusal))?;
    let stream = relay
        .begin(server, opened)
        .map_err(|failure| refused(&failure))?;
    Ok((json!({}), stream))
}

fn told_of(
    name: &'static str,
    look: fn(&OperationId) -> Result<Option<View>, &'static str>,
) -> impl Fn(&dyn AgentScope, Given<Asked>) -> Result<Value, AgentOpError> + Send + Sync + 'static {
    move |scope: &dyn AgentScope, Given(asked)| {
        let server = open(scope)?;
        let known = look(&asked.op).map_err(|key| refused(&Failed::plain(key)))?;
        let view = match known {
            Some(View::Running { percent, .. }) => View::Running {
                step: step_of(&server, &asked.op),
                percent,
            },
            Some(view) => view,
            None => {
                let operation = server.op_state(&asked.op);
                recorded(name, operation.map_err(|refused| told(name, &refused))?)
            }
        };
        written(name, &view).ok_or_else(|| refused(&Failed::plain(BAD_ANSWER)))
    }
}

pub(crate) fn is_in_the_background(name: &str) -> bool {
    IN_THE_BACKGROUND.contains(&name)
}

fn step_of(server: &Server, op: &OperationId) -> Option<String> {
    match server.op_state(op) {
        Ok(operation) => operation.step,
        Err(refused) if refused.key() == NOT_FOUND => None,
        Err(refused) => {
            tracing::warn!(%op, %refused, "the step of a work on containers is not read");
            None
        }
    }
}

fn recorded(name: &str, operation: OperationView) -> View {
    match operation.outcome {
        Some(Outcome::Done(done)) => match written(name, &done) {
            Some(answer) => View::Done { answer },
            None => View::Refused {
                failure: Failed::plain(BAD_ANSWER),
            },
        },
        Some(Outcome::Failed(failure)) => View::Refused {
            failure: Failed {
                key: failure.key().to_owned(),
                params: open_params(failure.params()),
                refusals: json!([]),
            },
        },
        None => View::Lost,
    }
}

fn open(scope: &dyn AgentScope) -> Result<Server, AgentOpError> {
    let policy = Policy::parse(scope.policy()).map_err(|error| refused(&unfit(&error)))?;
    let machine = Machine::new(policy.clone(), ROOT);
    let users = Some(policy.site_users());
    Server::open(policy, users, Paths::default(), Box::new(machine))
        .map_err(|refused| told("open", &refused))
}

fn unfit(error: &PolicyError) -> Failed {
    let (key, name, value) = match error {
        PolicyError::Missing(field) if *field == SITE_USERS => {
            (NO_SITE_USERS, "command", SETUP.to_owned())
        }
        _ => (BAD_POLICY, "reason", error.to_string()),
    };
    Failed {
        params: Map::from_iter([(name.to_owned(), json!(value))]),
        ..Failed::plain(key)
    }
}

fn written(name: &str, answer: &impl Serialize) -> Option<Value> {
    match serde_json::to_value(answer) {
        Ok(mut answer) => {
            quiet(&mut answer);
            Some(answer)
        }
        Err(error) => {
            tracing::error!(operation = name, %error, "an answer of the containers was not written down");
            None
        }
    }
}

fn told(name: &str, refusal: &Refused) -> AgentOpError {
    refused(&failed(name, refusal))
}

fn failed(name: &str, refused: &Refused) -> Failed {
    if let Some(message) = refused.params().get(RAW) {
        tracing::warn!(
            operation = name,
            key = refused.key(),
            message = message.as_str(),
            "an operation on containers failed"
        );
    }
    Failed {
        key: refused.key().to_owned(),
        params: open_params(refused.params()),
        refusals: json!(refused.refusals()),
    }
}

fn open_params(params: &BTreeMap<String, String>) -> Map<String, Value> {
    params
        .iter()
        .filter(|(name, _)| name.as_str() != RAW)
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect()
}

fn refused(failure: &Failed) -> AgentOpError {
    AgentOpError::new(
        &failure.key,
        json!({ "params": failure.params, "refusals": failure.refusals }).to_string(),
    )
}

fn quiet(answer: &mut Value) {
    match answer {
        Value::Object(fields) => {
            if fields.get("key").is_some_and(Value::is_string)
                && let Some(Value::Object(params)) = fields.get_mut("params")
            {
                params.remove(RAW);
            }
            fields.values_mut().for_each(quiet);
        }
        Value::Array(items) => items.iter_mut().for_each(quiet),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use super::*;

    const NOT_FOR_THE_PANEL: [&str; 8] = [
        "advance",
        "move_name_server",
        "open",
        "recover",
        "settle",
        "terminal_end",
        "terminal_resize",
        "unfinished_changes",
    ];
    const OF_THE_JOBS: [&str; 2] = [OP_CANCEL, OP_WAIT];

    fn public_methods(source: &str) -> impl Iterator<Item = &str> {
        source
            .split("\nimpl Server {")
            .skip(1)
            .filter_map(|rest| rest.split("\n}\n").next())
            .flat_map(|body| body.split("\n    pub fn ").skip(1))
            .filter_map(|rest| rest.split('(').next())
    }

    #[test]
    fn every_operation_of_the_server_is_connected_under_its_name_and_no_other_is() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../containers-agent/src");
        let sources: Vec<String> = fs::read_dir(folder)
            .expect("the sources of the agent")
            .map(|file| file.expect("a file").path())
            .filter(|path| path.extension().is_some_and(|end| end == "rs"))
            .map(|path| fs::read_to_string(path).expect("a source"))
            .collect();
        let methods: BTreeSet<&str> = sources
            .iter()
            .flat_map(|source| public_methods(source))
            .filter(|name| !NOT_FOR_THE_PANEL.contains(name))
            .collect();
        let ops: Vec<AgentOp> = all()
            .into_iter()
            .filter(|op| !OF_THE_JOBS.contains(&op.name()))
            .collect();
        let connected: BTreeSet<String> = ops
            .iter()
            .map(|op| {
                assert_eq!(op.class(), CLASS, "{op:?}");
                let name = op.name().strip_prefix("containers.").expect("the prefix");
                name.replace('.', "_")
            })
            .collect();
        assert_eq!(connected.len(), ops.len());
        assert_eq!(
            connected.iter().map(String::as_str).collect::<Vec<_>>(),
            methods.into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_read_waits_for_no_change_a_change_holds_the_state_and_a_cancel_its_operation() {
        let access = |name: &str, args: Value| {
            let ops = all();
            let op = ops.iter().find(|op| op.name() == name).expect(name);
            op.access(&args)
        };
        let reads: BTreeSet<String> = all()
            .iter()
            .filter(|op| matches!(op.access(&json!({})), Ok(AgentAccess::Read)))
            .map(|op| op.name().to_owned())
            .collect();
        let expected = [
            "containers.env.read",
            "containers.op.state",
            ADDRESSES,
            ENGINE_INFO,
            FILE_READ,
            GET,
            IMAGE_LIST,
            LIST,
            LOGS,
            NETWORK_LIST,
            OP_WAIT,
            PROBLEMS,
            SAMPLES,
            TERMINAL,
            UPDATE_STATE,
            USAGE,
            VOLUME_LIST,
        ];
        assert_eq!(reads, BTreeSet::from(expected.map(str::to_owned)));
        let number = "01JFZ3QK5V8N2M4R6T7W9XY001";
        let state = AgentAccess::Object(STATE.to_owned());
        let volume = json!({ "op": number, "name": "data" });
        assert_eq!(access(VOLUME_REMOVE, volume), Ok(state.clone()));
        let restart = json!({ "op": number });
        assert_eq!(access(ENGINE_RESTART, restart.clone()), Ok(state));
        let own = AgentAccess::Object(number.to_owned());
        assert_eq!(access(OP_CANCEL, restart), Ok(own));
        for op in all() {
            assert_ne!(op.access(&json!({})), Ok(AgentAccess::Host), "{op:?}");
        }
    }

    #[test]
    fn a_policy_without_the_numbers_of_the_sites_names_the_command() {
        let said = |policy: Value| {
            let failure = unfit(&Policy::parse(&policy).expect_err("a refusal"));
            (failure.key, failure.params)
        };
        let (key, params) = said(json!({ "engine": "docker" }));
        assert_eq!(key, NO_SITE_USERS);
        assert_eq!(params["command"], json!(SETUP));
        assert_eq!(said(json!([])).0, BAD_POLICY);
    }

    #[test]
    fn a_failure_inside_an_answer_leaves_the_text_of_the_engine_behind() {
        let mut answer = json!({
            "outcome": { "failed": { "key": "containers.failed.engine_refused", "params": { "message": "raw", "id": "a" } } },
            "labels": { "params": "kept", "message": "kept" },
        });
        quiet(&mut answer);
        assert_eq!(
            answer,
            json!({
                "outcome": { "failed": { "key": "containers.failed.engine_refused", "params": { "id": "a" } } },
                "labels": { "params": "kept", "message": "kept" },
            })
        );
    }
    #[test]
    fn an_operation_the_process_does_not_remember_is_told_by_its_record_or_is_lost() {
        let operation = |outcome| OperationView {
            id: OperationId::new("01JFZ3QK5V8N2M4R6T7W9XY001").expect("an operation"),
            kind: "start".to_owned(),
            container: None,
            step: None,
            cause: None,
            stuck: None,
            outcome,
            started: 1,
            changed: 1,
        };
        assert_eq!(recorded(START, operation(None)), View::Lost);
        let done = recorded(START, operation(Some(Outcome::Done(Default::default()))));
        assert_eq!(
            done,
            View::Done {
                answer: json!({ "container": null, "id": null, "image": null })
            }
        );
        let failure = serde_json::from_value(json!({
            "key": "containers.failed.engine_refused",
            "params": { "message": "raw", "id": "a" },
        }))
        .expect("a failure");
        let refused = recorded(START, operation(Some(Outcome::Failed(failure))));
        assert_eq!(
            serde_json::to_value(refused).expect("the view"),
            json!({ "state": "refused", "failure": {
                "key": "containers.failed.engine_refused", "params": { "id": "a" }, "refusals": [],
            } })
        );
    }
}
