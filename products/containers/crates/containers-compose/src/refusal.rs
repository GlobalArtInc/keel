use std::collections::BTreeMap;

use serde::Serialize;

use crate::REFUSAL_LIMIT;

const SHOWN_LIMIT: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub line: usize,
    pub column: usize,
}

impl Place {
    pub const START: Self = Self { line: 1, column: 1 };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("line {line}, column {column}: {key}")]
pub struct Refusal {
    pub line: usize,
    pub column: usize,
    pub key: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

impl Refusal {
    pub(crate) fn new(place: Place, why: Why) -> Self {
        Self {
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
    EmptyValue => "empty_value",
    Extends => "extends",
    External => "external",
    ExternalLinks => "external_links",
    FileWritable => "file_writable",
    GivenTwice => "given_twice",
    Gpus => "gpus",
    ImageFromVariable => "image_from_variable",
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
    OutsidePath => "outside_path",
    Pid => "pid",
    PortTaken => "port_taken",
    Privileged => "privileged",
    Profiles => "profiles",
    RepeatedKey => "repeated_key",
    RequiredVariable => "required_variable",
    ReservedLabel => "reserved_label",
    Runtime => "runtime",
    Scale => "scale",
    SecondDocument => "second_document",
    SecretNotAllowed => "secret_not_allowed",
    SecurityOption => "security_opt",
    Syntax => "syntax",
    Sysctls => "sysctls",
    Tab => "tab",
    Tag => "tag",
    TooDeep => "too_deep",
    TooLarge => "too_large",
    TooLong => "too_long",
    TooManyNodes => "too_many_nodes",
    TooManyPorts => "too_many_ports",
    TooManyRefusals => "too_many_refusals",
    TooManyServices => "too_many_services",
    TooManyVariables => "too_many_variables",
    TooMuchText => "too_much_text",
    UndeclaredFile => "undeclared_file",
    UndeclaredNetwork => "undeclared_network",
    UndeclaredVolume => "undeclared_volume",
    UnknownKey => "unknown_key",
    UnknownService => "unknown_service",
    UnknownVariable => "unknown_variable",
    UnsupportedKey => "unsupported_key",
    UsernsMode => "userns_mode",
    Uts => "uts",
    Version => "version",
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
}

impl Refusals {
    pub fn push(&mut self, refusal: Refusal) {
        if self.list.contains(&refusal) {
            return;
        }
        if self.list.len() == REFUSAL_LIMIT {
            self.more = true;
            return;
        }
        self.list.push(refusal);
    }

    pub fn is_full(&self) -> bool {
        self.list.len() == REFUSAL_LIMIT
    }

    pub fn count(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn finish(mut self) -> Vec<Refusal> {
        self.list
            .sort_by_key(|refusal| (refusal.line, refusal.column));
        if self.more {
            let place = self.list.last().map_or(Place::START, |last| Place {
                line: last.line,
                column: last.column,
            });
            self.list.push(
                Refusal::new(place, Why::TooManyRefusals).with("limit", REFUSAL_LIMIT.to_string()),
            );
        }
        self.list
    }
}
