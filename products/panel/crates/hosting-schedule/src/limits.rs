use std::ops::RangeInclusive;
use std::thread;

use keel::prelude::*;
use keel::types::without_value;

use crate::ops::ERROR_POLICY;

const MEMORY_LEAST: u64 = 16;
const MEMORY_MAX: u64 = 1024 * 1024;
const TASKS_LEAST: u64 = 16;
const TASKS_MAX: u64 = 65_536;
const RUN_MAX: u64 = 7 * 24 * 60;
const AT_ONCE_MAX: u64 = 48;
const AT_ONCE_BY_THE_CORES: RangeInclusive<usize> = 4..=16;
pub(crate) const RUN_SECONDS_REFUSAL: &str = "runSeconds is not between 1 and ";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel::sdk::serde", default, deny_unknown_fields)]
pub(crate) struct Limits {
    pub(crate) memory_mb: u64,
    pub(crate) tasks: u64,
    run_minutes: u64,
    pub(crate) account_memory_mb: u64,
    pub(crate) account_tasks: u64,
    at_once: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_mb: 512,
            tasks: 64,
            run_minutes: 360,
            account_memory_mb: 1024,
            account_tasks: 100,
            at_once: None,
        }
    }
}

impl Limits {
    pub(crate) fn of(class: &Value) -> Result<Self, AgentOpError> {
        let refused = |why: String| {
            AgentOpError::new(
                ERROR_POLICY,
                format!("the policy class schedule is refused: {why}"),
            )
        };
        let limits = Self::deserialize(class).map_err(|error| refused(without_value(&error)))?;
        for (name, value, least, most) in [
            ("memory_mb", limits.memory_mb, MEMORY_LEAST, MEMORY_MAX),
            ("tasks", limits.tasks, TASKS_LEAST, TASKS_MAX),
            ("run_minutes", limits.run_minutes, 1, RUN_MAX),
            ("at_once", limits.at_once.unwrap_or(1), 1, AT_ONCE_MAX),
            (
                "account_memory_mb",
                limits.account_memory_mb,
                limits.memory_mb,
                MEMORY_MAX,
            ),
            (
                "account_tasks",
                limits.account_tasks,
                limits.tasks,
                TASKS_MAX,
            ),
        ] {
            if !(least..=most).contains(&value) {
                return Err(refused(format!("{name} is not between {least} and {most}")));
            }
        }
        Ok(limits)
    }

    pub(crate) fn at_once(&self) -> usize {
        match self.at_once {
            Some(at_once) => usize::try_from(at_once).unwrap_or(1),
            None => {
                let (least, most) = AT_ONCE_BY_THE_CORES.into_inner();
                let cores = thread::available_parallelism().map_or(1, usize::from);
                (2 * cores).clamp(least, most)
            }
        }
    }

    pub(crate) fn admits(&self, run_seconds: u64, memory_mb: Option<u64>) -> Result<(), String> {
        let longest = self.run_minutes * 60;
        if !(1..=longest).contains(&run_seconds) {
            return Err(format!("{RUN_SECONDS_REFUSAL}{longest}"));
        }
        let memory = MEMORY_LEAST..=self.memory_mb;
        match memory_mb {
            Some(asked) if !memory.contains(&asked) => Err(format!(
                "memoryMb is not between {MEMORY_LEAST} and {}",
                self.memory_mb
            )),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_says_only_what_differs_and_nothing_a_run_could_not_have() {
        assert_eq!(Limits::of(&json!({})), Ok(Limits::default()));
        let shipped = json!({ "memory_mb": 512, "tasks": 64, "run_minutes": 360, "account_memory_mb": 1024, "account_tasks": 100 });
        assert_eq!(Limits::of(&shipped), Ok(Limits::default()));
        assert!((4..=16).contains(&Limits::default().at_once()));
        assert_eq!(Limits::of(&json!({ "at_once": 3 })).unwrap().at_once(), 3);
        let short = Limits::of(&json!({ "run_minutes": 10 })).unwrap();
        for (seconds, memory, fits) in [
            (1, None, true),
            (600, Some(16), true),
            (600, Some(512), true),
            (0, None, false),
            (601, None, false),
            (600, Some(15), false),
            (600, Some(513), false),
        ] {
            let admitted = short.admits(seconds, memory);
            assert_eq!(admitted.is_ok(), fits, "{seconds} {memory:?}");
        }
        for class in [
            json!({ "memory_mb": 15 }),
            json!({ "memory_mb": 1025 }),
            json!({ "tasks": 15 }),
            json!({ "account_tasks": 63 }),
            json!({ "run_minutes": 0 }),
            json!({ "run_minutes": 10_081 }),
            json!({ "run_minutes": "1h" }),
            json!({ "at_once": 0 }),
            json!({ "at_once": 49 }),
            json!({ "minutes": 10 }),
            json!(null),
        ] {
            let refused = Limits::of(&class).unwrap_err();
            assert_eq!(refused.key(), ERROR_POLICY, "{class}");
        }
    }
}
