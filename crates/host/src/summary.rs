use std::sync::Arc;

use keel_sdk::chrono::{DateTime, Datelike, TimeDelta, Timelike, Utc};
use keel_sdk::chrono_tz::Tz;
use keel_sdk::prelude::*;
use keel_sdk::system::Texts;

use crate::api::{Capacity, Cpu, Load, SystemInfo};
use crate::machine::Machine;

pub(crate) const SUMMARY: &str = "host.system.summary";
const KEY_UNIT: &str = "host.system.unit";
const KEY_TEXT: &str = "host.system.text";
const ROOT: &str = "/";
const BINARY: u64 = 1024;
const UNITS: [&str; 5] = ["b", "kib", "mib", "gib", "tib"];
const SECONDS_IN_MINUTE: u64 = 60;
const SECONDS_IN_HOUR: u64 = 3600;
const SECONDS_IN_DAY: u64 = 86_400;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Summary {
    cpu: String,
    #[schemars(extend("x-ui" = json!({ "meter": "memoryShare" })))]
    memory: String,
    memory_share: Option<f64>,
    #[schemars(extend("x-ui" = json!({ "meter": "diskShare" })))]
    disk: String,
    disk_share: Option<f64>,
    #[schemars(extend("x-ui" = json!({ "meter": "swapShare" })))]
    swap: String,
    swap_share: Option<f64>,
    load: String,
    uptime: String,
    processes: String,
}

struct Words<'a> {
    texts: &'a dyn Texts,
    lang: &'a str,
}

impl Words<'_> {
    fn say(&self, prefix: &str, name: &str, params: &Value) -> String {
        let key = format!("{prefix}.{name}");
        self.texts
            .text(self.lang, &key, params)
            .unwrap_or_else(|| key.clone())
    }

    fn text(&self, name: &str, params: &Value) -> String {
        self.say(KEY_TEXT, name, params)
    }

    fn decimal(&self) -> char {
        self.text("decimal", &json!({}))
            .chars()
            .next()
            .unwrap_or('.')
    }

    fn size(&self, bytes: u64) -> String {
        let mut value = bytes as f64;
        let mut unit = 0;
        while value >= BINARY as f64 && unit < UNITS.len() - 1 {
            value /= BINARY as f64;
            unit += 1;
        }
        let number = if unit == 0 {
            bytes.to_string()
        } else if (value * 10.0).round() / 10.0 >= 100.0 {
            format!("{:.0}", value)
        } else {
            self.number(value, 1)
        };
        format!("{number} {}", self.say(KEY_UNIT, UNITS[unit], &json!({})))
    }

    fn number(&self, value: f64, places: usize) -> String {
        let text = format!("{value:.places$}");
        match self.decimal() {
            '.' => text,
            separator => text.replace('.', &separator.to_string()),
        }
    }

    fn usage(&self, capacity: &Capacity) -> String {
        self.text(
            "of",
            &json!({ "used": self.size(capacity.used), "total": self.size(capacity.total) }),
        )
    }

    fn cpu(&self, cpu: &Cpu) -> String {
        match (cpu.model.as_deref(), cpu.cores) {
            (Some(model), Some(1)) => self.text("cpu_one", &json!({ "model": model })),
            (Some(model), Some(cores)) => {
                self.text("cpu", &json!({ "model": model, "cores": cores }))
            }
            (Some(model), None) => model.to_owned(),
            (None, Some(1)) => self.text("cores_one", &json!({})),
            (None, Some(cores)) => self.text("cores", &json!({ "cores": cores })),
            (None, None) => String::new(),
        }
    }

    fn load(&self, load: &Load) -> String {
        [load.one, load.five, load.fifteen]
            .iter()
            .map(|value| self.number(*value, 2))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    fn since(&self, booted: DateTime<Utc>, tz: Tz) -> String {
        let local = booted.with_timezone(&tz);
        let month = self.say("host.system.month", &local.month().to_string(), &json!({}));
        self.text(
            "since",
            &json!({
                "day": local.day(),
                "month": month,
                "time": format!("{:02}:{:02}", local.hour(), local.minute()),
            }),
        )
    }

    fn uptime(&self, seconds: u64, now: DateTime<Utc>, tz: Tz) -> String {
        let days = seconds / SECONDS_IN_DAY;
        let hours = seconds % SECONDS_IN_DAY / SECONDS_IN_HOUR;
        let minutes = seconds % SECONDS_IN_HOUR / SECONDS_IN_MINUTE;
        let booted = i64::try_from(seconds)
            .ok()
            .and_then(TimeDelta::try_seconds)
            .and_then(|elapsed| now.checked_sub_signed(elapsed))
            .map(|booted| self.since(booted, tz))
            .unwrap_or_default();
        let (name, params) = if days > 0 {
            ("up_days", json!({ "days": days, "hours": hours }))
        } else if hours > 0 {
            ("up_hours", json!({ "hours": hours, "minutes": minutes }))
        } else {
            ("up_minutes", json!({ "minutes": minutes }))
        };
        let mut params = params;
        params["since"] = Value::String(booted);
        self.text(name, &params)
    }
}

fn share(capacity: &Capacity) -> Option<f64> {
    (capacity.total > 0 && capacity.used <= capacity.total)
        .then(|| capacity.used as f64 / capacity.total as f64)
}

fn summarize(info: &SystemInfo, words: &Words<'_>, now: DateTime<Utc>, tz: Tz) -> Summary {
    let root = info.disks.iter().find(|disk| disk.mount == ROOT);
    let disk = root.map(|disk| Capacity {
        total: disk.total,
        used: disk.used,
    });
    let (swap, swap_share) = match info.swap {
        Some(swap) if swap.total == 0 => (words.text("none", &json!({})), None),
        Some(swap) => (words.usage(&swap), share(&swap)),
        None => (String::new(), None),
    };
    Summary {
        cpu: words.cpu(&info.cpu),
        memory: info
            .memory
            .as_ref()
            .map(|memory| words.usage(memory))
            .unwrap_or_default(),
        memory_share: info.memory.as_ref().and_then(share),
        disk: disk
            .as_ref()
            .map(|disk| words.usage(disk))
            .unwrap_or_default(),
        disk_share: disk.as_ref().and_then(share),
        swap,
        swap_share,
        load: info
            .load
            .as_ref()
            .map(|load| words.load(load))
            .unwrap_or_default(),
        uptime: info
            .uptime
            .map(|seconds| words.uptime(seconds, now, tz))
            .unwrap_or_default(),
        processes: info
            .processes
            .map(|count| count.to_string())
            .unwrap_or_default(),
    }
}

pub(crate) fn get(machine: Arc<Machine>) -> FunctionDef {
    function::<Nothing, Summary>(SUMMARY)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("host.system.summary.title"))
        .handler(move |call: Call<Nothing>| {
            let machine = Arc::clone(&machine);
            async move {
                let snapshot = machine.snapshot().await?;
                let texts = call.require::<dyn Texts>()?;
                let words = Words {
                    texts: texts.as_ref(),
                    lang: call.principal().lang.as_str(),
                };
                Ok(summarize(
                    &snapshot.system,
                    &words,
                    call.require::<dyn Clock>()?.now(),
                    call.tz(),
                ))
            }
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    struct Dictionary(BTreeMap<&'static str, &'static str>);

    impl Texts for Dictionary {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            let mut text = (*self.0.get(key)?).to_owned();
            for (name, value) in params.as_object()? {
                let shown = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                text = text.replace(&format!("{{{name}}}"), &shown);
            }
            Some(text)
        }
    }

    fn english() -> Dictionary {
        Dictionary(BTreeMap::from([
            ("host.system.unit.b", "B"),
            ("host.system.unit.kib", "KiB"),
            ("host.system.unit.mib", "MiB"),
            ("host.system.unit.gib", "GiB"),
            ("host.system.unit.tib", "TiB"),
            ("host.system.text.decimal", "."),
            ("host.system.text.of", "{used} of {total}"),
            ("host.system.text.none", "none"),
            ("host.system.text.cpu", "{model}, {cores} cores"),
            ("host.system.text.cpu_one", "{model}, 1 core"),
            ("host.system.text.cores", "{cores} cores"),
            ("host.system.text.cores_one", "1 core"),
            ("host.system.text.since", "{month} {day}, {time}"),
            (
                "host.system.text.up_days",
                "{days} d {hours} h, since {since}",
            ),
            (
                "host.system.text.up_hours",
                "{hours} h {minutes} min, since {since}",
            ),
            (
                "host.system.text.up_minutes",
                "{minutes} min, since {since}",
            ),
            ("host.system.month.12", "Dec"),
        ]))
    }

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn info() -> SystemInfo {
        keel_sdk::serde_json::from_value(json!({
            "cpu": { "model": "Xeon", "cores": 4 },
            "memory": { "total": 8u64 * 1024 * 1024 * 1024, "used": 457u64 * 1024 * 1024 },
            "swap": { "total": 0, "used": 0 },
            "disks": [
                { "mount": "/srv", "total": 1000, "used": 900 },
                {
                    "mount": "/",
                    "total": 52_710_000_000u64,
                    "used": 5_800_000_000u64
                }
            ],
            "load": { "one": 0.05, "five": 0.02, "fifteen": 0.0 },
            "uptime": 5 * 86_400 + 3 * 3600 + 120,
            "processes": 120
        }))
        .unwrap()
    }

    #[test]
    fn sizes_are_binary_with_one_decimal_below_a_hundred_and_the_summary_fills_every_row() {
        let texts = english();
        let words = Words {
            texts: &texts,
            lang: "en",
        };
        assert_eq!(words.size(512), "512 B");
        assert_eq!(words.size(1536), "1.5 KiB");
        assert_eq!(words.size(457 * 1024 * 1024), "457 MiB");
        assert_eq!(words.size(8 * 1024 * 1024 * 1024), "8.0 GiB");
        assert_eq!(words.size((99.96 * 1_073_741_824.0) as u64), "100 GiB");
        let summary = summarize(&info(), &words, at("2026-12-24T11:25:00Z"), Tz::UTC);
        assert_eq!(summary.cpu, "Xeon, 4 cores");
        assert_eq!(summary.memory, "457 MiB of 8.0 GiB");
        assert_eq!(summary.memory_share, Some(457.0 / 8192.0));
        assert_eq!(summary.disk, "5.4 GiB of 49.1 GiB");
        assert_eq!(summary.swap, "none");
        assert_eq!(summary.swap_share, None);
        assert_eq!(summary.load, "0.05 / 0.02 / 0.00");
        assert_eq!(summary.uptime, "5 d 3 h, since Dec 19, 08:23");
        assert_eq!(summary.processes, "120");
    }

    #[test]
    fn a_missing_source_leaves_its_row_empty_and_short_uptimes_drop_the_days() {
        let texts = english();
        let words = Words {
            texts: &texts,
            lang: "en",
        };
        let bare = summarize(
            &SystemInfo::default(),
            &words,
            at("2026-12-24T11:25:00Z"),
            Tz::UTC,
        );
        assert_eq!(
            [
                &bare.cpu,
                &bare.memory,
                &bare.disk,
                &bare.swap,
                &bare.load,
                &bare.uptime,
                &bare.processes
            ],
            ["", "", "", "", "", "", ""]
        );
        assert_eq!(
            words.uptime(3 * 3600 + 600, at("2026-12-24T11:25:00Z"), Tz::UTC),
            "3 h 10 min, since Dec 24, 08:15"
        );
        assert_eq!(
            words.uptime(300, at("2026-12-24T11:25:00Z"), Tz::UTC),
            "5 min, since Dec 24, 11:20"
        );
        let single = Cpu {
            model: Some("Xeon".to_owned()),
            cores: Some(1),
        };
        assert_eq!(words.cpu(&single), "Xeon, 1 core");
    }
}
