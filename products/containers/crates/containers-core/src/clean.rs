use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::{iter, mem};

use keel::prelude::*;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::Texts;
use keel::types::shared_keys;

use crate::offers::{FOREIGN, OWN, VIOLATOR};
use crate::store::{HEALTH, PROJECT, SERVICE};
use crate::wire::{
    Container, ContainerDetail, EngineInfo, Image, Listing, Network, Problem, Record, Told, Usage,
    Volume,
};
use crate::words::NO_WORDS;

const TEXT: usize = 4096;
const PARAM: usize = 1000;
const PARAMS: usize = 32;
const DEEPEST: usize = 16;
const SEARCHED: usize = 20_000;
const PIECE: usize = 64;
const NAME_BYTES: usize = 2048;
const ID_BYTES: usize = 512;
const LIST: usize = 20_000;
const COPIES: usize = 16 << 20;
const PORTS: usize = 65_536;
pub(crate) const INNER: usize = 1000;
pub(crate) const MOST: i64 = 1 << 53;
const KINDS: [&str; 3] = [OWN, FOREIGN, VIOLATOR];
const LANG: &str = "en";
const UNSAID: &str = "?";
const OF_THE_HOST: [&str; 28] = [
    "host.error.args",
    "host.error.busy",
    "host.error.config_broken",
    "host.error.conflict",
    "host.error.download",
    "host.error.exec_failed",
    "host.error.exists",
    "host.error.foreign",
    "host.error.frame",
    "host.error.frozen",
    "host.error.held",
    "host.error.interrupted",
    "host.error.io",
    "host.error.no_space",
    "host.error.not_found",
    "host.error.not_started",
    "host.error.outdated",
    "host.error.policy",
    "host.error.port",
    "host.error.reload_failed",
    "host.error.render_failed",
    "host.error.stopped",
    "host.error.timeout",
    "host.error.unavailable",
    "host.error.unknown_op",
    "host.error.unreachable",
    "host.error.unsupported",
    "host.error.validate_failed",
];
const LABELS: [&str; 12] = [
    "Created", "Id", "Keel", "Kind", "Language", "Login", "Name", "Role", "State", "Title", "Type",
    "Updated",
];
const COMMAND: &str = "command";
const COMMANDS: [&str; 3] = [
    "keel containers setup",
    "systemctl start docker.service",
    "systemctl start keel-podman.service",
];

static KNOWN: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut keys = BTreeSet::from(OF_THE_HOST.map(str::to_owned));
    match serde_json::from_str::<Value>(include_str!("../i18n/en.json")) {
        Ok(words) => gather(String::new(), &words, &mut keys),
        Err(error) => {
            tracing::error!(%error, "the dictionary of containers is not read, so no reason has words");
        }
    }
    keys
});

#[derive(Debug, Default)]
pub(crate) struct Losses {
    dropped: BTreeMap<&'static str, usize>,
    unknown: Option<String>,
    unknowns: usize,
    is_spent: bool,
}

pub(crate) struct Sieve<'a> {
    texts: &'a dyn Texts,
    losses: Losses,
    left: usize,
    longest: usize,
    copied: usize,
}

impl<'a> Sieve<'a> {
    pub(crate) fn new(texts: &'a dyn Texts) -> Self {
        Self {
            texts,
            losses: Losses::default(),
            left: SEARCHED,
            longest: 0,
            copied: 0,
        }
    }

    pub(crate) fn losses(self) -> Losses {
        self.losses
    }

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
        self.cut("ports", &mut one.ports, PORTS);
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
        let extra = tidied(params);
        self.lost("parameters of a reason", extra);
        if let Some(unknown) = weigh(key, params, self.texts, &mut self.left) {
            self.losses.is_spent = self.left == 0;
            self.losses.unknowns += 1;
            self.losses.unknown.get_or_insert(unknown);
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
        list.truncate(most);
        self.lost(what, extra);
    }

    fn lost(&mut self, what: &'static str, extra: usize) {
        if extra > 0 {
            *self.losses.dropped.entry(what).or_default() += extra;
        }
    }
}

impl Losses {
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
                is_spent = self.is_spent,
                "the agent gave reasons with a key, a command or a text the panel does not take"
            );
        }
    }
}

pub(crate) fn detail(detail: &mut ContainerDetail, texts: &dyn Texts, server: &str) {
    let mut sieve = Sieve::new(texts);
    sieve.container(&mut detail.view);
    sieve.cut("published ports", &mut detail.published, PORTS);
    sieve.cut("mounts", &mut detail.mounts, INNER);
    for mount in &mut detail.mounts {
        for text in [&mut mount.kind, &mut mount.source, &mut mount.path] {
            plain(text);
        }
    }
    sieve.losses().report(server);
}

pub(crate) fn weighed(key: &mut String, params: &mut Map<String, Value>, texts: &dyn Texts) {
    let extra = tidied(params);
    let mut left = SEARCHED;
    if let Some(unknown) = weigh(key, params, texts, &mut left) {
        tracing::warn!(
            unknown,
            extra,
            "the agent refused with a key, a command or a text the panel does not take"
        );
    }
}

pub(crate) fn is_known(key: &str) -> bool {
    KNOWN.contains(key)
}

fn tidied(params: &mut Map<String, Value>) -> usize {
    let mut given = mem::take(params)
        .into_iter()
        .filter(|(_, value)| !value.is_array() && !value.is_object());
    *params = given
        .by_ref()
        .take(PARAMS)
        .map(|(name, value)| match value {
            Value::String(text) => (line(&name), Value::String(line(&text))),
            other => (line(&name), other),
        })
        .collect();
    given.count()
}

fn weigh(
    key: &mut String,
    params: &mut Map<String, Value>,
    texts: &dyn Texts,
    left: &mut usize,
) -> Option<String> {
    let unknown = if is_known(key) {
        params
            .get(COMMAND)
            .filter(|command| !COMMANDS.iter().any(|known| *command == known))
            .map(Value::to_string)
            .or_else(|| borrowed_in(params, texts, left))
    } else {
        Some(line(key))
    };
    if unknown.is_some() {
        let named: String = key
            .chars()
            .take_while(|one| is_of_a_key(*one))
            .take(PARAM)
            .collect();
        let named = if is_borrowed(&named, texts, left) {
            UNSAID.to_owned()
        } else {
            named
        };
        *params = Map::from_iter([("key".to_owned(), Value::String(named))]);
        NO_WORDS.clone_into(key);
    }
    unknown
}

fn borrowed_in(params: &Map<String, Value>, texts: &dyn Texts, left: &mut usize) -> Option<String> {
    params
        .iter()
        .filter(|(name, _)| *name != COMMAND)
        .filter_map(|(_, value)| value.as_str())
        .find(|text| is_borrowed(text, texts, left))
        .map(str::to_owned)
}

fn is_borrowed(text: &str, texts: &dyn Texts, left: &mut usize) -> bool {
    let text = text.trim_end_matches('.');
    if is_known(text) {
        return false;
    }
    let parts = text.split('.').count();
    if parts > DEEPEST {
        return false;
    }
    let cost = parts * (1 + text.len() / PIECE);
    if cost > *left {
        *left = 0;
        return true;
    }
    *left -= cost;
    let none = json!({});
    iter::once(text.to_owned())
        .chain(shared_keys(text))
        .filter_map(|key| texts.text(LANG, &key, &none))
        .any(|found| !LABELS.contains(&found.as_str()))
}

fn gather(place: String, words: &Value, keys: &mut BTreeSet<String>) {
    match words {
        Value::Object(inner) => {
            for (name, words) in inner {
                let place = if place.is_empty() {
                    name.clone()
                } else {
                    format!("{place}.{name}")
                };
                gather(place, words, keys);
            }
        }
        Value::String(_) => {
            keys.insert(place);
        }
        _ => {}
    }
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
    use std::fs;

    use keel_containers_agent::unit_of;
    use keel_containers_engine::Kind;

    use super::*;

    const STOPPED: &str = "containers.failed.engine_stopped";
    const POLICY: &str = "containers.failed.policy";
    static SHARED: [(&str, &str); 3] = [
        ("keel.component.error.carries_panel", "run as root: {id}"),
        ("keel.confirm.name", "Type {name}"),
        ("keel.name", "Name"),
    ];

    struct Kernel;

    impl Texts for Kernel {
        fn text(&self, _: &str, key: &str, _: &Value) -> Option<String> {
            iter::once(key.to_owned())
                .chain(shared_keys(key))
                .find_map(|key| SHARED.iter().find(|(known, _)| *known == key))
                .map(|(_, words)| (*words).to_owned())
        }
    }

    fn said(key: &str, params: Value) -> (String, Value) {
        let mut key = key.to_owned();
        let mut params = params.as_object().expect("the parameters").clone();
        weighed(&mut key, &mut params, &Kernel);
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
    fn no_text_of_an_agent_leads_the_kernel_to_a_sentence_of_its_own() {
        for borrowed in [
            "keel.component.error.carries_panel",
            "containers.component.error.carries_panel",
            ".component.error.carries_panel",
            "x.component.error.carries_panel",
            "a b.component.error.carries_panel",
            "x.\u{200b}component.error.carries_panel..",
            "x.confirm.name",
        ] {
            assert_eq!(said(borrowed, json!({ "id": "x" })).0, NO_WORDS);
            for name in ["reason", "cause", "name", "field"] {
                assert_eq!(
                    said(POLICY, json!({ name: borrowed, "id": "x" })),
                    (NO_WORDS.to_owned(), json!({ "key": POLICY })),
                    "{name}: {borrowed}"
                );
            }
        }
        let shown = said("x.component.error.carries_panel", json!({}));
        assert_eq!(shown.1, json!({ "key": UNSAID }));
    }

    #[test]
    fn a_name_with_dots_is_told_as_it_was() {
        for text in [
            "docker.io/library/nginx:1",
            "shop.example.com",
            "10.0.0.5",
            "nginx.service",
            "secrets[0].name",
            "containers.denied.violator",
            "the field engine: 29.1.3 is not known",
        ] {
            let params = json!({ "reason": text, "name": text });
            assert_eq!(said(POLICY, params.clone()), (POLICY.to_owned(), params));
        }
        let nested = json!({ "reason": STOPPED, "command": "id" });
        assert_eq!(said(POLICY, nested).0, NO_WORDS);
    }

    #[test]
    fn the_labels_of_the_kernel_are_bare_words() {
        let kernel = include_str!("../../../../../crates/kernel/i18n/en.json");
        let words: Value = serde_json::from_str(kernel).expect("a dictionary");
        let found: BTreeSet<&str> = words["keel"]
            .as_object()
            .expect("the shared words")
            .values()
            .filter_map(Value::as_str)
            .collect();
        for label in LABELS {
            assert!(found.contains(label), "{label}");
            assert!(label.chars().all(char::is_alphanumeric), "{label}");
        }
    }

    #[test]
    fn a_text_deeper_than_any_key_is_not_searched() {
        let mut keys = BTreeSet::new();
        for text in [
            include_str!("../../../../../crates/kernel/i18n/en.json"),
            include_str!("../i18n/en.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            gather(String::new(), &words, &mut keys);
        }
        let deepest = keys.iter().map(|key| key.split('.').count()).max();
        assert!(deepest.is_some_and(|deepest| deepest + 3 <= DEEPEST));

        let params = json!({ "reason": format!("{}b", "a.".repeat(400)) });
        assert_eq!(said(POLICY, params.clone()), (POLICY.to_owned(), params));
        let borrowed = json!({ "reason": "x.component.error.carries_panel" });
        assert_eq!(said(POLICY, borrowed).0, NO_WORDS);
    }

    #[test]
    fn the_reasons_of_a_snapshot_are_searched_up_to_a_limit() {
        let mut sieve = Sieve {
            left: 4,
            ..Sieve::new(&Kernel)
        };
        let mut told = |params: Value| {
            let mut key = POLICY.to_owned();
            let mut params = params.as_object().expect("the parameters").clone();
            sieve.reason(&mut key, &mut params);
            (key, params.len())
        };
        let many: Map<String, Value> = (0..PARAMS + 8).map(|n| (n.to_string(), json!(n))).collect();
        assert_eq!(told(Value::Object(many)), (POLICY.to_owned(), PARAMS));
        let dotted = json!({ "reason": "10.0.5" });
        assert_eq!(told(dotted.clone()).0, POLICY);
        assert_eq!(told(dotted).0, NO_WORDS);
        assert_eq!(told(json!({})).0, POLICY);
        assert!(sieve.losses.is_spent);
        assert_eq!(
            sieve.losses.dropped,
            BTreeMap::from([("parameters of a reason", 8)])
        );
    }

    #[test]
    fn the_keys_of_the_host_are_those_of_its_dictionary() {
        let host = include_str!("../../../../../crates/host/i18n/en.json");
        let mut keys = BTreeSet::new();
        let words: Value = serde_json::from_str(host).expect("a dictionary");
        gather(String::new(), &words, &mut keys);
        keys.retain(|key| key.starts_with("host.error."));
        assert_eq!(keys, BTreeSet::from(OF_THE_HOST.map(str::to_owned)));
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
        let mut sieve = Sieve::new(&Kernel);
        sieve.volumes(&mut volumes);
        sieve.images(&mut images);
        sieve.usage(&mut usage);
        assert_eq!((volumes.len(), usage.layers), (LIST, MOST));
        assert_eq!((images[0].size, images[0].used_by.len()), (0, 8));
        assert_eq!(images[0].used_by[0].len(), NAME_BYTES);
        assert_eq!(
            sieve.losses.dropped,
            BTreeMap::from([("volumes", 2), ("users of an image", 992)])
        );
        let mut sieve = Sieve {
            longest: NAME_BYTES,
            ..Sieve::new(&Kernel)
        };
        let mut users = vec!["a".to_owned(); INNER];
        sieve.users("users of an image", &mut users, INNER);
        assert_eq!(users.len(), 8);
    }
}
