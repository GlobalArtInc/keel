use std::collections::BTreeMap;

use serde::Serialize;

use crate::REFUSAL_LIMIT;

const SHOWN_LIMIT: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

impl Place {
    pub(crate) const START: Self = Self { line: 1, column: 1 };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("line {line}, column {column}: {key}")]
pub struct Refusal {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub line: usize,
    pub column: usize,
    pub key: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

impl Refusal {
    pub(crate) fn new(place: Place, why: Why) -> Self {
        Self {
            file: None,
            line: place.line,
            column: place.column,
            key: why.key(),
            params: BTreeMap::new(),
        }
    }

    pub(crate) fn with(mut self, name: &'static str, value: impl AsRef<str>) -> Self {
        self.params.insert(name, shown(value.as_ref()));
        self
    }

    pub(crate) fn about(mut self, file: &str) -> Self {
        self.file = Some(file.to_owned());
        self
    }
}

pub(crate) fn shown(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(SHOWN_LIMIT)
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect();
    if text.chars().nth(SHOWN_LIMIT).is_some() {
        out.push('…');
    }
    out
}

macro_rules! reasons {
    ($($variant:ident => $key:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Why {
            $($variant,)*
        }

        impl Why {
            pub(crate) const fn key(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("containers.compose.", $key),)*
                }
            }
        }

        pub const KEYS: &[&str] = &[$(concat!("containers.compose.", $key),)*];
    };
}

reasons! {
    AliasLoop => "alias_loop",
    AmbiguousCommand => "ambiguous_command",
    AmbiguousValue => "ambiguous_value",
    AnonymousVolume => "anonymous_volume",
    BadBoolean => "bad_boolean",
    BadCommand => "bad_command",
    BadCondition => "bad_condition",
    BadCpus => "bad_cpus",
    BadEnvLine => "bad_env_line",
    BadEscape => "bad_escape",
    BadDuration => "bad_duration",
    BadHealthcheck => "bad_healthcheck",
    BadImage => "bad_image",
    BadKey => "bad_key",
    BadMerge => "bad_merge",
    BadName => "bad_name",
    BadNumber => "bad_number",
    BadPath => "bad_path",
    BadPlatform => "bad_platform",
    BadPort => "bad_port",
    BadRestart => "bad_restart",
    BadSize => "bad_size",
    BadSubstitution => "bad_substitution",
    BadUser => "bad_user",
    Build => "build",
    Cgroup => "cgroup",
    CgroupParent => "cgroup_parent",
    ControlCharacter => "control_character",
    DependencyLoop => "dependency_loop",
    Deploy => "deploy",
    Devices => "devices",
    DriverOptions => "driver_opts",
    DuplicateName => "duplicate_name",
    DuplicateTarget => "duplicate_target",
    EmptyCommand => "empty_command",
    EmptyValue => "empty_value",
    Extends => "extends",
    External => "external",
    ExternalLinks => "external_links",
    FileNotSecret => "file_not_secret",
    FileWritable => "file_writable",
    FolderBeside => "folder_beside",
    GivenTwice => "given_twice",
    Gpus => "gpus",
    ImageFromVariable => "image_from_variable",
    ImageShared => "image_shared",
    Include => "include",
    Ipc => "ipc",
    Links => "links",
    Logging => "logging",
    MissingFile => "missing_file",
    NestedPath => "nested_path",
    NetworkDriver => "network_driver",
    NetworkMode => "network_mode",
    NetworkModeAndNetworks => "network_mode_and_networks",
    NoImage => "no_image",
    NoImageHere => "no_image_here",
    NoServices => "no_services",
    NotText => "not_text",
    OutsidePath => "outside_path",
    Pid => "pid",
    PortTaken => "port_taken",
    Privileged => "privileged",
    Profiles => "profiles",
    RepeatedKey => "repeated_key",
    RequiredVariable => "required_variable",
    ReservedLabel => "reserved_label",
    ReservedNetwork => "reserved_network",
    Runtime => "runtime",
    Scale => "scale",
    SecondDocument => "second_document",
    SecretInText => "secret_in_text",
    SecretNotAllowed => "secret_not_allowed",
    SecurityOption => "security_opt",
    Syntax => "syntax",
    Sysctls => "sysctls",
    Tab => "tab",
    Tag => "tag",
    TooDeep => "too_deep",
    TooLarge => "too_large",
    TooLong => "too_long",
    TooManyAliases => "too_many_aliases",
    TooManyEnvFiles => "too_many_env_files",
    TooManyItems => "too_many_items",
    TooManyMounts => "too_many_mounts",
    TooManyNetworks => "too_many_networks",
    TooManyNodes => "too_many_nodes",
    TooManyOpenFiles => "too_many_open_files",
    TooManyPorts => "too_many_ports",
    TooManyRefusals => "too_many_refusals",
    TooManyServices => "too_many_services",
    TooManyVariables => "too_many_variables",
    TooMuchText => "too_much_text",
    UnclosedQuote => "unclosed_quote",
    UndeclaredFile => "undeclared_file",
    UndeclaredNetwork => "undeclared_network",
    UndeclaredVolume => "undeclared_volume",
    UnknownKey => "unknown_key",
    UnknownService => "unknown_service",
    UnknownVariable => "unknown_variable",
    UnsupportedKey => "unsupported_key",
    UsernsMode => "userns_mode",
    Uts => "uts",
    VolumeDriver => "volume_driver",
    VolumeOption => "volume_option",
    VolumeType => "volume_type",
    VolumesFrom => "volumes_from",
    WrongShape => "wrong_shape",
}

#[derive(Debug, Default)]
pub(crate) struct Refusals {
    list: Vec<Refusal>,
    more: bool,
    doubts: usize,
}

impl Refusals {
    pub fn push(&mut self, refusal: Refusal) {
        self.doubt();
        let cut = self.stopped() && refusal.key != Why::SecretInText.key();
        if cut || self.list.contains(&refusal) {
            return;
        }
        self.list.push(refusal);
    }

    pub fn is_full(&self) -> bool {
        self.list.len() >= REFUSAL_LIMIT
    }

    pub fn count(&self) -> usize {
        self.list.len()
    }

    pub fn take_back(&mut self, from: usize, why: Why) -> bool {
        let recent = self.list.split_off(from);
        let before = recent.len();
        let kept = recent
            .into_iter()
            .filter(|refusal| refusal.key != why.key());
        self.list.extend(kept);
        self.list.len() < from + before
    }

    pub fn stopped(&mut self) -> bool {
        let full = self.is_full();
        self.more |= full;
        full
    }

    pub fn doubt(&mut self) {
        self.doubts += 1;
    }

    pub fn doubts(&self) -> usize {
        self.doubts
    }

    pub fn absorb(&mut self, file: &str, other: Self) {
        for mut refusal in other.list {
            refusal.file = Some(file.to_owned());
            self.push(refusal);
        }
        self.more |= other.more;
    }

    pub fn without_text(&mut self) {
        for refusal in &mut self.list {
            refusal
                .params
                .retain(|name, _| matches!(*name, "limit" | "first"));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && !self.more
    }

    pub fn finish(mut self) -> Vec<Refusal> {
        self.list
            .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
        if self.more {
            let last = self.list.last();
            let place = last.map_or(Place::START, |last| Place {
                line: last.line,
                column: last.column,
            });
            let file = last.and_then(|last| last.file.clone());
            let mut refusal =
                Refusal::new(place, Why::TooManyRefusals).with("limit", REFUSAL_LIMIT.to_string());
            refusal.file = file;
            self.list.push(refusal);
        }
        self.list
    }
}
