use keel_types::{Filter, FilterOp, FilterValue, Level, WidgetKind, WidgetQuery, WidgetSeries};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardWidget {
    kind: WidgetKind,
    func: String,
    title: Option<String>,
    limit: Option<u32>,
    query: Option<WidgetQuery>,
    screen: Option<String>,
    headerless: bool,
    level: Option<Level>,
    order: i32,
    aside: bool,
    stacked: bool,
    columns: Vec<String>,
    row_action: Option<String>,
}

impl DashboardWidget {
    pub fn new(kind: WidgetKind, func: &str) -> Self {
        Self {
            kind,
            func: func.to_owned(),
            title: None,
            limit: None,
            query: None,
            screen: None,
            headerless: false,
            level: None,
            order: 0,
            aside: false,
            stacked: false,
            columns: Vec::new(),
            row_action: None,
        }
    }

    pub fn props(func: &str) -> Self {
        Self::new(WidgetKind::Props, func)
    }

    pub fn chart(func: &str) -> Self {
        Self::new(WidgetKind::Chart, func)
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_owned());
        self
    }

    pub fn screen(mut self, screen: &str) -> Self {
        self.screen = Some(screen.to_owned());
        self
    }

    pub fn headerless(mut self) -> Self {
        self.headerless = true;
        self
    }

    pub fn filter(mut self, key: &str, value: &str) -> Self {
        self.query
            .get_or_insert_with(WidgetQuery::default)
            .filters
            .push(Filter {
                key: key.to_owned(),
                op: FilterOp::Eq,
                value: FilterValue::One(value.to_owned()),
            });
        self
    }

    pub fn filter_any<I, S>(mut self, key: &str, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.query
            .get_or_insert_with(WidgetQuery::default)
            .filters
            .push(Filter {
                key: key.to_owned(),
                op: FilterOp::Eq,
                value: FilterValue::Many(values.into_iter().map(Into::into).collect()),
            });
        self
    }

    pub fn series(mut self, key: &str, label: &str) -> Self {
        self.query
            .get_or_insert_with(WidgetQuery::default)
            .series
            .push(WidgetSeries {
                key: key.to_owned(),
                label: label.to_owned(),
            });
        self
    }

    pub fn list(func: &str, limit: u32) -> Self {
        Self::new(WidgetKind::List, func).limit(limit)
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn level(mut self, level: Level) -> Self {
        self.level = Some(level);
        self
    }

    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    pub fn aside(mut self) -> Self {
        self.aside = true;
        self
    }

    pub fn stacked(mut self) -> Self {
        self.stacked = true;
        self
    }

    pub fn columns<I, S>(mut self, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.columns = columns.into_iter().map(Into::into).collect();
        self
    }

    pub fn row_action(mut self, action: &str) -> Self {
        self.row_action = Some(action.to_owned());
        self
    }

    pub fn kind(&self) -> WidgetKind {
        self.kind
    }

    pub fn func(&self) -> &str {
        &self.func
    }

    pub fn title_value(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn limit_value(&self) -> Option<u32> {
        self.limit
    }

    pub fn query_value(&self) -> Option<&WidgetQuery> {
        self.query.as_ref()
    }

    pub fn screen_value(&self) -> Option<&str> {
        self.screen.as_deref()
    }

    pub fn headerless_value(&self) -> bool {
        self.headerless
    }

    pub fn level_value(&self) -> Option<Level> {
        self.level
    }

    pub fn order_value(&self) -> i32 {
        self.order
    }

    pub fn aside_value(&self) -> bool {
        self.aside
    }

    pub fn stacked_value(&self) -> bool {
        self.stacked
    }

    pub fn columns_value(&self) -> &[String] {
        &self.columns
    }

    pub fn row_action_value(&self) -> Option<&str> {
        self.row_action.as_deref()
    }

    pub fn module(&self) -> &str {
        self.func
            .split_once('.')
            .map_or(&self.func, |(module, _)| module)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardShortcut {
    screen: String,
    label: String,
    icon: String,
    badge: Option<String>,
    order: i32,
}

impl DashboardShortcut {
    pub fn new(screen: &str, label: &str, icon: &str) -> Self {
        Self {
            screen: screen.to_owned(),
            label: label.to_owned(),
            icon: icon.to_owned(),
            badge: None,
            order: 0,
        }
    }

    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    pub fn order_value(&self) -> i32 {
        self.order
    }

    pub fn badge(mut self, func: &str) -> Self {
        self.badge = Some(func.to_owned());
        self
    }

    pub fn badge_value(&self) -> Option<&str> {
        self.badge.as_deref()
    }

    pub fn screen(&self) -> &str {
        &self.screen
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn icon(&self) -> &str {
        &self.icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widget_names_its_kind_function_and_optional_limit() {
        let bare = DashboardWidget::new(WidgetKind::Stat, "dns.widget.zones");
        assert_eq!(bare.kind(), WidgetKind::Stat);
        assert_eq!(bare.func(), "dns.widget.zones");
        assert_eq!(bare.limit_value(), None);
        assert_eq!(bare.level_value(), None);
        assert_eq!(bare.module(), "dns");
        assert_eq!(
            DashboardWidget::list("notify.problem.list", 5)
                .level(Level::Admin)
                .level_value(),
            Some(Level::Admin)
        );
        let listed = DashboardWidget::list("notify.problem.list", 5);
        assert_eq!(listed.kind(), WidgetKind::List);
        assert_eq!(listed.limit_value(), Some(5));
        assert_eq!(
            listed,
            DashboardWidget::new(WidgetKind::List, "notify.problem.list").limit(5)
        );
    }

    #[test]
    fn a_widget_carries_a_title_and_a_query_and_a_shortcut_names_its_screen_label_and_icon() {
        let signins = DashboardWidget::list("audit.list", 5)
            .title("home.signins")
            .filter("function", "auth.login");
        assert_eq!(signins.title_value(), Some("home.signins"));
        let query = signins.query_value().expect("a query");
        assert_eq!(query.filters.len(), 1);
        assert_eq!(query.filters[0].key, "function");
        assert!(query.series.is_empty());
        let several = DashboardWidget::list("audit.list", 5)
            .filter_any("function", ["auth.login", "auth.su"]);
        assert_eq!(
            several.query_value().expect("a query").filters,
            [Filter {
                key: "function".into(),
                op: FilterOp::Eq,
                value: FilterValue::Many(vec!["auth.login".into(), "auth.su".into()]),
            }]
        );
        let chart = DashboardWidget::chart("stats.series")
            .series("host.cpu.busy", "home.cpu")
            .series("host.memory.used", "home.memory");
        assert_eq!(chart.kind(), WidgetKind::Chart);
        let keys: Vec<&str> = chart
            .query_value()
            .expect("a query")
            .series
            .iter()
            .map(|series| series.key.as_str())
            .collect();
        assert_eq!(keys, ["host.cpu.busy", "host.memory.used"]);
        assert_eq!(
            DashboardWidget::props("update.about").kind(),
            WidgetKind::Props
        );
        assert_eq!(DashboardWidget::props("update.about").query_value(), None);
        assert!(!DashboardWidget::list("update.log", 5).headerless_value());
        assert!(
            DashboardWidget::list("update.log", 5)
                .headerless()
                .headerless_value()
        );
        let about = DashboardWidget::props("update.about").screen("update.install");
        assert_eq!(about.screen_value(), Some("update.install"));
        assert_eq!(DashboardWidget::props("update.about").screen_value(), None);
        let tile = DashboardShortcut::new("hosting.site.create", "home.new_site", "globe");
        assert_eq!(
            (tile.screen(), tile.label(), tile.icon()),
            ("hosting.site.create", "home.new_site", "globe")
        );
        assert_eq!(tile.badge_value(), None);
        assert_eq!(
            tile.badge("update.badge").badge_value(),
            Some("update.badge")
        );
    }

    #[test]
    fn a_widget_and_a_shortcut_take_an_order_and_a_widget_a_column_a_layout_and_a_row_action() {
        let bare = DashboardWidget::list("task.list", 5);
        assert_eq!(bare.order_value(), 0);
        assert!(!bare.aside_value() && !bare.stacked_value());
        assert!(bare.columns_value().is_empty());
        assert_eq!(bare.row_action_value(), None);
        let tuned = DashboardWidget::list("task.list", 5)
            .order(30)
            .aside()
            .stacked()
            .columns(["function", "state"])
            .row_action("open");
        assert_eq!(tuned.order_value(), 30);
        assert!(tuned.aside_value() && tuned.stacked_value());
        assert_eq!(tuned.columns_value(), ["function", "state"]);
        assert_eq!(tuned.row_action_value(), Some("open"));
        let tile = DashboardShortcut::new("hosting.user.create", "home.new_user", "user-plus");
        assert_eq!(tile.order_value(), 0);
        assert_eq!(tile.order(-2).order_value(), -2);
    }
}
