use keel_sdk::KeelError;
use keel_types::descriptor::KeelAttrs;
use keel_types::{Descriptor, ErrorCode, FieldError, FileAttrs, Kind, Level};
use serde_json::{Map, Value};

use super::schema::{Node, Step, Tree, push_index, push_segment, reaches};

pub const MASK: &str = "***";
const LOGIN_MASK: &str = "***@";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Veil {
    Whole,
    Login,
}

impl Veil {
    fn cover(self, value: &mut Value) {
        let covered = match (self, value.as_str()) {
            (Veil::Login, Some(address)) => bared(address),
            _ => None,
        };
        *value = Value::String(covered.unwrap_or_else(|| MASK.to_owned()));
    }
}

fn bared(address: &str) -> Option<String> {
    let (scheme, rest) = address.trim().split_once("://")?;
    let is_odd = |sign: char| sign.is_control() || sign.is_whitespace();
    if !is_scheme(scheme) || rest.contains(is_odd) {
        return None;
    }
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let (authority, place) = rest.split_at(end);
    let (login, host) = authority
        .rsplit_once('@')
        .map_or(("", authority), |(_, host)| (LOGIN_MASK, host));
    if !is_host(host) || is_scheme_again(host) {
        return None;
    }
    let (path, tail) = place
        .find(['?', '#'])
        .map_or((place, ""), |at| place.split_at(at));
    let (sign, hidden) = match tail.chars().next() {
        Some('?') => ("?", MASK),
        Some(_) => ("#", MASK),
        None => ("", ""),
    };
    Some(format!("{scheme}://{login}{host}{path}{sign}{hidden}"))
}

fn is_scheme(text: &str) -> bool {
    text.starts_with(|sign: char| sign.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|sign| sign.is_ascii_alphanumeric() || matches!(sign, b'+' | b'-' | b'.'))
}

fn is_scheme_again(host: &str) -> bool {
    let name = host.split_once(':').map_or(host, |(name, _)| name);
    ["http", "https"]
        .iter()
        .any(|scheme| name.eq_ignore_ascii_case(scheme))
}

fn is_host(text: &str) -> bool {
    let start = text.rfind(']').map_or(0, |end| end + 1);
    let (name, port) = match text[start..].split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (&text[start..], None),
    };
    let is_port = |port: &str| !port.is_empty() && port.bytes().all(|sign| sign.is_ascii_digit());
    (start > 0 || !name.is_empty()) && port.is_none_or(is_port)
}

pub fn describes_row(result: &Value, key: &str) -> bool {
    reaches(
        result,
        &[Step::Member("data"), Step::Items, Step::Member(key)],
    )
}

pub fn describes_band_row(result: &Value, band: &str, key: &str) -> bool {
    reaches(
        result,
        &[
            Step::Member("bands"),
            Step::Entry(band),
            Step::Items,
            Step::Member(key),
        ],
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan(Tree);

impl Plan {
    pub fn of_params(descriptor: &Descriptor) -> Self {
        Self(Tree::of(descriptor.params.as_value()))
    }

    pub fn of_schema(schema: &Value) -> Self {
        Self(Tree::of(schema))
    }

    pub fn of_result(descriptor: &Descriptor) -> Self {
        let mut tree = Tree::of(descriptor.result.as_value());
        if descriptor.kind == Kind::List
            && let Some(ui) = &descriptor.ui
        {
            for column in &ui.columns {
                if let Some(level) = column.access.as_ref().and_then(|access| access.level) {
                    let data = tree.fields.entry("data".to_owned()).or_default();
                    let row = data.nested.items.get_or_insert_default();
                    let node = row.fields.entry(column.key.clone()).or_default();
                    node.attrs.level =
                        Some(node.attrs.level.map_or(level, |known| known.max(level)));
                }
            }
        }
        Self(tree)
    }

    pub fn forbidden(&self, level: Level, params: &Value) -> Result<(), KeelError> {
        self.refuse(&|attrs| above(attrs, level), params)
    }

    pub fn refuse(
        &self,
        hidden: &dyn Fn(&KeelAttrs) -> bool,
        params: &Value,
    ) -> Result<(), KeelError> {
        let mut paths = Vec::new();
        collect_forbidden(&self.0, hidden, params, &mut String::new(), &mut paths);
        if paths.is_empty() {
            return Ok(());
        }
        Err(
            KeelError::new(ErrorCode::ForbiddenField).fields(paths.into_iter().map(|path| {
                FieldError {
                    path,
                    code: None,
                    key: None,
                    params: Map::new(),
                }
            })),
        )
    }

    pub fn strip(&self, level: Level, value: &mut Value) {
        self.cut(&|attrs| above(attrs, level), value);
    }

    pub fn cut(&self, hidden: &dyn Fn(&KeelAttrs) -> bool, value: &mut Value) {
        cut(&self.0, hidden, value);
    }

    pub fn mask(&self, value: &mut Value) {
        mask(&self.0, value, &|node| {
            node.attrs.secret.then_some(Veil::Whole)
        });
    }

    pub fn mask_sent(&self, value: &mut Value) {
        mask(&self.0, value, &|node| {
            if node.attrs.secret {
                Some(Veil::Whole)
            } else {
                node.address.then_some(Veil::Login)
            }
        });
    }

    pub fn mask_once(&self, value: &mut Value) {
        mask(&self.0, value, &|node| {
            node.attrs.once.then_some(Veil::Whole)
        });
    }

    pub fn secret_fields(&self) -> Vec<String> {
        self.fields(&|node| node.attrs.secret)
    }

    pub fn required_component_fields(&self) -> Vec<String> {
        self.fields(&|node| node.required && node.attrs.component.is_some())
    }

    fn fields(&self, wanted: &dyn Fn(&Node) -> bool) -> Vec<String> {
        let mut paths = Vec::new();
        collect(&self.0, wanted, &mut String::new(), &mut paths);
        paths
    }

    pub fn visible(&self, name: &str, level: Level) -> bool {
        self.shows(name, &|attrs| above(attrs, level))
    }

    pub fn shows(&self, name: &str, hidden: &dyn Fn(&KeelAttrs) -> bool) -> bool {
        self.0
            .fields
            .get(name)
            .is_none_or(|node| !hidden(&node.attrs))
    }

    pub fn file_fields(&self) -> Vec<(String, FileAttrs)> {
        self.0
            .fields
            .iter()
            .filter_map(|(name, node)| node.attrs.file.clone().map(|file| (name.clone(), file)))
            .collect()
    }

    pub fn is_secret(&self, name: &str) -> bool {
        self.0
            .fields
            .get(name)
            .is_some_and(|node| node.attrs.secret)
    }

    pub fn is_base64(&self, name: &str) -> bool {
        self.0.fields.get(name).is_some_and(|node| node.base64)
    }

    pub fn row_visible(&self, key: &str, level: Level) -> bool {
        self.row_field(key)
            .and_then(|node| node.attrs.level)
            .is_none_or(|required| level >= required)
    }

    fn row_field(&self, key: &str) -> Option<&Node> {
        self.0
            .fields
            .get("data")
            .and_then(|data| data.nested.items.as_deref())
            .and_then(|row| row.fields.get(key))
    }
}

fn above(attrs: &KeelAttrs, level: Level) -> bool {
    attrs.level.is_some_and(|required| level < required)
}

fn cut(tree: &Tree, hidden: &dyn Fn(&KeelAttrs) -> bool, value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|name, _| {
                tree.fields
                    .get(name)
                    .is_none_or(|node| !hidden(&node.attrs))
            });
            for (name, nested) in object.iter_mut() {
                if let Some(node) = tree.fields.get(name) {
                    cut(&node.nested, hidden, nested);
                }
            }
        }
        Value::Array(items) => {
            if let Some(nested) = &tree.items {
                for item in items {
                    cut(nested, hidden, item);
                }
            }
        }
        _ => {}
    }
}

fn mask(tree: &Tree, value: &mut Value, veil: &dyn Fn(&Node) -> Option<Veil>) {
    let shaped = match value {
        Value::Null => true,
        Value::Object(object) => {
            for (name, nested) in object.iter_mut() {
                if let Some(node) = tree.fields.get(name) {
                    match veil(node) {
                        Some(veil) if !nested.is_null() => veil.cover(nested),
                        _ => mask(&node.nested, nested, veil),
                    }
                }
            }
            !tree.fields.is_empty()
        }
        Value::Array(items) => {
            if let Some(nested) = &tree.items {
                for item in items {
                    mask(nested, item, veil);
                }
            }
            tree.items.is_some()
        }
        _ => false,
    };
    if !shaped && holds(tree, veil) {
        *value = Value::String(MASK.to_owned());
    }
}

fn holds(tree: &Tree, veil: &dyn Fn(&Node) -> Option<Veil>) -> bool {
    tree.fields
        .values()
        .any(|node| veil(node).is_some() || holds(&node.nested, veil))
        || tree
            .items
            .as_deref()
            .is_some_and(|nested| holds(nested, veil))
}

fn collect(tree: &Tree, wanted: &dyn Fn(&Node) -> bool, path: &mut String, into: &mut Vec<String>) {
    for (name, node) in &tree.fields {
        let start = path.len();
        push_segment(path, name);
        if wanted(node) {
            into.push(path.clone());
        } else {
            collect(&node.nested, wanted, path, into);
        }
        path.truncate(start);
    }
    if let Some(items) = &tree.items {
        let start = path.len();
        path.push_str("[]");
        collect(items, wanted, path, into);
        path.truncate(start);
    }
}

fn collect_forbidden(
    tree: &Tree,
    hidden: &dyn Fn(&KeelAttrs) -> bool,
    value: &Value,
    path: &mut String,
    into: &mut Vec<String>,
) {
    match value {
        Value::Object(object) => {
            for (name, nested) in object {
                let Some(node) = tree.fields.get(name) else {
                    continue;
                };
                let start = path.len();
                push_segment(path, name);
                if hidden(&node.attrs) {
                    if !nested.is_null() {
                        into.push(path.clone());
                    }
                } else {
                    collect_forbidden(&node.nested, hidden, nested, path, into);
                }
                path.truncate(start);
            }
        }
        Value::Array(items) => {
            if let Some(nested) = &tree.items {
                for (index, item) in items.iter().enumerate() {
                    let start = path.len();
                    push_index(path, index);
                    collect_forbidden(nested, hidden, item, path, into);
                    path.truncate(start);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::prelude::*;
    use keel_sdk::serde::de::DeserializeOwned;
    use keel_types::ColumnType;

    use super::*;

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Edit {
        title: String,
        #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
        account: Option<Id>,
        #[schemars(extend("x-keel" = json!({ "secret": true })))]
        password: Option<Secret>,
        tags: Vec<Tag>,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Tag {
        name: String,
        #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
        weight: u32,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Row {
        id: Id,
        title: String,
        account_id: String,
        #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
        note: String,
        #[schemars(extend("x-keel" = json!({ "once": true })))]
        receipt: Option<String>,
    }

    fn form() -> Descriptor {
        function::<Edit, Row>("t.item.edit")
            .kind(Kind::Form)
            .level(Level::User)
            .unowned()
            .handler(|_: Call<Edit>| async { unreachable!() })
            .descriptor()
            .unwrap()
    }

    fn list() -> Descriptor {
        function::<ListQuery, Page<Row>>("t.item.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("t.item.list.title")
                .column(Column::new("title", ColumnType::Text))
                .column(Column::new("account_id", ColumnType::Text).level(Level::Reseller)))
            .handler(|_: Call<ListQuery>| async { unreachable!() })
            .descriptor()
            .unwrap()
    }

    #[test]
    fn fields_above_the_level_are_refused_on_input_with_their_paths() {
        let plan = Plan::of_params(&form());
        let params = json!({
            "title": "x", "account": "01J8A0000000000000000000A1",
            "tags": [ { "name": "a" }, { "name": "b", "weight": 2 } ]
        });
        let error = plan.forbidden(Level::User, &params).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ForbiddenField);
        let wire = error.to_call_error();
        let paths: Vec<&str> = wire.fields.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["account", "tags[1].weight"]);
        plan.forbidden(Level::Admin, &params).unwrap();
        plan.forbidden(Level::User, &json!({ "title": "x", "account": null }))
            .unwrap();
        plan.forbidden(Level::User, &json!({ "title": "x", "unknown": 1 }))
            .unwrap();
    }

    #[test]
    fn fields_above_the_level_are_cut_from_results_including_list_rows_and_columns() {
        let plan = Plan::of_result(&list());
        let mut page = json!({
            "data": [ { "id": "01J8A0000000000000000000A1", "title": "x", "account_id": "a", "note": "n" } ],
            "total": 1, "totals": null
        });
        plan.strip(Level::User, &mut page);
        assert_eq!(
            page["data"][0],
            json!({ "id": "01J8A0000000000000000000A1", "title": "x" })
        );
        let mut page =
            json!({ "data": [ { "title": "x", "account_id": "a", "note": "n" } ], "total": 1 });
        plan.strip(Level::Reseller, &mut page);
        assert_eq!(page["data"][0], json!({ "title": "x", "account_id": "a" }));
        let mut page =
            json!({ "data": [ { "title": "x", "account_id": "a", "note": "n" } ], "total": 1 });
        plan.strip(Level::Admin, &mut page);
        assert_eq!(page["data"][0]["note"], json!("n"));

        let plan = Plan::of_result(&form());
        let mut row = json!({ "id": "01J8A0000000000000000000A1", "title": "x", "note": "n" });
        plan.strip(Level::User, &mut row);
        assert_eq!(
            row,
            json!({ "id": "01J8A0000000000000000000A1", "title": "x" })
        );
    }

    #[test]
    fn secret_fields_are_masked_and_empty_plans_are_cheap() {
        let plan = Plan::of_params(&form());
        let mut params = json!({ "title": "x", "password": "hunter2", "tags": [] });
        plan.mask(&mut params);
        assert_eq!(params["password"], json!(MASK));
        assert_eq!(params["title"], json!("x"));
        let mut absent = json!({ "title": "x", "password": null });
        plan.mask(&mut absent);
        assert_eq!(absent["password"], Value::Null);
        assert_eq!(Plan::of_params(&list()), Plan::default());
        let mut scalar = json!(7);
        plan.strip(Level::Guest, &mut scalar);
        assert_eq!(scalar, json!(7));
    }

    #[test]
    fn a_value_of_the_wrong_shape_is_masked_whole_where_a_secret_is_declared_below_it() {
        let key = json!({ "type": "object", "properties": {
            "name": { "type": "string" },
            "secret": { "type": "string", "x-keel": { "secret": true } }
        } });
        let schema = json!({
            "$defs": { "Key": key, "Link": { "type": "object", "properties": {
                "next": { "$ref": "#/$defs/Link" }
            } } },
            "type": "object",
            "properties": {
                "key": { "anyOf": [ { "$ref": "#/$defs/Key" }, { "type": "null" } ] },
                "keys": { "type": "array", "items": { "$ref": "#/$defs/Key" } },
                "plain": { "type": "object", "properties": { "name": { "type": "string" } } },
                "link": { "$ref": "#/$defs/Link" }
            }
        });
        let plan = Plan::of_schema(&schema);
        for (sent, kept) in [
            (json!("x"), json!(MASK)),
            (json!([{ "key": { "secret": "x" } }]), json!(MASK)),
            (json!(null), json!(null)),
            (json!({ "key": "x" }), json!({ "key": MASK })),
            (json!({ "key": 7 }), json!({ "key": MASK })),
            (
                json!({ "key": [{ "secret": "x" }] }),
                json!({ "key": MASK }),
            ),
            (json!({ "key": null }), json!({ "key": null })),
            (
                json!({ "key": { "name": "n", "secret": "x" } }),
                json!({ "key": { "name": "n", "secret": MASK } }),
            ),
            (
                json!({ "keys": { "secret": "x" } }),
                json!({ "keys": MASK }),
            ),
            (
                json!({ "keys": ["x", null, { "name": "n", "secret": "x" }] }),
                json!({ "keys": [MASK, null, { "name": "n", "secret": MASK }] }),
            ),
            (
                json!({ "plain": "x", "link": ["x"], "other": "x" }),
                json!({ "plain": "x", "link": ["x"], "other": "x" }),
            ),
        ] {
            let mut masked = sent.clone();
            plan.mask(&mut masked);
            assert_eq!(masked, kept, "{sent}");
            let mut once = sent.clone();
            plan.mask_once(&mut once);
            assert_eq!(once, sent);
        }

        let row = Plan::of_schema(&schema["$defs"]["Key"]).0;
        let either = Plan(Tree {
            items: Some(Box::new(row.clone())),
            ..row
        });
        for (sent, kept) in [
            (json!({ "secret": "x" }), json!({ "secret": MASK })),
            (json!([{ "secret": "x" }]), json!([{ "secret": MASK }])),
            (json!("x"), json!(MASK)),
        ] {
            let mut masked = sent.clone();
            either.mask(&mut masked);
            assert_eq!(masked, kept, "{sent}");
        }
    }

    #[test]
    fn the_login_inside_an_address_is_masked_in_what_was_sent_and_only_there() {
        let plan = Plan::of_schema(&json!({ "type": "object", "properties": {
            "url": { "type": "string", "format": "uri" },
            "note": { "type": "string" }
        } }));
        for (sent, kept) in [
            ("https://ci:key@a.org/x", "https://***@a.org/x"),
            ("https://ci@a.org:8443", "https://***@a.org:8443"),
            ("https://ci:k@y@a.org", "https://***@a.org"),
            (" HTTPS://ci:key@[::1]:443/", "HTTPS://***@[::1]:443/"),
            ("https://a.org/x", "https://a.org/x"),
            ("https://evil.org/@a.org/x", "https://evil.org/@a.org/x"),
            ("https://evil.org\\@a.org/x", "https://evil.org\\@a.org/x"),
            ("https://a.org/x?to=a@b.org#y", "https://a.org/x?***"),
            ("https://a.org?token=key", "https://a.org?***"),
            ("https://a.org/x#key", "https://a.org/x#***"),
            ("https://ci:k/y@a.org", MASK),
            ("https:///ci:key@a.org", MASK),
            ("https://https://ci:key@a.org", MASK),
            ("https://https/ci:key@a.org", MASK),
            ("https://HTTP/ci:key@a.org", MASK),
            ("https://http:443/ci:key@a.org", MASK),
            ("https://https.a.org/x", "https://https.a.org/x"),
            ("https://ci:key@a.org:/x", MASK),
            ("https://[::1]:/x", MASK),
            ("https:/ci:key@a.org", MASK),
            ("https:\\\\ci:key@a.org", MASK),
            ("https://\t/ci:key@a.org", MASK),
            ("ci:key@a.org", MASK),
            ("a.org/x", MASK),
        ] {
            let sent = json!({ "url": sent, "note": "a@b.org" });
            let mut masked = sent.clone();
            plan.mask_sent(&mut masked);
            assert_eq!(masked, json!({ "url": kept, "note": "a@b.org" }), "{sent}");
            let mut answered = sent.clone();
            plan.mask(&mut answered);
            assert_eq!(answered, sent);
        }
        for (sent, kept) in [
            (
                json!({ "url": ["https://ci:key@a.org"] }),
                json!({ "url": MASK }),
            ),
            (json!({ "url": null }), json!({ "url": null })),
            (json!("https://ci:key@a.org"), json!(MASK)),
        ] {
            let mut masked = sent.clone();
            plan.mask_sent(&mut masked);
            assert_eq!(masked, kept, "{sent}");
        }
    }

    #[test]
    fn the_secret_fields_of_a_plan_are_listed_by_path() {
        assert_eq!(Plan::of_params(&form()).secret_fields(), ["password"]);
        assert!(Plan::of_result(&list()).secret_fields().is_empty());
    }

    #[test]
    fn once_fields_survive_the_wire_mask_and_fall_to_the_stored_one() {
        let plan = Plan::of_result(&form());
        let mut row = json!({ "id": "01J8A0000000000000000000A1", "title": "x", "receipt": "r-1" });
        plan.mask(&mut row);
        assert_eq!(row["receipt"], json!("r-1"));
        plan.mask_once(&mut row);
        assert_eq!(row["receipt"], json!(MASK));
        assert_eq!(row["title"], json!("x"));
        let mut page = json!({ "data": [ { "title": "x", "receipt": "r-2" } ], "total": 1 });
        Plan::of_result(&list()).mask_once(&mut page);
        assert_eq!(page["data"][0]["receipt"], json!(MASK));
        let mut absent = json!({ "title": "x", "receipt": null });
        plan.mask_once(&mut absent);
        assert_eq!(absent["receipt"], Value::Null);
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(tag = "kind", rename_all = "lowercase")]
    enum Shape {
        Zone { serial: u32 },
        Host { address: String },
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Shaped {
        id: String,
        #[serde(flatten)]
        shape: Shape,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Banded {
        bands: std::collections::BTreeMap<String, Vec<Shaped>>,
    }

    fn levelled<T>(key: &str) -> Descriptor
    where
        T: Serialize + DeserializeOwned + JsonSchema + Send + 'static,
    {
        function::<ListQuery, Page<T>>("t.shape.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("t.shape.list.title")
                .column(Column::new(key, ColumnType::Text).level(Level::Admin)))
            .handler(|_: Call<ListQuery>| async { unreachable!() })
            .descriptor()
            .unwrap()
    }

    fn assert_cut_from_rows(descriptor: &Descriptor, key: &str) {
        let mut page = json!({ "data": [ { "id": "a", key: "secret" } ], "total": 1 });
        Plan::of_result(descriptor).strip(Level::User, &mut page);
        assert_eq!(page["data"][0], json!({ "id": "a" }));
    }

    #[test]
    fn a_row_is_described_by_any_branch_of_an_enum_and_its_levelled_column_is_cut() {
        for descriptor in [levelled::<Shaped>("address"), levelled::<Shape>("address")] {
            let result = descriptor.result.as_value();
            assert!(describes_row(result, "address"), "{result}");
            assert!(describes_row(result, "serial"), "{result}");
            assert!(!describes_row(result, "ghost"), "{result}");
            assert_cut_from_rows(&descriptor, "address");
        }
    }

    #[test]
    fn a_column_is_cut_from_rows_whose_schema_gives_the_stripping_nothing() {
        let mut descriptor = levelled::<Shape>("address");
        descriptor.result = json!({
            "type": "object",
            "properties": { "data": { "type": "array", "items": {
                "properties": {},
                "oneOf": [ { "properties": { "address": {} } } ]
            } } }
        })
        .try_into()
        .unwrap();
        assert!(describes_row(descriptor.result.as_value(), "address"));
        assert_cut_from_rows(&descriptor, "address");
    }

    #[test]
    fn a_band_row_is_described_when_the_bands_are_a_map() {
        let schema = keel_sdk::schemars::schema_for!(Banded);
        let result = schema.as_value();
        assert!(describes_band_row(result, "totals", "id"), "{result}");
        assert!(describes_band_row(result, "totals", "address"), "{result}");
        assert!(!describes_band_row(result, "totals", "ghost"), "{result}");
        assert!(!describes_row(result, "id"), "{result}");
    }
}
