use keel::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineState",
    rename_all = "lowercase"
)]
pub(crate) enum State {
    Creating,
    Running,
    Stopped,
    Paused,
    Moving,
    Suspended,
    Error,
    Unknown,
}

impl State {
    pub(crate) const ALL: [State; 8] = [
        State::Creating,
        State::Running,
        State::Stopped,
        State::Paused,
        State::Moving,
        State::Suspended,
        State::Error,
        State::Unknown,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            State::Creating => "creating",
            State::Running => "running",
            State::Stopped => "stopped",
            State::Paused => "paused",
            State::Moving => "moving",
            State::Suspended => "suspended",
            State::Error => "error",
            State::Unknown => "unknown",
        }
    }

    pub(crate) const fn tone(self) -> Tone {
        match self {
            State::Creating | State::Moving => Tone::Info,
            State::Running => Tone::Success,
            State::Stopped => Tone::Neutral,
            State::Paused | State::Suspended | State::Unknown => Tone::Warning,
            State::Error => Tone::Danger,
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}
