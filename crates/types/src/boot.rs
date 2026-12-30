use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::descriptor::Kind;
use crate::envelope::MetaActor;
use crate::id::Id;
use crate::is_false;
use crate::level::Level;
use crate::list::Filter;

pub const DASHBOARD_REFRESH_DEFAULT: u32 = 60;
pub const DASHBOARD_REFRESH_MIN: u32 = 10;
pub const DASHBOARD_REFRESH_MAX: u32 = 3600;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Boot {
    pub keel: Platform,
    pub products: Vec<BootProduct>,
    pub brand: BootBrand,
    pub principal: Option<BootPrincipal>,
    pub menu: Vec<BootMenuGroup>,
    pub dashboard: Vec<BootWidget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shortcuts: Vec<BootShortcut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard_refresh: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard_aside: Option<Vec<String>>,
    pub views: Vec<String>,
    pub meta: String,
    pub problems: Option<BootProblems>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootWidget {
    pub kind: WidgetKind,
    pub func: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<WidgetQuery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub headerless: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub aside: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stacked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_action: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WidgetQuery {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<Filter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<WidgetSeries>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WidgetSeries {
    pub key: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootShortcut {
    pub screen: String,
    pub label: String,
    pub icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WidgetKind {
    Stat,
    List,
    Props,
    Chart,
    Offer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DashboardLayout {
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub hidden: Vec<String>,
    #[serde(default)]
    pub collapsed: Vec<String>,
    #[serde(default)]
    pub shortcuts_hidden: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aside: Option<Vec<String>>,
}

impl DashboardLayout {
    pub fn refresh_in_bounds(&self) -> bool {
        self.refresh.is_none_or(|seconds| {
            seconds == 0 || (DASHBOARD_REFRESH_MIN..=DASHBOARD_REFRESH_MAX).contains(&seconds)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatValue {
    pub value: f64,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootProblems {
    pub open: u64,
    pub critical: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Platform {
    pub version: String,
    pub api: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BootProduct {
    pub id: String,
    pub name: String,
    pub brand: BootBrand,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BootBrand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
    pub hue: u16,
    pub chroma: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootPrincipal {
    pub id: Id,
    pub login: String,
    pub level: Level,
    pub account: Id,
    pub actor: Option<MetaActor>,
    pub lang: String,
    pub tz: Option<String>,
    pub totp: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootMenuGroup {
    pub id: String,
    pub product: Option<String>,
    pub label: String,
    pub icon: String,
    pub items: Vec<BootMenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootMenuItem {
    pub path: String,
    pub label: String,
    pub func: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<Badge>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub order: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub own_menu: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switcher: Option<BootSwitcher>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub scoped: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub narrowed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub divided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub growth: Option<BootMenuGrowth>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<BootMenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootSwitcher {
    pub label: String,
    pub func: String,
    pub param: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<BootSwitcherLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<BootSwitcherLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<BootSwitcherLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrow: Option<BootSwitcherNarrow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootSwitcherLink {
    pub func: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootSwitcherNarrow {
    pub label: String,
    pub func: String,
    pub param: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootMenuGrowth {
    pub func: String,
    pub to: String,
    pub param: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub narrowed: bool,
}

fn is_zero(order: &i32) -> bool {
    *order == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Badge {
    pub problem: String,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_boot_payload_names_keel_the_products_with_their_brands_and_the_guest_without_a_principal()
    {
        let boot = Boot {
            keel: Platform {
                version: "0.1.0".into(),
                api: 1,
            },
            products: vec![BootProduct {
                id: "dns".into(),
                name: "product.dns.brand".into(),
                brand: BootBrand {
                    name: "product.dns.brand".into(),
                    logo: Some("/brand/dns/logo.svg".into()),
                    mark: Some("/brand/dns/mark.svg".into()),
                    hue: 264,
                    chroma: 0.12,
                },
            }],
            brand: BootBrand {
                name: "keel.brand".into(),
                logo: None,
                mark: Some("/brand/mark.svg".into()),
                hue: 264,
                chroma: 0.18,
            },
            principal: None,
            menu: vec![BootMenuGroup {
                id: "system".into(),
                product: None,
                label: "menu.system".into(),
                icon: "settings".into(),
                items: vec![BootMenuItem {
                    path: "system/accounts".into(),
                    label: "keel.account.list.title".into(),
                    func: "keel.account.list".into(),
                    kind: Some(Kind::List),
                    icon: Some("users".into()),
                    badge: None,
                    order: 0,
                    own_menu: false,
                    switcher: None,
                    scoped: false,
                    narrowed: false,
                    divided: false,
                    growth: None,
                    children: Vec::new(),
                }],
            }],
            dashboard: Vec::new(),
            shortcuts: Vec::new(),
            dashboard_refresh: None,
            dashboard_aside: None,
            views: Vec::new(),
            meta: "m-7f3a2c0000000000".into(),
            problems: None,
        };
        let wire = serde_json::to_value(&boot).unwrap();
        assert_eq!(
            wire,
            json!({
                "keel": { "version": "0.1.0", "api": 1 },
                "products": [
                    { "id": "dns", "name": "product.dns.brand",
                      "brand": { "name": "product.dns.brand", "logo": "/brand/dns/logo.svg", "mark": "/brand/dns/mark.svg", "hue": 264, "chroma": 0.12 } }
                ],
                "brand": { "name": "keel.brand", "mark": "/brand/mark.svg", "hue": 264, "chroma": 0.18 },
                "principal": null,
                "menu": [
                    { "id": "system", "product": null, "label": "menu.system", "icon": "settings",
                      "items": [ { "path": "system/accounts", "label": "keel.account.list.title",
                                   "func": "keel.account.list", "kind": "list", "icon": "users" } ] }
                ],
                "dashboard": [],
                "views": [],
                "meta": "m-7f3a2c0000000000",
                "problems": null
            })
        );
        assert_eq!(serde_json::from_value::<Boot>(wire).unwrap(), boot);
    }

    #[test]
    fn a_widget_omits_a_missing_limit_and_the_problem_counts_start_at_zero() {
        let widget = BootWidget {
            kind: WidgetKind::Stat,
            func: "dns.widget.zones".into(),
            title: None,
            limit: None,
            query: None,
            hidden: false,
            screen: None,
            headerless: false,
            aside: false,
            stacked: false,
            columns: Vec::new(),
            row_action: None,
            collapsed: false,
        };
        let wire = serde_json::to_value(&widget).unwrap();
        assert_eq!(wire, json!({ "kind": "stat", "func": "dns.widget.zones" }));
        assert_eq!(serde_json::from_value::<BootWidget>(wire).unwrap(), widget);
        let hidden = BootWidget {
            hidden: true,
            ..widget.clone()
        };
        assert_eq!(
            serde_json::to_value(&hidden).unwrap(),
            json!({ "kind": "stat", "func": "dns.widget.zones", "hidden": true })
        );
        let bare = BootWidget {
            headerless: true,
            ..widget.clone()
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "kind": "stat", "func": "dns.widget.zones", "headerless": true })
        );
        let laid = BootWidget {
            aside: true,
            stacked: true,
            columns: vec!["at".into(), "ip".into()],
            row_action: Some("open".into()),
            ..widget.clone()
        };
        let wire = serde_json::to_value(&laid).unwrap();
        assert_eq!(
            wire,
            json!({
                "kind": "stat", "func": "dns.widget.zones", "aside": true, "stacked": true,
                "columns": ["at", "ip"], "row_action": "open"
            })
        );
        assert_eq!(serde_json::from_value::<BootWidget>(wire).unwrap(), laid);
        let listed: BootWidget = serde_json::from_value(json!({
            "kind": "list", "func": "notify.problem.list", "limit": 5
        }))
        .unwrap();
        assert_eq!(listed.kind, WidgetKind::List);
        assert_eq!(listed.limit, Some(5));
        assert!(serde_json::from_value::<WidgetKind>(json!("gauge")).is_err());
        assert_eq!(
            serde_json::to_value(BootProblems::default()).unwrap(),
            json!({ "open": 0, "critical": 0 })
        );
        let counted: BootProblems =
            serde_json::from_value(json!({ "open": 1, "critical": 0 })).unwrap();
        assert_eq!(counted.open, 1);
        assert_eq!(counted.critical, 0);
    }

    #[test]
    fn a_layout_names_its_order_hidden_collapsed_widgets_hidden_shortcuts_and_refresh() {
        let layout: DashboardLayout = serde_json::from_value(json!({
            "order": ["dns.widget.zones", "notify.problem.list"],
            "hidden": ["keel.widget.accounts"],
            "collapsed": ["notify.problem.list"],
            "shortcuts_hidden": ["dns.zone.create"],
            "refresh": 30
        }))
        .unwrap();
        assert_eq!(layout.order, ["dns.widget.zones", "notify.problem.list"]);
        assert_eq!(layout.hidden, ["keel.widget.accounts"]);
        assert_eq!(layout.collapsed, ["notify.problem.list"]);
        assert_eq!(layout.shortcuts_hidden, ["dns.zone.create"]);
        assert_eq!(layout.refresh, Some(30));
        assert!(layout.refresh_in_bounds());
        assert_eq!(
            serde_json::from_value::<DashboardLayout>(json!({})).unwrap(),
            DashboardLayout::default()
        );
        assert!(serde_json::from_value::<DashboardLayout>(json!({ "widths": [] })).is_err());
        assert!(serde_json::from_value::<DashboardLayout>(json!({ "order": [1] })).is_err());
    }

    #[test]
    fn a_layout_saved_before_the_new_members_reads_back_and_refresh_stays_inside_its_bounds() {
        let old: DashboardLayout = serde_json::from_value(json!({
            "order": ["dns.widget.zones"], "hidden": []
        }))
        .unwrap();
        assert_eq!(old.order, ["dns.widget.zones"]);
        assert!(old.collapsed.is_empty());
        assert!(old.shortcuts_hidden.is_empty());
        assert_eq!(old.refresh, None);
        assert_eq!(old.aside, None);
        assert!(old.refresh_in_bounds());
        for seconds in [0, 10, 60, 3600] {
            let layout = DashboardLayout {
                refresh: Some(seconds),
                ..Default::default()
            };
            assert!(layout.refresh_in_bounds(), "{seconds}");
        }
        for seconds in [1, 9, 3601, u32::MAX] {
            let layout = DashboardLayout {
                refresh: Some(seconds),
                ..Default::default()
            };
            assert!(!layout.refresh_in_bounds(), "{seconds}");
        }
    }

    #[test]
    fn a_props_card_a_filtered_list_and_a_chart_carry_their_title_and_query_on_the_wire() {
        let list: BootWidget = serde_json::from_value(json!({
            "kind": "list", "func": "audit.list", "title": "home.signins", "limit": 5,
            "query": { "filters": [{ "key": "function", "value": "auth.login" }] }
        }))
        .unwrap();
        assert_eq!(list.title.as_deref(), Some("home.signins"));
        let filters = &list.query.as_ref().unwrap().filters;
        assert_eq!(filters[0].key, "function");
        assert_eq!(
            serde_json::to_value(&list).unwrap()["query"],
            json!({ "filters": [{ "key": "function", "value": "auth.login" }] })
        );
        let chart: BootWidget = serde_json::from_value(json!({
            "kind": "chart", "func": "stats.series",
            "query": { "series": [{ "key": "host.cpu.busy", "label": "home.cpu" }] }
        }))
        .unwrap();
        assert_eq!(chart.kind, WidgetKind::Chart);
        assert_eq!(chart.query.as_ref().unwrap().series[0].key, "host.cpu.busy");
        let props: BootWidget =
            serde_json::from_value(json!({ "kind": "props", "func": "update.about" })).unwrap();
        assert_eq!(props.kind, WidgetKind::Props);
        assert_eq!(props.query, None);
        assert!(
            serde_json::from_value::<BootWidget>(json!({
                "kind": "list", "func": "audit.list", "query": { "sort": "time" }
            }))
            .is_err()
        );
    }

    #[test]
    fn a_stat_value_carries_its_unit_and_names_its_series_only_when_it_has_one() {
        let bare = StatValue {
            value: 12.0,
            unit: "count".into(),
            series: None,
            subject: None,
            note: None,
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "value": 12.0, "unit": "count" })
        );
        let noted = StatValue {
            note: Some("received from other servers: 3".into()),
            ..bare.clone()
        };
        assert_eq!(
            serde_json::to_value(&noted).unwrap(),
            json!({ "value": 12.0, "unit": "count", "note": "received from other servers: 3" })
        );
        let subject: Id = "01J8A0000000000000000000A2".parse().unwrap();
        let charted = StatValue {
            series: Some("dns.zones".into()),
            subject: Some(subject),
            ..bare
        };
        let wire = serde_json::to_value(&charted).unwrap();
        assert_eq!(
            wire,
            json!({
                "value": 12.0,
                "unit": "count",
                "series": "dns.zones",
                "subject": "01J8A0000000000000000000A2"
            })
        );
        assert_eq!(serde_json::from_value::<StatValue>(wire).unwrap(), charted);
    }

    #[test]
    fn a_menu_item_of_a_view_carries_no_kind_member_and_reads_back_without_one() {
        let item = BootMenuItem {
            path: "hosting/files".into(),
            label: "hosting.file_manager.title".into(),
            func: "hosting.file-manager".into(),
            kind: None,
            icon: Some("folder".into()),
            badge: None,
            order: 0,
            own_menu: false,
            switcher: None,
            scoped: false,
            narrowed: false,
            divided: false,
            growth: None,
            children: Vec::new(),
        };
        let wire = serde_json::to_value(&item).unwrap();
        assert_eq!(
            wire,
            json!({ "path": "hosting/files", "label": "hosting.file_manager.title",
                    "func": "hosting.file-manager", "icon": "folder" })
        );
        assert_eq!(serde_json::from_value::<BootMenuItem>(wire).unwrap(), item);
    }

    #[test]
    fn a_menu_section_item_lists_its_tabs_and_an_empty_list_is_left_off_the_wire() {
        let tab = BootMenuItem {
            path: "access/users/principals".into(),
            label: "keel.principal.list.title".into(),
            func: "keel.principal.list".into(),
            kind: Some(Kind::List),
            icon: None,
            badge: None,
            order: 0,
            own_menu: false,
            switcher: None,
            scoped: false,
            narrowed: false,
            divided: false,
            growth: None,
            children: Vec::new(),
        };
        let section = BootMenuItem {
            path: "access/users".into(),
            label: "keel.menu.users".into(),
            func: "keel.principal.list".into(),
            kind: Some(Kind::List),
            icon: Some("users".into()),
            badge: None,
            order: 0,
            own_menu: false,
            switcher: None,
            scoped: false,
            narrowed: false,
            divided: false,
            growth: None,
            children: vec![tab],
        };
        let wire = serde_json::to_value(&section).unwrap();
        assert_eq!(
            wire,
            json!({
                "path": "access/users", "label": "keel.menu.users",
                "func": "keel.principal.list", "kind": "list", "icon": "users",
                "children": [
                    { "path": "access/users/principals", "label": "keel.principal.list.title",
                      "func": "keel.principal.list", "kind": "list" }
                ]
            })
        );
        assert_eq!(
            serde_json::from_value::<BootMenuItem>(wire).unwrap(),
            section
        );
    }

    #[test]
    fn a_section_with_its_own_menu_carries_its_switcher_and_the_marks_of_its_entries() {
        let wire = json!({
            "path": "demo/notes", "label": "note.menu.title", "func": "note.list", "own_menu": true,
            "switcher": {
                "label": "note.menu.book", "func": "note.book.options", "param": "book",
                "all": { "func": "note.book.list", "label": "note.menu.books" }
            },
            "children": [
                { "path": "demo/notes/all", "label": "note.list.title", "func": "note.list",
                  "scoped": true, "divided": true }
            ]
        });
        let section = serde_json::from_value::<BootMenuItem>(wire.clone()).unwrap();
        assert!(section.own_menu && !section.scoped && !section.divided);
        let switcher = section.switcher.as_ref().unwrap();
        assert_eq!(switcher.param, "book");
        assert!(switcher.edit.is_none() && switcher.create.is_none());
        assert!(switcher.narrow.is_none() && !section.children[0].narrowed);
        assert!(section.children[0].scoped && section.children[0].divided);
        assert_eq!(serde_json::to_value(&section).unwrap(), wire);
    }

    #[test]
    fn a_switcher_names_its_narrowing_choice_and_an_entry_that_takes_it_is_marked() {
        let wire = json!({
            "path": "demo/notes", "label": "note.menu.title", "func": "note.list", "own_menu": true,
            "switcher": {
                "label": "note.menu.book", "func": "note.book.options", "param": "book",
                "narrow": { "label": "note.menu.chapters", "func": "note.chapter.options",
                            "param": "chapters" }
            },
            "children": [
                { "path": "demo/notes/all", "label": "note.list.title", "func": "note.list",
                  "scoped": true, "narrowed": true }
            ]
        });
        let section = serde_json::from_value::<BootMenuItem>(wire.clone()).unwrap();
        assert!(!section.narrowed && section.children[0].narrowed);
        let narrow = section
            .switcher
            .as_ref()
            .and_then(|switcher| switcher.narrow.as_ref());
        assert_eq!(narrow.map(|narrow| narrow.param.as_str()), Some("chapters"));
        assert_eq!(serde_json::to_value(&section).unwrap(), wire);
    }

    #[test]
    fn a_branch_names_the_function_it_grows_from_and_is_narrowed_only_when_it_says_so() {
        for (narrowed, growth) in [
            (
                false,
                json!({ "func": "note.tag.options", "to": "note.list", "param": "tag" }),
            ),
            (
                true,
                json!({ "func": "note.tag.options", "to": "note.list", "param": "tag", "narrowed": true }),
            ),
        ] {
            let wire = json!({
                "path": "demo/notes/tags", "label": "note.menu.tags", "func": "note.tag.list",
                "growth": growth
            });
            let branch = serde_json::from_value::<BootMenuItem>(wire.clone()).unwrap();
            assert_eq!(
                branch.growth.as_ref().map(|growth| growth.narrowed),
                Some(narrowed)
            );
            assert_eq!(serde_json::to_value(&branch).unwrap(), wire);
        }
    }

    #[test]
    fn a_menu_item_order_is_left_off_the_wire_at_zero_and_read_back_as_zero_when_missing() {
        let mut item = BootMenuItem {
            path: "panel/web".into(),
            label: "hosting.site.menu.web".into(),
            func: "hosting.site.list".into(),
            kind: Some(Kind::List),
            icon: None,
            badge: None,
            order: 45,
            own_menu: false,
            switcher: None,
            scoped: false,
            narrowed: false,
            divided: false,
            growth: None,
            children: Vec::new(),
        };
        let wire = serde_json::to_value(&item).unwrap();
        assert_eq!(wire["order"], json!(45));
        assert_eq!(serde_json::from_value::<BootMenuItem>(wire).unwrap(), item);
        item.order = 0;
        let flat = serde_json::to_value(&item).unwrap();
        assert!(flat.get("order").is_none());
        assert_eq!(
            serde_json::from_value::<BootMenuItem>(flat).unwrap().order,
            0
        );
    }

    #[test]
    fn a_boot_principal_serialises_a_missing_time_zone_as_null_and_totp_as_a_flag() {
        let principal = BootPrincipal {
            id: Id::ROOT_ACCOUNT,
            login: "root".into(),
            level: Level::Owner,
            account: Id::ROOT_ACCOUNT,
            actor: None,
            lang: "en".into(),
            tz: None,
            totp: false,
        };
        let wire = serde_json::to_value(&principal).unwrap();
        assert_eq!(wire["tz"], Value::Null);
        assert_eq!(wire["totp"], json!(false));
        assert_eq!(
            serde_json::from_value::<BootPrincipal>(wire).unwrap(),
            principal
        );
    }
}
