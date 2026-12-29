use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::descriptor::MemberAccess;
use crate::expr::Expr;
use crate::is_false;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScreenUi {
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<Column>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<Empty>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invalidate_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paging: Option<Paging>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<ScreenPage>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldUi>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ScreenResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<AfterAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bands: Vec<Band>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub charts: Vec<Chart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Column {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: ColumnType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Link>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sortable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<Total>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<BTreeMap<String, Tone>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<ColumnFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<InlineEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<MemberAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hues: Option<BTreeMap<String, u8>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ColumnLink>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub relative: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub message: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub beside: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub under: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ColumnLink {
    pub when: Expr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

pub const HUE_MIN: u8 = 1;
pub const HUE_MAX: u8 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ColumnType {
    Text,
    Number,
    Link,
    Status,
    Toggle,
    Date,
    Datetime,
    Boolean,
    Tag,
    Bytes,
    Tags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Success,
    Warning,
    Danger,
    Info,
    Neutral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Total {
    Sum,
    Avg,
    Min,
    Max,
    Count,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ColumnFilter {
    Options {
        options: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unless: Option<String>,
    },
    Remote {
        remote: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unless: Option<String>,
    },
}

impl ColumnFilter {
    pub fn unless(&self) -> Option<&str> {
        match self {
            Self::Options { unless, .. } | Self::Remote { unless, .. } => unless.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InlineEdit {
    pub function: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    pub screen: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Action {
    pub id: String,
    pub role: ActionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub default: bool,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<Confirm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_from: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub row_only: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub notice_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ActionRole {
    New,
    Edit,
    Delete,
    Group,
    Button,
    Child,
    External,
    Export,
    Upload,
    Download,
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Confirm {
    Simple(bool),
    Detailed(ConfirmDetails),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmDetails {
    #[serde(default, skip_serializing_if = "is_false")]
    pub destructive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ConfirmInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_status: Option<NoteTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<ConfirmOption>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub refused: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmOption {
    pub param: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub always: bool,
    pub content: ConfirmContent,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_status: Option<NoteTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub items: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmInput {
    Count,
    Name,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Csv,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Empty {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScreenPage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<PageNote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_after: Vec<PageNote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PageNote {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<NoteTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_if: Option<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NoteTone {
    Info,
    Warning,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FieldUi {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readonly_if: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recompute: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScreenResult {
    Redirect,
    Task,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AfterAction {
    pub function: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Paging {
    Scroll,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Band {
    pub id: String,
    pub columns: Vec<Column>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<ExportFormat>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Chart {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ChartType,
    pub series: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChartType {
    Line,
    Bar,
    Pie,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    Tree,
    MasterDetail,
}

impl Layout {
    pub fn as_str(self) -> &'static str {
        match self {
            Layout::Tree => "tree",
            Layout::MasterDetail => "master-detail",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_values_of_the_ui_vocabulary_fail_to_deserialise() {
        assert!(serde_json::from_value::<ColumnType>(json!("money")).is_err());
        assert!(serde_json::from_value::<ActionRole>(json!("open")).is_err());
        assert!(serde_json::from_value::<Tone>(json!("green")).is_err());
        assert!(serde_json::from_value::<Total>(json!("median")).is_err());
        assert!(serde_json::from_value::<ExportFormat>(json!("xml")).is_err());
        assert!(serde_json::from_value::<ConfirmInput>(json!("title")).is_err());
        assert!(serde_json::from_value::<ScreenResult>(json!("reload")).is_err());
        assert!(serde_json::from_value::<ColumnFilter>(json!({ "values": ["a"] })).is_err());
        assert!(serde_json::from_value::<ChartType>(json!("doughnut")).is_err());
        assert!(serde_json::from_value::<Layout>(json!("tabs")).is_err());
    }

    #[test]
    fn a_list_names_its_scope_only_when_it_has_one() {
        let list = ScreenUi {
            title: "t".into(),
            scope: vec!["cluster".into()],
            ..Default::default()
        };
        let wire = serde_json::to_value(&list).unwrap();
        assert_eq!(wire, json!({ "title": "t", "scope": ["cluster"] }));
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), list);
        let bare: ScreenUi = serde_json::from_value(json!({ "title": "t" })).unwrap();
        assert!(bare.scope.is_empty());
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "title": "t" })
        );
    }

    #[test]
    fn a_list_without_pages_and_a_screen_after_an_action_travel_by_their_names() {
        let list = ScreenUi {
            title: "t".into(),
            paging: Some(Paging::Scroll),
            ..Default::default()
        };
        let wire = serde_json::to_value(&list).unwrap();
        assert_eq!(wire, json!({ "title": "t", "paging": "scroll" }));
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), list);
        assert!(serde_json::from_value::<Paging>(json!("pages")).is_err());
        let action = ScreenUi {
            title: "t".into(),
            after: Some(AfterAction {
                function: "m.w.list".into(),
            }),
            ..Default::default()
        };
        let wire = serde_json::to_value(&action).unwrap();
        assert_eq!(
            wire,
            json!({ "title": "t", "after": { "function": "m.w.list" } })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), action);
    }

    #[test]
    fn layouts_name_their_parent_field_or_detail_screen() {
        let tree = ScreenUi {
            title: "keel.account.list.title".into(),
            layout: Some(Layout::Tree),
            parent: Some("parentId".into()),
            ..Default::default()
        };
        let wire = serde_json::to_value(&tree).unwrap();
        assert_eq!(
            wire,
            json!({ "title": "keel.account.list.title", "layout": "tree", "parent": "parentId" })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), tree);
        let split = ScreenUi {
            title: "dns.zone.list.title".into(),
            layout: Some(Layout::MasterDetail),
            detail: Some(Link {
                screen: "dns.record.list".into(),
                params: Map::from_iter([("zone_id".to_owned(), json!("$id"))]),
            }),
            ..Default::default()
        };
        let wire = serde_json::to_value(&split).unwrap();
        assert_eq!(
            wire,
            json!({
                "title": "dns.zone.list.title",
                "layout": "master-detail",
                "detail": { "screen": "dns.record.list", "params": { "zone_id": "$id" } }
            })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), split);
    }

    #[test]
    fn a_tag_column_with_link_alternatives_and_a_fixed_condition_round_trips_and_is_absent_otherwise()
     {
        let plain = Column {
            key: "name".into(),
            kind: ColumnType::Text,
            to: None,
            sortable: false,
            primary: false,
            total: None,
            map: None,
            filter: None,
            edit: None,
            access: None,
            hues: None,
            links: Vec::new(),
            relative: false,
            message: false,
            icon_from: None,
            words_from: None,
            empty_text: None,
            component: None,
            beside: false,
            under: false,
            text_from: None,
            nested_from: None,
            pinned: None,
        };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({ "key": "name", "type": "text" })
        );
        let rich = Column {
            kind: ColumnType::Tag,
            hues: Some(BTreeMap::from([("A".to_owned(), 1), ("NS".to_owned(), 6)])),
            links: vec![
                ColumnLink {
                    when: Expr::parse("received == true").unwrap(),
                    screen: Some("dns.replica.records".into()),
                    params: Map::from_iter([("id".to_owned(), json!("$id"))]),
                },
                ColumnLink {
                    when: Expr::parse("fixed == true").unwrap(),
                    screen: None,
                    params: Map::new(),
                },
            ],
            ..plain
        };
        let wire = serde_json::to_value(&rich).unwrap();
        assert_eq!(
            wire,
            json!({
                "key": "name",
                "type": "tag",
                "hues": { "A": 1, "NS": 6 },
                "links": [
                    {
                        "when": { "eq": ["received", true] },
                        "screen": "dns.replica.records",
                        "params": { "id": "$id" }
                    },
                    { "when": { "eq": ["fixed", true] } }
                ]
            })
        );
        assert_eq!(serde_json::from_value::<Column>(wire).unwrap(), rich);
        let fixed = ScreenUi {
            title: "t".into(),
            fixed_if: Some(Expr::parse("received == true").unwrap()),
            ..Default::default()
        };
        let wire = serde_json::to_value(&fixed).unwrap();
        assert_eq!(
            wire,
            json!({ "title": "t", "fixed_if": { "eq": ["received", true] } })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), fixed);
    }

    #[test]
    fn a_relative_column_names_it_on_the_wire_and_is_absent_otherwise() {
        let moment = |relative: bool| Column {
            key: "seen".into(),
            kind: ColumnType::Datetime,
            to: None,
            sortable: false,
            primary: false,
            total: None,
            map: None,
            filter: None,
            edit: None,
            access: None,
            hues: None,
            links: Vec::new(),
            relative,
            message: false,
            icon_from: None,
            words_from: None,
            empty_text: None,
            component: None,
            beside: false,
            under: false,
            text_from: None,
            nested_from: None,
            pinned: None,
        };
        assert_eq!(
            serde_json::to_value(moment(false)).unwrap(),
            json!({ "key": "seen", "type": "datetime" })
        );
        let wire = serde_json::to_value(moment(true)).unwrap();
        assert_eq!(
            wire,
            json!({ "key": "seen", "type": "datetime", "relative": true })
        );
        assert_eq!(
            serde_json::from_value::<Column>(wire).unwrap(),
            moment(true)
        );
    }

    #[test]
    fn a_column_names_its_component_its_place_beside_the_name_and_its_word_only_when_set() {
        let wire = json!({
            "key": "state",
            "type": "status",
            "component": "hosting.site",
            "beside": true,
            "text_from": "stateText"
        });
        let column = serde_json::from_value::<Column>(wire.clone()).unwrap();
        assert_eq!(column.component.as_deref(), Some("hosting.site"));
        assert!(column.beside);
        assert_eq!(column.text_from.as_deref(), Some("stateText"));
        assert_eq!(serde_json::to_value(&column).unwrap(), wire);
        let bare = json!({ "key": "state", "type": "status" });
        let column = serde_json::from_value::<Column>(bare.clone()).unwrap();
        assert!(column.component.is_none() && !column.beside && column.text_from.is_none());
        assert_eq!(serde_json::to_value(&column).unwrap(), bare);
    }

    #[test]
    fn a_confirmation_filled_by_a_read_function_travels_with_its_name_and_the_answer_keeps_its_items()
     {
        let wire = json!({ "destructive": true, "from": "keel.component.preview" });
        let confirm = serde_json::from_value::<Confirm>(wire.clone()).unwrap();
        assert_eq!(
            confirm,
            Confirm::Detailed(ConfirmDetails {
                destructive: true,
                from: Some("keel.component.preview".into()),
                ..ConfirmDetails::default()
            })
        );
        assert_eq!(serde_json::to_value(&confirm).unwrap(), wire);
        assert_eq!(
            serde_json::to_value(ConfirmPreview::default()).unwrap(),
            json!({ "items": [] })
        );
        let answer = json!({ "title": "Turn off Web server?", "items": ["3 sites keep working"] });
        let preview = serde_json::from_value::<ConfirmPreview>(answer.clone()).unwrap();
        assert!(preview.banner.is_none() && preview.text.is_none() && !preview.refused);
        assert_eq!(serde_json::to_value(&preview).unwrap(), answer);
        let answer = json!({ "banner": "Only on Debian 13.", "items": [], "refused": true });
        let preview = serde_json::from_value::<ConfirmPreview>(answer.clone()).unwrap();
        assert!(preview.refused);
        assert_eq!(serde_json::to_value(&preview).unwrap(), answer);
    }

    #[test]
    fn a_nesting_column_a_banner_tone_and_an_option_of_a_confirmation_travel_by_their_names() {
        let wire = json!({ "key": "name", "type": "text", "nested_from": "program" });
        let column = serde_json::from_value::<Column>(wire.clone()).unwrap();
        assert_eq!(column.nested_from.as_deref(), Some("program"));
        assert_eq!(serde_json::to_value(&column).unwrap(), wire);
        let wire = json!({
            "banner": "vsftpd stops now.",
            "banner_status": "warning",
            "items": ["4 FTP accounts can no longer sign in"],
            "option": {
                "param": "keep",
                "label": "Only hide it",
                "hint": "FTP accounts keep signing in",
                "content": { "items": [] }
            }
        });
        let preview = serde_json::from_value::<ConfirmPreview>(wire.clone()).unwrap();
        assert_eq!(preview.banner_status, Some(NoteTone::Warning));
        assert_eq!(
            preview.option.as_ref().map(|option| &option.content),
            Some(&ConfirmContent::default())
        );
        assert_eq!(serde_json::to_value(&preview).unwrap(), wire);
    }

    #[test]
    fn a_column_of_bytes_and_a_column_of_tags_travel_by_their_wire_names() {
        for (kind, name) in [(ColumnType::Bytes, "bytes"), (ColumnType::Tags, "tags")] {
            assert_eq!(serde_json::to_value(kind).ok(), Some(json!(name)));
            assert_eq!(
                serde_json::from_value::<ColumnType>(json!(name)).ok(),
                Some(kind)
            );
        }
    }

    #[test]
    fn a_message_column_names_it_on_the_wire_and_is_absent_otherwise() {
        let plain: Column =
            serde_json::from_value(json!({ "key": "error", "type": "text" })).unwrap();
        assert!(!plain.message);
        assert_eq!(plain.words_from, None);
        let marked = Column {
            message: true,
            ..plain
        };
        assert_eq!(
            serde_json::to_value(&marked).unwrap(),
            json!({ "key": "error", "type": "text", "message": true })
        );
        let worded = Column {
            words_from: Some("title".into()),
            ..marked
        };
        let wire =
            json!({ "key": "error", "type": "text", "message": true, "words_from": "title" });
        assert_eq!(serde_json::to_value(&worded).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Column>(wire).unwrap(), worded);
    }

    #[test]
    fn a_screen_without_row_icons_empty_words_and_row_only_actions_stays_as_it_was_on_the_wire() {
        let wire = json!({
            "title": "t",
            "columns": [{ "key": "name", "type": "text" }],
            "actions": [{ "id": "on", "role": "button" }],
            "row_actions": ["on"]
        });
        let screen: ScreenUi = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(screen.columns[0].icon_from, None);
        assert_eq!(screen.columns[0].empty_text, None);
        assert!(!screen.actions[0].row_only);
        assert_eq!(serde_json::to_value(&screen).unwrap(), wire);
    }

    #[test]
    fn a_pinned_column_carries_the_key_of_its_words_and_no_other_column_has_the_member() {
        let wire = json!({
            "title": "t",
            "columns": [
                { "key": "place", "type": "text", "filter": { "remote": "m.places" }, "pinned": "m.r.anywhere" },
                { "key": "name", "type": "text" }
            ]
        });
        let screen: ScreenUi = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(screen.columns[0].pinned.as_deref(), Some("m.r.anywhere"));
        assert_eq!(screen.columns[1].pinned, None);
        assert_eq!(serde_json::to_value(&screen).unwrap(), wire);
    }

    #[test]
    fn a_filter_names_the_parameter_it_gives_way_to_and_one_without_it_stays_as_it_was() {
        for wire in [
            json!({ "remote": "m.places", "unless": "cluster" }),
            json!({ "options": ["a"], "unless": "cluster" }),
        ] {
            let filter: ColumnFilter = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(filter.unless(), Some("cluster"));
            assert_eq!(serde_json::to_value(&filter).unwrap(), wire);
        }
        for wire in [json!({ "remote": "m.places" }), json!({ "options": ["a"] })] {
            let filter: ColumnFilter = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(filter.unless(), None);
            assert_eq!(serde_json::to_value(&filter).unwrap(), wire);
        }
    }

    #[test]
    fn report_ui_round_trips() {
        let report = ScreenUi {
            title: "dns.report.zones.title".into(),
            bands: vec![Band {
                id: "accounts".into(),
                columns: vec![Column {
                    key: "zones".into(),
                    kind: ColumnType::Number,
                    to: None,
                    sortable: false,
                    primary: false,
                    total: Some(Total::Sum),
                    map: None,
                    filter: None,
                    edit: None,
                    access: None,
                    hues: None,
                    links: Vec::new(),
                    relative: false,
                    message: false,
                    icon_from: None,
                    words_from: None,
                    empty_text: None,
                    component: None,
                    beside: false,
                    under: false,
                    text_from: None,
                    nested_from: None,
                    pinned: None,
                }],
                formats: vec![ExportFormat::Csv],
            }],
            charts: vec![Chart {
                id: "zones".into(),
                kind: ChartType::Line,
                series: "stats.series".into(),
                params: Map::from_iter([("key".to_owned(), json!("dns.zones"))]),
            }],
            ..Default::default()
        };
        let wire = serde_json::to_value(&report).unwrap();
        assert_eq!(
            wire,
            json!({
                "title": "dns.report.zones.title",
                "bands": [{
                    "id": "accounts",
                    "columns": [{ "key": "zones", "type": "number", "total": "sum" }],
                    "formats": ["csv"]
                }],
                "charts": [{
                    "id": "zones",
                    "type": "line",
                    "series": "stats.series",
                    "params": { "key": "dns.zones" }
                }]
            })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), report);
    }

    #[test]
    fn confirm_is_either_a_flag_or_details() {
        assert_eq!(
            serde_json::from_value::<Confirm>(json!(true)).unwrap(),
            Confirm::Simple(true)
        );
        let detailed = serde_json::from_value::<Confirm>(
            json!({ "destructive": true, "items": "name", "input": "count" }),
        )
        .unwrap();
        assert_eq!(
            detailed,
            Confirm::Detailed(ConfirmDetails {
                destructive: true,
                items: Some("name".into()),
                input: Some(ConfirmInput::Count),
                from: None,
            })
        );
        assert_eq!(
            serde_json::from_value::<Confirm>(json!({ "input": "name" })).unwrap(),
            Confirm::Detailed(ConfirmDetails {
                input: Some(ConfirmInput::Name),
                ..ConfirmDetails::default()
            })
        );
        assert_eq!(
            serde_json::to_value(Confirm::Detailed(ConfirmDetails::default())).unwrap(),
            json!({})
        );
    }

    #[test]
    fn a_page_note_travels_with_its_command_and_download_and_is_absent_otherwise() {
        let page = ScreenPage {
            id: "file".into(),
            fields: vec!["name".into()],
            show_if: None,
            validate: None,
            note: Some(PageNote {
                text: "m.w.note".into(),
                command: Some("ssh old < read.py > old.tar".into()),
                download: Some("m.reader".into()),
                download_label: Some("m.w.note_download".into()),
                tone: None,
                show_if: None,
            }),
            note_after: Vec::new(),
            hint: None,
            hint_from: None,
            notes_from: None,
        };
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(
            wire,
            json!({
                "id": "file",
                "fields": ["name"],
                "note": {
                    "text": "m.w.note",
                    "command": "ssh old < read.py > old.tar",
                    "download": "m.reader",
                    "download_label": "m.w.note_download"
                }
            })
        );
        assert_eq!(serde_json::from_value::<ScreenPage>(wire).unwrap(), page);
        let bare: ScreenPage = serde_json::from_value(json!({ "id": "main" })).unwrap();
        assert_eq!(bare.note, None);
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "id": "main" })
        );
    }

    #[test]
    fn a_page_travels_with_notes_under_its_fields_a_hint_and_a_tone() {
        let page = ScreenPage {
            id: "tls".into(),
            fields: vec!["mode".into()],
            show_if: None,
            validate: None,
            note: None,
            note_after: vec![PageNote {
                text: "m.w.plain".into(),
                command: None,
                download: None,
                download_label: None,
                tone: Some(NoteTone::Warning),
                show_if: Some(Expr::parse("mode == 'off'").unwrap()),
            }],
            hint: Some("m.w.hint".into()),
            hint_from: Some("limits".into()),
            notes_from: Some("advice".into()),
        };
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(
            wire,
            json!({
                "id": "tls",
                "fields": ["mode"],
                "note_after": [{
                    "text": "m.w.plain",
                    "tone": "warning",
                    "show_if": { "eq": ["mode", "off"] }
                }],
                "hint": "m.w.hint",
                "hint_from": "limits",
                "notes_from": "advice"
            })
        );
        assert_eq!(serde_json::from_value::<ScreenPage>(wire).unwrap(), page);
        assert!(serde_json::from_value::<NoteTone>(json!("danger")).is_err());
        assert_eq!(
            serde_json::from_value::<NoteTone>(json!("info")).unwrap(),
            NoteTone::Info
        );
    }

    #[test]
    fn a_form_names_the_label_and_the_icon_of_its_submit_button() {
        let form = ScreenUi {
            title: "m.w.edit.title".into(),
            submit: Some("m.w.edit.submit".into()),
            submit_icon: Some("plug".into()),
            ..Default::default()
        };
        let wire = serde_json::to_value(&form).unwrap();
        assert_eq!(
            wire,
            json!({ "title": "m.w.edit.title", "submit": "m.w.edit.submit", "submit_icon": "plug" })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), form);
        let plain: ScreenUi = serde_json::from_value(json!({ "title": "t" })).unwrap();
        assert_eq!(plain.submit, None);
        assert_eq!(plain.submit_icon, None);
    }

    #[test]
    fn form_ui_round_trips() {
        let form = ScreenUi {
            title: "dns.zone.edit.title".into(),
            read: Some("dns.zone.get".into()),
            pages: vec![
                ScreenPage {
                    id: "main".into(),
                    fields: vec!["name".into(), "kind".into()],
                    show_if: None,
                    validate: None,
                    note: None,
                    note_after: Vec::new(),
                    hint: None,
                    hint_from: None,
                    notes_from: None,
                },
                ScreenPage {
                    id: "transfer".into(),
                    fields: vec!["master_ips".into()],
                    show_if: Some(Expr::parse("kind == 'slave'").unwrap()),
                    validate: None,
                    note: None,
                    note_after: Vec::new(),
                    hint: None,
                    hint_from: None,
                    notes_from: None,
                },
            ],
            fields: BTreeMap::from([
                (
                    "name".to_owned(),
                    FieldUi {
                        readonly_if: Some(Expr::parse("$mode == 'edit'").unwrap()),
                        ..Default::default()
                    },
                ),
                (
                    "ttl".to_owned(),
                    FieldUi {
                        recompute: Some("dns.zone.recompute".into()),
                        ..Default::default()
                    },
                ),
            ]),
            multi: vec!["ttl".into()],
            ..Default::default()
        };
        let wire = serde_json::to_value(&form).unwrap();
        assert_eq!(
            wire,
            json!({
                "title": "dns.zone.edit.title",
                "read": "dns.zone.get",
                "pages": [
                    { "id": "main", "fields": ["name", "kind"] },
                    { "id": "transfer", "fields": ["master_ips"], "show_if": { "eq": ["kind", "slave"] } }
                ],
                "fields": {
                    "name": { "readonly_if": { "eq": ["$mode", "edit"] } },
                    "ttl": { "recompute": "dns.zone.recompute" }
                },
                "multi": ["ttl"]
            })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), form);
    }
}
