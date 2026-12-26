use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use serde::de::{DeserializeOwned, Deserializer, Error as _};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};

use crate::images;
use crate::names::{
    AdoptedName, CapabilityName, ContainerPath, Digest, FileName, Folder, FormatError, Hostname,
    ImageRef, LabelName, Name, RunAs, Text, VariableName, is_root,
};
use crate::policy::{ExtraCapability, Policy, RESERVED_NETWORKS, bare_capability};
use crate::ports::{self, Port};
use crate::refusal::Refusal;

pub const CAPABILITIES: [&str; 10] = [
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "NET_BIND_SERVICE",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];

const ERRORS_ABOUT_FIELDS: [&str; 4] = [
    "unknown field ",
    "missing field ",
    "duplicate field ",
    "expected ",
];
const ALWAYS_GIVEN: &str = "NET_BIND_SERVICE";
const REPEATED: &str = "containers.refusal.repeated";
const MOST_ITEMS: usize = 256;
const MOST_FILES: usize = 64;
const LEAST_MEMORY: u64 = 6 << 20;
const LEAST_TMPFS: u64 = 4096;
const MOST_OPEN_FILES: u64 = 1_048_576;
const NO_LIMIT: u64 = i64::MAX.unsigned_abs();
const CPU_MILLIS: RangeInclusive<u64> = 10..=1_024_000;
const PROCESSES: RangeInclusive<u64> = 1..=4_194_304;
const STOP_SECONDS: RangeInclusive<u64> = 0..=3600;
const HEALTH_SECONDS: RangeInclusive<u64> = 1..=86_400;
const HEALTH_RETRIES: RangeInclusive<u64> = 1..=1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    deny_unknown_fields,
    bound(deserialize = "V: DeserializeOwned")
)]
pub struct Spec<V = Variable> {
    pub name: Name,
    pub image: Image,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entrypoint: Vec<Text>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<Text>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<V>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<FileMount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileMount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<VolumeMount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderMount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tmpfs: Vec<Tmpfs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<Port>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<Network>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millis: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<RunAs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<ContainerPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<Hostname>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    #[serde(default)]
    pub init: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_grace_period: Option<u32>,
    pub restart: Restart,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<CapabilityName>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cap_drop: Vec<CapabilityName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shm_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ulimits: Vec<Ulimit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Label>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub reference: ImageRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub name: VariableName,
    pub value: Text,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WrittenVariable")]
pub struct RecordedVariable {
    name: VariableName,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Text>,
    secret: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenVariable {
    name: VariableName,
    value: Option<Text>,
    secret: bool,
}

impl TryFrom<WrittenVariable> for RecordedVariable {
    type Error = FormatError;

    fn try_from(written: WrittenVariable) -> Result<Self, Self::Error> {
        if written.secret == written.value.is_some() {
            return Err(FormatError(
                "a value of a plain variable and none of a secret one",
            ));
        }
        Ok(Self {
            name: written.name,
            value: written.value,
            secret: written.secret,
        })
    }
}

impl RecordedVariable {
    pub fn name(&self) -> &VariableName {
        &self.name
    }

    pub fn value(&self) -> Option<&Text> {
        self.value.as_ref()
    }

    pub fn is_secret(&self) -> bool {
        self.secret
    }
}

pub type RecordedSpec = Spec<RecordedVariable>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub name: LabelName,
    pub value: Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileMount {
    pub name: FileName,
    pub target: ContainerPath,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeMount {
    pub name: AdoptedName,
    pub target: ContainerPath,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderMount {
    pub source: Folder,
    pub target: ContainerPath,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tmpfs {
    pub target: ContainerPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub name: Name,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<Name>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub test: Vec<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_period: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_interval: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UlimitName {
    Nofile,
    Nproc,
    Core,
    Memlock,
    Stack,
    Fsize,
}

impl UlimitName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nofile => "nofile",
            Self::Nproc => "nproc",
            Self::Core => "core",
            Self::Memlock => "memlock",
            Self::Stack => "stack",
            Self::Fsize => "fsize",
        }
    }

    fn most(self) -> u64 {
        match self {
            Self::Nofile => MOST_OPEN_FILES,
            Self::Nproc | Self::Core | Self::Memlock | Self::Stack | Self::Fsize => NO_LIMIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ulimit {
    pub name: UlimitName,
    pub soft: u64,
    pub hard: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    No,
    OnFailure,
    Always,
}

impl<V: Serialize> Serialize for Spec<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de, V: DeserializeOwned> Deserialize<'de> for Spec<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::deserialize(deserializer)
            .map_err(|error| D::Error::custom(without_values(&error.to_string())))
    }
}

fn without_values(error: &str) -> String {
    if ERRORS_ABOUT_FIELDS
        .iter()
        .any(|about| error.starts_with(about))
    {
        return error.to_owned();
    }
    match error.rsplit_once(", expected ") {
        Some((_, expected)) => format!("a value of another kind, expected {expected}"),
        None => "a value of another kind".to_owned(),
    }
}

impl Network {
    pub fn joined_by(container: &Name, name: Name) -> Self {
        Self {
            name,
            aliases: vec![container.clone()],
        }
    }
}

impl Health {
    pub fn is_off(&self) -> bool {
        matches!(self.test.as_slice(), [only] if only.as_str() == "NONE")
    }

    fn is_understood(&self) -> bool {
        let words: Vec<_> = self.test.iter().map(Text::as_str).collect();
        matches!(
            words.as_slice(),
            ["NONE"] | ["CMD", _, ..] | ["CMD-SHELL", _]
        )
    }
}

impl Spec {
    pub fn check_before_resolving(&self, policy: &Policy) -> Vec<Refusal> {
        let mut found = Findings::default();
        found.extend(images::refusal_by_name(&self.image.reference, policy));
        if let (Some(named), Some(asked)) = (self.image.reference.digest(), &self.image.digest)
            && named != *asked
        {
            found.push(Refusal::new(
                "containers.refusal.image_digest",
                "image.digest",
            ));
        }
        self.check_counts(&mut found);
        self.check_names(&mut found);
        self.check_targets(&mut found);
        self.check_folders(policy, &mut found);
        self.check_networks(&mut found);
        found.extend(ports::refusals(&self.ports, policy));
        self.check_limits(policy, &mut found);
        self.check_health(&mut found);
        self.check_labels(policy, &mut found);
        self.check_capabilities(policy, &mut found);
        found.0
    }

    pub fn extra_capabilities(&self) -> BTreeSet<ExtraCapability> {
        self.capabilities
            .iter()
            .filter_map(|name| ExtraCapability::named(bare_capability(name)))
            .collect()
    }

    pub fn granted_capabilities(&self, image_user: &str) -> BTreeSet<&'static str> {
        let user = self.user.as_ref().map_or(image_user, RunAs::as_str);
        let given = |name: &&str| {
            (is_root(user) || *name == ALWAYS_GIVEN)
                && !names(&self.cap_drop).any(|one| one == *name)
        };
        let asked = |name: &&str| names(&self.capabilities).any(|one| one == *name);
        CAPABILITIES
            .into_iter()
            .filter(|name| given(name) || asked(name))
            .chain(
                self.extra_capabilities()
                    .into_iter()
                    .map(|extra| extra.as_str()),
            )
            .collect()
    }

    pub fn without_secrets(&self) -> RecordedSpec {
        let spec = self.clone();
        let variables = spec.variables.into_iter().map(|variable| RecordedVariable {
            name: variable.name,
            value: (!variable.secret).then_some(variable.value),
            secret: variable.secret,
        });
        Spec {
            name: spec.name,
            image: spec.image,
            entrypoint: spec.entrypoint,
            command: spec.command,
            variables: variables.collect(),
            secrets: spec.secrets,
            files: spec.files,
            volumes: spec.volumes,
            folders: spec.folders,
            tmpfs: spec.tmpfs,
            ports: spec.ports,
            networks: spec.networks,
            memory: spec.memory,
            cpu_millis: spec.cpu_millis,
            processes: spec.processes,
            user: spec.user,
            working_dir: spec.working_dir,
            hostname: spec.hostname,
            health: spec.health,
            init: spec.init,
            read_only: spec.read_only,
            stop_grace_period: spec.stop_grace_period,
            restart: spec.restart,
            capabilities: spec.capabilities,
            cap_drop: spec.cap_drop,
            shm_size: spec.shm_size,
            ulimits: spec.ulimits,
            labels: spec.labels,
        }
    }

    fn check_counts(&self, found: &mut Findings) {
        let counts = [
            ("entrypoint", self.entrypoint.len(), MOST_ITEMS),
            ("command", self.command.len(), MOST_ITEMS),
            ("variables", self.variables.len(), MOST_ITEMS),
            ("files", self.files.len() + self.secrets.len(), MOST_FILES),
            ("volumes", self.volumes.len(), MOST_ITEMS),
            ("folders", self.folders.len(), MOST_ITEMS),
            ("tmpfs", self.tmpfs.len(), MOST_ITEMS),
            ("ports", self.ports.len(), MOST_ITEMS),
            ("networks", self.networks.len(), MOST_ITEMS),
            ("capabilities", self.capabilities.len(), MOST_ITEMS),
            ("cap_drop", self.cap_drop.len(), MOST_ITEMS),
            ("ulimits", self.ulimits.len(), MOST_ITEMS),
            ("labels", self.labels.len(), MOST_ITEMS),
        ];
        for (field, count, most) in counts {
            found.count(field.to_owned(), count, most);
        }
        for (place, network) in self.networks.iter().enumerate() {
            let field = format!("networks[{place}].aliases");
            found.count(field, network.aliases.len(), MOST_ITEMS);
        }
        if let Some(health) = &self.health {
            found.count("health.test".to_owned(), health.test.len(), MOST_ITEMS);
        }
    }

    fn check_names(&self, found: &mut Findings) {
        found.repeats(
            "variables",
            ".name",
            self.variables.iter().map(|one| one.name.as_str()),
        );
        found.repeats(
            "labels",
            ".name",
            self.labels.iter().map(|one| one.name.as_str()),
        );
        found.repeats(
            "networks",
            ".name",
            self.networks.iter().map(|one| one.name.as_str()),
        );
        found.repeats("capabilities", "", names(&self.capabilities));
        found.repeats("cap_drop", "", names(&self.cap_drop));
        found.repeats(
            "ulimits",
            ".name",
            self.ulimits.iter().map(|one| one.name.as_str()),
        );
        for (place, network) in self.networks.iter().enumerate() {
            found.repeats(
                &format!("networks[{place}].aliases"),
                "",
                network.aliases.iter().map(Name::as_str),
            );
        }
        let files: BTreeSet<_> = self.files.iter().map(|one| &one.name).collect();
        found.repeats(
            "files",
            ".name",
            self.files.iter().map(|one| one.name.as_str()),
        );
        found.repeats(
            "secrets",
            ".name",
            self.secrets.iter().map(|one| one.name.as_str()),
        );
        for (place, secret) in self.secrets.iter().enumerate() {
            if files.contains(&secret.name) {
                found.push(
                    Refusal::new(REPEATED, format!("secrets[{place}].name"))
                        .with("value", &secret.name),
                );
            }
        }
    }

    fn check_targets(&self, found: &mut Findings) {
        let mut targets = BTreeSet::new();
        for (field, target) in self.targets() {
            if !targets.insert(target) {
                found.push(
                    Refusal::new("containers.refusal.target_twice", field).with("target", target),
                );
            }
        }
    }

    fn targets(&self) -> impl Iterator<Item = (String, &ContainerPath)> {
        let field = |list: &'static str| move |place: usize| format!("{list}[{place}].target");
        let volumes = self.volumes.iter().map(|one| &one.target);
        let folders = self.folders.iter().map(|one| &one.target);
        let files = self.files.iter().map(|one| &one.target);
        let secrets = self.secrets.iter().map(|one| &one.target);
        let tmpfs = self.tmpfs.iter().map(|one| &one.target);
        (0..)
            .map(field("volumes"))
            .zip(volumes)
            .chain((0..).map(field("folders")).zip(folders))
            .chain((0..).map(field("files")).zip(files))
            .chain((0..).map(field("secrets")).zip(secrets))
            .chain((0..).map(field("tmpfs")).zip(tmpfs))
    }

    fn check_folders(&self, policy: &Policy, found: &mut Findings) {
        for (place, folder) in self.folders.iter().enumerate() {
            if policy.folder(&folder.source).is_none() {
                found.push(
                    Refusal::new(
                        "containers.refusal.folder_unknown",
                        format!("folders[{place}].source"),
                    )
                    .with("folder", &folder.source),
                );
            }
        }
    }

    fn check_networks(&self, found: &mut Findings) {
        for (place, network) in self.networks.iter().enumerate() {
            if RESERVED_NETWORKS.contains(&network.name.as_str()) {
                found.push(
                    Refusal::new(
                        "containers.refusal.network_reserved",
                        format!("networks[{place}].name"),
                    )
                    .with("network", &network.name),
                );
            }
        }
        if self.networks.is_empty() && !self.ports.is_empty() {
            found.push(Refusal::new(
                "containers.refusal.ports_without_network",
                "ports",
            ));
        }
    }

    fn check_limits(&self, policy: &Policy, found: &mut Findings) {
        let most = policy.memory_max();
        found.range("memory", self.memory, &(LEAST_MEMORY..=most));
        for (place, tmpfs) in self.tmpfs.iter().enumerate() {
            let field = format!("tmpfs[{place}].size");
            found.range(&field, tmpfs.size, &(LEAST_TMPFS..=most));
        }
        let shared = self.memory.map_or(most, |memory| memory.min(most));
        found.range("shm_size", self.shm_size, &(LEAST_TMPFS..=shared));
        for (place, ulimit) in self.ulimits.iter().enumerate() {
            let field = |part: &str| format!("ulimits[{place}].{part}");
            found.range(&field("hard"), Some(ulimit.hard), &(0..=ulimit.name.most()));
            found.range(&field("soft"), Some(ulimit.soft), &(0..=ulimit.hard));
        }
        found.range("cpu_millis", self.cpu_millis, &CPU_MILLIS);
        found.range("processes", self.processes, &PROCESSES);
        found.range("stop_grace_period", self.stop_grace_period, &STOP_SECONDS);
    }

    fn check_health(&self, found: &mut Findings) {
        let Some(health) = &self.health else {
            return;
        };
        if !health.is_understood() {
            found.push(Refusal::new(
                "containers.refusal.health_test",
                "health.test",
            ));
        }
        found.range("health.interval", health.interval, &HEALTH_SECONDS);
        found.range("health.timeout", health.timeout, &HEALTH_SECONDS);
        found.range("health.start_period", health.start_period, &HEALTH_SECONDS);
        found.range(
            "health.start_interval",
            health.start_interval,
            &HEALTH_SECONDS,
        );
        found.range("health.retries", health.retries, &HEALTH_RETRIES);
    }

    fn check_labels(&self, policy: &Policy, found: &mut Findings) {
        for (place, label) in self.labels.iter().enumerate() {
            if !images::label_is_open(label.name.as_str(), policy) {
                found.push(
                    Refusal::new(
                        "containers.refusal.label_closed",
                        format!("labels[{place}].name"),
                    )
                    .with("label", &label.name),
                );
            }
        }
    }

    fn check_capabilities(&self, policy: &Policy, found: &mut Findings) {
        for (place, name) in self.capabilities.iter().enumerate() {
            let bare = bare_capability(name);
            let granted = CAPABILITIES.contains(&bare)
                || ExtraCapability::named(bare)
                    .is_some_and(|extra| policy.allow().contains(&extra));
            if !granted {
                found.push(
                    Refusal::new(
                        "containers.refusal.capability_closed",
                        format!("capabilities[{place}]"),
                    )
                    .with("capability", bare),
                );
            }
        }
        for (place, bare) in names(&self.cap_drop).enumerate() {
            let key = if !CAPABILITIES.contains(&bare) {
                "containers.refusal.capability_not_given"
            } else if names(&self.capabilities).any(|asked| asked == bare) {
                "containers.refusal.capability_both"
            } else {
                continue;
            };
            found.push(Refusal::new(key, format!("cap_drop[{place}]")).with("capability", bare));
        }
    }
}

fn names(capabilities: &[CapabilityName]) -> impl Iterator<Item = &str> {
    capabilities.iter().map(bare_capability)
}

#[derive(Default)]
struct Findings(Vec<Refusal>);

impl Findings {
    fn push(&mut self, refusal: Refusal) {
        self.0.push(refusal);
    }

    fn extend(&mut self, refusals: impl IntoIterator<Item = Refusal>) {
        self.0.extend(refusals);
    }

    fn count(&mut self, field: String, count: usize, most: usize) {
        if count > most {
            self.push(Refusal::new("containers.refusal.too_many", field).with("max", most));
        }
    }

    fn range(&mut self, field: &str, value: Option<impl Into<u64>>, range: &RangeInclusive<u64>) {
        if value.is_some_and(|value| !range.contains(&value.into())) {
            self.push(
                Refusal::new("containers.refusal.out_of_range", field)
                    .with("min", range.start())
                    .with("max", range.end()),
            );
        }
    }

    fn repeats<'a>(&mut self, list: &str, part: &str, values: impl Iterator<Item = &'a str>) {
        let mut seen = BTreeSet::new();
        for (place, value) in values.enumerate() {
            if !seen.insert(value) {
                self.push(
                    Refusal::new(REPEATED, format!("{list}[{place}]{part}")).with("value", value),
                );
            }
        }
    }
}
