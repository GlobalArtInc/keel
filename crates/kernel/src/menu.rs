use keel_sdk::{MenuGroup, MenuGrowth, MenuNode, MenuSection, MenuSwitcher, ProductManifest};
use keel_types::{
    Badge, BootMenuGroup, BootMenuGrowth, BootMenuItem, BootSwitcher, BootSwitcherLink,
    BootSwitcherNarrow, Kind, Level, Principal,
};

use crate::http::Projection;
use crate::registry::{Function, Registry};

pub(crate) const PLATFORM_GROUPS: [MenuGroup; 3] = [
    MenuGroup {
        id: "access",
        label: "menu.access",
        icon: "users",
        order: i32::MAX - 2,
    },
    MenuGroup {
        id: "monitor",
        label: "menu.monitor",
        icon: "server",
        order: i32::MAX - 1,
    },
    MenuGroup {
        id: "system",
        label: "menu.system",
        icon: "sliders-horizontal",
        order: i32::MAX,
    },
];

pub(crate) const SECTION_DEPTH: usize = 2;
pub(crate) const BRANCH_DEPTH: usize = 3;
pub(crate) const ENTRY_DEPTH: usize = 4;

pub(crate) fn group_of(path: &str) -> &str {
    path.split('/').next().unwrap_or_default()
}

pub(crate) fn depth_of(path: &str) -> usize {
    path.split('/').count()
}

pub(crate) fn has_empty_segment(path: &str) -> bool {
    path.split('/').any(str::is_empty)
}

pub(crate) fn parent_of(path: &str) -> Option<&str> {
    if !(BRANCH_DEPTH..=ENTRY_DEPTH).contains(&depth_of(path)) {
        return None;
    }
    path.rsplit_once('/').map(|(parent, _)| parent)
}

pub(crate) fn section_of(path: &str) -> Option<&str> {
    let parent = parent_of(path)?;
    parent_of(parent).or(Some(parent))
}

pub(crate) fn is_under(path: &str, ancestor: &str) -> bool {
    parent_of(path) == Some(ancestor) || section_of(path) == Some(ancestor)
}

pub(crate) fn label_of<'a>(node: &'a MenuNode, function: &'a Function) -> Option<&'a str> {
    node.label_key().or_else(|| {
        function
            .descriptor()
            .ui
            .as_ref()
            .map(|ui| ui.title.as_str())
    })
}

pub(crate) fn project(registry: &Registry, principal: &Principal) -> Vec<BootMenuGroup> {
    let menu = Menu {
        registry,
        projection: Projection::new(registry, principal),
        level: principal.level,
    };
    registry
        .groups()
        .iter()
        .filter_map(|group| {
            let items = menu.items(Params::default(), |path| {
                group_of(path) == group.id && depth_of(path) <= SECTION_DEPTH
            });
            (!items.is_empty()).then(|| BootMenuGroup {
                id: group.id.clone(),
                product: group.product.clone(),
                label: group.label.clone(),
                icon: group.icon.clone(),
                items,
            })
        })
        .collect()
}

struct Slot<'a> {
    place: (i32, &'a str),
    divided: bool,
    item: Option<BootMenuItem>,
}

fn shown(slots: Vec<Slot<'_>>) -> Vec<BootMenuItem> {
    let mut items: Vec<BootMenuItem> = Vec::new();
    let mut line_left = false;
    for slot in slots {
        let Some(mut item) = slot.item else {
            line_left |= slot.divided;
            continue;
        };
        item.divided |= line_left && !items.is_empty();
        line_left = false;
        items.push(item);
    }
    items
}

fn stands_in(items: &[BootMenuItem], func: &str) -> bool {
    items.iter().any(|item| {
        if item.children.is_empty() {
            item.func == func
        } else {
            stands_in(&item.children, func)
        }
    })
}

fn kindred(bundles: &[&ProductManifest], left: &str, right: &str) -> bool {
    left == right
        || bundles.iter().any(|bundle| {
            let holds = |id: &str| bundle.modules.iter().any(|module| module.id == id);
            holds(left) && holds(right)
        })
}

#[derive(Clone, Copy, Default)]
struct Params<'a> {
    chosen: Option<&'a str>,
    narrow: Option<&'a str>,
}

impl<'a> Params<'a> {
    fn of(switcher: &'a BootSwitcher) -> Self {
        Self {
            chosen: Some(&switcher.param),
            narrow: switcher.narrow.as_ref().map(|narrow| narrow.param.as_str()),
        }
    }
}

struct Menu<'a> {
    registry: &'a Registry,
    projection: Projection<'a>,
    level: Level,
}

impl Menu<'_> {
    fn items(&self, params: Params<'_>, placed: impl Fn(&str) -> bool) -> Vec<BootMenuItem> {
        let entries = self
            .registry
            .menu()
            .iter()
            .filter(|node| placed(node.path()))
            .map(|node| Slot {
                place: (node.order_value(), node.path()),
                divided: node.is_divided(),
                item: self.entry(node, params).filter(|_| !self.gives_way(node)),
            });
        let sections = self
            .registry
            .sections()
            .iter()
            .filter(|section| placed(section.path()))
            .map(|section| Slot {
                place: (section.order_value(), section.path()),
                divided: false,
                item: self.section(section, params),
            });
        let mut slots: Vec<Slot<'_>> = entries.chain(sections).collect();
        slots.sort_by_key(|slot| slot.place);
        shown(slots)
    }

    fn section(&self, section: &MenuSection, params: Params<'_>) -> Option<BootMenuItem> {
        let mut switcher = section
            .switcher_value()
            .and_then(|switcher| self.switcher(switcher));
        let params = switcher.as_ref().map_or(params, Params::of);
        let mut children = self.items(params, |path| parent_of(path) == Some(section.path()));
        let gathers = section.has_own_menu() || depth_of(section.path()) != SECTION_DEPTH;
        if !gathers && children.len() == 1 {
            return children.pop().map(|only| BootMenuItem {
                order: section.order_value(),
                ..only
            });
        }
        let growth = section
            .growth_value()
            .and_then(|growth| self.growth(growth, params));
        if let Some(switcher) = &mut switcher {
            let also = self.off_menu(switcher, &children);
            if let Some(narrow) = &mut switcher.narrow {
                narrow.also = also;
            }
        }
        let first = children.first()?;
        Some(BootMenuItem {
            path: section.path().to_owned(),
            label: section.label_key().to_owned(),
            func: first.func.clone(),
            kind: first.kind,
            icon: Some(section.icon_name().to_owned()),
            badge: None,
            order: section.order_value(),
            own_menu: section.has_own_menu(),
            switcher,
            scoped: false,
            narrowed: false,
            divided: false,
            growth,
            children,
        })
    }

    fn growth(&self, growth: &MenuGrowth, params: Params<'_>) -> Option<BootMenuGrowth> {
        let to = self.registry.function(growth.to())?;
        let is_open =
            self.projection.callable(growth.func()) && self.projection.callable(growth.to());
        is_open.then(|| BootMenuGrowth {
            func: growth.func().to_owned(),
            to: growth.to().to_owned(),
            param: growth.param().to_owned(),
            narrowed: params
                .narrow
                .is_some_and(|param| self.projection.takes(to, param)),
        })
    }

    fn switcher(&self, switcher: &MenuSwitcher) -> Option<BootSwitcher> {
        if !self.projection.callable(switcher.func()) {
            return None;
        }
        let link = |link: Option<(&str, &str)>| {
            link.filter(|(func, _)| self.projection.callable(func))
                .map(|(func, label)| BootSwitcherLink {
                    func: func.to_owned(),
                    label: label.to_owned(),
                })
        };
        Some(BootSwitcher {
            label: switcher.label_key().to_owned(),
            func: switcher.func().to_owned(),
            param: switcher.param().to_owned(),
            all: link(switcher.all_link()),
            edit: link(switcher.edit_link()),
            create: link(switcher.create_link()),
            narrow: switcher
                .narrow_value()
                .filter(|narrow| self.projection.callable(narrow.func()))
                .map(|narrow| BootSwitcherNarrow {
                    label: narrow.label_key().to_owned(),
                    func: narrow.func().to_owned(),
                    param: narrow.param().to_owned(),
                    also: Vec::new(),
                }),
        })
    }

    fn off_menu(&self, switcher: &BootSwitcher, entries: &[BootMenuItem]) -> Vec<String> {
        let (Some(narrow), Some(chooser)) =
            (&switcher.narrow, self.registry.function(&switcher.func))
        else {
            return Vec::new();
        };
        self.registry
            .functions()
            .filter(|function| {
                function.def().kind() == Kind::List
                    && kindred(
                        self.registry.products(),
                        chooser.module(),
                        function.module(),
                    )
                    && self.projection.callable(function.name())
                    && self.projection.takes(function, &switcher.param)
                    && self.projection.takes(function, &narrow.param)
                    && !stands_in(entries, function.name())
            })
            .map(|function| function.name().to_owned())
            .collect()
    }

    fn gives_way(&self, node: &MenuNode) -> bool {
        node.is_yielding()
            && self.registry.menu().iter().any(|other| {
                !other.is_yielding()
                    && other.func() == node.func()
                    && self.entry(other, Params::default()).is_some()
            })
    }

    fn entry(&self, node: &MenuNode, params: Params<'_>) -> Option<BootMenuItem> {
        let below = node.min_level().is_some_and(|minimum| self.level < minimum);
        let above = node.max_level().is_some_and(|maximum| self.level > maximum);
        if below || above {
            return None;
        }
        let function = self.registry.function(node.func());
        let label = match function {
            Some(function) => {
                self.projection.admit(function).ok()?;
                label_of(node, function)?
            }
            None => {
                let view = self.registry.view(node.func())?;
                self.projection.admits_view(view).ok()?;
                node.label_key()?
            }
        };
        let takes = |param: Option<&str>| {
            function
                .zip(param)
                .is_some_and(|(function, param)| self.projection.takes(function, param))
        };
        Some(BootMenuItem {
            path: node.path().to_owned(),
            label: label.to_owned(),
            func: node.func().to_owned(),
            kind: function.map(|function| function.def().kind()),
            icon: node.icon_name().map(str::to_owned),
            badge: node.badge_problem().map(|problem| Badge {
                problem: problem.to_owned(),
            }),
            order: node.order_value(),
            own_menu: false,
            switcher: None,
            scoped: takes(params.chosen),
            narrowed: takes(params.narrow),
            divided: node.is_divided(),
            growth: None,
            children: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel_sdk::prelude::*;
    use keel_types::{Id, Scope, Via};

    use super::*;
    use crate::loader::Composition;
    use crate::loader::testing::{Nothing, module};

    fn someone(level: Level) -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().unwrap(),
            login: "alice".into(),
            level,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    fn reading(name: &str, level: Level) -> FunctionDef {
        function::<Nothing, Nothing>(name)
            .kind(Kind::Get)
            .level(level)
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
    }

    fn board_init(r: &mut Registrar) -> Result<()> {
        r.function(reading("board.plain", Level::User))
            .function(reading("board.leveled", Level::User))
            .function(reading("board.last", Level::User))
            .function(reading("board.first", Level::User))
            .function(reading("board.mid", Level::Admin))
            .function(reading("board.late", Level::User))
            .function(reading("board.closed", Level::Admin))
            .section(MenuSection::new("system/board", "board.menu.board", "users").order(5))
            .section(MenuSection::new("system/closed", "board.menu.closed", "users").order(6))
            .menu(MenuNode::new("system/plain", "board.plain").label("board.plain").order(1))
            .menu(
                MenuNode::new("system/leveled", "board.leveled")
                    .label("board.leveled")
                    .order(9)
                    .level(Level::Admin),
            )
            .menu(MenuNode::new("system/last", "board.last").label("board.last").order(99))
            .menu(
                MenuNode::new("system/board/first", "board.first")
                    .label("board.first")
                    .order(10)
                    .level(Level::Reseller),
            )
            .menu(MenuNode::new("system/board/mid", "board.mid").label("board.mid").order(15))
            .menu(MenuNode::new("system/board/late", "board.late").label("board.late").order(20))
            .menu(MenuNode::new("system/closed/only", "board.closed").label("board.closed"))
            .i18n(
                "en",
                r#"{ "board": { "plain": "Plain", "leveled": "Leveled", "last": "Last", "first": "First",
                                "mid": "Mid", "late": "Late", "closed": "Closed",
                                "menu": { "board": "Board", "closed": "Closed" } } }"#,
            );
        Ok(())
    }

    module!(BOARD, "board", [], board_init);

    fn served(module: &'static ModuleDef, level: Level) -> Vec<BootMenuItem> {
        let frozen = Composition::new()
            .module(module)
            .resolve()
            .unwrap()
            .init()
            .unwrap()
            .freeze()
            .unwrap();
        project(frozen.registry(), &someone(level))
            .into_iter()
            .filter(|group| group.id == "system")
            .flat_map(|group| group.items)
            .collect()
    }

    fn shown(level: Level) -> Vec<BootMenuItem> {
        served(&BOARD, level)
            .into_iter()
            .filter(|item| item.func.starts_with("board."))
            .collect()
    }

    fn tabs(item: &BootMenuItem) -> Vec<&str> {
        item.children.iter().map(|tab| tab.path.as_str()).collect()
    }

    #[test]
    fn a_section_is_one_item_among_its_group_ordered_by_its_own_order_with_its_tabs_as_children() {
        let items = shown(Level::Admin);
        let paths: Vec<&str> = items.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "system/plain",
                "system/board",
                "system/closed/only",
                "system/leveled",
                "system/last"
            ]
        );
        let section = &items[1];
        assert_eq!(section.label, "board.menu.board");
        assert_eq!(section.icon.as_deref(), Some("users"));
        assert!(section.badge.is_none());
        assert_eq!(section.func, "board.first");
        assert_eq!(section.kind, Some(Kind::Get));
        assert_eq!(
            tabs(section),
            [
                "system/board/first",
                "system/board/mid",
                "system/board/late"
            ]
        );
        assert!(section.children.iter().all(|tab| tab.children.is_empty()));
        assert!(items[0].children.is_empty());
        let orders: Vec<i32> = items.iter().map(|item| item.order).collect();
        assert_eq!(orders, [1, 5, 6, 9, 99]);
        let tab_orders: Vec<i32> = section.children.iter().map(|tab| tab.order).collect();
        assert_eq!(tab_orders, [10, 15, 20]);
    }

    #[test]
    fn a_node_level_hides_the_node_from_the_menu_below_it_and_the_section_takes_the_first_admitted_tab()
     {
        let reseller = shown(Level::Reseller);
        let paths: Vec<&str> = reseller.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, ["system/plain", "system/board", "system/last"]);
        assert_eq!(
            tabs(&reseller[1]),
            ["system/board/first", "system/board/late"]
        );
        let user = shown(Level::User);
        let paths: Vec<&str> = user.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, ["system/plain", "system/board/late", "system/last"]);
        assert_eq!(user[1].func, "board.late");
    }

    #[test]
    fn a_section_with_one_admitted_tab_is_that_tab_at_the_order_of_the_section() {
        let user = shown(Level::User);
        let late = &user[1];
        assert_eq!(late.path, "system/board/late");
        assert_eq!(late.label, "board.late");
        assert_eq!(late.order, 5);
        assert!(late.children.is_empty());
    }

    fn alone_init(r: &mut Registrar) -> Result<()> {
        r.function(reading("alone.only", Level::User))
            .section(MenuSection::new("system/alone", "alone.menu.alone", "users").own_menu())
            .menu(MenuNode::new("system/alone/only", "alone.only").label("alone.only"))
            .i18n(
                "en",
                r#"{ "alone": { "only": "Only", "menu": { "alone": "Alone" } } }"#,
            );
        Ok(())
    }

    module!(ALONE, "alone", [], alone_init);

    #[test]
    fn a_section_with_a_menu_of_its_own_stays_a_section_with_one_entry() {
        let items = served(&ALONE, Level::User);
        let section = items.iter().find(|item| item.path == "system/alone");
        let section = section.expect("the section is served");
        assert!(section.own_menu);
        assert_eq!(tabs(section), ["system/alone/only"]);
    }

    #[test]
    fn a_section_without_an_admitted_tab_is_left_out() {
        let user = shown(Level::User);
        assert!(
            user.iter()
                .all(|item| !item.path.starts_with("system/closed"))
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Docked {
        yard: Option<String>,
        piers: Option<String>,
    }

    fn docked(name: &str) -> FunctionDef {
        function::<Docked, Nothing>(name)
            .kind(Kind::Get)
            .level(Level::User)
            .handler(|_: Call<Docked>| async { Ok(Nothing {}) })
    }

    fn choices(name: &str, level: Level) -> FunctionDef {
        function::<OptionsQuery, Choices>(name)
            .kind(Kind::Options)
            .level(level)
            .unowned()
            .handler(|_: Call<OptionsQuery>| async { Ok(Choices::default()) })
    }

    fn listing(name: &str, level: Level, scope: &[&str]) -> FunctionDef {
        function::<ListQuery, Page<Nothing>>(name)
            .kind(Kind::List)
            .level(level)
            .unowned()
            .ui(List::new(name).scope(scope.iter().copied()))
            .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
    }

    fn listed(name: &str, scope: &str) -> FunctionDef {
        listing(name, Level::User, &[scope])
    }

    fn fleet_init(r: &mut Registrar) -> Result<()> {
        r.function(docked("fleet.boxes"))
            .function(listed("fleet.crews", "yard"))
            .function(listed("fleet.map", "pier"))
            .function(reading("fleet.audit", Level::Admin))
            .function(choices("fleet.options", Level::Reseller))
            .function(choices("fleet.piers", Level::Admin))
            .function(reading("fleet.yards", Level::Reseller))
            .function(reading("fleet.rename", Level::Admin))
            .section(
                MenuSection::new("system/fleet", "fleet.menu.fleet", "users")
                    .own_menu()
                    .switcher(
                        MenuSwitcher::new("fleet.menu.yard", "fleet.options", "yard")
                            .all("fleet.yards", "fleet.menu.yards")
                            .edit("fleet.rename", "fleet.menu.rename")
                            .narrow("fleet.menu.piers", "fleet.piers", "piers"),
                    ),
            )
            .section(MenuSection::new("system/fleet/cargo", "fleet.menu.cargo", "boxes").order(10))
            .section(MenuSection::new("system/fleet/office", "fleet.menu.office", "users").order(5))
            .menu(
                MenuNode::new("system/fleet/cargo/crews", "fleet.crews")
                    .label("fleet.crews")
                    .order(20),
            )
            .menu(
                MenuNode::new("system/fleet/cargo/boxes", "fleet.boxes")
                    .label("fleet.boxes")
                    .order(10),
            )
            .menu(MenuNode::new("system/fleet/office/audit", "fleet.audit").label("fleet.audit"))
            .menu(
                MenuNode::new("system/fleet/map", "fleet.map")
                    .label("fleet.map")
                    .order(30)
                    .divided(),
            )
            .i18n(
                "en",
                r#"{ "fleet": {
                    "boxes": "Boxes", "crews": "Crews", "map": "Map", "audit": "Audit",
                    "menu": { "fleet": "Fleet", "cargo": "Cargo", "office": "Office",
                              "yard": "Yard", "yards": "All yards", "rename": "Rename",
                              "piers": "Piers" } } }"#,
            );
        Ok(())
    }

    module!(FLEET, "fleet", [], fleet_init);

    fn fleet(level: Level) -> BootMenuItem {
        served(&FLEET, level)
            .into_iter()
            .find(|item| item.path == "system/fleet")
            .unwrap()
    }

    #[test]
    fn a_branch_nests_its_entries_and_a_section_opens_the_first_admitted_entry_at_any_depth() {
        let user = fleet(Level::User);
        assert!(user.own_menu);
        assert_eq!(tabs(&user), ["system/fleet/cargo", "system/fleet/map"]);
        assert_eq!(user.func, "fleet.boxes");
        let [cargo, map] = user.children.as_slice() else {
            panic!("two items expected");
        };
        assert_eq!(cargo.label, "fleet.menu.cargo");
        assert_eq!(cargo.func, "fleet.boxes");
        assert!(!cargo.own_menu && !cargo.divided && map.divided);
        assert_eq!(
            tabs(cargo),
            ["system/fleet/cargo/boxes", "system/fleet/cargo/crews"]
        );
        let admin = fleet(Level::Admin);
        assert_eq!(admin.children[0].path, "system/fleet/office");
        assert_eq!(admin.func, "fleet.audit");
    }

    #[test]
    fn a_branch_without_an_admitted_entry_is_left_out() {
        assert!(!tabs(&fleet(Level::User)).contains(&"system/fleet/office"));
        assert!(tabs(&fleet(Level::Admin)).contains(&"system/fleet/office"));
    }

    #[test]
    fn only_an_entry_whose_function_takes_the_parameter_of_the_served_switcher_is_scoped() {
        let scoped = |level: Level| -> Vec<String> {
            fleet(level)
                .children
                .into_iter()
                .flat_map(|item| std::iter::once(item.clone()).chain(item.children))
                .filter(|item| item.scoped)
                .map(|item| item.path)
                .collect()
        };
        assert_eq!(
            scoped(Level::Admin),
            ["system/fleet/cargo/boxes", "system/fleet/cargo/crews"]
        );
        assert!(scoped(Level::User).is_empty());
    }

    #[test]
    fn an_entry_is_narrowed_when_its_function_takes_the_parameter_and_the_choice_is_served() {
        let narrowed = |level: Level| -> Vec<String> {
            fleet(level)
                .children
                .into_iter()
                .flat_map(|item| std::iter::once(item.clone()).chain(item.children))
                .filter(|item| item.narrowed)
                .map(|item| item.path)
                .collect()
        };
        assert_eq!(narrowed(Level::Admin), ["system/fleet/cargo/boxes"]);
        assert!(narrowed(Level::Reseller).is_empty());
    }

    fn lined_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("system/lined", "lined.menu.lined", "users").own_menu())
            .function(reading("lined.open", Level::User))
            .function(reading("lined.closed", Level::Admin))
            .i18n("en", r#"{ "lined": { "menu": { "lined": "Lined" } } }"#);
        let entries = [
            ("a", "lined.closed", true),
            ("b", "lined.open", false),
            ("c", "lined.closed", true),
            ("d", "lined.closed", false),
            ("e", "lined.open", false),
            ("f", "lined.open", false),
            ("g", "lined.closed", true),
        ];
        for (order, (name, func, divided)) in (1..).zip(entries) {
            let node = MenuNode::new(&format!("system/lined/{name}"), func)
                .label("lined.menu.lined")
                .order(order);
            r.menu(if divided { node.divided() } else { node });
        }
        Ok(())
    }

    module!(LINED, "lined", [], lined_init);

    #[test]
    fn the_line_of_a_left_out_entry_moves_to_the_next_shown_one_but_never_to_the_first() {
        let lines = |level: Level| -> Vec<(String, bool)> {
            served(&LINED, level)
                .into_iter()
                .filter(|item| item.path == "system/lined")
                .flat_map(|item| item.children)
                .map(|item| (item.path.replace("system/lined/", ""), item.divided))
                .collect()
        };
        let line = |name: &str, divided: bool| (name.to_owned(), divided);
        assert_eq!(
            lines(Level::User),
            [line("b", false), line("e", true), line("f", false)]
        );
        let admin: Vec<String> = lines(Level::Admin)
            .into_iter()
            .filter_map(|(name, divided)| divided.then_some(name))
            .collect();
        assert_eq!(admin, ["a", "c", "g"]);
    }

    fn capped_init(r: &mut Registrar) -> Result<()> {
        r.function(reading("capped.own", Level::User))
            .function(reading("capped.all", Level::User))
            .menu(
                MenuNode::new("system/own", "capped.own")
                    .label("capped.menu.own")
                    .order(1)
                    .until(Level::Reseller),
            )
            .menu(
                MenuNode::new("system/all", "capped.all")
                    .label("capped.menu.all")
                    .order(2),
            )
            .i18n(
                "en",
                r#"{ "capped": { "menu": { "own": "Own", "all": "All" } } }"#,
            );
        Ok(())
    }

    module!(CAPPED, "capped", [], capped_init);

    #[test]
    fn a_node_until_a_level_is_shown_to_that_level_and_those_below_it() {
        let shown = |level: Level| -> Vec<String> {
            served(&CAPPED, level)
                .into_iter()
                .filter(|item| item.func.starts_with("capped."))
                .map(|item| item.path)
                .collect()
        };
        for level in [Level::User, Level::Reseller] {
            assert_eq!(shown(level), ["system/own", "system/all"]);
        }
        for level in [Level::Admin, Level::Owner] {
            assert_eq!(shown(level), ["system/all"]);
        }
    }

    fn twins_init(r: &mut Registrar) -> Result<()> {
        r.function(reading("twins.shared", Level::User))
            .function(reading("twins.sealed", Level::Admin))
            .function(reading("twins.pair", Level::User))
            .function(reading("twins.lone", Level::User))
            .function(reading("twins.plain", Level::User))
            .section(
                MenuSection::new("system/spare", "twins.menu.twins", "users")
                    .own_menu()
                    .order(2),
            )
            .i18n("en", r#"{ "twins": { "menu": { "twins": "Twins" } } }"#);
        let node = |path: &str, func: &str, order: i32| {
            MenuNode::new(&format!("system/{path}"), func)
                .label("twins.menu.twins")
                .order(order)
        };
        r.menu(node("first", "twins.plain", 1))
            .menu(node("spare/copy", "twins.shared", 1).yielding())
            .menu(node("copy", "twins.shared", 3).yielding().divided())
            .menu(node("next", "twins.plain", 4))
            .menu(node("home", "twins.shared", 5).level(Level::Reseller))
            .menu(node("sealed", "twins.sealed", 6).yielding())
            .menu(node("vault", "twins.sealed", 7))
            .menu(node("left", "twins.pair", 8).yielding())
            .menu(node("right", "twins.pair", 9).yielding())
            .menu(node("lone", "twins.lone", 10).yielding());
        Ok(())
    }

    module!(TWINS, "twins", [], twins_init);

    #[test]
    fn a_yielding_entry_gives_way_only_to_a_plain_entry_of_its_function_that_the_caller_is_shown() {
        let twins = |level: Level| -> Vec<(String, bool)> {
            served(&TWINS, level)
                .into_iter()
                .filter(|item| item.func.starts_with("twins."))
                .map(|item| (item.path.replace("system/", ""), item.divided))
                .collect()
        };
        let entry = |name: &str, divided: bool| (name.to_owned(), divided);
        assert_eq!(
            twins(Level::User),
            [
                entry("first", false),
                entry("spare", false),
                entry("copy", true),
                entry("next", false),
                entry("left", false),
                entry("right", false),
                entry("lone", false),
            ]
        );
        assert_eq!(
            twins(Level::Admin),
            [
                entry("first", false),
                entry("next", true),
                entry("home", false),
                entry("vault", false),
                entry("left", false),
                entry("right", false),
                entry("lone", false),
            ]
        );
    }

    #[test]
    fn a_switcher_and_its_links_are_cut_by_what_the_principal_may_call() {
        let link = |func: &str, label: &str| {
            Some(BootSwitcherLink {
                func: func.into(),
                label: label.into(),
            })
        };
        let reseller = BootSwitcher {
            label: "fleet.menu.yard".into(),
            func: "fleet.options".into(),
            param: "yard".into(),
            all: link("fleet.yards", "fleet.menu.yards"),
            edit: None,
            create: None,
            narrow: None,
        };
        let admin = BootSwitcher {
            edit: link("fleet.rename", "fleet.menu.rename"),
            narrow: Some(BootSwitcherNarrow {
                label: "fleet.menu.piers".into(),
                func: "fleet.piers".into(),
                param: "piers".into(),
                also: Vec::new(),
            }),
            ..reseller.clone()
        };
        assert_eq!(fleet(Level::Admin).switcher, Some(admin));
        assert_eq!(fleet(Level::Reseller).switcher, Some(reseller));
        assert_eq!(fleet(Level::User).switcher, None);
    }

    fn dock_init(r: &mut Registrar) -> Result<()> {
        let both = ["yard", "piers"];
        r.function(listing("dock.tab", Level::User, &both))
            .function(listing("dock.found", Level::User, &both))
            .function(listing("dock.sealed", Level::Owner, &both))
            .function(listing("dock.half", Level::User, &["yard"]))
            .function(docked("dock.probe"))
            .function(choices("dock.options", Level::User))
            .function(choices("dock.piers", Level::User))
            .section(
                MenuSection::new("system/dock", "dock.menu.dock", "users")
                    .own_menu()
                    .switcher(
                        MenuSwitcher::new("dock.menu.yard", "dock.options", "yard").narrow(
                            "dock.menu.piers",
                            "dock.piers",
                            "piers",
                        ),
                    ),
            )
            .menu(MenuNode::new("system/dock/tab", "dock.tab").label("dock.tab"))
            .i18n(
                "en",
                r#"{ "dock": {
                    "tab": "Tab", "found": "Found", "sealed": "Sealed", "half": "Half",
                    "menu": { "dock": "Dock", "yard": "Yard", "piers": "Piers" } } }"#,
            );
        Ok(())
    }

    module!(DOCK, "dock", [], dock_init);

    fn vine_init(r: &mut Registrar) -> Result<()> {
        r.function(listing("vine.entry", Level::User, &["yard"]))
            .function(listing("vine.closed", Level::Owner, &["yard"]))
            .function(listing(
                "vine.grown",
                Level::User,
                &["yard", "piers", "sort"],
            ))
            .function(listing("vine.sealed", Level::Admin, &["yard", "sort"]))
            .function(choices("vine.options", Level::User))
            .function(choices("vine.piers", Level::User))
            .function(choices("vine.sorts", Level::Reseller))
            .section(
                MenuSection::new("system/vine", "vine.menu.vine", "users")
                    .own_menu()
                    .switcher(
                        MenuSwitcher::new("vine.menu.vine", "vine.options", "yard").narrow(
                            "vine.menu.vine",
                            "vine.piers",
                            "piers",
                        ),
                    ),
            )
            .menu(MenuNode::new("system/vine/grown", "vine.grown").label("vine.menu.vine"));
        for (branch, entry, to) in [
            ("open", "vine.entry", "vine.grown"),
            ("sealed", "vine.entry", "vine.sealed"),
            ("empty", "vine.closed", "vine.grown"),
        ] {
            let path = format!("system/vine/{branch}");
            r.section(MenuSection::new(&path, "vine.menu.vine", "boxes").grows(
                "vine.sorts",
                to,
                "sort",
            ))
            .menu(MenuNode::new(&format!("{path}/entry"), entry).label("vine.menu.vine"));
        }
        r.i18n(
            "en",
            r#"{ "vine": { "closed": "Closed", "entry": "Entry", "grown": "Grown", "sealed": "Sealed",
                            "menu": { "vine": "Vine" } } }"#,
        );
        Ok(())
    }

    module!(VINE, "vine", [], vine_init);

    #[test]
    fn a_branch_grows_when_both_functions_are_open_and_it_has_an_entry_that_is_shown() {
        let grown = |level: Level| -> Vec<(String, Option<(String, bool)>)> {
            served(&VINE, level)
                .into_iter()
                .filter(|item| item.path == "system/vine")
                .flat_map(|item| item.children)
                .filter(|item| !item.children.is_empty())
                .map(|branch| {
                    let growth = branch.growth.map(|growth| (growth.to, growth.narrowed));
                    (branch.path.replace("system/vine/", ""), growth)
                })
                .collect()
        };
        let branch = |name: &str, growth: Option<(&str, bool)>| {
            let growth = growth.map(|(to, narrowed)| (to.to_owned(), narrowed));
            (name.to_owned(), growth)
        };
        let open = branch("open", Some(("vine.grown", true)));
        assert_eq!(
            grown(Level::User),
            [branch("open", None), branch("sealed", None)]
        );
        assert_eq!(
            grown(Level::Reseller),
            [open.clone(), branch("sealed", None)]
        );
        assert_eq!(
            grown(Level::Admin),
            [open, branch("sealed", Some(("vine.sealed", false)))]
        );
    }

    fn quay_init(r: &mut Registrar) -> Result<()> {
        r.function(listing("quay.found", Level::User, &["yard", "piers"]))
            .i18n("en", r#"{ "quay": { "found": "Found" } }"#);
        Ok(())
    }

    module!(QUAY, "quay", [], quay_init);

    #[test]
    fn a_narrowing_choice_names_the_lists_of_its_module_that_take_both_and_stand_outside_the_menu()
    {
        let also = |level: Level| -> Vec<String> {
            let frozen = Composition::new()
                .module(&DOCK)
                .module(&QUAY)
                .resolve()
                .unwrap()
                .init()
                .unwrap()
                .freeze()
                .unwrap();
            project(frozen.registry(), &someone(level))
                .into_iter()
                .flat_map(|group| group.items)
                .filter(|item| item.path == "system/dock")
                .filter_map(|item| item.switcher?.narrow)
                .flat_map(|narrow| narrow.also)
                .collect()
        };
        assert_eq!(also(Level::Admin), ["dock.found"]);
        assert_eq!(also(Level::Owner), ["dock.found", "dock.sealed"]);
    }

    static HARBOUR: ProductManifest = ProductManifest {
        id: "harbour",
        name: "product.harbour.brand",
        version: "0.1.0",
        api: 1,
        brand: Brand {
            logo: "product.harbour.logo",
            hue: 30,
            chroma: 0.1,
        },
        modules: &[&DOCK, &QUAY],
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[],
        assets: &[],
        setup: None,
    };

    #[test]
    fn modules_of_one_product_are_kin_and_modules_of_none_are_not() {
        assert!(kindred(&[&HARBOUR], "dock", "quay"));
        assert!(!kindred(&[&HARBOUR], "dock", "fleet"));
        assert!(!kindred(&[], "dock", "quay"));
    }

    #[test]
    fn the_group_of_a_node_is_the_first_path_segment() {
        assert_eq!(group_of("system/accounts"), "system");
        assert_eq!(group_of("dns/zones/records"), "dns");
        assert_eq!(group_of("bare"), "bare");
        assert_eq!(group_of(""), "");
    }

    #[test]
    fn a_path_of_three_or_four_segments_belongs_to_the_section_of_its_first_two() {
        assert_eq!(section_of("access/users/tokens"), Some("access/users"));
        assert_eq!(section_of("a/b/c/d"), Some("a/b"));
        assert_eq!(parent_of("a/b/c/d"), Some("a/b/c"));
        assert_eq!(parent_of("a/b/c"), Some("a/b"));
        assert_eq!(section_of("access/users"), None);
        assert_eq!(section_of("access"), None);
        assert_eq!(section_of("a/b/c/d/e"), None);
        assert_eq!(depth_of("a/b/c"), 3);
        assert_eq!(depth_of(""), 1);
    }

    #[test]
    fn the_platform_groups_are_access_monitor_and_system_in_that_order_with_the_system_id_kept() {
        let ids: Vec<&str> = PLATFORM_GROUPS.iter().map(|group| group.id).collect();
        assert_eq!(ids, ["access", "monitor", "system"]);
        let labels: Vec<&str> = PLATFORM_GROUPS.iter().map(|group| group.label).collect();
        assert_eq!(labels, ["menu.access", "menu.monitor", "menu.system"]);
        assert!(
            PLATFORM_GROUPS
                .windows(2)
                .all(|pair| pair[0].order < pair[1].order)
        );
    }
}
