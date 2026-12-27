use std::collections::BTreeMap;
use std::mem;

use keel::prelude::*;
use keel::sdk::serde_json::Map;

use crate::offers::{FOREIGN, OWN, VIOLATOR};
use crate::store::{PROJECT, SERVICE};
use crate::wire::{
    Container, EngineInfo, Image, Listing, Network, Problem, Record, Told, Usage, Volume,
};
use crate::words::NO_WORDS;

const TEXT: usize = 4096;
const PARAM: usize = 1000;
const NAME_BYTES: usize = 2048;
const ID_BYTES: usize = 512;
const LIST: usize = 20_000;
pub(crate) const INNER: usize = 1000;
pub(crate) const MOST: i64 = 1 << 53;
const KINDS: [&str; 3] = [OWN, FOREIGN, VIOLATOR];
const OURS: [&str; 2] = ["containers.", "host.error."];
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
        listing.missing.iter_mut().for_each(record);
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
            let most = INNER.min(LIST / one.tags.len().max(1));
            self.names("users of an image", &mut one.used_by, most);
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
    }

    pub(crate) fn volumes(&mut self, volumes: &mut Vec<Volume>) {
        self.cut("volumes", volumes, LIST);
        for one in volumes {
            named(&mut one.name, NAME_BYTES);
            plain(&mut one.driver);
            self.names("users of a volume", &mut one.used_by, INNER);
        }
    }

    pub(crate) fn networks(&mut self, networks: &mut Vec<Network>) {
        self.cut("networks", networks, LIST);
        for one in networks {
            named(&mut one.id, ID_BYTES);
            plain(&mut one.name);
            plain(&mut one.driver);
            self.names("users of a network", &mut one.used_by, INNER);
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
        one.health.iter_mut().for_each(plain);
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
        one.record.iter_mut().for_each(record);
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

    fn cut<T>(&mut self, what: &'static str, list: &mut Vec<T>, most: usize) {
        let extra = list.len().saturating_sub(most);
        if extra > 0 {
            list.truncate(most);
            *self.dropped.entry(what).or_default() += extra;
        }
    }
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

fn record(record: &mut Record) {
    named(&mut record.name, NAME_BYTES);
    record.stack.iter_mut().for_each(plain);
    record.service.iter_mut().for_each(plain);
    for text in [&mut record.want, &mut record.reference, &mut record.image] {
        plain(text);
    }
}

fn is_of_a_key(one: char) -> bool {
    one.is_ascii_alphanumeric() || ['.', '_', '-'].contains(&one)
}

fn line(text: &str) -> String {
    text.chars()
        .filter_map(|one| match one {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            _ => (!one.is_control()).then_some(one),
        })
        .take(PARAM)
        .collect()
}

fn plain(text: &mut String) {
    text.retain(|one| !one.is_control());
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
        let long = format!("one\ntwo\u{0}{}", "я".repeat(PARAM));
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
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            let mut found = BTreeSet::new();
            commanded("", &words, &mut found);
            let known = [
                "containers.container.error.stalled",
                "containers.container.error.stuck",
                "containers.container.error.unrecorded",
                STOPPED,
                "containers.failed.no_site_users",
                "containers.failed.site_users",
            ];
            assert_eq!(found, BTreeSet::from(known.map(str::to_owned)));
        }
        let units = [Kind::Docker, Kind::Podman].map(unit_of);
        assert_eq!(
            COMMANDS[1..],
            units.map(|unit| format!("systemctl start {unit}"))
        );
        let agent = include_str!("../../containers-agent/src/server.rs");
        assert_eq!(agent.matches("\"command\"").count(), 2);
        assert!(agent.contains(COMMANDS[0]));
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
        assert_eq!((images[0].size, images[0].used_by.len()), (0, 20));
        assert_eq!(images[0].used_by[0].len(), NAME_BYTES);
        assert_eq!(
            sieve.dropped,
            BTreeMap::from([("volumes", 2), ("users of an image", 980)])
        );
    }
}
