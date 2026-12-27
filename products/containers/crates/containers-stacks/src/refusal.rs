use std::collections::BTreeMap;

use keel::prelude::*;
use keel_containers_compose::{REFUSAL_LIMIT, Refusal, Stack};

const OTHER_NAME: &str = "containers.stack.refusal.other_name";
pub(crate) const FILE_NAME: &str = "containers.stack.refusal.file_name";
pub(crate) const PORT_AUTO: &str = "containers.stack.refusal.port_auto";
pub(crate) const PORT_CLOSED: &str = "containers.stack.refusal.port_closed";
pub(crate) const PORT_OUTSIDE: &str = "containers.stack.refusal.port_outside";
pub(crate) const SECRET_PLACE: &str = "containers.stack.refusal.secret_place";
pub(crate) const SERVER_FOLDER: &str = "containers.stack.refusal.server_folder";
pub(crate) const SERVICE_LARGE: &str = "containers.stack.refusal.service_large";
pub(crate) const TOO_SMALL: &str = "containers.stack.refusal.too_small";
pub(crate) const USER_NAME: &str = "containers.stack.refusal.user_name";
pub(crate) const VALUE: &str = "containers.stack.refusal.value";
const SECRET_IN_TEXT: &str = "containers.compose.secret_in_text";
const UNKNOWN_VARIABLE: &str = "containers.compose.unknown_variable";
const REQUIRED_VARIABLE: &str = "containers.compose.required_variable";
const MISSING_FILE: &str = "containers.compose.missing_file";
const WITHOUT: &[(&str, &str, &str)] = &[
    (
        "containers.compose.ambiguous_value",
        "value",
        "containers.stack.refusal.ambiguous_value",
    ),
    (
        "containers.compose.bad_substitution",
        "near",
        "containers.stack.refusal.bad_substitution",
    ),
    (
        "containers.compose.repeated_key",
        "key",
        "containers.stack.refusal.repeated_key",
    ),
    (
        REQUIRED_VARIABLE,
        "name",
        "containers.stack.refusal.required_variable",
    ),
    (
        "containers.compose.too_long",
        "field",
        "containers.stack.refusal.too_long",
    ),
    (
        "containers.compose.unknown_key",
        "similar",
        "containers.stack.refusal.unknown_key",
    ),
    (
        UNKNOWN_VARIABLE,
        "name",
        "containers.stack.refusal.unknown_variable",
    ),
];

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackRefusal",
    rename_all = "camelCase"
)]
pub(crate) struct Refused {
    file: Option<String>,
    line: usize,
    column: usize,
    key: &'static str,
    params: BTreeMap<&'static str, String>,
}

impl Refused {
    fn of(refusal: Refusal) -> Self {
        let key = WITHOUT
            .iter()
            .find(|(key, needed, _)| *key == refusal.key && !refusal.params.contains_key(needed))
            .map_or(refusal.key, |(_, _, without)| *without);
        Self {
            file: refusal.file,
            line: refusal.line,
            column: refusal.column,
            key,
            params: refusal.params,
        }
    }

    pub(crate) fn own(
        line: usize,
        key: &'static str,
        params: impl IntoIterator<Item = (&'static str, String)>,
    ) -> Self {
        Self {
            file: None,
            line,
            column: 1,
            key,
            params: params.into_iter().collect(),
        }
    }

    pub(crate) fn place(&self) -> (Option<String>, usize, usize) {
        (self.file.clone(), self.line, self.column)
    }

    pub(crate) fn unsaved(&self) -> Option<KeelError> {
        if self.key != SECRET_IN_TEXT {
            return None;
        }
        let error = KeelError::validation(self.key)
            .field("file")
            .param("line", self.line)
            .param("column", self.column);
        let params = self.params.iter();
        Some(params.fold(error, |error, (name, value)| {
            error.param(*name, value.as_str())
        }))
    }

    pub(crate) fn other_name(stack: &Stack, name: &str) -> Self {
        let (line, column) = stack.name_at.map_or((1, 1), |at| (at.line, at.column));
        Self {
            file: None,
            line,
            column,
            key: OTHER_NAME,
            params: BTreeMap::from([("given", stack.name.clone()), ("name", name.to_owned())]),
        }
    }
}

#[derive(Default)]
pub(crate) struct Refusals {
    pub(crate) list: Vec<Refused>,
    pub(crate) variables: Vec<String>,
    pub(crate) files: Vec<String>,
}

impl Refusals {
    pub(crate) fn add(&mut self, own: Vec<Refused>) {
        let room = REFUSAL_LIMIT.saturating_sub(self.list.len());
        self.list.extend(own.into_iter().take(room));
        self.list.sort_by_cached_key(Refused::place);
    }
}

pub(crate) fn told(refusals: Vec<Refusal>) -> Refusals {
    let named = |keys: &[&str]| -> Vec<String> {
        let mut names: Vec<String> = refusals
            .iter()
            .filter(|refusal| keys.contains(&refusal.key))
            .filter_map(|refusal| refusal.params.get("name").cloned())
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let variables = named(&[UNKNOWN_VARIABLE, REQUIRED_VARIABLE]);
    let files = named(&[MISSING_FILE]);
    Refusals {
        list: refusals.into_iter().map(Refused::of).collect(),
        variables,
        files,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use keel::sdk::serde_json;
    use keel_containers_compose::{Input, KEYS, NOTE_KEYS, StoredFile, read};

    use super::*;

    const EN: &str = include_str!("../i18n/en.json");
    const RU: &str = include_str!("../i18n/ru.json");
    const OWN: &[&str] = &[
        FILE_NAME,
        PORT_AUTO,
        PORT_CLOSED,
        PORT_OUTSIDE,
        SECRET_PLACE,
        SERVER_FOLDER,
        SERVICE_LARGE,
        TOO_SMALL,
        USER_NAME,
        VALUE,
        "containers.stack.error.address",
        "containers.stack.error.applied",
        "containers.stack.error.changed",
        "containers.stack.error.foreign",
        "containers.stack.error.no_address",
        "containers.stack.error.not_applicable",
        "containers.stack.error.nothing_to_do",
        "containers.stack.error.opens",
        "containers.stack.error.plan_changed",
        "containers.stack.error.port_moves",
    ];

    fn message<'d>(dictionary: &'d Value, key: &str) -> &'d str {
        let found = key.split('.').try_fold(dictionary, |at, part| at.get(part));
        found
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("no words for {key}"))
    }

    fn places(message: &str) -> BTreeSet<&str> {
        message
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split('}').next())
            .collect()
    }

    fn refused(text: &str, files: &[StoredFile<'_>]) -> Vec<Refusal> {
        read(&Input {
            text,
            name: "shop",
            variables: &[],
            files,
            adopting: false,
        })
        .expect_err("refusals")
    }

    #[test]
    fn every_reason_and_note_of_the_reader_has_its_words_in_both_dictionaries() {
        let [en, ru]: [Value; 2] =
            [EN, RU].map(|text| serde_json::from_str(text).expect("a dictionary"));
        let without = WITHOUT.iter().map(|(_, _, key)| key);
        for key in KEYS
            .iter()
            .chain(NOTE_KEYS)
            .chain(without)
            .chain([&OTHER_NAME])
            .chain(OWN)
        {
            let (en, ru) = (message(&en, key), message(&ru, key));
            assert!(!en.is_empty() && !ru.is_empty(), "{key}");
            assert_eq!(places(en), places(ru), "{key}");
        }
        for (key, needed, without) in WITHOUT {
            assert!(places(message(&en, key)).contains(needed), "{key}");
            assert!(!places(message(&en, without)).contains(needed), "{without}");
        }
    }

    #[test]
    fn the_words_of_a_refusal_ask_only_for_what_it_carries() {
        let en: Value = serde_json::from_str(EN).expect("a dictionary");
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../containers-compose/tests/files/refused");
        let mut refusals: Vec<Refusal> = std::fs::read_dir(folder)
            .expect("the refused files")
            .map(|entry| std::fs::read_to_string(entry.expect("an entry").path()).expect("a file"))
            .flat_map(|text| refused(&text, &[]))
            .collect();
        let secret = StoredFile {
            name: "app.env",
            content: b"A=1\nA=2\nB=${GONE}\nC=${GONE:?why}\nD=${\nE= # x\n",
            sha256: "",
            secret: true,
        };
        let text = "services:\n  a:\n    image: nginx:1\n    env_file: app.env\n    enviroment: {}\n    nonsense: {}\n";
        refusals.extend(refused(text, &[secret]));
        let told = told(refusals);
        assert!(told.list.len() > 100, "{}", told.list.len());
        let varied = told
            .list
            .iter()
            .filter(|refused| WITHOUT.iter().any(|(_, _, key)| *key == refused.key))
            .map(|refused| refused.key)
            .collect::<BTreeSet<_>>();
        assert_eq!(varied.len(), WITHOUT.len() - 1, "{varied:?}");
        for refused in told.list {
            for place in places(message(&en, refused.key)) {
                assert!(refused.params.contains_key(place), "{refused:?}");
            }
        }
    }
}
