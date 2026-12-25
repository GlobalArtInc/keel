use std::borrow::Cow;
use std::ops::ControlFlow;

use keel::prelude::*;
use keel::sdk::schemars::{Schema, SchemaGenerator, json_schema};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel_containers_agent::{
    Adopt, Create, EngineRestart, FilePut, FileRemove, FolderCreate, ImagePull, ImageRemove,
    LogsRequest, NetworkCreate, NetworkRemove, One, Paths, Recreate, Refused, Remove, Samples,
    Server, Start, Stop, UpdateRevert, UpdateStart, VolumeCreate, VolumeRemove,
};
use keel_containers_rules::names::OperationId;
use keel_containers_rules::policy::{Policy, Span};

use crate::machine::Machine;

pub(crate) const ENGINE_INFO: &str = "containers.engine.info";
pub(crate) const USAGE: &str = "containers.usage";
pub(crate) const LIST: &str = "containers.list";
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
pub(crate) const NETWORK_CREATE: &str = "containers.network.create";
pub(crate) const NETWORK_REMOVE: &str = "containers.network.remove";
pub(crate) const ENGINE_RESTART: &str = "containers.engine.restart";
pub(crate) const OP_STATE: &str = "containers.op.state";

const CLASS: &str = "containers";
const BAD_POLICY: &str = "containers.failed.policy";
const BAD_ANSWER: &str = "containers.failed.state";
const RAW: &str = "message";
const SITE_USERS: (u32, u32) = (100_000, 165_535);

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
        op(ENGINE_INFO, |server, _: &Nothing| server.engine_info()),
        op(USAGE, |server, _: &Nothing| server.usage()),
        op(LIST, |server, _: &Nothing| server.list()),
        op("containers.get", |server, one: &One| server.get(one)),
        op(SAMPLES, |server, asked: &Samples| server.samples(asked)),
        op("containers.logs", |server, asked: &LogsRequest| {
            server.logs(asked)
        }),
        op("containers.env.read", |server, one: &One| {
            server.env_read(one)
        }),
        op("containers.create", |server, asked: &Create| {
            server.create(asked)
        }),
        op(START, |server, asked: &Start| server.start(asked)),
        op(STOP, |server, asked: &Stop| server.stop(asked)),
        op(RESTART, |server, asked: &Stop| server.restart(asked)),
        op(REMOVE, |server, asked: &Remove| server.remove(asked)),
        op("containers.adopt", |server, asked: &Adopt| {
            server.adopt(asked)
        }),
        op("containers.recreate", |server, asked: &Recreate| {
            server.recreate(asked)
        }),
        op("containers.update.start", |server, asked: &UpdateStart| {
            server.update_start(asked)
        }),
        op(
            "containers.update.revert",
            |server, asked: &UpdateRevert| server.update_revert(asked),
        ),
        op("containers.update.state", |server, asked: &Asked| {
            server.update_state(&asked.op)
        }),
        op(OP_STATE, |server, asked: &Asked| server.op_state(&asked.op)),
        op(IMAGE_LIST, |server, _: &Nothing| server.image_list()),
        op(IMAGE_PULL, |server, asked: &ImagePull| {
            server.image_pull(asked, &mut |_| ControlFlow::Continue(()))
        }),
        op(IMAGE_REMOVE, |server, asked: &ImageRemove| {
            server.image_remove(asked)
        }),
        op(VOLUME_LIST, |server, _: &Nothing| server.volume_list()),
        op(VOLUME_CREATE, |server, asked: &VolumeCreate| {
            server.volume_create(asked)
        }),
        op(VOLUME_REMOVE, |server, asked: &VolumeRemove| {
            server.volume_remove(asked)
        }),
        op(NETWORK_LIST, |server, _: &Nothing| server.network_list()),
        op(NETWORK_CREATE, |server, asked: &NetworkCreate| {
            server.network_create(asked)
        }),
        op(NETWORK_REMOVE, |server, asked: &NetworkRemove| {
            server.network_remove(asked)
        }),
        op("containers.file.put", |server, asked: &FilePut| {
            server.file_put(asked)
        }),
        op("containers.file.remove", |server, asked: &FileRemove| {
            server.file_remove(asked)
        }),
        op(
            "containers.folder.create",
            |server, asked: &FolderCreate| server.folder_create(asked),
        ),
        op(ENGINE_RESTART, |server, asked: &EngineRestart| {
            server.engine_restart(asked)
        }),
    ]
}

fn op<A, R>(name: &'static str, run: fn(&Server, &A) -> Result<R, Refused>) -> AgentOp
where
    A: DeserializeOwned + 'static,
    R: Serialize + 'static,
{
    AgentOp::new::<Given<A>, Value>(name, move |scope: &dyn AgentScope, Given(asked)| {
        let answer = open(scope)
            .and_then(|server| run(&server, &asked).map_err(|refused| told(name, &refused)))?;
        let mut answer = serde_json::to_value(answer)
            .map_err(|error| AgentOpError::new(BAD_ANSWER, unwritten(name, &error)))?;
        quiet(&mut answer);
        Ok(answer)
    })
    .policy(CLASS)
}

fn open(scope: &dyn AgentScope) -> Result<Server, AgentOpError> {
    let policy = Policy::parse(scope.policy()).map_err(|error| {
        AgentOpError::new(
            BAD_POLICY,
            json!({ "params": { "reason": error.to_string() }, "refusals": [] }).to_string(),
        )
    })?;
    let (from, to) = SITE_USERS;
    Server::open(
        policy,
        Span::new(from, to),
        Paths::default(),
        Box::new(Machine),
    )
    .map_err(|refused| told("open", &refused))
}

fn unwritten(name: &str, error: &serde_json::Error) -> String {
    tracing::error!(operation = name, %error, "an answer of the containers was not written down");
    json!({ "params": {}, "refusals": [] }).to_string()
}

fn told(name: &str, refused: &Refused) -> AgentOpError {
    if let Some(message) = refused.params().get(RAW) {
        tracing::warn!(
            operation = name,
            key = refused.key(),
            message = message.as_str(),
            "an operation on containers failed"
        );
    }
    let params: serde_json::Map<String, Value> = refused
        .params()
        .iter()
        .filter(|(name, _)| name.as_str() != RAW)
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    AgentOpError::new(
        refused.key(),
        json!({ "params": params, "refusals": refused.refusals() }).to_string(),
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

    const NOT_FOR_THE_PANEL: [&str; 7] = [
        "advance",
        "open",
        "recover",
        "settle",
        "terminal",
        "terminal_resize",
        "unfinished_changes",
    ];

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
        let ops = all();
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
}
