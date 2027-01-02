use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use url::Url;

use crate::limits::Limits;
use crate::when::{self, LINE_MAX, Unfit};

pub(crate) const TASKS_MAX: usize = 100;
const COMMAND_MAX: usize = 4096;
const TASK: &str = "keel schedule task 1";
const LIST: &str = "keel schedule list 1";
pub(crate) const COMMAND_REFUSAL: &str =
    "command is over 4096 bytes or holds a control character other than a tab";
pub(crate) const EMPTY_REFUSAL: &str = "command is empty";
pub(crate) const ADDRESS_REFUSAL: &str =
    "command is not an address that starts with http:// or https://";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Kind {
    Command,
    Address,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Task {
    pub(crate) id: Id,
    pub(crate) enabled: bool,
    pub(crate) kind: Kind,
    pub(crate) command: Secret,
    pub(crate) schedule: String,
    pub(crate) timezone: String,
    pub(crate) run_seconds: u64,
    #[serde(default)]
    pub(crate) memory_mb: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct List {
    closed: bool,
    tasks: Vec<Task>,
}

struct Print(Sha256);

impl Task {
    fn check(&self) -> Result<(), &'static str> {
        let command = self.command.expose();
        if command.len() > COMMAND_MAX || command.contains(is_control) {
            return Err(COMMAND_REFUSAL);
        }
        if self.schedule.len().max(self.timezone.len()) > LINE_MAX {
            return Err("schedule or timezone is over 256 bytes");
        }
        match self.kind {
            Kind::Command if command.trim().is_empty() => Err(EMPTY_REFUSAL),
            Kind::Address if !is_address(command) => Err(ADDRESS_REFUSAL),
            _ => Ok(()),
        }
    }

    pub(crate) fn next(&self, now: DateTime<Utc>) -> Result<DateTime<Utc>, Unfit> {
        when::next(&self.schedule, &self.timezone, now)
    }

    pub(crate) fn fits(&self, limits: &Limits, now: DateTime<Utc>) -> Result<(), String> {
        limits.admits(self.run_seconds, self.memory_mb)?;
        self.next(now).map(drop).map_err(|why| why.to_string())
    }

    pub(crate) fn fingerprint(&self) -> String {
        let kind = match self.kind {
            Kind::Command => "command",
            Kind::Address => "address",
        };
        let state = if self.enabled { "on" } else { "off" };
        let memory = self.memory_mb.map(|memory| memory.to_string());
        Print::of(TASK)
            .and(&self.id.to_string())
            .and(state)
            .and(kind)
            .and(self.command.expose())
            .and(&self.schedule)
            .and(&self.timezone)
            .and(&self.run_seconds.to_string())
            .and(&memory.unwrap_or_default())
            .hex()
    }
}

impl List {
    pub(crate) fn of(closed: bool, mut tasks: Vec<Task>) -> Result<Self, String> {
        if tasks.len() > TASKS_MAX {
            return Err(format!("there are over {TASKS_MAX} tasks"));
        }
        tasks.sort_by_key(|task| task.id);
        if let Some(pair) = tasks.windows(2).find(|pair| pair[0].id == pair[1].id) {
            return Err(format!("the task {} is there twice", pair[0].id));
        }
        for task in &tasks {
            let refused = |why| format!("the task {} is refused: {why}", task.id);
            task.check().map_err(refused)?;
        }
        Ok(Self { closed, tasks })
    }

    pub(crate) fn admitted(
        &self,
        current: Option<&Self>,
        limits: &Limits,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let kept: BTreeSet<String> = current
            .into_iter()
            .flat_map(|list| &list.tasks)
            .map(Task::fingerprint)
            .collect();
        let is_asked = |task: &&Task| task.enabled && !kept.contains(&task.fingerprint());
        for task in self.tasks.iter().filter(is_asked) {
            task.fits(limits, now)
                .map_err(|why| format!("the task {} is refused: {why}", task.id))?;
        }
        Ok(())
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub(crate) fn task(&self, id: Id) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub(crate) fn fingerprint(&self) -> String {
        let state = if self.closed { "closed" } else { "open" };
        self.tasks
            .iter()
            .fold(Print::of(LIST).and(state), |print, task| {
                print.and(&task.fingerprint())
            })
            .hex()
    }
}

impl Print {
    fn of(what: &str) -> Self {
        Self(Sha256::new()).and(what)
    }

    fn and(mut self, field: &str) -> Self {
        self.0.update((field.len() as u64).to_be_bytes());
        self.0.update(field.as_bytes());
        self
    }

    fn hex(self) -> String {
        let digest = self.0.finalize();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

fn is_control(sign: char) -> bool {
    sign.is_control() && sign != '\t'
}

fn is_address(text: &str) -> bool {
    let is_foreign =
        |sign: char| sign.is_whitespace() || sign.is_control() || "\"\\".contains(sign);
    let is_web = text.split_once("://").is_some_and(|(scheme, _)| {
        ["http", "https"]
            .iter()
            .any(|web| scheme.eq_ignore_ascii_case(web))
    });
    is_web && !text.contains(is_foreign) && Url::parse(text).is_ok_and(|address| address.has_host())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::slice;

    use keel::sdk::serde_json;

    use super::*;

    pub(crate) const FIRST: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z1";
    pub(crate) const SECOND: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z2";

    pub(crate) fn task(id: &str, changes: Value) -> Value {
        let mut task = json!({
            "id": id,
            "enabled": true,
            "kind": "command",
            "command": "php cron.php",
            "schedule": "0 3 * * *",
            "timezone": "Europe/Budapest",
            "runSeconds": 600,
        });
        for (field, value) in changes.as_object().unwrap() {
            task[field] = value.clone();
        }
        task
    }

    fn listed(closed: bool, tasks: &[Value]) -> Result<List, String> {
        let tasks = serde_json::from_value(json!(tasks)).unwrap();
        List::of(closed, tasks)
    }

    #[test]
    fn a_command_is_any_text_of_4096_bytes_and_an_address_is_of_the_web() {
        let long = "x".repeat(COMMAND_MAX);
        for (kind, command, is_taken) in [
            ("command", long.as_str(), true),
            ("command", "cd site &&\tphp \"a b.php\" 100% \u{e9}", true),
            ("command", "php a.php\nphp b.php", false),
            ("command", "php \u{1b}[2J", false),
            ("command", "php \u{85}", false),
            ("command", &format!("{long}x"), false),
            ("command", "php a.php\0", false),
            ("command", " \n", false),
            (
                "address",
                "https://a:b@example.com:8443/cron?key=1&x=[2]",
                true,
            ),
            ("address", "HTTP://example.com", true),
            ("address", &format!("http://example.com/{long}"), false),
            ("address", "ftp://example.com/", false),
            ("address", "file:///etc/passwd", false),
            ("address", "http:example.com", false),
            ("address", "https://", false),
            ("address", "example.com/cron", false),
            ("address", "http://example.com/\noutput = a", false),
            ("address", "http://example.com/\" -o a", false),
            ("address", "http://example.com\\@a", false),
        ] {
            let list = listed(
                false,
                &[task(FIRST, json!({ "kind": kind, "command": command }))],
            );
            assert_eq!(list.is_ok(), is_taken, "{kind} {command:?}");
        }
    }

    #[test]
    fn a_list_has_a_hundred_tasks_and_each_of_them_once() {
        let many: Vec<Value> = (0..=TASKS_MAX)
            .map(|_| task(&Id::generate().to_string(), json!({})))
            .collect();
        assert!(listed(false, &many[..TASKS_MAX]).is_ok());
        assert!(listed(false, &many).unwrap_err().contains("over 100"));
        let twice = [
            task(FIRST, json!({})),
            task(FIRST, json!({ "runSeconds": 1 })),
        ];
        assert!(listed(false, &twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn a_fingerprint_changes_with_every_field_and_not_with_the_order() {
        let (first, second) = (task(FIRST, json!({})), task(SECOND, json!({})));
        let whole = listed(false, &[first.clone(), second.clone()]).unwrap();
        let turned = listed(false, &[second, first.clone()]).unwrap();
        assert_eq!(whole.fingerprint(), turned.fingerprint());
        let mut prints = vec![
            whole.fingerprint(),
            listed(true, slice::from_ref(&first)).unwrap().fingerprint(),
            listed(false, &[first]).unwrap().fingerprint(),
        ];
        for changes in [
            json!({ "id": SECOND }),
            json!({ "enabled": false }),
            json!({ "kind": "address", "command": "http://a.test" }),
            json!({ "command": "http://a.test" }),
            json!({ "schedule": "0 4 * * *" }),
            json!({ "timezone": "Europe/Paris" }),
            json!({ "runSeconds": 60 }),
            json!({ "memoryMb": 60 }),
        ] {
            let changed = listed(false, &[task(FIRST, changes)]).unwrap();
            prints.push(changed.fingerprint());
        }
        let many = prints.len();
        prints.sort();
        prints.dedup();
        assert_eq!(prints.len(), many);
        assert!(prints.iter().all(|print| print.len() == 64));
    }

    #[test]
    fn a_known_list_has_the_fingerprint_the_panel_makes_of_it() {
        let address = json!({
            "enabled": false,
            "kind": "address",
            "command": "https://example.com/cron",
            "schedule": "*/5 * * * *",
            "timezone": "UTC",
            "runSeconds": 60,
            "memoryMb": 128,
        });
        let list = listed(false, &[task(SECOND, address), task(FIRST, json!({}))]).unwrap();
        assert_eq!(
            list.fingerprint(),
            "37508482496d76a2f1676f9c16b404505ed5aaec04abc6a3329d9c89a5b5b834"
        );
    }
}
