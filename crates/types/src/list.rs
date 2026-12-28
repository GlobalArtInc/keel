use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DEFAULT_PAGE: u32 = 1;
pub const DEFAULT_PAGE_SIZE: u32 = 25;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ListQuery {
    pub page: u32,
    pub page_size: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub search: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<Sort>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<Filter>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub scope: Map<String, Value>,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            page: DEFAULT_PAGE,
            page_size: DEFAULT_PAGE_SIZE,
            search: String::new(),
            sort: None,
            filters: Vec::new(),
            scope: Map::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Sort {
    pub key: String,
    pub dir: SortDir,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Filter {
    pub key: String,
    #[serde(default, skip_serializing_if = "FilterOp::is_eq")]
    pub op: FilterOp,
    pub value: FilterValue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FilterOp {
    #[default]
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

impl FilterOp {
    pub fn is_eq(&self) -> bool {
        *self == FilterOp::Eq
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FilterValue {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NoticeTone {
    #[default]
    Warning,
    Info,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NoticeLink {
    pub label: String,
    pub screen: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Notice {
    pub tone: NoticeTone,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<NoticeLink>,
}

impl Notice {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            tone: NoticeTone::default(),
            title: title.into(),
            text: None,
            command: None,
            open: None,
        }
    }

    pub fn tone(mut self, tone: NoticeTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }

    pub fn open<I>(mut self, label: impl Into<String>, screen: impl Into<String>, params: I) -> Self
    where
        I: IntoIterator<Item = (String, Value)>,
    {
        self.open = Some(NoticeLink {
            label: label.into(),
            screen: screen.into(),
            params: params.into_iter().collect(),
            action: None,
        });
        self
    }

    pub fn run(
        mut self,
        label: impl Into<String>,
        list: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        self.open = Some(NoticeLink {
            label: label.into(),
            screen: list.into(),
            params: Map::new(),
            action: Some(action.into()),
        });
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PageColumnType {
    #[default]
    Text,
    Number,
    Boolean,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageColumn {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: PageColumnType,
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageColumns {
    pub before: Option<String>,
    pub items: Vec<PageColumn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Page_{T}")]
pub struct Page<T> {
    pub data: Vec<T>,
    pub total: u64,
    pub totals: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<Box<Notice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Box<PageColumns>>,
}

impl<T> Page<T> {
    pub fn new(data: Vec<T>, total: u64) -> Self {
        Self {
            data,
            total,
            totals: None,
            heading: None,
            notes: Vec::new(),
            footer: None,
            notice: None,
            columns: None,
        }
    }

    pub fn heading(mut self, heading: impl Into<String>) -> Self {
        self.heading = Some(heading.into());
        self
    }

    pub fn notes<I, S>(mut self, notes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.notes = notes.into_iter().map(Into::into).collect();
        self
    }

    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    pub fn notice(mut self, notice: Notice) -> Self {
        self.notice = Some(Box::new(notice));
        self
    }

    pub fn columns(mut self, columns: PageColumns) -> Self {
        self.columns = Some(Box::new(columns));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_empty_query_takes_the_defaults() {
        let query: ListQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(query, ListQuery::default());
        assert_eq!(query.page, 1);
        assert_eq!(query.page_size, 25);
        assert_eq!(
            serde_json::to_value(&query).unwrap(),
            json!({ "page": 1, "pageSize": 25 })
        );
    }

    #[test]
    fn filter_op_defaults_to_eq() {
        let filter: Filter =
            serde_json::from_value(json!({ "key": "type", "value": ["A", "AAAA"] })).unwrap();
        assert_eq!(filter.op, FilterOp::Eq);
        assert_eq!(
            filter.value,
            FilterValue::Many(vec!["A".into(), "AAAA".into()])
        );
        assert_eq!(
            serde_json::to_value(&filter).unwrap(),
            json!({ "key": "type", "value": ["A", "AAAA"] })
        );
        let filter: Filter =
            serde_json::from_value(json!({ "key": "ttl", "op": "gte", "value": "300" })).unwrap();
        assert_eq!(filter.op, FilterOp::Gte);
        assert_eq!(filter.value, FilterValue::One("300".into()));
    }

    #[test]
    fn unknown_sort_dir_filter_op_and_value_shape_fail_to_deserialise() {
        assert!(serde_json::from_value::<SortDir>(json!("ascending")).is_err());
        assert!(serde_json::from_value::<FilterOp>(json!("like")).is_err());
        assert!(serde_json::from_value::<Filter>(json!({ "key": "ttl", "value": 300 })).is_err());
    }

    #[test]
    fn page_schema_is_named_after_its_row_type() {
        #[derive(Serialize, schemars::JsonSchema)]
        struct ZoneRow {
            name: String,
        }
        let schema = schemars::schema_for!(Page<ZoneRow>);
        let value = schema.as_value();
        assert_eq!(value["title"], json!("Page_ZoneRow"));
        assert_eq!(
            value["properties"]["data"]["items"],
            json!({ "$ref": "#/$defs/ZoneRow" })
        );
        assert_eq!(value["required"], json!(["data", "total"]));
        assert_eq!(
            <Page<Value> as schemars::JsonSchema>::schema_name(),
            "Page_AnyValue"
        );
    }

    #[test]
    fn page_carries_totals_as_null_when_none_are_declared() {
        let page = Page::new(vec![json!({ "id": 1 })], 7);
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            json!({ "data": [ { "id": 1 } ], "total": 7, "totals": null })
        );
    }

    #[test]
    fn a_page_names_its_heading_and_notes_only_when_it_has_them() {
        let page = Page::new(vec![json!({ "id": 1 })], 1)
            .heading("DNS records: a.org")
            .notes(["Comes from the primary.", "Serial 7."]);
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(
            wire,
            json!({
                "data": [ { "id": 1 } ],
                "total": 1,
                "totals": null,
                "heading": "DNS records: a.org",
                "notes": ["Comes from the primary.", "Serial 7."]
            })
        );
        assert_eq!(serde_json::from_value::<Page<Value>>(wire).unwrap(), page);
        let old: Page<Value> =
            serde_json::from_value(json!({ "data": [], "total": 0, "totals": null })).unwrap();
        assert_eq!(old.heading, None);
        assert!(old.notes.is_empty());
    }

    #[test]
    fn a_page_names_its_footer_only_when_it_has_one() {
        let page = Page::new(Vec::<Value>::new(), 0).footer("Sizes as of 11:00");
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(wire["footer"], json!("Sizes as of 11:00"));
        assert_eq!(serde_json::from_value::<Page<Value>>(wire).unwrap(), page);
        let bare = serde_json::to_value(Page::new(Vec::<Value>::new(), 0)).unwrap();
        assert!(bare.get("footer").is_none());
    }

    #[test]
    fn a_page_names_its_notice_only_when_it_has_one_and_a_notice_only_the_members_it_was_given() {
        let page = Page::new(Vec::<Value>::new(), 0).notice(Notice::new("No answer"));
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(
            wire,
            json!({
                "data": [], "total": 0, "totals": null,
                "notice": { "tone": "warning", "title": "No answer" }
            })
        );
        assert_eq!(serde_json::from_value::<Page<Value>>(wire).unwrap(), page);
        let full = Notice::new("No answer")
            .tone(NoticeTone::Danger)
            .text("The host is silent.")
            .command("systemctl status dock")
            .open(
                "Edit",
                "dock.pier.edit",
                [("id".to_owned(), json!("north"))],
            );
        let wire = serde_json::to_value(&full).unwrap();
        assert_eq!(
            wire,
            json!({
                "tone": "danger", "title": "No answer", "text": "The host is silent.",
                "command": "systemctl status dock",
                "open": { "label": "Edit", "screen": "dock.pier.edit", "params": { "id": "north" } }
            })
        );
        assert_eq!(serde_json::from_value::<Notice>(wire).unwrap(), full);
        let bare = serde_json::to_value(Page::new(Vec::<Value>::new(), 0)).unwrap();
        assert!(bare.get("notice").is_none());
    }

    #[test]
    fn a_page_names_its_columns_only_when_it_brings_them() {
        let column = |key: &str, kind, hidden| PageColumn {
            key: key.to_owned(),
            label: key.to_uppercase(),
            kind,
            hidden,
        };
        let page = Page::new(vec![json!({ "c0": "ok" })], 1).columns(PageColumns {
            before: Some("createdAt".to_owned()),
            items: vec![
                column("c0", PageColumnType::Text, false),
                column("c1", PageColumnType::Number, false),
                column("c2", PageColumnType::Boolean, true),
            ],
        });
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(
            wire["columns"],
            json!({
                "before": "createdAt",
                "items": [
                    { "key": "c0", "label": "C0", "type": "text", "hidden": false },
                    { "key": "c1", "label": "C1", "type": "number", "hidden": false },
                    { "key": "c2", "label": "C2", "type": "boolean", "hidden": true },
                ],
            })
        );
        assert_eq!(serde_json::from_value::<Page<Value>>(wire).unwrap(), page);
        let last = serde_json::to_value(PageColumns::default()).unwrap();
        assert_eq!(last, json!({ "before": null, "items": [] }));
        let bare = serde_json::to_value(Page::new(Vec::<Value>::new(), 0)).unwrap();
        assert!(bare.get("columns").is_none());
    }
}
