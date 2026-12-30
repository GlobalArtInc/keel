use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::tokio;
use keel::sdk::tokio::time::timeout;
use keel_containers_core::api::takes_actions;
use keel_containers_servers::api::{Server, Servers};
use keel_host::api::{HostExecutor, Origin};

use crate::manifest::Memory;

const PRODUCT: &str = "containers";
const ENGINE_INFO: &str = "containers.engine.info";
const VOLUME_LIST: &str = "containers.volume.list";
const IMAGE_LIST: &str = "containers.image.list";
const PATIENCE: Duration = Duration::from_secs(4);
const MEBIBYTE: u64 = 1024 * 1024;
const PODMAN: &str = "podman";
const DOCKER: &str = "docker";
const KEEPS_MOMENTS_SINCE: u32 = 23;
const NO_ANSWER: &str = "containers.app.error.no_answer";
const ENGINE_OLD: &str = "containers.app.error.engine_old";
pub(crate) const NOT_READY: &str = "containers.app.error.server";
const SHARED_NUMBERS: &str = "containers.app.error.shared_numbers";
const MEMORY_UNKNOWN: &str = "containers.app.error.memory_unknown";
const MEMORY_SMALL: &str = "containers.app.error.memory";
const MEMORY_TIGHT: &str = "containers.app.warning.memory";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Machine {
    shares_ids: bool,
    keeps_moments: bool,
    memory_total: Option<u64>,
    memory_used: Option<u64>,
    pub(crate) volumes: Vec<Volume>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppVolumeSeen")]
pub(crate) struct Volume {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) created: String,
    #[serde(default)]
    pub(crate) is_ours: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Image {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    digests: Vec<String>,
    pub(crate) size: i64,
    pub(crate) used_by: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Engine {
    shares_ids: bool,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    version: String,
}

impl Engine {
    fn keeps_moments(&self) -> bool {
        match self.kind.as_str() {
            PODMAN => true,
            DOCKER => {
                let major = self.version.split('.').next();
                let major = major.and_then(|major| major.parse::<u32>().ok());
                major.is_some_and(|major| major >= KEEPS_MOMENTS_SINCE)
            }
            _ => false,
        }
    }
}

impl Volume {
    pub(crate) fn is_the_same(&self, name: &str, created: &str) -> bool {
        self.is_ours && !created.is_empty() && self.name == name && self.created == created
    }
}

impl Image {
    pub(crate) fn is_of(&self, digest: &str) -> bool {
        let mut digests = self.digests.iter().filter_map(|one| one.split_once('@'));
        digests.any(|(_, own)| own == digest)
    }

    pub(crate) fn names(&self) -> Vec<String> {
        let digests = self.digests.iter().filter_map(|one| one.split_once('@'));
        let names = digests.map(|(repository, _)| repository);
        let names: BTreeSet<&str> = names.chain(self.tags.iter().map(String::as_str)).collect();
        names
            .into_iter()
            .map(|name| short(name).to_owned())
            .collect()
    }
}

impl Machine {
    pub(crate) async fn of<P>(call: &Call<P>) -> Result<Self> {
        ready(call).await?;
        let executor = call.require::<dyn HostExecutor>()?;
        let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
        let nothing = json!({});
        let asked = async {
            tokio::try_join!(
                host.op::<Value, Engine>(ENGINE_INFO, &nothing),
                host.op::<Value, Vec<Volume>>(VOLUME_LIST, &nothing),
                host.system_info(),
            )
        };
        let (engine, volumes, system) = timeout(PATIENCE, asked)
            .await
            .map_err(|_| KeelError::unavailable(NO_ANSWER))??;
        let memory = system.memory;
        Ok(Self {
            keeps_moments: engine.keeps_moments(),
            shares_ids: engine.shares_ids,
            memory_total: memory.as_ref().map(|memory| memory.total / MEBIBYTE),
            memory_used: memory.as_ref().map(|memory| memory.used / MEBIBYTE),
            volumes,
        })
    }

    pub(crate) fn names(&self) -> BTreeSet<String> {
        let volumes = self.volumes.iter();
        volumes.map(|volume| volume.name.clone()).collect()
    }

    pub(crate) fn tells_volumes_apart(&self) -> Result<()> {
        if self.keeps_moments {
            Ok(())
        } else {
            Err(KeelError::conflict(ENGINE_OLD))
        }
    }

    pub(crate) fn fits(&self, needs: Memory) -> Result<()> {
        if self.shares_ids {
            return Err(KeelError::conflict(SHARED_NUMBERS));
        }
        self.tells_volumes_apart()?;
        match self.memory_total {
            None => Err(KeelError::conflict(MEMORY_UNKNOWN)),
            Some(total) if total < needs.least => Err(KeelError::conflict(MEMORY_SMALL)
                .param("has", gibibytes(total))
                .param("needs", gibibytes(needs.least))),
            Some(_) => Ok(()),
        }
    }

    pub(crate) fn is_tight(&self, needs: Memory) -> Option<KeelError> {
        let total = self.memory_total?;
        let free = total.saturating_sub(self.memory_used.unwrap_or(total));
        (total < needs.advised || free < needs.least).then(|| {
            KeelError::conflict(MEMORY_TIGHT)
                .param("free", gibibytes(free))
                .param("needs", gibibytes(needs.advised))
        })
    }
}

pub(crate) async fn volumes<P>(call: &Call<P>) -> Result<Vec<Volume>> {
    listed(call, VOLUME_LIST).await
}

pub(crate) async fn images<P>(call: &Call<P>) -> Result<Vec<Image>> {
    listed(call, IMAGE_LIST).await
}

async fn listed<P, T: DeserializeOwned>(call: &Call<P>, op: &str) -> Result<Vec<T>> {
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let nothing = json!({});
    timeout(PATIENCE, host.op::<Value, Vec<T>>(op, &nothing))
        .await
        .map_err(|_| KeelError::unavailable(NO_ANSWER))?
}

fn short(image: &str) -> &str {
    match image.strip_prefix("docker.io/") {
        Some(rest) => rest.strip_prefix("library/").unwrap_or(rest),
        None => image,
    }
}

pub(crate) async fn ready<P>(call: &Call<P>) -> Result<Server> {
    let servers = call.require::<dyn Servers>()?;
    servers
        .local(call.db())
        .await?
        .filter(|server| takes_actions(&server.state))
        .ok_or_else(|| KeelError::conflict(NOT_READY))
}

pub(crate) async fn look(call: Call<Value>) -> Result<Before> {
    let machine = Machine::of(&call).await?;
    Ok(Before::Enrich(json!({
        "seen": serde_json::to_value(machine)?,
    })))
}

fn gibibytes(mebibytes: u64) -> String {
    let tenths = (mebibytes * 10 + 512) / 1024;
    format!("{}.{}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEEDS: Memory = Memory {
        least: 1536,
        advised: 2048,
    };

    fn machine(total: Option<u64>, used: Option<u64>) -> Machine {
        Machine {
            shares_ids: false,
            keeps_moments: true,
            memory_total: total,
            memory_used: used,
            volumes: Vec::new(),
        }
    }

    #[test]
    fn what_is_not_known_or_not_enough_is_refused_and_what_is_tight_is_told() {
        let key = |machine: &Machine| machine.fits(NEEDS).err().map(|e| e.key().to_owned());
        assert_eq!(key(&machine(Some(1536), None)), None);
        assert_eq!(
            key(&machine(Some(1535), None)).as_deref(),
            Some(MEMORY_SMALL)
        );
        assert_eq!(key(&machine(None, None)).as_deref(), Some(MEMORY_UNKNOWN));
        let shared = Machine {
            shares_ids: true,
            ..machine(Some(8192), Some(0))
        };
        assert_eq!(key(&shared).as_deref(), Some(SHARED_NUMBERS));
        let old = Machine {
            keeps_moments: false,
            ..machine(Some(8192), Some(0))
        };
        assert_eq!(key(&old).as_deref(), Some(ENGINE_OLD));

        let tight = |total, used| machine(Some(total), used).is_tight(NEEDS).is_some();
        assert!(tight(2047, Some(0)));
        assert!(!tight(2048, Some(512)));
        assert!(tight(2048, Some(513)));
        assert!(tight(8192, None));
    }

    #[test]
    fn only_an_engine_known_to_keep_the_moment_of_a_volume_is_taken() {
        for (kind, version, wanted) in [
            ("docker", "23.0.0", true),
            ("docker", "26.1.5+dfsg1", true),
            ("docker", "20.10.24", false),
            ("docker", "22.99.0", false),
            ("docker", "dev", false),
            ("docker", "", false),
            ("podman", "5.4.2", true),
            ("", "29.1.3", false),
            ("containerd", "29.1.3", false),
        ] {
            let engine = Engine {
                shares_ids: false,
                kind: kind.to_owned(),
                version: version.to_owned(),
            };
            assert_eq!(engine.keeps_moments(), wanted, "{kind} {version}");
        }
    }

    #[test]
    fn a_volume_is_the_same_only_with_its_name_its_moment_and_the_mark_of_the_panel() {
        let volume = |created: &str, is_ours: bool| Volume {
            name: "gitea_data".to_owned(),
            created: created.to_owned(),
            is_ours,
        };
        let is_it = |volume: &Volume| volume.is_the_same("gitea_data", "2026-01-02T03:04:10Z");
        assert!(is_it(&volume("2026-01-02T03:04:10Z", true)));
        assert!(!is_it(&volume("2026-01-02T03:04:11Z", true)));
        assert!(!is_it(&volume("2026-01-02T03:04:10Z", false)));
        assert!(!volume("", true).is_the_same("gitea_data", ""));
        assert!(!volume("2026-01-02T03:04:10Z", true).is_the_same("gitea", "2026-01-02T03:04:10Z"));
    }

    #[test]
    fn an_image_is_found_by_its_digest_and_named_as_the_panel_names_it() {
        let image = Image {
            tags: vec!["docker.io/library/nginx:1.29".to_owned()],
            digests: vec!["docker.io/gitea/gitea@sha256:1".to_owned()],
            size: 1,
            used_by: Vec::new(),
        };
        assert!(image.is_of("sha256:1"));
        assert!(!image.is_of("sha256:2"));
        assert_eq!(image.names(), ["gitea/gitea", "nginx:1.29"]);
    }

    #[test]
    fn memory_is_told_in_gibibytes_with_one_digit() {
        for (mebibytes, told) in [(1536, "1.5"), (2800, "2.7"), (900, "0.9"), (2047, "2.0")] {
            assert_eq!(gibibytes(mebibytes), told);
        }
    }
}
