use std::collections::BTreeMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::serde_json::{self, Map};
use keel_containers_rules::names::Folder;
use keel_containers_rules::ports::Published;
use keel_containers_rules::spec::RecordedSpec;

use crate::clean;
use crate::words::Reason;

const OURS: &str = "containers.";
const DETAIL: &str = "detail";

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Told {
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) params: Map<String, Value>,
    #[serde(default)]
    pub(crate) refusals: Vec<Refusal>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Refusal {
    pub(crate) key: String,
    pub(crate) field: String,
    #[serde(default)]
    pub(crate) params: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Detail {
    params: Map<String, Value>,
    refusals: Vec<Refusal>,
}

impl Told {
    pub(crate) fn plain(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            params: Map::new(),
            refusals: Vec::new(),
        }
    }

    pub(crate) fn by_the_agent(error: &KeelError) -> Option<Self> {
        if !error.key().starts_with(OURS) {
            return None;
        }
        let detail = error.params().get(DETAIL).and_then(Value::as_str);
        let detail = serde_json::from_str(detail.unwrap_or_default()).unwrap_or_else(|failure| {
            tracing::warn!(
                key = error.key(),
                error = %failure,
                "the agent refused without the parameters of the refusal"
            );
            Detail {
                params: Map::new(),
                refusals: Vec::new(),
            }
        });
        let mut told = Self {
            key: error.key().to_owned(),
            params: detail.params,
            refusals: detail.refusals,
        };
        clean::weighed(&mut told.key, &mut told.params);
        Some(told)
    }
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct EngineInfo {
    pub(crate) kind: String,
    pub(crate) version: String,
    pub(crate) root_dir: String,
    pub(crate) shares_ids: bool,
    pub(crate) accepts_shared_ids: bool,
    #[serde(default)]
    pub(crate) problems: Vec<Told>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Listing {
    pub(crate) containers: Vec<Container>,
    pub(crate) missing: Vec<Record>,
    pub(crate) broken: Vec<Broken>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Broken {
    pub(crate) file: String,
    pub(crate) reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Container {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) reasons: Vec<Reason>,
    pub(crate) shares_ids: bool,
    pub(crate) is_previous: bool,
    pub(crate) status: String,
    pub(crate) running: bool,
    pub(crate) health: Option<String>,
    pub(crate) exit_code: i64,
    pub(crate) started_at: String,
    pub(crate) image: String,
    pub(crate) labels: BTreeMap<String, String>,
    pub(crate) ports: Vec<Port>,
    pub(crate) record: Option<Record>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Port {
    pub(crate) address: String,
    pub(crate) server_port: u16,
    pub(crate) container_port: String,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Record {
    pub(crate) number: i64,
    pub(crate) stack: Option<String>,
    pub(crate) service: Option<String>,
    pub(crate) name: String,
    pub(crate) want: String,
    pub(crate) reference: String,
    pub(crate) image: String,
    pub(crate) has_previous: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct ContainerDetail {
    #[serde(flatten)]
    pub(crate) view: Container,
    pub(crate) spec: Option<RecordedSpec>,
    pub(crate) previous: Option<RecordedSpec>,
    pub(crate) mounts: Vec<Mount>,
    #[serde(default)]
    pub(crate) files: Vec<File>,
    #[serde(default)]
    pub(crate) published: Vec<Published>,
    #[serde(default)]
    pub(crate) restart_policy: Option<String>,
    #[serde(default)]
    pub(crate) restarts_at_boot: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct File {
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) secret: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct FileContent {
    pub(crate) content: String,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Mount {
    pub(crate) kind: String,
    pub(crate) source: String,
    pub(crate) folder: Option<Folder>,
    pub(crate) path: String,
    pub(crate) read_only: bool,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct LogPage {
    pub(crate) lines: Vec<LogChunk>,
    pub(crate) after: Option<String>,
    pub(crate) has_more: bool,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct LogChunk {
    pub(crate) at: Option<String>,
    pub(crate) is_error: bool,
    pub(crate) text: String,
    pub(crate) is_cut: bool,
    pub(crate) is_continued: bool,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Problem {
    pub(crate) container: Option<i64>,
    pub(crate) failure: Told,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Sample {
    pub(crate) cpu_total: u64,
    pub(crate) cpu_system: u64,
    pub(crate) online_cpus: u64,
    pub(crate) memory_usage: u64,
    pub(crate) memory_inactive_file: u64,
    pub(crate) memory_limit: u64,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Usage {
    pub(crate) layers: i64,
    pub(crate) volumes: BTreeMap<String, i64>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Image {
    pub(crate) id: String,
    pub(crate) tags: Vec<String>,
    pub(crate) digests: Vec<String>,
    pub(crate) size: i64,
    pub(crate) used_by: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Volume {
    pub(crate) name: String,
    pub(crate) driver: String,
    pub(crate) is_ours: bool,
    pub(crate) used_by: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Network {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) driver: String,
    pub(crate) is_ours: bool,
    pub(crate) used_by: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Addresses {
    pub(crate) addresses: Vec<IpAddr>,
    #[serde(default)]
    pub(crate) site: Option<IpAddr>,
    #[serde(default)]
    pub(crate) panel_known: bool,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde", tag = "state", rename_all = "lowercase")]
pub(crate) enum Work {
    Running {
        step: Option<String>,
        percent: Option<u64>,
    },
    Done {
        answer: Value,
    },
    Refused {
        failure: Told,
    },
    Lost,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Underway {
    pub(crate) step: Option<String>,
    pub(crate) stuck: Option<Told>,
    pub(crate) outcome: Option<Outcome>,
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Outcome {
    pub(crate) done: Option<Value>,
    pub(crate) failed: Option<Told>,
}
