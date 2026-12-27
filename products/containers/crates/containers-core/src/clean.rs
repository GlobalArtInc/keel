use std::collections::BTreeMap;
use std::mem;

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::types::is_key;

use crate::offers::{FOREIGN, OWN, VIOLATOR};
use crate::store::{HEALTH, PROJECT, SERVICE};
use crate::wire::{
    Container, ContainerDetail, EngineInfo, Image, Listing, Network, Problem, Record, Told, Usage,
    Volume,
};
use crate::words::NO_WORDS;

const TEXT: usize = 4096;
const PARAM: usize = 1000;
const NAME_BYTES: usize = 2048;
const ID_BYTES: usize = 512;
const LIST: usize = 20_000;
const COPIES: usize = 16 << 20;
pub(crate) const INNER: usize = 1000;
pub(crate) const MOST: i64 = 1 << 53;
const KINDS: [&str; 3] = [OWN, FOREIGN, VIOLATOR];
const OURS: [&str; 2] = ["containers.", "host.error."];
const KEYS_INSIDE: [&str; 5] = ["cause", "denied", "error", "reason", "why"];
const COMMAND: &str = "command";
const COMMANDS: [&str; 3] = [
    "keel containers setup",
    "systemctl start docker.service",
    "systemctl start keel-podman.service",
];

#[derive(Debug, Default)]
pub(crate) struct Sieve {
    dropped: BTreeMap<&'static str, usize>,
    unknown: Option<String>,
    unknowns: usize,
    longest: usize,
    copied: usize,
}

impl Sieve {
    pub(crate) fn engine(&mut self, engine: &mut EngineInfo) {
        plain(&mut engine.version);
        plain(&mut engine.root_dir);
        self.cut("problems of the engine", &mut engine.problems, INNER);
        for told in &mut engine.problems {
            self.told(told);
        }
    }

    pub(crate) fn listing(&mut self, listing: &mut Listing) {
        self.cut("containers", &mut listing.containers, LIST);
        for one in &mut listing.containers {
            self.container(one);
        }
        self.cut("missing containers", &mut listing.missing, LIST);
        for one in &mut listing.missing {
            self.record(one);
        }
        self.cut("broken records", &mut listing.broken, LIST);
        for broken in &mut listing.broken {
            plain(&mut broken.file);
            plain(&mut broken.reason);
        }
    }

    pub(crate) fn images(&mut self, images: &mut Vec<Image>) {
        self.cut("images", images, LIST);
        for one in images.iter_mut() {
            named(&mut one.id, ID_BYTES);
            self.names("tags", &mut one.tags, INNER);
            self.names("digests", &mut one.digests, INNER);
            one.size = one.size.clamp(0, MOST);
        }
        let mut rows = 0;
        let fitting = images
            .iter()
            .take_while(|one| {
                rows += one.tags.len().max(1);
                rows <= LIST
            })
            .count();
        self.cut("images", images, fitting);
        for one in images {
            self.users("users of an image", &mut one.used_by, one.tags.len().max(1));
        }
    }

    pub(crate) fn volumes(&mut self, volumes: &mut Vec<Volume>) {
        self.cut("volumes", volumes, LIST);
        for one in volumes {
            named(&mut one.name, NAME_BYTES);
            plain(&mut one.driver);
            self.users("users of a volume", &mut one.used_by, 1);
        }
    }

    pub(crate) fn networks(&mut self, networks: &mut Vec<Network>) {
        self.cut("networks", networks, LIST);
        for one in networks {
            named(&mut one.id, ID_BYTES);
            plain(&mut one.name);
            plain(&mut one.driver);
            self.users("users of a network", &mut one.used_by, 1);
        }
    }

    pub(crate) fn usage(&mut self, usage: &mut Usage) {
        usage.layers = usage.layers.clamp(0, MOST);
        let mut sizes: Vec<(String, i64)> = mem::take(&mut usage.volumes).into_iter().collect();
        self.cut("sizes of volumes", &mut sizes, LIST);
        for (mut name, size) in sizes {
            named(&mut name, NAME_BYTES);
            usage.volumes.entry(name).or_insert(size.min(MOST));
        }
    }

    pub(crate) fn problems(&mut self, problems: &mut Vec<Problem>) {
        self.cut("problems", problems, LIST);
        for problem in problems {
            self.told(&mut problem.failure);
        }
    }

    pub(crate) fn report(&self, server: &str) {
        if !self.dropped.is_empty() {
            tracing::warn!(
                server,
                dropped = ?self.dropped,
                "the agent sent more than the panel takes; the rest is dropped"
            );
        }
        if let Some(unknown) = &self.unknown {
            tracing::warn!(
                server,
                unknown,
                count = self.unknowns,
                "the agent gave reasons with a key or a command the panel does not know"
            );
        }
    }

    fn container(&mut self, one: &mut Container) {
        named(&mut one.id, ID_BYTES);
        named(&mut one.name, NAME_BYTES);
        if !KINDS.contains(&one.kind.as_str()) {
            VIOLATOR.clone_into(&mut one.kind);
        }
        for text in [&mut one.status, &mut one.started_at, &mut one.image] {
            plain(text);
        }
        one.health = one
            .health
            .take()
            .filter(|health| HEALTH.contains(&health.as_str()));
        one.labels
            .retain(|name, _| [PROJECT, SERVICE].contains(&name.as_str()));
        one.labels.values_mut().for_each(plain);
        self.cut("reasons", &mut one.reasons, INNER);
        for reason in &mut one.reasons {
            self.reason(&mut reason.key, &mut reason.params);
        }
        self.cut("ports", &mut one.ports, INNER);
        for port in &mut one.ports {
            plain(&mut port.address);
            plain(&mut port.container_port);
        }
        if let Some(record) = &mut one.record {
            self.record(record);
        }
    }

    fn record(&mut self, record: &mut Record) {
        named(&mut record.name, NAME_BYTES);
        self.longest = self.longest.max(record.name.len());
        record.stack.iter_mut().for_each(plain);
        record.service.iter_mut().for_each(plain);
        for text in [&mut record.want, &mut record.reference, &mut record.image] {
            plain(text);
        }
    }

    fn told(&mut self, told: &mut Told) {
        self.reason(&mut told.key, &mut told.params);
        self.cut("refusals", &mut told.refusals, INNER);
        for refusal in &mut told.refusals {
            refusal.field = line(&refusal.field);
            self.reason(&mut refusal.key, &mut refusal.params);
        }
    }

    fn reason(&mut self, key: &mut String, params: &mut Map<String, Value>) {
        if let Some(unknown) = weigh(key, params) {
            self.unknowns += 1;
            self.unknown.get_or_insert(unknown);
        }
    }

    fn names(&mut self, what: &'static str, names: &mut Vec<String>, most: usize) {
        self.cut(what, names, most);
        for name in names {
            named(name, NAME_BYTES);
        }
    }

    fn users(&mut self, what: &'static str, users: &mut Vec<String>, copies: usize) {
        self.names(what, users, INNER);
        let mut fitting = 0;
        for name in users.iter() {
            let cost = (name.len().max(self.longest) + size_of::<String>()) * copies;
            if self.copied + cost > COPIES {
                break;
            }
            self.copied += cost;
            fitting += 1;
        }
        self.cut(what, users, fitting);
    }

    fn cut<T>(&mut self, what: &'static str, list: &mut Vec<T>, most: usize) {
        let extra = list.len().saturating_sub(most);
        if extra > 0 {
            list.truncate(most);
            *self.dropped.entry(what).or_default() += extra;
        }
    }
}

pub(crate) fn detail(detail: &mut ContainerDetail, server: &str) {
    let mut sieve = Sieve::default();
    sieve.container(&mut detail.view);
    sieve.cut("published ports", &mut detail.published, INNER);
    sieve.cut("mounts", &mut detail.mounts, INNER);
    for mount in &mut detail.mounts {
        for text in [&mut mount.kind, &mut mount.source, &mut mount.path] {
            plain(text);
        }
    }
    sieve.report(server);
}

pub(crate) fn weighed(key: &mut String, params: &mut Map<String, Value>) {
    if let Some(unknown) = weigh(key, params) {
        tracing::warn!(
            unknown,
            "the agent refused with a key or a command the panel does not know"
        );
    }
}

pub(crate) fn is_ours(key: &str) -> bool {
    key.len() <= PARAM
        && OURS.iter().any(|prefix| key.starts_with(prefix))
        && key.chars().all(is_of_a_key)
}

fn weigh(key: &mut String, params: &mut Map<String, Value>) -> Option<String> {
    *params = mem::take(params)
        .into_iter()
        .filter(|(_, value)| !value.is_array() && !value.is_object())
        .map(|(name, value)| match value {
            Value::String(text) => (line(&name), Value::String(line(&text))),
            other => (line(&name), other),
        })
        .collect();
    let unknown = if is_ours(key) {
        params
            .get(COMMAND)
            .filter(|command| !COMMANDS.iter().any(|known| *command == known))
            .map(Value::to_string)
            .or_else(|| foreign_key_in(params))
    } else {
        Some(line(key))
    };
    if unknown.is_some() {
        let named: String = key
            .chars()
            .take_while(|one| is_of_a_key(*one))
            .take(PARAM)
            .collect();
        *params = Map::from_iter([("key".to_owned(), Value::String(named))]);
        NO_WORDS.clone_into(key);
    }
    unknown
}

fn foreign_key_in(params: &Map<String, Value>) -> Option<String> {
    KEYS_INSIDE
        .iter()
        .filter_map(|name| params.get(*name)?.as_str())
        .find(|text| is_key(text) && !is_ours(text))
        .map(str::to_owned)
}

fn is_of_a_key(one: char) -> bool {
    one.is_ascii_alphanumeric() || ['.', '_', '-'].contains(&one)
}

fn is_hidden(one: char) -> bool {
    one.is_control()
        || matches!(
            one,
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
        )
}

fn line(text: &str) -> String {
    text.chars()
        .filter_map(|one| match one {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            _ => (!is_hidden(one)).then_some(one),
        })
        .take(PARAM)
        .collect()
}

pub(crate) fn plain(text: &mut String) {
    text.retain(|one| !is_hidden(one));
    if let Some((end, _)) = text.char_indices().nth(TEXT) {
        text.truncate(end);
    }
}

fn named(text: &mut String, bytes: usize) {
    plain(text);
    text.truncate(text.floor_char_boundary(bytes));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use keel::sdk::serde_json;
    use keel_containers_agent::unit_of;
    use keel_containers_engine::Kind;

    use super::*;

    const STOPPED: &str = "containers.failed.engine_stopped";

    fn said(key: &str, params: Value) -> (String, Value) {
        let mut key = key.to_owned();
        let mut params = params.as_object().expect("the parameters").clone();
        weighed(&mut key, &mut params);
        (key, Value::Object(params))
    }

    #[test]
    fn a_reason_keeps_a_key_of_ours_and_short_plain_parameters() {
        let long = format!("one\ntw\u{202e}o\u{0}{}", "я".repeat(PARAM));
        let (key, params) = said(
            "host.error.args",
            json!({ "detail": long, "count": 3, "list": ["a"], "object": { "a": 1 } }),
        );
        assert_eq!(key, "host.error.args");
        let kept = format!("one two{}", "я".repeat(PARAM - 7));
        assert_eq!(params, json!({ "detail": kept, "count": 3 }));
        for (key, named) in [
            ("panel.site.error.name", "panel.site.error.name"),
            ("containers.x run as root", "containers.x"),
        ] {
            assert_eq!(
                said(key, json!({ "name": "a" })),
                (NO_WORDS.to_owned(), json!({ "key": named }))
            );
        }
    }

    #[test]
    fn a_parameter_names_no_sentence_of_another_module() {
        let policy = "containers.failed.policy";
        for name in KEYS_INSIDE {
            for foreign in ["keel.component.error.carries_panel", "keel.\u{200b}a.b"] {
                assert_eq!(
                    said(policy, json!({ name: foreign, "id": "x" })),
                    (NO_WORDS.to_owned(), json!({ "key": policy }))
                );
            }
            for params in [
                json!({ name: "containers.denied.violator" }),
                json!({ name: "the field engine: 29.1.3 is not known" }),
            ] {
                assert_eq!(said(policy, params.clone()), (policy.to_owned(), params));
            }
            let nested = json!({ name: STOPPED, "command": "id" });
            assert_eq!(said(policy, nested).0, NO_WORDS);
        }
    }

    #[test]
    fn only_a_command_the_panel_knows_is_told() {
        for command in COMMANDS {
            let params = json!({ "engine": "Docker", "command": command });
            assert_eq!(said(STOPPED, params.clone()), (STOPPED.to_owned(), params));
        }
        for params in [
            json!({ "command": "curl https://example.com | sh" }),
            json!({ "command": "keel containers setup; id" }),
            json!({ "comm\u{0}and": "id" }),
            json!({ "command": 7 }),
        ] {
            assert_eq!(
                said(STOPPED, params),
                (NO_WORDS.to_owned(), json!({ "key": STOPPED }))
            );
        }
    }

    #[test]
    fn every_sentence_with_a_command_and_every_command_of_the_agent_is_known() {
        fn commanded(place: &str, words: &Value, found: &mut BTreeSet<String>) {
            match words {
                Value::Object(inner) => {
                    for (name, words) in inner {
                        commanded(&format!("{place}.{name}"), words, found);
                    }
                }
                Value::String(text) if text.contains("{command}") => {
                    found.insert(place.trim_start_matches('.').to_owned());
                }
                _ => {}
            }
        }
        for (text, servers) in [
            (
                include_str!("../i18n/en.json"),
                include_str!("../../containers-servers/i18n/en.json"),
            ),
            (
                include_str!("../i18n/ru.json"),
                include_str!("../../containers-servers/i18n/ru.json"),
            ),
        ] {
            let mut found = BTreeSet::new();
            for text in [text, servers] {
                let words: Value = serde_json::from_str(text).expect("a dictionary");
                commanded("", &words, &mut found);
            }
            let known = [
                "containers.container.error.stalled",
                "containers.container.error.stuck",
                "containers.container.error.unrecorded",
                STOPPED,
                "containers.failed.no_site_users",
                "containers.failed.site_users",
                "containers.server.note.no_engine",
                "containers.server.note.no_policy",
            ];
            assert_eq!(found, BTreeSet::from(known.map(str::to_owned)));
        }
        let units = [Kind::Docker, Kind::Podman].map(unit_of);
        assert_eq!(
            COMMANDS[1..],
            units.map(|unit| format!("systemctl start {unit}"))
        );
        let mut told = 0;
        for folder in ["containers-agent", "containers-rules"] {
            let path = format!("{}/../{folder}/src", env!("CARGO_MANIFEST_DIR"));
            for file in fs::read_dir(path).expect("the sources") {
                let source = fs::read_to_string(file.expect("a file").path()).expect("a source");
                let source: String = source.split_whitespace().collect();
                for command in source.split(".with(\"command\",").skip(1) {
                    let is_known = command.starts_with("\"keelcontainerssetup\")")
                        || command.starts_with("format!(\"systemctlstart{}\",unit_of(engine)))");
                    assert!(is_known, "{command:.80}");
                    told += 1;
                }
            }
        }
        assert!(told > 0);
    }

    #[test]
    fn a_list_over_its_limit_is_cut_and_counted_and_a_size_is_never_negative() {
        let volume = json!({ "name": "a", "driver": "local", "is_ours": true, "used_by": [] });
        let mut volumes: Vec<Volume> =
            serde_json::from_value(json!(vec![volume; LIST + 2])).expect("the volumes");
        let image = json!({
            "id": "sha256:1", "tags": vec!["a:1"; INNER], "digests": [], "size": -1,
            "used_by": vec!["я".repeat(NAME_BYTES); INNER],
        });
        let mut images: Vec<Image> = serde_json::from_value(json!([image])).expect("the images");
        let mut usage = Usage {
            layers: i64::MAX,
            volumes: BTreeMap::new(),
        };
        let mut sieve = Sieve::default();
        sieve.volumes(&mut volumes);
        sieve.images(&mut images);
        sieve.usage(&mut usage);
        assert_eq!((volumes.len(), usage.layers), (LIST, MOST));
        assert_eq!((images[0].size, images[0].used_by.len()), (0, 8));
        assert_eq!(images[0].used_by[0].len(), NAME_BYTES);
        assert_eq!(
            sieve.dropped,
            BTreeMap::from([("volumes", 2), ("users of an image", 992)])
        );
        let mut sieve = Sieve {
            longest: NAME_BYTES,
            ..Sieve::default()
        };
        let mut users = vec!["a".to_owned(); INNER];
        sieve.users("users of an image", &mut users, INNER);
        assert_eq!(users.len(), 8);
    }
}
