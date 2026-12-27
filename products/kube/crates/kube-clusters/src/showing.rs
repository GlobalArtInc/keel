use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel_kube_client::{Namespace, Scope};

use crate::access::Granted;
use crate::cluster;
use crate::object_place::{Gate, Sought, chosen_cluster};
use crate::poll::is_system;

pub const NAMESPACES_PARAM: &str = "namespaces";
pub(crate) const MOST: usize = 50;
pub const LONGEST: usize = MOST * 64;
const EVERYTHING: &str = "*";
const ERROR: &str = "kube.object.error.namespaces";
const COUNT: &str = "kube.object.showing.count";
const COUNT_OF: &str = "kube.object.showing.count_of";
const NOTHING: &str = "kube.object.showing.nothing";
const NOTHING_AND: &str = "kube.object.showing.nothing_and";
const NOTHING_MORE: &str = "kube.object.showing.nothing_more";
const NAMED: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Showing {
    #[default]
    Ordinary,
    Everything,
    Named(BTreeSet<Namespace>),
}

impl Showing {
    fn parse(given: &str) -> Option<Self> {
        if given == EVERYTHING {
            return Some(Self::Everything);
        }
        let mut names = BTreeSet::new();
        for name in given.split(',') {
            let is_new = names.insert(Namespace::parse(name).ok()?);
            if !is_new || names.len() > MOST {
                return None;
            }
        }
        Some(Self::Named(names))
    }

    pub fn of_scope(scope: &Map<String, Value>) -> Result<Self> {
        let given = match scope.get(NAMESPACES_PARAM) {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(given) => given,
        };
        chosen_cluster(scope)?;
        given
            .as_str()
            .and_then(Self::parse)
            .ok_or_else(|| refused(&format!("scope.{NAMESPACES_PARAM}")))
    }

    pub fn of_param(given: Option<&str>) -> Result<Self> {
        given.map_or_else(
            || Ok(Self::default()),
            |given| Self::parse(given).ok_or_else(|| refused(NAMESPACES_PARAM)),
        )
    }

    pub fn names(&self) -> Option<&BTreeSet<Namespace>> {
        match self {
            Self::Ordinary | Self::Everything => None,
            Self::Named(names) => Some(names),
        }
    }

    pub fn scope(&self) -> Scope {
        self.names()
            .map_or(Scope::All, |names| Scope::Named(names.clone()))
    }

    pub(crate) fn shows_problem(&self, namespace: Option<&Namespace>) -> bool {
        self.names()
            .zip(namespace)
            .is_none_or(|(names, namespace)| names.contains(namespace))
    }

    pub fn hides_system(&self) -> bool {
        *self == Self::Ordinary
    }

    pub(crate) fn shows(&self, namespace: &str) -> bool {
        match self {
            Self::Ordinary => !is_system(namespace),
            Self::Everything => true,
            Self::Named(names) => names.iter().any(|name| name.as_str() == namespace),
        }
    }

    fn count_in(&self, readable: &Scope) -> Option<usize> {
        let names = self.names()?;
        Some(names.iter().filter(|name| readable.covers(name)).count())
    }

    pub(crate) fn told<'k>(
        &self,
        gate: &Gate,
        kind: impl Into<Sought<'k>>,
        is_empty: bool,
        texts: &dyn Texts,
        lang: &str,
    ) -> Option<String> {
        let names = self.names()?;
        let kind: Sought<'_> = kind.into();
        let readable = gate.within(kind).ok()?;
        if let Err(refusal) = gate.list(kind, names) {
            let [_, text] = refusal.words(texts, lang);
            return Some(text);
        }
        let count = self.count_in(&readable)?;
        if is_empty && count == names.len() {
            return Some(nothing(names, texts, lang));
        }
        let (key, params) = match existing(gate.row(), &readable) {
            Some(total) => (COUNT_OF, json!({ "count": count, "total": total })),
            None => (COUNT, json!({ "count": count })),
        };
        Some(said(key, &params, texts, lang))
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeNamespacesShown")]
pub struct NamespacesView {
    shown: Option<usize>,
    read: Option<i32>,
    total: Option<i32>,
}

impl NamespacesView {
    pub(crate) fn of(row: &cluster::Model, showing: &Showing) -> Self {
        Self {
            shown: Granted::stored(row)
                .ok()
                .and_then(|granted| showing.count_in(&granted.reading())),
            read: row.namespaces_read,
            total: row.namespaces_total,
        }
    }

    pub fn of_secrets(gate: &Gate, showing: &Showing) -> Self {
        let readable = gate.secrets().ok();
        Self {
            shown: readable.and_then(|readable| showing.count_in(&readable)),
            read: gate.row().namespaces_read,
            total: gate.row().namespaces_total,
        }
    }
}

fn existing(row: &cluster::Model, readable: &Scope) -> Option<usize> {
    let Scope::Named(named) = Granted::stored(row).ok()?.reading() else {
        return None;
    };
    row.namespaces_total?;
    let found = usize::try_from(row.namespaces_read?).ok()?;
    match readable {
        Scope::Named(names) if found == named.len() => Some(names.len()),
        Scope::All | Scope::Named(_) | Scope::Except(_) => None,
    }
}

fn nothing(names: &BTreeSet<Namespace>, texts: &dyn Texts, lang: &str) -> String {
    let names: Vec<&str> = names.iter().map(Namespace::as_str).collect();
    let (key, params) = match names.as_slice() {
        [only] => (NOTHING, json!({ "name": only })),
        [others @ .., last] if names.len() <= NAMED => (
            NOTHING_AND,
            json!({ "names": others.join(", "), "last": last }),
        ),
        all => {
            let shown = all.len().min(NAMED);
            let params = json!({ "names": all[..shown].join(", "), "more": all.len() - shown });
            (NOTHING_MORE, params)
        }
    };
    said(key, &params, texts, lang)
}

fn refused(field: &str) -> KeelError {
    KeelError::validation(ERROR).field(field).param("max", MOST)
}

fn said(key: &str, params: &Value, texts: &dyn Texts, lang: &str) -> String {
    texts
        .text(lang, key, params)
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn many(count: usize) -> String {
        let names: Vec<String> = (0..count).map(|number| format!("n{number}")).collect();
        names.join(",")
    }

    #[test]
    fn a_showing_is_nothing_everything_or_up_to_fifty_names_given_once() {
        let named = |names: &[&str]| {
            let named = names.iter().map(|name| Namespace::parse(name));
            Showing::Named(named.collect::<Result<_, _>>().expect("the names"))
        };
        assert_eq!(Showing::of_param(None).ok(), Some(Showing::Ordinary));
        for (given, expected) in [
            ("*", Showing::Everything),
            ("shop", named(&["shop"])),
            ("shop,kube-system", named(&["kube-system", "shop"])),
        ] {
            assert_eq!(Showing::parse(given), Some(expected), "{given}");
        }
        assert!(Showing::parse(&many(MOST)).is_some());
        let over = many(MOST + 1);
        for wrong in [
            "",
            ",",
            "shop,",
            "shop,shop",
            "shop, data",
            "Shop",
            "*,shop",
            "shop/data",
            &over,
        ] {
            let error = Showing::of_param(Some(wrong)).expect_err(wrong);
            assert_eq!(error.key(), ERROR, "{wrong}");
            assert_eq!(error.field_path(), Some(NAMESPACES_PARAM), "{wrong}");
        }
    }

    #[test]
    fn a_showing_in_a_list_is_a_text_beside_a_cluster() {
        let of = |scope: Value| {
            let scope = scope.as_object().cloned().unwrap_or_default();
            Showing::of_scope(&scope).map_err(|error| error.field_path().map(str::to_owned))
        };
        let field = |name: &str| Err(Some(name.to_owned()));
        assert_eq!(of(json!({})), Ok(Showing::Ordinary));
        assert_eq!(of(json!({ "namespaces": null })), Ok(Showing::Ordinary));
        assert_eq!(of(json!({ "namespaces": "shop" })), field("scope.cluster"));
        let with = |given: Value| of(json!({ "cluster": "a", "namespaces": given }));
        assert_eq!(with(json!("*")), Ok(Showing::Everything));
        for wrong in [json!(["shop"]), json!(7), json!("")] {
            assert_eq!(with(wrong), field("scope.namespaces"));
        }
    }
}
