use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use keel_sdk::runtime::{
    Contributions, Guard, HookDef, Invoker, Ownership, PermissionDef, ServiceKey, Services,
    StartHook, StopHook, UiError, ViewDef, property_names,
};
use keel_sdk::system::{
    AccountSource, AdvisoryLock, Backups, Caller, Components, EventRelay, Extension, Extensions,
    ExternalHook, Installation, LanguageSource, LimitSource, LiveEvents, OutboxSubscriber,
    PanelAddress, PanelNames, ParamMasker, PermissionCatalogue, PrincipalSource, SecretCipher,
    TaskGate, TaskRunner, Texts,
};
use keel_sdk::ui::SELECTED_TOKEN;
use keel_sdk::{
    BackupSource, ComponentDef, ConfigSection, ConfigTemplate, DashboardShortcut, DashboardWidget,
    FunctionDef, MenuNode, MenuSection, MenuSwitcher, ProductManifest, ProgramState,
    SettingsSource, StatCollector,
};
use keel_types::descriptor::{Control, KeelAttrs, OptionsBy, UiAttrs, X_KEEL, X_UI};
use keel_types::ui::{
    ActionRole, ColumnFilter, ColumnType, Confirm, ConfirmInput, Layout, ScreenResult, ScreenUi,
};
use keel_types::{
    Access, AssistantRight, Descriptor, Idempotency, Kind, Level, Mode, Platform, WidgetKind,
};
use schemars::Schema;
use serde_json::Value;

use super::composition::Sections;
use super::composition::{API, Graph};
use super::i18n::{Catalogue, REQUIRED_LANGUAGE, leaves, placeholder_fault};
use super::icons::{ICONS_FILE, IconSet};
use super::init::Initialised;
use super::settings::DefaultSettings;
use super::{keys, patch, section};
use crate::assistant;
use crate::backup;
use crate::clock::Clock;
use crate::components::{self, Switches};
use crate::dispatcher::guards::RegisteredPermissions;
use crate::dispatcher::idempotency::Fingerprints;
use crate::dispatcher::strip::{Plan, describes_band_row, describes_row};
use crate::dispatcher::{CallerHandle, GateHandle, LiveBus, MaskHandle, OutboxFeed};
use crate::doctor;
use crate::instance;
use crate::keel::{
    COMPONENT_LIST, COMPONENT_REMOVAL, PRODUCT_LIST, PRODUCT_TASK, ProgramLinks, SetupHandle,
    StoredAccounts, StoredLimits, StoredPrincipals, link_programs, link_setups,
};
use crate::menu::{
    BRANCH_DEPTH, ENTRY_DEPTH, PLATFORM_GROUPS, SECTION_DEPTH, depth_of, group_of,
    has_empty_segment, is_under, label_of, parent_of,
};
use crate::names::KnownNames;
use crate::product_setup::Steps;
use crate::products::Composed;
use crate::registry::{Function, Group, Hook, ModuleInfo, Registry, View};
use crate::restart;
use crate::secret::DataKeyCipher;
use crate::storage::SessionLocks;
use crate::texts::Dictionaries;

const PLATFORM: &str = "the platform";
const READ_BY_ITS_VIEW: &str = "settings.set";
const NOT_A_STRING: &str = "that member of the answer of ui.read is not a string";
const NOT_NOTICES: &str = "that member of the answer of ui.read is not an array of Notice";

enum LinkPlace {
    Install,
    Modules,
    Remove { window: String },
}

pub struct Frozen {
    pub(super) graph: Graph,
    pub(super) registry: Arc<Registry>,
    pub(super) lifecycle: Vec<Lifecycle>,
    pub(super) locks: Arc<SessionLocks>,
    pub(super) backups: Arc<backup::Handle>,
}

pub(super) struct Lifecycle {
    pub module: String,
    pub attach: Option<StartHook>,
    pub start: Option<StartHook>,
    pub ready: Option<StartHook>,
    pub stop: Option<StopHook>,
}

#[derive(Debug, thiserror::Error)]
pub struct FreezeError {
    problems: Vec<FreezeProblem>,
}

#[derive(Debug, thiserror::Error)]
pub enum FreezeProblem {
    #[error("module {module} requires the service {service}, which no module provides")]
    ServiceMissing { module: String, service: String },
    #[error("the service {service} is provided by both {first} and {second}")]
    ServiceProvidedTwice {
        service: String,
        first: String,
        second: String,
    },
    #[error(
        "an invoker is registered by both {first} and {second}; the kernel has one invoker slot"
    )]
    InvokerProvidedTwice { first: String, second: String },
    #[error("the section {section} of {file} is claimed by both {first} and {second}")]
    SectionClaimedTwice {
        file: String,
        section: String,
        first: String,
        second: String,
    },
    #[error("module {module}: the backup source {name} does not carry the module prefix")]
    BackupSourceName { module: String, name: String },
    #[error(
        "module {module}: the backup source {name} forgets {table}.{column}, which is not a lowercase ascii name"
    )]
    BackupForgetName {
        module: String,
        name: String,
        table: String,
        column: String,
    },
    #[error(
        "module {module}: the backup source {name} forgets a column of {table}, which does not carry the module prefix"
    )]
    BackupForgetForeign {
        module: String,
        name: String,
        table: String,
    },
    #[error("the backup source {name} is contributed by both {first} and {second}")]
    BackupSourceClaimedTwice {
        name: String,
        first: String,
        second: String,
    },
    #[error("the configuration template {id} is contributed by both {first} and {second}")]
    TemplateClaimedTwice {
        id: String,
        first: String,
        second: String,
    },
    #[error("module {module}: the section {section} of {file} does not fit at {path}: {reason}")]
    SectionInvalid {
        module: String,
        file: String,
        section: String,
        path: String,
        reason: String,
    },
    #[error("the function {function} is registered by both {first} and {second}")]
    FunctionRegisteredTwice {
        function: String,
        first: String,
        second: String,
    },
    #[error("the permission {permission} is registered by both {first} and {second}")]
    PermissionRegisteredTwice {
        permission: String,
        first: String,
        second: String,
    },
    #[error("the view {view} is registered by both {first} and {second}")]
    ViewRegisteredTwice {
        view: String,
        first: String,
        second: String,
    },
    #[error(
        "module {module}: view {view} names the permission {permission}, which no module registers"
    )]
    ViewPermissionUnknown {
        module: String,
        view: String,
        permission: String,
    },
    #[error("module {module}: {kind} hook on {function}, which is not registered")]
    HookTarget {
        module: String,
        kind: &'static str,
        function: String,
    },
    #[error("module {module}: external hook on {function}; keel.* and auth.* take none")]
    ExternalClosed { module: String, function: String },
    #[error("module {module}: patch on {target}, which is not registered")]
    PatchTarget { module: String, target: String },
    #[error(
        "module {module}: patch on {target}, whose parameters have no properties to add a field to"
    )]
    PatchNotPatchable { module: String, target: String },
    #[error(
        "module {module}: patch on {target} weakens access from {} to {}",
        access(.from),
        access(.to)
    )]
    PatchWeakensAccess {
        module: String,
        target: String,
        from: Access,
        to: Access,
    },
    #[error("module {module}: patch on {target} adds the field {field} without a store hook")]
    PatchFieldWithoutStore {
        module: String,
        target: String,
        field: String,
    },
    #[error(
        "module {module}: patch on {target} adds the field {field}, which the function already has"
    )]
    PatchFieldExists {
        module: String,
        target: String,
        field: String,
    },
    #[error(
        "module {module}: patch on {target} places {field} after {after}, which the function does not have"
    )]
    PatchAfterUnknown {
        module: String,
        target: String,
        field: String,
        after: String,
    },
    #[error("function {function}: {source}")]
    Descriptor {
        function: String,
        #[source]
        source: UiError,
    },
    #[error(
        "module {module}: function {function} answers a task, and no module provides a task runner"
    )]
    TaskRunnerMissing { module: String, function: String },
    #[error(
        "module {module}: function {function} can become a job, whose stored parameters would hold the secret field {field}"
    )]
    TaskStoresSecret {
        module: String,
        function: String,
        field: String,
    },
    #[error(
        "function {function}: field {field} carries an invalid {namespace} attribute: {reason}"
    )]
    Attrs {
        function: String,
        field: String,
        namespace: &'static str,
        reason: String,
    },
    #[error(
        "function {function}: field {field} has {X_KEEL}.component but is required, so no call could pass while the component is off"
    )]
    ComponentFieldRequired { function: String, field: String },
    #[error(
        "function {function}: field {field} has the file control without {X_KEEL}.file naming maxBytes and types"
    )]
    FileAttrsMissing { function: String, field: String },
    #[error(
        "function {function}: result field {field} names {sibling} in {X_UI}.{attr}, which {problem}"
    )]
    ResultAttr {
        function: String,
        field: String,
        attr: &'static str,
        sibling: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: field {field} chooses its check by {sibling}, which is not a parameter beside it"
    )]
    CheckBySibling {
        function: String,
        field: String,
        sibling: String,
    },
    #[error(
        "function {function}: field {field} chooses its options by {sibling}, which is not a parameter beside it"
    )]
    OptionsBySibling {
        function: String,
        field: String,
        sibling: String,
    },
    #[error("function {function}: field {field} has {X_KEEL}.optionsBy without a case")]
    OptionsByWithoutCases { function: String, field: String },
    #[error("function {function}: field {field} has both {X_KEEL}.options and {X_KEEL}.optionsBy")]
    OptionsByWithOptions { function: String, field: String },
    #[error("function {function}: field {field} has the matrix control without {X_KEEL}.options")]
    MatrixWithoutOptions { function: String, field: String },
    #[error("function {function}: field {field} has the matrix control, but {problem}")]
    MatrixShape {
        function: String,
        field: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: field {field} names {target} in {X_UI}.implies of {property}, which is not another boolean property of its items"
    )]
    MatrixImplies {
        function: String,
        field: String,
        property: String,
        target: String,
    },
    #[error("function {function}: field {field} has the textarea control but is not a string")]
    TextareaNotString { function: String, field: String },
    #[error("function {function}: field {field} has the checkbox control but is not a boolean")]
    CheckboxNotBoolean { function: String, field: String },
    #[error("function {function}: field {field} has {X_UI}.caption but not the checkbox control")]
    CaptionWithoutCheckbox { function: String, field: String },
    #[error("function {function}: field {field} has {X_UI}.clearable, but {problem}")]
    Clearable {
        function: String,
        field: String,
        problem: &'static str,
    },
    #[error("function {function}: field {field} names {target} in {X_UI}.beside, but {problem}")]
    Beside {
        function: String,
        field: String,
        target: String,
        problem: &'static str,
    },
    #[error("function {function}: field {field} has {X_UI}.notice, but {problem}")]
    Notice {
        function: String,
        field: String,
        problem: &'static str,
    },
    #[error("function {function}: field {field} has the select control on an array, but {problem}")]
    SelectArray {
        function: String,
        field: String,
        problem: &'static str,
    },
    #[error("function {function}: {member} {column} holds tags, which take no {what}")]
    TagsColumn {
        function: String,
        member: String,
        column: String,
        what: &'static str,
    },
    #[error(
        "module {module}: function {function}: {member} {column} has a level, but the row schema does not describe it"
    )]
    ColumnLevel {
        module: String,
        function: String,
        member: String,
        column: String,
    },
    #[error(
        "function {function}: column {column} nests rows by {member} in nested_from, but {problem}"
    )]
    NestedFrom {
        function: String,
        column: String,
        member: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: column {column} takes its words from {member} in words_from, but the row schema has no member of that name"
    )]
    WordsFrom {
        function: String,
        column: String,
        member: String,
    },
    #[error(
        "function {function}: page {page} takes its hint from {member} in hint_from, but {problem}"
    )]
    PageHintFrom {
        function: String,
        page: String,
        member: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: page {page} takes its notes from {member} in notes_from, but {problem}"
    )]
    PageNotesFrom {
        function: String,
        page: String,
        member: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: field {field} takes its help from {member} in {X_UI}.helpFrom, but {problem}"
    )]
    HelpFrom {
        function: String,
        field: String,
        member: String,
        problem: &'static str,
    },
    #[error("function {function}: action {action} asks for the name of the row, but {problem}")]
    ConfirmName {
        function: String,
        action: String,
        problem: &'static str,
    },
    #[error("function {function}: the upload carries no form block to render its fields")]
    UploadWithoutForm { function: String },
    #[error("function {function}: only a download can be post only, not {kind}")]
    PostOnlyNotDownload {
        function: String,
        kind: &'static str,
    },
    #[error("function {function}: a byte stream {problem}")]
    Pipe {
        function: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload} without {X_KEEL}.options"
    )]
    UploadWithoutOptions {
        function: String,
        field: String,
        upload: String,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload} but is not a string field"
    )]
    UploadNotString {
        function: String,
        field: String,
        upload: String,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload}, which has {found} file fields, not exactly one"
    )]
    UploadFileFields {
        function: String,
        field: String,
        upload: String,
        found: usize,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload}, which has no required field beside the file to carry its name"
    )]
    UploadNameMissing {
        function: String,
        field: String,
        upload: String,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload}, which has {} required fields beside the file ({}), not one",
        .names.len(),
        .names.join(", ")
    )]
    UploadNameFields {
        function: String,
        field: String,
        upload: String,
        names: Vec<String>,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload}, whose required field {name} beside the file is not a string"
    )]
    UploadNameType {
        function: String,
        field: String,
        upload: String,
        name: String,
    },
    #[error(
        "function {function}: field {field} names the upload function {upload}, whose result has no string property {name}"
    )]
    UploadResult {
        function: String,
        field: String,
        upload: String,
        name: String,
    },
    #[error("function {function}: it requires an idempotency key, which {reason}")]
    IdempotencyRequired {
        function: String,
        reason: &'static str,
    },
    #[error("function {function}: ui.multi names {field}, which is {problem}")]
    Multi {
        function: String,
        field: String,
        problem: &'static str,
    },
    #[error("function {function}: ui.multi needs {missing} to apply a group edit row by row")]
    MultiWithout {
        function: String,
        missing: &'static str,
    },
    #[error("function {function}: ui.read loads the form by {problem}")]
    ReadKey { function: String, problem: String },
    #[error("{ICONS_FILE} embedded in the kernel is not a JSON array of icon names: {reason}")]
    IconSet { reason: String },
    #[error(
        "function {function}: {member} names the icon {icon}, which is outside the phoenix icon set"
    )]
    Icon {
        function: String,
        member: String,
        icon: String,
    },
    #[error(
        "module {module}: menu node {path} names the icon {icon}, which is outside the phoenix icon set"
    )]
    MenuIcon {
        module: String,
        path: String,
        icon: String,
    },
    #[error(
        "{owner}: the menu group {group} names the icon {icon}, which is outside the phoenix icon set"
    )]
    GroupIcon {
        owner: String,
        group: String,
        icon: String,
    },
    #[error(
        "module {module}: menu section {path} names the icon {icon}, which is outside the phoenix icon set"
    )]
    MenuSectionIcon {
        module: String,
        path: String,
        icon: String,
    },
    #[error("function {function}: {member} names {target}, which is not registered")]
    Reference {
        function: String,
        member: String,
        target: String,
    },
    #[error(
        "function {function}: {member} names {target}, which is a {} function, not {}",
        kind(*.found),
        kind(*.expected)
    )]
    ReferenceKind {
        function: String,
        member: String,
        target: String,
        expected: Kind,
        found: Kind,
    },
    #[error(
        "function {function}: {member} names the action {action}, which the screen does not have"
    )]
    ActionUnknown {
        function: String,
        member: String,
        action: String,
    },
    #[error(
        "function {function}: the action {action} is offered only in a row but is not a row action"
    )]
    ActionRowOnly { function: String, action: String },
    #[error("function {function}: the action {action} is offered only by a notice, but {problem}")]
    ActionNoticeOnly {
        function: String,
        action: String,
        problem: &'static str,
    },
    #[error(
        "function {function}: {member} names the permission {permission}, which no module registers"
    )]
    PermissionUnknown {
        function: String,
        member: String,
        permission: String,
    },
    #[error("module {module}: menu node {path} points at {function}, which is not registered")]
    MenuFunction {
        module: String,
        path: String,
        function: String,
    },
    #[error("a {widget} dashboard widget points at {function}, which is {problem}")]
    WidgetFunction {
        widget: &'static str,
        function: String,
        problem: &'static str,
    },
    #[error("a {widget} dashboard widget points at {function} and its query {problem}")]
    WidgetQuery {
        widget: &'static str,
        function: String,
        problem: String,
    },
    #[error("a {widget} dashboard widget points at {function} and its layout {problem}")]
    WidgetLayout {
        widget: &'static str,
        function: String,
        problem: String,
    },
    #[error("a {widget} dashboard widget over {function} opens {screen}, which is not registered")]
    WidgetScreen {
        widget: &'static str,
        function: String,
        screen: String,
    },
    #[error("function {function}: action {action} passes $selected, but {problem}")]
    SelectedRows {
        function: String,
        action: String,
        problem: String,
    },
    #[error("function {function}: action {action} shows a number, but {problem}")]
    ActionCountPlace {
        function: String,
        action: String,
        problem: &'static str,
    },
    #[error("function {function}: action {action} counts from {count_from}, which {problem}")]
    ActionCount {
        function: String,
        action: String,
        count_from: String,
        problem: &'static str,
    },
    #[error("the dashboard shortcut {screen} takes its badge from {badge}, which {problem}")]
    ShortcutBadge {
        screen: String,
        badge: String,
        problem: &'static str,
    },
    #[error("the dashboard shortcut {screen} {problem}")]
    Shortcut {
        screen: String,
        problem: &'static str,
    },
    #[error(
        "the dashboard shortcut {screen} names the icon {icon}, which is outside the phoenix icon set"
    )]
    ShortcutIcon { screen: String, icon: String },
    #[error("the component {component} {problem}")]
    Component { component: String, problem: String },
    #[error("the menu path {path} is registered by both {first} and {second}")]
    MenuPathTwice {
        path: String,
        first: String,
        second: String,
    },
    #[error(
        "module {module}: menu node {path} names the group {group}, which no enabled product declares"
    )]
    MenuGroupUnknown {
        module: String,
        path: String,
        group: String,
    },
    #[error("the menu group {group} is declared by both {first} and {second}")]
    MenuGroupTwice {
        group: String,
        first: String,
        second: String,
    },
    #[error("the menu section {path} is declared by both {first} and {second}")]
    MenuSectionTwice {
        path: String,
        first: String,
        second: String,
    },
    #[error(
        "module {module}: menu section {path} is not a path of the form group/section or group/section/branch"
    )]
    MenuSectionPath { module: String, path: String },
    #[error(
        "module {module}: menu section {path} is a branch of {section}, which is not a section with a menu of its own"
    )]
    MenuBranchParent {
        module: String,
        path: String,
        section: String,
    },
    #[error(
        "module {module}: menu section {path} is a branch, which cannot have a menu of its own"
    )]
    MenuBranchOwnMenu { module: String, path: String },
    #[error("module {module}: menu section {path} is a branch, which cannot have a switcher")]
    MenuBranchSwitcher { module: String, path: String },
    #[error("module {module}: menu section {path} has a switcher but no menu of its own")]
    MenuSwitcherWithoutOwnMenu { module: String, path: String },
    #[error(
        "module {module}: the switcher of menu section {path} takes its choices from {function}, which is not a registered options function"
    )]
    MenuSwitcherFunction {
        module: String,
        path: String,
        function: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} names {function} for {link}, which is not a registered function"
    )]
    MenuSwitcherLink {
        module: String,
        path: String,
        link: &'static str,
        function: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} chooses the parameter {param}, which no entry of the section takes"
    )]
    MenuSwitcherUnscoped {
        module: String,
        path: String,
        param: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} narrows by {function}, which is not a registered options function"
    )]
    MenuNarrowFunction {
        module: String,
        path: String,
        function: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} narrows by the parameter {param}, which it already chooses"
    )]
    MenuNarrowParam {
        module: String,
        path: String,
        param: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} narrows by {function}, which does not take scope.{param}"
    )]
    MenuNarrowUnscoped {
        module: String,
        path: String,
        function: String,
        param: String,
    },
    #[error(
        "module {module}: the switcher of menu section {path} narrows by the parameter {param}, which no entry of the section takes"
    )]
    MenuNarrowUntaken {
        module: String,
        path: String,
        param: String,
    },
    #[error(
        "module {module}: menu section {path} grows, but it is not a branch of a section with a menu of its own and a switcher"
    )]
    MenuGrowthPlace { module: String, path: String },
    #[error(
        "module {module}: menu section {path} grows from {function}, which is not a registered options function"
    )]
    MenuGrowthFunction {
        module: String,
        path: String,
        function: String,
    },
    #[error(
        "module {module}: menu section {path} grows from {function}, which does not take scope.{param}"
    )]
    MenuGrowthUnscoped {
        module: String,
        path: String,
        function: String,
        param: String,
    },
    #[error(
        "module {module}: menu section {path} grows into {function}, which is not a registered list function"
    )]
    MenuGrowthList {
        module: String,
        path: String,
        function: String,
    },
    #[error(
        "module {module}: menu section {path} grows into {function}, which does not take the parameter {param}"
    )]
    MenuGrowthUntaken {
        module: String,
        path: String,
        function: String,
        param: String,
    },
    #[error(
        "module {module}: menu section {path} grows by the parameter {param}, which the switcher of its section already chooses"
    )]
    MenuGrowthParam {
        module: String,
        path: String,
        param: String,
    },
    #[error(
        "module {module}: menu section {path} names the group {group}, which no enabled product declares"
    )]
    MenuSectionGroupUnknown {
        module: String,
        path: String,
        group: String,
    },
    #[error("module {module}: menu node {path} has an empty path segment")]
    MenuPathEmptySegment { module: String, path: String },
    #[error("module {module}: menu node {path} is deeper than four segments")]
    MenuPathDepth { module: String, path: String },
    #[error(
        "module {module}: menu node {path} is a tab of the section {section}, which no module declares"
    )]
    MenuNodeSectionUnknown {
        module: String,
        path: String,
        section: String,
    },
    #[error(
        "module {module}: menu node {path} is an entry of the branch {branch}, which no module declares"
    )]
    MenuNodeBranchUnknown {
        module: String,
        path: String,
        branch: String,
    },
    #[error("module {module}: menu node {path} takes the path of a menu section")]
    MenuNodeIsSection { module: String, path: String },
    #[error(
        "module {module}: menu node {path} has no label and {function} has no screen title to use instead"
    )]
    MenuLabel {
        module: String,
        path: String,
        function: String,
    },
    #[error("product {product}: the {lang} dictionary is not a JSON object: {reason}")]
    BundleDictionary {
        product: String,
        lang: String,
        reason: String,
    },
    #[error("product {product}: the asset {asset} is shipped twice")]
    AssetTwice { product: String, asset: String },
    #[error("{owner}: the {REQUIRED_LANGUAGE} dictionary has no entry for {key}")]
    Translation { owner: String, key: String },
    #[error(
        "{owner}: the {REQUIRED_LANGUAGE} dictionary has no entry for {key} nor for the shared {shared}"
    )]
    TranslationInherited {
        owner: String,
        key: String,
        shared: String,
    },
    #[error("the {lang} dictionaries of {first} and {second} both define {key}")]
    TranslationConflict {
        lang: String,
        key: String,
        first: String,
        second: String,
    },
    #[error(
        "{owner}: the {lang} entry {key} carries the placeholder {found:?}; placeholders are written {{name}}"
    )]
    Placeholder {
        owner: String,
        lang: String,
        key: String,
        found: String,
    },
    #[error("function {function}: {problem}")]
    Layout { function: String, problem: String },
    #[error("function {function}: ui.scope needs a list function, not {kind}")]
    ScopeWithoutList {
        function: String,
        kind: &'static str,
    },
    #[error("function {function}: ui.paging needs a list function, not {kind}")]
    PagingWithoutList {
        function: String,
        kind: &'static str,
    },
    #[error("function {function}: ui.after needs an action or a get function, not {kind}")]
    AfterWithoutAction {
        function: String,
        kind: &'static str,
    },
    #[error("function {function}: ui.after names {target}, which {problem}")]
    After {
        function: String,
        target: String,
        problem: &'static str,
    },
    #[error("module {module}: assistants cannot be given {function}: {reason}")]
    Assistant {
        module: String,
        function: String,
        reason: &'static str,
    },
}

fn access(access: &Access) -> String {
    match &access.permission {
        Some(permission) => format!("level {}, permission {permission}", access.level),
        None => format!("level {}", access.level),
    }
}

fn is_string(schema: &Value, defs: Option<&Value>, depth: usize) -> bool {
    const DEPTH: usize = 8;
    if depth > DEPTH {
        return false;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        return reference
            .strip_prefix("#/$defs/")
            .and_then(|name| defs.and_then(|defs| defs.get(name)))
            .is_some_and(|target| is_string(target, defs, depth + 1));
    }
    match schema.get("type") {
        Some(Value::String(kind)) => return kind == "string",
        Some(Value::Array(kinds)) => {
            return kinds
                .iter()
                .filter(|kind| kind.as_str() != Some("null"))
                .all(|kind| kind.as_str() == Some("string"))
                && kinds.iter().any(|kind| kind.as_str() == Some("string"));
        }
        _ => {}
    }
    ["anyOf", "oneOf", "allOf"].iter().any(|combinator| {
        schema
            .get(*combinator)
            .and_then(Value::as_array)
            .is_some_and(|branches| {
                let mut live = branches
                    .iter()
                    .filter(|branch| branch.get("type").and_then(Value::as_str) != Some("null"))
                    .peekable();
                live.peek().is_some() && live.all(|branch| is_string(branch, defs, depth + 1))
            })
    })
}

fn is_text(schema: &Value, defs: Option<&Value>) -> bool {
    is_string(schema, defs, 0)
}

fn is_notices(schema: &Value, defs: Option<&Value>) -> bool {
    is_array(schema, defs)
        && dereferenced(schema, defs)
            .and_then(|array| array.get("items"))
            .and_then(|items| dereferenced(items, defs))
            .and_then(|item| item.get("properties"))
            .and_then(Value::as_object)
            .is_some_and(|members| {
                members.contains_key("tone")
                    && members
                        .get("title")
                        .is_some_and(|title| is_text(title, defs))
            })
}

fn admits_null(schema: &Value, defs: Option<&Value>, depth: usize) -> bool {
    const DEPTH: usize = 8;
    if depth > DEPTH {
        return false;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        return reference
            .strip_prefix("#/$defs/")
            .and_then(|name| defs.and_then(|defs| defs.get(name)))
            .is_some_and(|target| admits_null(target, defs, depth + 1));
    }
    match schema.get("type") {
        Some(Value::String(kind)) => return kind == "null",
        Some(Value::Array(kinds)) => {
            return kinds.iter().any(|kind| kind.as_str() == Some("null"));
        }
        _ => {}
    }
    ["anyOf", "oneOf"].iter().any(|combinator| {
        schema
            .get(*combinator)
            .and_then(Value::as_array)
            .is_some_and(|branches| {
                branches
                    .iter()
                    .any(|branch| admits_null(branch, defs, depth + 1))
            })
    })
}

fn is_array(schema: &Value, defs: Option<&Value>) -> bool {
    let Some(array) = dereferenced(schema, defs) else {
        return false;
    };
    match array.get("type") {
        Some(Value::String(kind)) => kind == "array",
        Some(Value::Array(kinds)) => {
            kinds.iter().any(|kind| kind.as_str() == Some("array"))
                && kinds
                    .iter()
                    .all(|kind| matches!(kind.as_str(), Some("array" | "null")))
        }
        _ => false,
    }
}

fn is_strings(schema: &Value, defs: Option<&Value>) -> bool {
    is_array(schema, defs)
        && dereferenced(schema, defs)
            .and_then(|array| array.get("items"))
            .is_some_and(|items| is_string(items, defs, 0))
}

struct Member<'a> {
    path: String,
    schema: &'a Value,
    listed: bool,
}

fn has_name(result: &Schema) -> bool {
    let result = result.as_value();
    result
        .get("properties")
        .and_then(|properties| properties.get("name"))
        .is_some_and(|schema| is_string(schema, result.get("$defs"), 0))
}

fn members(schema: &Schema) -> Vec<Member<'_>> {
    let mut found = Vec::new();
    if let Some(root) = schema.as_object() {
        let at = Member {
            path: String::new(),
            schema: schema.as_value(),
            listed: false,
        };
        collect_members(&at, root.get("$defs"), 0, &mut found);
    }
    found
}

fn collect_members<'a>(
    at: &Member<'a>,
    defs: Option<&'a Value>,
    depth: usize,
    found: &mut Vec<Member<'a>>,
) {
    const DEPTH: usize = 16;
    if depth > DEPTH {
        return;
    }
    let into = |schema: &'a Value, listed: bool| Member {
        path: at.path.clone(),
        schema,
        listed,
    };
    if let Some(target) = at
        .schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix("#/$defs/"))
        .and_then(|name| defs.and_then(|defs| defs.get(name)))
    {
        collect_members(&into(target, at.listed), defs, depth + 1, found);
    }
    for combinator in ["anyOf", "oneOf", "allOf"] {
        let branches = at.schema.get(combinator).and_then(Value::as_array);
        for branch in branches.into_iter().flatten() {
            collect_members(&into(branch, at.listed), defs, depth + 1, found);
        }
    }
    if let Some(items) = at.schema.get("items") {
        collect_members(&into(items, true), defs, depth + 1, found);
    }
    let properties = at.schema.get("properties").and_then(Value::as_object);
    for (name, property) in properties.into_iter().flatten() {
        let path = if at.path.is_empty() {
            name.clone()
        } else {
            format!("{}.{name}", at.path)
        };
        let member = Member {
            path,
            schema: property,
            listed: at.listed,
        };
        found.push(Member {
            path: member.path.clone(),
            ..member
        });
        collect_members(&member, defs, depth + 1, found);
    }
}

fn has_enum_items(schema: &Value, defs: Option<&Value>) -> bool {
    dereferenced(schema, defs)
        .and_then(|array| array.get("items"))
        .and_then(|items| dereferenced(items, defs))
        .is_some_and(|items| items.get("enum").is_some())
}

fn drawn_pages<'a>(
    descriptor: &'a Descriptor,
    properties: &'a serde_json::Map<String, Value>,
    attrs: &BTreeMap<&str, UiAttrs>,
) -> Vec<Vec<&'a str>> {
    let declared: Vec<Vec<&str>> = match descriptor.ui.as_ref().filter(|ui| !ui.pages.is_empty()) {
        Some(ui) => ui
            .pages
            .iter()
            .map(|page| page.fields.iter().map(String::as_str).collect())
            .collect(),
        None => vec![
            properties
                .keys()
                .map(String::as_str)
                .filter(|name| descriptor.key.as_deref() != Some(*name))
                .collect(),
        ],
    };
    let mut seen = BTreeSet::new();
    declared
        .into_iter()
        .map(|mut page| {
            page.retain(|name| seen.insert(*name));
            page.sort_by_key(|name| {
                attrs
                    .get(name)
                    .and_then(|attrs| attrs.order)
                    .map_or(i64::MAX, i64::from)
            });
            page
        })
        .collect()
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn owns_table(module: &str, table: &str) -> bool {
    table == module
        || table
            .strip_prefix(module)
            .is_some_and(|rest| rest.starts_with('_') && rest.len() > 1)
}

fn widget_name(kind: WidgetKind) -> &'static str {
    match kind {
        WidgetKind::List => "list",
        WidgetKind::Stat => "stat",
        WidgetKind::Props => "props",
        WidgetKind::Chart => "chart",
    }
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::List => "list",
        Kind::Get => "get",
        Kind::Form => "form",
        Kind::Action => "action",
        Kind::Wizard => "wizard",
        Kind::Report => "report",
        Kind::Options => "options",
        Kind::Stream => "stream",
        Kind::Download => "download",
        Kind::Upload => "upload",
    }
}

fn pipe_faults(function: &Function) -> impl Iterator<Item = &'static str> {
    let def = &function.def;
    [
        (
            def.kind() != Kind::Action || def.mode() != Mode::Write,
            "is a write action",
        ),
        (
            function.descriptor.access.level == Level::Guest,
            "needs a signed-in caller",
        ),
        (
            *def.ownership() == Ownership::Undeclared,
            "declares neither owned nor unowned",
        ),
        (
            !function.within().is_empty() || !function.patched().is_empty(),
            "runs outside a transaction and takes no within hook or stored field",
        ),
        (
            def.idempotency() == Idempotency::Required,
            "is opened anew by every call and requires no idempotency key",
        ),
        (
            def.owned().is_some() && !names_one_object(&function.descriptor),
            "opens one object, so its key is a required string",
        ),
    ]
    .into_iter()
    .filter_map(|(broken, problem)| broken.then_some(problem))
}

fn names_one_object(descriptor: &Descriptor) -> bool {
    let (Some(key), params) = (descriptor.key.as_deref(), &descriptor.params) else {
        return false;
    };
    let required = params
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|name| name == key));
    required
        && params
            .get("properties")
            .and_then(|properties| properties.get(key))
            .is_some_and(|property| has_plain_type(property, params.get("$defs"), "string"))
}

struct Freezer {
    problems: Vec<FreezeProblem>,
    icons: IconSet,
    services: Services,
    providers: HashMap<ServiceKey, String>,
    invoker: Option<(String, Arc<dyn Invoker>)>,
    known: BTreeMap<String, Kind>,
    functions: BTreeMap<String, Function>,
    owners: BTreeMap<String, String>,
    views: BTreeMap<String, View>,
    permissions: BTreeMap<String, PermissionDef>,
    permission_owners: BTreeMap<String, String>,
    guards: Vec<Hook<Arc<dyn Guard>>>,
    menu: Vec<MenuNode>,
    menu_owners: BTreeMap<String, String>,
    menu_sections: Vec<MenuSection>,
    menu_section_owners: BTreeMap<String, String>,
    groups: Vec<Group>,
    group_owners: BTreeMap<String, String>,
    catalogue: Catalogue,
    texts: Arc<Dictionaries>,
    dictionary_owners: BTreeMap<(String, String), String>,
    contributions: Contributions,
    lifecycle: Vec<Lifecycle>,
    sections: Sections,
    claimed: BTreeMap<String, String>,
    source_owners: BTreeMap<String, String>,
    template_owners: BTreeMap<String, String>,
    locks: Arc<SessionLocks>,
    masks: Arc<MaskHandle>,
    gate: Arc<GateHandle>,
    backups: Arc<backup::Handle>,
    components: Arc<Switches>,
    extensions: Vec<Extension>,
}

impl Initialised {
    pub fn freeze(self) -> Result<Frozen, FreezeError> {
        let mut problems = Vec::new();
        let icons = IconSet::embedded().unwrap_or_else(|error| {
            problems.push(FreezeProblem::IconSet {
                reason: error.to_string(),
            });
            IconSet::any()
        });
        let mut freezer = Freezer {
            problems,
            icons,
            services: Services::new(),
            providers: HashMap::new(),
            invoker: None,
            known: BTreeMap::new(),
            functions: BTreeMap::new(),
            owners: BTreeMap::new(),
            views: BTreeMap::new(),
            permissions: BTreeMap::new(),
            permission_owners: BTreeMap::new(),
            guards: Vec::new(),
            menu: Vec::new(),
            menu_owners: BTreeMap::new(),
            menu_sections: Vec::new(),
            menu_section_owners: BTreeMap::new(),
            groups: Vec::new(),
            group_owners: BTreeMap::new(),
            catalogue: Catalogue::default(),
            texts: Arc::new(Dictionaries::new()),
            dictionary_owners: BTreeMap::new(),
            contributions: Contributions::default(),
            lifecycle: Vec::new(),
            sections: self.graph.sections().clone(),
            claimed: BTreeMap::new(),
            source_owners: BTreeMap::new(),
            template_owners: BTreeMap::new(),
            locks: Arc::new(SessionLocks::new()),
            masks: Arc::new(MaskHandle::new()),
            gate: Arc::new(GateHandle::new()),
            backups: Arc::new(backup::Handle::new()),
            components: Arc::default(),
            extensions: self.extensions,
        };
        let mut requirements = Vec::new();
        let mut hooks = Vec::new();
        let mut externals = Vec::new();
        let mut patches = Vec::new();
        let mut views = Vec::new();
        for registrations in self.registrations {
            let module = registrations.module;
            freezer.provide(&module, registrations.provides);
            requirements.push((module.clone(), registrations.requires));
            if let Some(invoker) = registrations.invoker {
                freezer.invoker(&module, invoker);
            }
            for def in registrations.functions {
                freezer.function(&module, def);
            }
            views.push((module.clone(), registrations.views));
            for permission in registrations.permissions {
                freezer.permission(&module, permission);
            }
            for guard in registrations.guards {
                freezer.guards.push(Hook {
                    module: module.clone(),
                    hook: guard,
                });
            }
            for node in registrations.menu {
                freezer.menu(&module, node);
            }
            for section in registrations.sections {
                freezer.menu_section(&module, section);
            }
            for bundle in registrations.i18n {
                freezer.dictionary(&format!("module {module}"), &bundle.lang, &bundle.messages);
            }
            for section in registrations.contributions.of::<ConfigSection>() {
                freezer.section(&module, section);
            }
            for source in registrations.contributions.of::<BackupSource>() {
                freezer.backup_source(&module, source);
            }
            for template in registrations.contributions.of::<ConfigTemplate>() {
                freezer.template(&module, template);
            }
            hooks.push((module.clone(), registrations.before, registrations.within));
            externals.push((
                module.clone(),
                registrations
                    .contributions
                    .of::<ExternalHook>()
                    .cloned()
                    .collect::<Vec<_>>(),
            ));
            patches.push((module.clone(), registrations.patches));
            freezer.contributions.extend(registrations.contributions);
            freezer.lifecycle.push(Lifecycle {
                module,
                attach: registrations.attach,
                start: registrations.start,
                ready: registrations.ready,
                stop: registrations.stop,
            });
        }
        for bundle in self.graph.products() {
            freezer.bundle(bundle);
        }
        freezer.platform(&self.graph);
        freezer.unclaimed();
        for (module, required) in requirements {
            freezer.require(&module, &required);
        }
        for (module, views) in views {
            for def in views {
                freezer.view(&module, def);
            }
        }
        for (module, before, within) in hooks {
            freezer.hooks(&module, before, within);
        }
        for (module, external) in externals {
            freezer.external(&module, external);
        }
        let mut foreign = Vec::new();
        for (module, patches) in patches {
            for patch in patches {
                if freezer.owners.get(patch.target()) == Some(&module) {
                    freezer.patch(&module, &patch);
                } else {
                    foreign.push((module.clone(), patch));
                }
            }
        }
        freezer.assistants();
        for (module, patch) in foreign {
            freezer.patch(&module, &patch);
        }
        for group in &PLATFORM_GROUPS {
            freezer.group(PLATFORM, None, group);
        }
        freezer.groups.sort_by_key(|group| group.order);
        freezer.references();
        freezer.components(&self.graph);
        freezer.setups(&self.graph);
        freezer.tasks();
        freezer.translations(self.graph.products());
        freezer.finish(self.graph)
    }
}

impl Freezer {
    fn platform(&mut self, graph: &Graph) {
        let mut services = Services::new();
        services.provide(Arc::new(Composed::new(graph.manifests())));
        services.provide(Arc::new(Platform {
            version: graph.version().to_owned(),
            api: API,
        }));
        services.provide::<dyn Clock>(graph.clock().clone());
        services.provide(Arc::new(Installation {
            instance: graph.instance(),
            products: graph.products().to_vec(),
        }));
        if let (Some(id), Some(key)) = (graph.instance(), graph.instance_key()) {
            services.provide(Arc::new(instance::handshake(
                id,
                key,
                graph.version(),
                graph.products(),
                &self.contributions,
            )));
            services.provide(Arc::new(key.clone()));
        }
        services.provide::<dyn PrincipalSource>(Arc::new(StoredPrincipals));
        services.provide::<dyn AccountSource>(Arc::new(StoredAccounts));
        services.provide::<dyn LimitSource>(Arc::new(StoredLimits::new(&self.contributions)));
        services.provide::<dyn LanguageSource>(Arc::new(Languages(self.catalogue.languages())));
        services.provide::<dyn Texts>(self.texts.clone());
        services.provide::<dyn PermissionCatalogue>(Arc::new(RegisteredPermissions::new(
            self.permissions.clone(),
        )));
        if let Some(key) = graph.key() {
            services.provide::<dyn SecretCipher>(Arc::new(DataKeyCipher::new(key.clone())));
            services.provide(Arc::new(Fingerprints::new(key)));
        }
        let caller = Arc::new(CallerHandle::new());
        services.provide::<dyn Caller>(caller.clone());
        services.provide::<CallerHandle>(caller);
        let live = Arc::new(LiveBus::new());
        services.provide::<dyn LiveEvents>(live.clone());
        services.provide::<LiveBus>(live);
        let outbox = Arc::new(OutboxFeed::new());
        services.provide::<dyn OutboxSubscriber>(outbox.clone());
        services.provide::<dyn EventRelay>(outbox.clone());
        services.provide::<OutboxFeed>(outbox);
        services.provide::<dyn AdvisoryLock>(self.locks.clone());
        services.provide::<dyn ParamMasker>(self.masks.clone());
        services.provide::<dyn TaskGate>(self.gate.clone());
        services.provide::<dyn Backups>(self.backups.clone());
        services.provide::<backup::Handle>(self.backups.clone());
        self.components = Arc::new(
            Switches::new(self.contributions.of::<ComponentDef>()).behind(graph.trusted_proxies()),
        );
        services.provide::<dyn Components>(self.components.clone());
        services.provide::<Switches>(self.components.clone());
        services.provide(Arc::new(doctor::Handle::new()));
        services.provide(Arc::new(restart::Handle::new(graph.clock().now())));
        services.provide(Arc::new(SetupHandle::new()));
        services.provide(Arc::new(Steps::default()));
        services.provide(Arc::new(Extensions::new(self.extensions.clone())));
        let settings = self
            .services
            .get::<dyn SettingsSource>()
            .unwrap_or_else(|| {
                let defaults: Arc<dyn SettingsSource> =
                    Arc::new(DefaultSettings::new(&self.contributions));
                services.provide::<dyn SettingsSource>(defaults.clone());
                defaults
            });
        services.provide::<dyn PanelNames>(Arc::new(KnownNames::new(
            graph.certificate_names().cloned(),
            self.contributions
                .of::<PanelAddress>()
                .map(|address| address.0)
                .collect(),
            settings,
        )));
        self.provide(PLATFORM, services);
    }

    fn provide(&mut self, module: &str, provides: Services) {
        for key in provides.keys() {
            match self.providers.get(&key) {
                Some(first) => self.problems.push(FreezeProblem::ServiceProvidedTwice {
                    service: key.name().to_owned(),
                    first: first.clone(),
                    second: module.to_owned(),
                }),
                None => {
                    self.providers.insert(key, module.to_owned());
                }
            }
        }
        self.services.merge(provides);
    }

    fn require(&mut self, module: &str, required: &[ServiceKey]) {
        for key in required {
            if !self.services.contains(key) {
                self.problems.push(FreezeProblem::ServiceMissing {
                    module: module.to_owned(),
                    service: key.name().to_owned(),
                });
            }
        }
    }

    fn section(&mut self, module: &str, section: &ConfigSection) {
        let file = self.sections.file().display().to_string();
        if let Some(first) = self.claimed.get(section.key()) {
            self.problems.push(FreezeProblem::SectionClaimedTwice {
                file,
                section: section.key().to_owned(),
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.claimed
            .insert(section.key().to_owned(), module.to_owned());
        let parsed = match self.sections.get(section.key()) {
            Some(raw) => match section::load(section, raw) {
                Ok(parsed) => parsed,
                Err(fault) => {
                    self.problems.push(FreezeProblem::SectionInvalid {
                        module: module.to_owned(),
                        file,
                        section: section.key().to_owned(),
                        path: fault.path,
                        reason: fault.reason,
                    });
                    return;
                }
            },
            None => section.fallback(),
        };
        let mut services = Services::new();
        services.provide_erased(section.service(), parsed);
        self.provide(module, services);
    }

    fn template(&mut self, module: &str, template: &ConfigTemplate) {
        if let Some(first) = self.template_owners.get(template.id()) {
            self.problems.push(FreezeProblem::TemplateClaimedTwice {
                id: template.id().to_owned(),
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.template_owners
            .insert(template.id().to_owned(), module.to_owned());
    }

    fn backup_source(&mut self, module: &str, source: &BackupSource) {
        if source.module() != module {
            self.problems.push(FreezeProblem::BackupSourceName {
                module: module.to_owned(),
                name: source.name().to_owned(),
            });
        }
        for (table, column) in source.forgotten() {
            if !is_plain_name(table) || !is_plain_name(column) {
                self.problems.push(FreezeProblem::BackupForgetName {
                    module: module.to_owned(),
                    name: source.name().to_owned(),
                    table: table.clone(),
                    column: column.clone(),
                });
            } else if !owns_table(module, table) {
                self.problems.push(FreezeProblem::BackupForgetForeign {
                    module: module.to_owned(),
                    name: source.name().to_owned(),
                    table: table.clone(),
                });
            }
        }
        if let Some(first) = self.source_owners.get(source.name()) {
            self.problems.push(FreezeProblem::BackupSourceClaimedTwice {
                name: source.name().to_owned(),
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.source_owners
            .insert(source.name().to_owned(), module.to_owned());
    }

    fn unclaimed(&self) {
        for key in self.sections.raw().keys() {
            if !self.claimed.contains_key(key) {
                tracing::warn!(
                    file = %self.sections.file().display(),
                    section = key,
                    "the section is claimed by no loaded module and is ignored"
                );
            }
        }
    }

    fn invoker(&mut self, module: &str, invoker: Arc<dyn Invoker>) {
        match &self.invoker {
            Some((first, _)) => self.problems.push(FreezeProblem::InvokerProvidedTwice {
                first: first.clone(),
                second: module.to_owned(),
            }),
            None => self.invoker = Some((module.to_owned(), invoker)),
        }
    }

    fn function(&mut self, module: &str, def: FunctionDef) {
        let name = def.name().to_owned();
        if let Some(first) = self.owners.get(&name) {
            self.problems.push(FreezeProblem::FunctionRegisteredTwice {
                function: name,
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.owners.insert(name.clone(), module.to_owned());
        self.known.insert(name.clone(), def.kind());
        match def.descriptor() {
            Ok(descriptor) => {
                self.functions.insert(
                    name,
                    Function {
                        def,
                        descriptor,
                        before: Vec::new(),
                        external: Vec::new(),
                        within: Vec::new(),
                        patched: Vec::new(),
                    },
                );
            }
            Err(source) => self.problems.push(FreezeProblem::Descriptor {
                function: name,
                source,
            }),
        }
    }

    fn permission(&mut self, module: &str, permission: PermissionDef) {
        if let Some(first) = self.permission_owners.get(&permission.key) {
            self.problems
                .push(FreezeProblem::PermissionRegisteredTwice {
                    permission: permission.key,
                    first: first.clone(),
                    second: module.to_owned(),
                });
            return;
        }
        self.permission_owners
            .insert(permission.key.clone(), module.to_owned());
        self.permissions.insert(permission.key.clone(), permission);
    }

    fn view(&mut self, module: &str, def: ViewDef) {
        if let Some(first) = self.owners.get(&def.name) {
            self.problems.push(FreezeProblem::ViewRegisteredTwice {
                view: def.name,
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.owners.insert(def.name.clone(), module.to_owned());
        if let Some(permission) = &def.access.permission
            && !self.permissions.contains_key(permission)
        {
            self.problems.push(FreezeProblem::ViewPermissionUnknown {
                module: module.to_owned(),
                view: def.name.clone(),
                permission: permission.clone(),
            });
        }
        self.views.insert(
            def.name.clone(),
            View {
                module: module.to_owned(),
                def,
            },
        );
    }

    fn menu(&mut self, module: &str, node: MenuNode) {
        if let Some(first) = self.menu_owners.get(node.path()) {
            self.problems.push(FreezeProblem::MenuPathTwice {
                path: node.path().to_owned(),
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.menu_owners
            .insert(node.path().to_owned(), module.to_owned());
        if let Some(icon) = node.icon_name()
            && !self.icons.admits(icon)
        {
            self.problems.push(FreezeProblem::MenuIcon {
                module: module.to_owned(),
                path: node.path().to_owned(),
                icon: icon.to_owned(),
            });
        }
        self.menu.push(node);
    }

    fn menu_section(&mut self, module: &str, section: MenuSection) {
        if let Some(first) = self.menu_section_owners.get(section.path()) {
            self.problems.push(FreezeProblem::MenuSectionTwice {
                path: section.path().to_owned(),
                first: first.clone(),
                second: module.to_owned(),
            });
            return;
        }
        self.menu_section_owners
            .insert(section.path().to_owned(), module.to_owned());
        let depth = depth_of(section.path());
        if !(SECTION_DEPTH..=BRANCH_DEPTH).contains(&depth) || has_empty_segment(section.path()) {
            self.problems.push(FreezeProblem::MenuSectionPath {
                module: module.to_owned(),
                path: section.path().to_owned(),
            });
        }
        if !self.icons.admits(section.icon_name()) {
            self.problems.push(FreezeProblem::MenuSectionIcon {
                module: module.to_owned(),
                path: section.path().to_owned(),
                icon: section.icon_name().to_owned(),
            });
        }
        self.menu_sections.push(section);
    }

    fn dictionary(&mut self, owner: &str, lang: &str, messages: &Value) {
        for conflict in self.catalogue.merge(lang, messages) {
            let first = self
                .dictionary_owners
                .get(&(conflict.lang.clone(), conflict.key.clone()))
                .cloned()
                .unwrap_or_else(|| "an earlier module".to_owned());
            self.problems.push(FreezeProblem::TranslationConflict {
                lang: conflict.lang,
                key: conflict.key,
                first,
                second: owner.to_owned(),
            });
        }
        if let Value::Object(messages) = messages {
            for (key, value) in leaves(messages) {
                if let Some(found) = value.as_str().and_then(placeholder_fault) {
                    self.problems.push(FreezeProblem::Placeholder {
                        owner: owner.to_owned(),
                        lang: lang.to_owned(),
                        key: key.clone(),
                        found,
                    });
                }
                self.dictionary_owners
                    .entry((lang.to_owned(), key))
                    .or_insert_with(|| owner.to_owned());
            }
        }
    }

    fn bundle(&mut self, bundle: &'static ProductManifest) {
        let owner = format!("product {}", bundle.id);
        for (lang, json) in bundle.i18n {
            match serde_json::from_str::<Value>(json) {
                Ok(messages) if messages.is_object() => self.dictionary(&owner, lang, &messages),
                Ok(_) => self.problems.push(FreezeProblem::BundleDictionary {
                    product: bundle.id.to_owned(),
                    lang: (*lang).to_owned(),
                    reason: "the document is not an object".to_owned(),
                }),
                Err(error) => self.problems.push(FreezeProblem::BundleDictionary {
                    product: bundle.id.to_owned(),
                    lang: (*lang).to_owned(),
                    reason: error.to_string(),
                }),
            }
        }
        for group in bundle.menu {
            self.group(&owner, Some(bundle.id), group);
        }
        let mut assets = BTreeSet::new();
        for asset in bundle.assets {
            if !assets.insert(asset.id) {
                self.problems.push(FreezeProblem::AssetTwice {
                    product: bundle.id.to_owned(),
                    asset: asset.id.to_owned(),
                });
            }
        }
    }

    fn group(&mut self, owner: &str, product: Option<&str>, group: &keel_sdk::MenuGroup) {
        if let Some(first) = self.group_owners.get(group.id) {
            self.problems.push(FreezeProblem::MenuGroupTwice {
                group: group.id.to_owned(),
                first: first.clone(),
                second: owner.to_owned(),
            });
            return;
        }
        self.group_owners
            .insert(group.id.to_owned(), owner.to_owned());
        if !self.icons.admits(group.icon) {
            self.problems.push(FreezeProblem::GroupIcon {
                owner: owner.to_owned(),
                group: group.id.to_owned(),
                icon: group.icon.to_owned(),
            });
        }
        self.groups.push(Group {
            id: group.id.to_owned(),
            label: group.label.to_owned(),
            icon: group.icon.to_owned(),
            order: group.order,
            product: product.map(str::to_owned),
        });
    }

    fn hooks(
        &mut self,
        module: &str,
        before: Vec<HookDef<keel_sdk::runtime::BeforeHook>>,
        within: Vec<HookDef<keel_sdk::runtime::WithinHook>>,
    ) {
        for hook in before {
            match self.functions.get_mut(&hook.function) {
                Some(function) => function.before.push(Hook {
                    module: module.to_owned(),
                    hook: hook.hook,
                }),
                None if self.known.contains_key(&hook.function) => {}
                None => self.problems.push(FreezeProblem::HookTarget {
                    module: module.to_owned(),
                    kind: "before",
                    function: hook.function,
                }),
            }
        }
        for hook in within {
            match self.functions.get_mut(&hook.function) {
                Some(function) => function.within.push(Hook {
                    module: module.to_owned(),
                    hook: hook.hook,
                }),
                None if self.known.contains_key(&hook.function) => {}
                None => self.problems.push(FreezeProblem::HookTarget {
                    module: module.to_owned(),
                    kind: "within",
                    function: hook.function,
                }),
            }
        }
    }

    fn external(&mut self, module: &str, hooks: Vec<ExternalHook>) {
        for hook in hooks {
            let function = hook.function().to_owned();
            if matches!(function.split('.').next(), Some("keel" | "auth")) {
                self.problems.push(FreezeProblem::ExternalClosed {
                    module: module.to_owned(),
                    function,
                });
                continue;
            }
            match self.functions.get_mut(&function) {
                Some(target) => target.external.push(Hook {
                    module: module.to_owned(),
                    hook: hook.hook(),
                }),
                None if self.known.contains_key(&function) => {}
                None => self.problems.push(FreezeProblem::HookTarget {
                    module: module.to_owned(),
                    kind: "external",
                    function,
                }),
            }
        }
    }

    fn patch(&mut self, module: &str, patch: &keel_sdk::DescriptorPatch) {
        match self.functions.get_mut(patch.target()) {
            Some(function) => {
                let patched =
                    patch::apply(module, patch, &mut function.descriptor, &mut self.problems);
                function.patched.extend(patched);
            }
            None if self.known.contains_key(patch.target()) => {}
            None => self.problems.push(FreezeProblem::PatchTarget {
                module: module.to_owned(),
                target: patch.target().to_owned(),
            }),
        }
    }

    fn destroyers(&self, name: &str) -> BTreeSet<&str> {
        self.functions
            .values()
            .filter(|function| {
                assistant::destroyed_by(&function.descriptor).any(|target| target == name)
            })
            .map(Function::module)
            .collect()
    }

    fn assistants(&mut self) {
        let mut problems = Vec::new();
        for (name, function) in &self.functions {
            let destroyed = function.def.assistant() == Some(AssistantRight::Change)
                && self.destroyers(name).contains(function.module());
            for reason in assistant::faults(&function.def, &function.descriptor, destroyed)
                .into_iter()
                .chain(assistant::step_faults(&function.def))
            {
                problems.push(FreezeProblem::Assistant {
                    module: function.module().to_owned(),
                    function: name.clone(),
                    reason,
                });
            }
        }
        self.problems.extend(problems);
    }

    fn close_to_assistants(&mut self) {
        let mut closed = Vec::new();
        for (name, function) in &self.functions {
            let destroyers = match function.def.assistant() {
                None => continue,
                Some(AssistantRight::Change) => self.destroyers(name),
                Some(AssistantRight::Read | AssistantRight::Remove) => BTreeSet::new(),
            };
            let reasons =
                assistant::faults(&function.def, &function.descriptor, !destroyers.is_empty());
            if reasons.is_empty() {
                continue;
            }
            let others: BTreeSet<&str> = function
                .patched
                .iter()
                .map(|field| field.module.as_str())
                .chain(destroyers)
                .filter(|module| *module != function.module())
                .collect();
            let others: Vec<&str> = others.into_iter().collect();
            tracing::warn!(
                function = %name,
                modules = %others.join(", "),
                reason = %reasons.join("; "),
                "another module made the function unfit for assistants, so it is closed to them"
            );
            closed.push(name.clone());
        }
        for name in closed {
            if let Some(function) = self.functions.get_mut(&name) {
                function.def.close_to_assistants();
            }
        }
    }

    fn query_faults(&self, widget: &DashboardWidget) -> Vec<String> {
        let query = widget.query_value();
        let filters = query.map_or(&[][..], |query| &query.filters[..]);
        let series = query.map_or(&[][..], |query| &query.series[..]);
        let mut faults = Vec::new();
        match widget.kind() {
            WidgetKind::List => {
                if !series.is_empty() {
                    faults.push("names series, which only a chart takes".to_owned());
                }
                let columns: BTreeSet<&str> = self
                    .functions
                    .get(widget.func())
                    .and_then(|function| function.descriptor.ui.as_ref())
                    .map(|ui| {
                        ui.columns
                            .iter()
                            .map(|column| column.key.as_str())
                            .collect()
                    })
                    .unwrap_or_default();
                for filter in filters {
                    if !columns.contains(filter.key.as_str()) {
                        faults.push(format!(
                            "filters on {}, which is not a column of the list",
                            filter.key
                        ));
                    }
                }
            }
            WidgetKind::Chart => {
                if !filters.is_empty() {
                    faults.push("names filters, which only a list takes".to_owned());
                }
                if series.is_empty() {
                    faults.push("names no series".to_owned());
                }
                let collected: BTreeSet<&str> = self
                    .contributions
                    .of::<StatCollector>()
                    .map(StatCollector::key)
                    .collect();
                let mut seen = BTreeSet::new();
                for item in series {
                    if !collected.contains(item.key.as_str()) {
                        faults.push(format!("plots {}, which no module collects", item.key));
                    } else if !seen.insert(item.key.as_str()) {
                        faults.push(format!("plots {} twice", item.key));
                    }
                }
            }
            WidgetKind::Stat | WidgetKind::Props => {
                if query.is_some() {
                    faults.push("is set on a widget that takes none".to_owned());
                }
            }
        }
        faults
    }

    fn layout_faults(&self, widget: &DashboardWidget) -> Vec<String> {
        let mut faults = Vec::new();
        let ui = self
            .functions
            .get(widget.func())
            .and_then(|function| function.descriptor.ui.as_ref());
        if widget.kind() == WidgetKind::List {
            for name in widget.columns_value() {
                if !ui.is_some_and(|ui| ui.columns.iter().any(|column| column.key == *name)) {
                    faults.push(format!("shows {name}, which is not a column of the list"));
                }
            }
            if let Some(action) = widget.row_action_value()
                && !ui.is_some_and(|ui| ui.row_actions.iter().any(|id| id == action))
            {
                faults.push(format!(
                    "offers {action}, which is not a row action of the list"
                ));
            }
        } else {
            if !widget.columns_value().is_empty() {
                faults.push("names columns, which only a list takes".to_owned());
            }
            if widget.row_action_value().is_some() {
                faults.push("names a row action, which only a list takes".to_owned());
            }
        }
        if widget.stacked_value() && widget.kind() != WidgetKind::Props {
            faults.push("is stacked, which only a props card can be".to_owned());
        }
        faults
    }

    fn branch_faults(&self, module: &str, branch: &MenuSection) -> Vec<FreezeProblem> {
        let module = module.to_owned();
        let path = branch.path().to_owned();
        let mut faults = Vec::new();
        if let Some(parent) = parent_of(branch.path())
            && !self
                .menu_sections
                .iter()
                .any(|section| section.path() == parent && section.has_own_menu())
        {
            faults.push(FreezeProblem::MenuBranchParent {
                module: module.clone(),
                path: path.clone(),
                section: parent.to_owned(),
            });
        }
        if branch.has_own_menu() {
            faults.push(FreezeProblem::MenuBranchOwnMenu {
                module: module.clone(),
                path: path.clone(),
            });
        }
        if branch.switcher_value().is_some() {
            faults.push(FreezeProblem::MenuBranchSwitcher { module, path });
        }
        faults
    }

    fn narrow_faults(
        &self,
        module: &str,
        section: &MenuSection,
        switcher: &MenuSwitcher,
    ) -> Vec<FreezeProblem> {
        let Some(narrow) = switcher.narrow_value() else {
            return Vec::new();
        };
        let mut faults = Vec::new();
        let options = self
            .functions
            .get(narrow.func())
            .filter(|function| function.descriptor.kind == Kind::Options);
        match options {
            None => faults.push(FreezeProblem::MenuNarrowFunction {
                module: module.to_owned(),
                path: section.path().to_owned(),
                function: narrow.func().to_owned(),
            }),
            Some(function) if !admits_scope(&function.descriptor.params, switcher.param()) => {
                faults.push(FreezeProblem::MenuNarrowUnscoped {
                    module: module.to_owned(),
                    path: section.path().to_owned(),
                    function: narrow.func().to_owned(),
                    param: switcher.param().to_owned(),
                });
            }
            Some(_) => {}
        }
        if narrow.param() == switcher.param() {
            faults.push(FreezeProblem::MenuNarrowParam {
                module: module.to_owned(),
                path: section.path().to_owned(),
                param: narrow.param().to_owned(),
            });
        }
        if !self.has_entry_taking(section, narrow.param()) {
            faults.push(FreezeProblem::MenuNarrowUntaken {
                module: module.to_owned(),
                path: section.path().to_owned(),
                param: narrow.param().to_owned(),
            });
        }
        faults
    }

    fn has_entry_taking(&self, section: &MenuSection, param: &str) -> bool {
        self.menu
            .iter()
            .filter(|node| is_under(node.path(), section.path()))
            .filter_map(|node| self.functions.get(node.func()))
            .any(|function| takes(function, param))
    }

    fn growth_faults(&self, module: &str, branch: &MenuSection) -> Vec<FreezeProblem> {
        let Some(growth) = branch.growth_value() else {
            return Vec::new();
        };
        let module = module.to_owned();
        let path = branch.path().to_owned();
        let switcher = parent_of(branch.path())
            .and_then(|parent| {
                self.menu_sections
                    .iter()
                    .find(|section| section.path() == parent && section.has_own_menu())
            })
            .and_then(MenuSection::switcher_value);
        let Some(switcher) = switcher else {
            return vec![FreezeProblem::MenuGrowthPlace { module, path }];
        };
        let registered = |name: &str, kind: Kind| {
            self.functions
                .get(name)
                .filter(|function| function.descriptor.kind == kind)
        };
        let mut faults = Vec::new();
        match registered(growth.func(), Kind::Options) {
            None => faults.push(FreezeProblem::MenuGrowthFunction {
                module: module.clone(),
                path: path.clone(),
                function: growth.func().to_owned(),
            }),
            Some(function) if !admits_scope(&function.descriptor.params, switcher.param()) => {
                faults.push(FreezeProblem::MenuGrowthUnscoped {
                    module: module.clone(),
                    path: path.clone(),
                    function: growth.func().to_owned(),
                    param: switcher.param().to_owned(),
                });
            }
            Some(_) => {}
        }
        match registered(growth.to(), Kind::List) {
            None => faults.push(FreezeProblem::MenuGrowthList {
                module: module.clone(),
                path: path.clone(),
                function: growth.to().to_owned(),
            }),
            Some(function) => {
                let params = BTreeSet::from([switcher.param(), growth.param()]);
                let untaken = params.into_iter().filter(|param| !takes(function, param));
                faults.extend(untaken.map(|param| FreezeProblem::MenuGrowthUntaken {
                    module: module.clone(),
                    path: path.clone(),
                    function: growth.to().to_owned(),
                    param: param.to_owned(),
                }));
            }
        }
        let narrowed = switcher.narrow_value().map(|narrow| narrow.param());
        if [Some(switcher.param()), narrowed].contains(&Some(growth.param())) {
            faults.push(FreezeProblem::MenuGrowthParam {
                module,
                path,
                param: growth.param().to_owned(),
            });
        }
        faults
    }

    fn section_faults(&self, module: &str, section: &MenuSection) -> Vec<FreezeProblem> {
        if depth_of(section.path()) == BRANCH_DEPTH {
            return self.branch_faults(module, section);
        }
        let mut faults = Vec::new();
        let Some(switcher) = section.switcher_value() else {
            return faults;
        };
        let module = module.to_owned();
        let path = section.path().to_owned();
        if !section.has_own_menu() {
            faults.push(FreezeProblem::MenuSwitcherWithoutOwnMenu {
                module: module.clone(),
                path: path.clone(),
            });
        }
        if self.known.get(switcher.func()) != Some(&Kind::Options) {
            faults.push(FreezeProblem::MenuSwitcherFunction {
                module: module.clone(),
                path: path.clone(),
                function: switcher.func().to_owned(),
            });
        }
        for (link, function, _) in switcher.links() {
            if !self.known.contains_key(function) {
                faults.push(FreezeProblem::MenuSwitcherLink {
                    module: module.clone(),
                    path: path.clone(),
                    link,
                    function: function.to_owned(),
                });
            }
        }
        faults.extend(self.narrow_faults(&module, section, switcher));
        if !self.has_entry_taking(section, switcher.param()) {
            faults.push(FreezeProblem::MenuSwitcherUnscoped {
                module,
                path,
                param: switcher.param().to_owned(),
            });
        }
        faults
    }

    fn references(&mut self) {
        let mut problems = Vec::new();
        for function in self.functions.values() {
            let mut checker = References {
                function: function.name(),
                known: &self.known,
                functions: &self.functions,
                views: &self.views,
                permissions: &self.permissions,
                icons: &self.icons,
                problems: &mut problems,
            };
            checker.descriptor(&function.descriptor);
            if function.def.is_post_only() && function.descriptor.kind != Kind::Download {
                problems.push(FreezeProblem::PostOnlyNotDownload {
                    function: function.name().to_owned(),
                    kind: kind(function.descriptor.kind),
                });
            }
            if function.def.is_pipe() {
                for problem in pipe_faults(function) {
                    problems.push(FreezeProblem::Pipe {
                        function: function.name().to_owned(),
                        problem,
                    });
                }
            }
        }
        let mut placed = BTreeSet::new();
        for widget in self.contributions.of::<DashboardWidget>() {
            let name = widget_name(widget.kind());
            let problem = match (self.known.get(widget.func()), widget.kind()) {
                (None, _) => Some("not registered"),
                (Some(_), _) if !placed.insert(widget.func()) => Some("already on the dashboard"),
                (Some(Kind::List), WidgetKind::List)
                | (Some(Kind::Get), WidgetKind::Stat | WidgetKind::Props | WidgetKind::Chart) => {
                    None
                }
                (Some(_), WidgetKind::List) => Some("not a list function"),
                (Some(_), _) => Some("not a get function"),
            };
            if let Some(problem) = problem {
                problems.push(FreezeProblem::WidgetFunction {
                    widget: name,
                    function: widget.func().to_owned(),
                    problem,
                });
                continue;
            }
            if let Some(screen) = widget.screen_value()
                && !self.known.contains_key(screen)
                && !self.views.contains_key(screen)
            {
                problems.push(FreezeProblem::WidgetScreen {
                    widget: name,
                    function: widget.func().to_owned(),
                    screen: screen.to_owned(),
                });
            }
            for fault in self.query_faults(widget) {
                problems.push(FreezeProblem::WidgetQuery {
                    widget: name,
                    function: widget.func().to_owned(),
                    problem: fault,
                });
            }
            for fault in self.layout_faults(widget) {
                problems.push(FreezeProblem::WidgetLayout {
                    widget: name,
                    function: widget.func().to_owned(),
                    problem: fault,
                });
            }
        }
        let mut tiles = BTreeSet::new();
        for shortcut in self.contributions.of::<DashboardShortcut>() {
            let screen = shortcut.screen();
            let problem = if !self.known.contains_key(screen) && !self.views.contains_key(screen) {
                Some("points at a screen that is not registered")
            } else if !tiles.insert(screen) {
                Some("is already on the home page")
            } else {
                None
            };
            if let Some(problem) = problem {
                problems.push(FreezeProblem::Shortcut {
                    screen: screen.to_owned(),
                    problem,
                });
            }
            if let Some(badge) = shortcut.badge_value() {
                let problem = match self.functions.get(badge) {
                    None => Some("is not registered"),
                    Some(found) if found.descriptor.kind != Kind::Get => {
                        Some("is not a get function")
                    }
                    Some(found) if takes_parameters(&found.descriptor.params) => {
                        Some("takes parameters")
                    }
                    Some(_) => None,
                };
                if let Some(problem) = problem {
                    problems.push(FreezeProblem::ShortcutBadge {
                        screen: screen.to_owned(),
                        badge: badge.to_owned(),
                        problem,
                    });
                }
            }
            if !self.icons.admits(shortcut.icon()) {
                problems.push(FreezeProblem::ShortcutIcon {
                    screen: screen.to_owned(),
                    icon: shortcut.icon().to_owned(),
                });
            }
        }
        for node in &self.menu {
            let module = self
                .menu_owners
                .get(node.path())
                .cloned()
                .unwrap_or_default();
            if !self.known.contains_key(node.func()) && !self.views.contains_key(node.func()) {
                problems.push(FreezeProblem::MenuFunction {
                    module: module.clone(),
                    path: node.path().to_owned(),
                    function: node.func().to_owned(),
                });
            }
            let group = group_of(node.path());
            if !self.group_owners.contains_key(group) {
                problems.push(FreezeProblem::MenuGroupUnknown {
                    module: module.clone(),
                    path: node.path().to_owned(),
                    group: group.to_owned(),
                });
            }
            if has_empty_segment(node.path()) {
                problems.push(FreezeProblem::MenuPathEmptySegment {
                    module,
                    path: node.path().to_owned(),
                });
            } else if depth_of(node.path()) > ENTRY_DEPTH {
                problems.push(FreezeProblem::MenuPathDepth {
                    module,
                    path: node.path().to_owned(),
                });
            } else if self.menu_section_owners.contains_key(node.path()) {
                problems.push(FreezeProblem::MenuNodeIsSection {
                    module,
                    path: node.path().to_owned(),
                });
            } else if let Some(parent) = parent_of(node.path())
                && !self.menu_section_owners.contains_key(parent)
            {
                let path = node.path().to_owned();
                let parent = parent.to_owned();
                problems.push(if depth_of(&parent) == BRANCH_DEPTH {
                    FreezeProblem::MenuNodeBranchUnknown {
                        module,
                        path,
                        branch: parent,
                    }
                } else {
                    FreezeProblem::MenuNodeSectionUnknown {
                        module,
                        path,
                        section: parent,
                    }
                });
            }
        }
        for section in &self.menu_sections {
            let module = self
                .menu_section_owners
                .get(section.path())
                .cloned()
                .unwrap_or_default();
            let group = group_of(section.path());
            if !self.group_owners.contains_key(group) {
                problems.push(FreezeProblem::MenuSectionGroupUnknown {
                    module: module.clone(),
                    path: section.path().to_owned(),
                    group: group.to_owned(),
                });
            }
            problems.extend(self.section_faults(&module, section));
            problems.extend(self.growth_faults(&module, section));
        }
        self.problems.extend(problems);
    }

    fn components(&mut self, graph: &Graph) {
        let bundled: BTreeSet<&str> = graph
            .manifests()
            .iter()
            .flat_map(|manifest| {
                let sides = manifest.bridges.iter();
                manifest
                    .module_ids()
                    .chain(sides.flat_map(|bridge| [bridge.local.id, bridge.remote.id]))
            })
            .collect();
        let platform: Vec<&str> = graph
            .ids()
            .into_iter()
            .filter(|id| !bundled.contains(id))
            .collect();
        let names: Vec<&str> = self
            .known
            .keys()
            .chain(self.views.keys())
            .map(String::as_str)
            .collect();
        let defs: Vec<&ComponentDef> = self.contributions.of::<ComponentDef>().collect();
        let mut faults = components::faults(&defs, &names, &platform);
        for def in &defs {
            if let Some(icon) = def.icon_name()
                && !self.icons.admits(icon)
            {
                faults.push((
                    def.id().to_owned(),
                    format!("names the icon {icon}, which is outside the phoenix icon set"),
                ));
            }
        }
        let mut links = ProgramLinks {
            switches: defs.iter().any(|def| !def.program_switches().is_empty()),
            tasks: self.known.contains_key(PRODUCT_TASK)
                && defs.iter().any(|def| !def.to_install().is_empty()),
            ..ProgramLinks::default()
        };
        for def in &defs {
            let Some(programs) = def.program_source() else {
                continue;
            };
            let opens = programs.opens();
            let installs: BTreeSet<String> = opens
                .iter()
                .filter(|open| open.when == ProgramState::Absent)
                .map(|open| open.screen.clone())
                .collect();
            let opens = opens.into_iter().map(|open| {
                let place = if installs.contains(&open.screen) {
                    LinkPlace::Install
                } else {
                    LinkPlace::Modules
                };
                (place, open.screen)
            });
            let removals = programs.removals().into_iter().map(|removal| {
                let window = removal
                    .preview
                    .unwrap_or_else(|| COMPONENT_REMOVAL.to_owned());
                (LinkPlace::Remove { window }, removal.function)
            });
            for (place, target) in opens.chain(removals) {
                let (screen, window) = match &place {
                    LinkPlace::Remove { window } => (false, Some(window)),
                    _ => (self.views.contains_key(&target), None),
                };
                let missing = if !screen && !self.known.contains_key(&target) {
                    Some(&target)
                } else {
                    window.filter(|window| !self.known.contains_key(*window))
                };
                if let Some(missing) = missing {
                    tracing::warn!(
                        component = def.id(),
                        missing = %missing,
                        "a program names a screen or a function that is not registered, so its row does not offer it"
                    );
                    continue;
                }
                if let Some(fault) = self.link(&mut links, place, target) {
                    faults.push((def.id().to_owned(), fault));
                }
            }
        }
        self.problems.extend(
            faults
                .into_iter()
                .map(|(component, problem)| FreezeProblem::Component { component, problem }),
        );
        let list = self.functions.get_mut(COMPONENT_LIST);
        if let Some(ui) = list.and_then(|list| list.descriptor.ui.as_mut()) {
            link_programs(ui, &links);
        }
    }

    fn setups(&mut self, graph: &Graph) {
        if graph.manifests().iter().all(|known| known.setup.is_none()) {
            return;
        }
        let tasks = self.known.contains_key(PRODUCT_TASK);
        let list = self.functions.get_mut(PRODUCT_LIST);
        if let Some(ui) = list.and_then(|list| list.descriptor.ui.as_mut()) {
            link_setups(ui, tasks);
        }
    }

    fn link(&self, links: &mut ProgramLinks, place: LinkPlace, target: String) -> Option<String> {
        match place {
            LinkPlace::Install => {
                links.install.insert(target);
                None
            }
            LinkPlace::Modules => match &links.modules {
                Some(other) if *other != target => Some(format!(
                    "names {target} for Modules of a program, while the list of components already has {other} there"
                )),
                _ => {
                    links.modules = Some(target);
                    None
                }
            },
            LinkPlace::Remove { window } => {
                if self.known.get(&window) != Some(&Kind::Get) {
                    return Some(format!(
                        "asks {window} before {target} removes a program, which is not a get function"
                    ));
                }
                if let Some(other) = links.remove.get(&target) {
                    return (*other != window).then(|| {
                        format!(
                            "asks {window} before {target} removes a program, while the list of components already asks {other} there"
                        )
                    });
                }
                if window == COMPONENT_REMOVAL
                    && let Some((other, _)) =
                        links.remove.iter().find(|(_, asked)| **asked == window)
                {
                    return Some(format!(
                        "names {target} for Remove of a program without a window of its own, while {other} is already removed that way"
                    ));
                }
                links.remove.insert(target, window);
                None
            }
        }
    }

    fn tasks(&mut self) {
        let runner = self.services.contains(&ServiceKey::of::<dyn TaskRunner>());
        for function in self.functions.values() {
            let ui = function.descriptor.ui.as_ref();
            let answers_task = ui.is_some_and(|ui| ui.result == Some(ScreenResult::Task));
            let group_only =
                function.def.kind() == Kind::Form && ui.is_some_and(|ui| !ui.multi.is_empty());
            let batches = function.def.limits().batch_threshold.is_some() && !group_only;
            if !answers_task && !batches {
                continue;
            }
            let module = function.module().to_owned();
            if answers_task && !runner {
                self.problems.push(FreezeProblem::TaskRunnerMissing {
                    module: module.clone(),
                    function: function.name().to_owned(),
                });
            }
            for field in Plan::of_params(&function.descriptor).secret_fields() {
                self.problems.push(FreezeProblem::TaskStoresSecret {
                    module: module.clone(),
                    function: function.name().to_owned(),
                    field,
                });
            }
        }
    }

    fn translations(&mut self, products: &[&'static ProductManifest]) {
        let mut required: Vec<(String, String, Vec<String>)> = Vec::new();
        for function in self.functions.values() {
            let owner = format!("function {}", function.name());
            if let Some(ui) = &function.descriptor.ui {
                required.push((owner.clone(), ui.title.clone(), Vec::new()));
                if let Some(empty) = &ui.empty {
                    required.push((owner.clone(), empty.title.clone(), Vec::new()));
                }
            }
            let patched: BTreeMap<String, String> = function
                .patched
                .iter()
                .map(|field| (field.name.clone(), field.module.clone()))
                .collect();
            for derived in keys::of(&function.descriptor, &patched) {
                required.push((
                    format!("{owner} {}", derived.member),
                    derived.key,
                    derived.shared,
                ));
            }
        }
        for node in &self.menu {
            let owner = format!("menu node {}", node.path());
            let label = match self.functions.get(node.func()) {
                Some(function) => Some(label_of(node, function)),
                None if self.views.contains_key(node.func()) => Some(node.label_key()),
                None => None,
            };
            match label {
                Some(Some(label)) => required.push((owner, label.to_owned(), Vec::new())),
                Some(None) => self.problems.push(FreezeProblem::MenuLabel {
                    module: self
                        .menu_owners
                        .get(node.path())
                        .cloned()
                        .unwrap_or_default(),
                    path: node.path().to_owned(),
                    function: node.func().to_owned(),
                }),
                None => {}
            }
        }
        for section in &self.menu_sections {
            required.push((
                format!("menu section {}", section.path()),
                section.label_key().to_owned(),
                Vec::new(),
            ));
            let Some(switcher) = section.switcher_value() else {
                continue;
            };
            let owner = format!("menu switcher {}", section.path());
            required.push((owner.clone(), switcher.label_key().to_owned(), Vec::new()));
            for (link, _, label) in switcher.links() {
                required.push((format!("{owner} {link}"), label.to_owned(), Vec::new()));
            }
            if let Some(narrow) = switcher.narrow_value() {
                required.push((
                    format!("{owner} narrow"),
                    narrow.label_key().to_owned(),
                    Vec::new(),
                ));
            }
        }
        for group in &self.groups {
            let owner = match &group.product {
                Some(product) => format!("product {product} group {}", group.id),
                None => format!("{PLATFORM} group {}", group.id),
            };
            required.push((owner, group.label.clone(), Vec::new()));
        }
        for def in self.contributions.of::<ComponentDef>() {
            required.push((
                format!("component {}", def.id()),
                def.title_key().to_owned(),
                Vec::new(),
            ));
            if let Some(keeps) = def.keeps_key() {
                required.push((
                    format!("component {} when it stops", def.id()),
                    keeps.to_owned(),
                    Vec::new(),
                ));
            }
            for switch in def.program_switches() {
                required.push((
                    format!("component {} when {} stops", def.id(), switch.program()),
                    switch.keeps_key().to_owned(),
                    Vec::new(),
                ));
            }
            for open in def
                .program_source()
                .iter()
                .flat_map(|source| source.opens())
            {
                required.push((
                    format!("component {} program link", def.id()),
                    open.label_key,
                    Vec::new(),
                ));
            }
            for removal in def
                .program_source()
                .iter()
                .flat_map(|source| source.removals())
            {
                required.push((
                    format!("component {} program removal", def.id()),
                    removal.confirm_key,
                    Vec::new(),
                ));
            }
        }
        for bundle in products {
            required.push((
                format!("product {}", bundle.id),
                bundle.name.to_owned(),
                Vec::new(),
            ));
            for (level, key) in bundle.levels.labels {
                required.push((
                    format!("product {} level {level}", bundle.id),
                    (*key).to_owned(),
                    Vec::new(),
                ));
            }
        }
        for (owner, key, shared) in required {
            let translated = std::iter::once(&key)
                .chain(&shared)
                .any(|key| self.catalogue.has(REQUIRED_LANGUAGE, key));
            if translated {
                continue;
            }
            match shared.into_iter().next() {
                Some(shared) => {
                    self.problems
                        .push(FreezeProblem::TranslationInherited { owner, key, shared })
                }
                None => self
                    .problems
                    .push(FreezeProblem::Translation { owner, key }),
            }
        }
    }

    fn finish(mut self, graph: Graph) -> Result<Frozen, FreezeError> {
        if !self.problems.is_empty() {
            return Err(FreezeError {
                problems: self.problems,
            });
        }
        self.close_to_assistants();
        let modules = graph
            .modules()
            .iter()
            .map(|def| ModuleInfo {
                id: def.id.to_owned(),
                version: def.version.to_owned(),
            })
            .chain(
                self.extensions
                    .iter()
                    .filter(|extension| extension.refused.is_none())
                    .map(|extension| ModuleInfo {
                        id: extension.id.clone(),
                        version: extension.version.clone(),
                    }),
            )
            .collect();
        self.masks.fill(self.functions.values());
        self.gate.fill(self.functions.values());
        let i18n = Arc::new(self.catalogue.into_languages());
        self.texts.fill(i18n.clone());
        let registry = Registry {
            platform: Platform {
                version: graph.version().to_owned(),
                api: API,
            },
            modules,
            manifests: graph.manifests().to_vec(),
            products: graph.products().to_vec(),
            functions: self.functions,
            views: self.views,
            groups: self.groups,
            menu: self.menu,
            sections: self.menu_sections,
            permissions: self.permissions,
            guards: self.guards,
            i18n,
            services: Arc::new(self.services),
            contributions: Arc::new(self.contributions),
            invoker: self.invoker.map(|(_, invoker)| invoker),
            components: self.components,
        };
        tracing::info!(
            modules = ?graph.ids(),
            products = ?graph.product_ids(),
            functions = registry.functions.len(),
            views = registry.views.len(),
            "registries frozen"
        );
        Ok(Frozen {
            graph,
            registry: Arc::new(registry),
            lifecycle: self.lifecycle,
            locks: self.locks,
            backups: self.backups,
        })
    }
}

struct Languages(Vec<String>);

impl LanguageSource for Languages {
    fn languages(&self) -> Vec<String> {
        self.0.clone()
    }
}

struct References<'a> {
    function: &'a str,
    known: &'a BTreeMap<String, Kind>,
    functions: &'a BTreeMap<String, Function>,
    views: &'a BTreeMap<String, View>,
    permissions: &'a BTreeMap<String, PermissionDef>,
    icons: &'a IconSet,
    problems: &'a mut Vec<FreezeProblem>,
}

impl References<'_> {
    fn descriptor(&mut self, descriptor: &Descriptor) {
        if let Some(permission) = &descriptor.access.permission {
            self.permission("access.permission", permission);
        }
        self.params(&descriptor.params);
        self.component_fields(descriptor);
        self.notices(descriptor);
        self.beside(descriptor);
        self.help_sources(descriptor);
        if descriptor.kind == Kind::Get {
            self.result_attrs(&descriptor.result);
        }
        if let Some(ui) = &descriptor.ui {
            self.screen(descriptor, ui);
            self.column_levels(descriptor, ui);
            self.nested_rows(descriptor, ui);
            self.worded_rows(descriptor, ui);
            self.selected_rows(descriptor, ui);
            self.action_counts(descriptor, ui);
            self.notice_actions(descriptor, ui);
            self.read_key(descriptor, ui);
            self.multi(descriptor, ui);
            self.layout(descriptor.kind, ui);
            self.scope(descriptor.kind, ui);
            self.paging(descriptor.kind, ui);
            self.after(descriptor, ui);
        }
        if descriptor.kind == Kind::Upload && descriptor.ui.is_none() {
            self.problems.push(FreezeProblem::UploadWithoutForm {
                function: self.function.to_owned(),
            });
        }
        if descriptor.idempotency == Idempotency::Required {
            for (refused, reason) in [
                (
                    descriptor.mode == Mode::Read,
                    "a read function never records",
                ),
                (
                    descriptor.access.level == Level::Guest,
                    "a guest call cannot carry",
                ),
            ] {
                if refused {
                    self.problems.push(FreezeProblem::IdempotencyRequired {
                        function: self.function.to_owned(),
                        reason,
                    });
                }
            }
        }
    }

    fn multi(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        if ui.multi.is_empty() {
            return;
        }
        let properties = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object);
        for field in &ui.multi {
            let property = properties.and_then(|properties| properties.get(field));
            let problem = match property {
                None => Some("not a parameter"),
                Some(_) if descriptor.key.as_deref() == Some(field.as_str()) => Some("the key"),
                Some(property) => {
                    let secret = Schema::try_from(property.clone())
                        .ok()
                        .and_then(|schema| KeelAttrs::of(&schema).ok().flatten())
                        .is_some_and(|attrs| attrs.secret);
                    secret.then_some("secret")
                }
            };
            if let Some(problem) = problem {
                self.problems.push(FreezeProblem::Multi {
                    function: self.function.to_owned(),
                    field: field.clone(),
                    problem,
                });
            }
        }
        if descriptor.key.is_none() {
            self.problems.push(FreezeProblem::MultiWithout {
                function: self.function.to_owned(),
                missing: "a key",
            });
        }
        if ui.read.is_none() {
            self.problems.push(FreezeProblem::MultiWithout {
                function: self.function.to_owned(),
                missing: "ui.read",
            });
        }
    }

    fn reads_without_params(&self, read: Option<&str>) -> bool {
        read.and_then(|name| self.functions.get(name))
            .is_some_and(|function| {
                function.descriptor.kind == Kind::Get
                    && function
                        .descriptor
                        .params
                        .as_object()
                        .and_then(|schema| schema.get("required"))
                        .and_then(Value::as_array)
                        .is_none_or(Vec::is_empty)
            })
    }

    fn read_key(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        if ui.read.is_none() || self.function == READ_BY_ITS_VIEW {
            return;
        }
        let problem = match descriptor.key.as_deref() {
            None if self.reads_without_params(ui.read.as_deref()) => return,
            None => "a key, which the function does not name".to_owned(),
            Some(key)
                if descriptor
                    .params
                    .as_object()
                    .and_then(|schema| schema.get("properties"))
                    .and_then(Value::as_object)
                    .is_some_and(|properties| properties.contains_key(key)) =>
            {
                return;
            }
            Some(_) if ui.multi.is_empty() && self.reads_without_params(ui.read.as_deref()) => {
                return;
            }
            Some(key) => format!("the key {key}, which is not a parameter"),
        };
        self.problems.push(FreezeProblem::ReadKey {
            function: self.function.to_owned(),
            problem,
        });
    }

    fn layout(&mut self, kind: Kind, ui: &ScreenUi) {
        let subject = match ui.layout {
            Some(layout) => format!("ui.layout {}", layout.as_str()),
            None if ui.detail.is_some() => "ui.detail".to_owned(),
            None => return,
        };
        let mut problems = Vec::new();
        if kind != Kind::List {
            problems.push(format!(
                "{subject} needs a list function, not {}",
                self::kind(kind)
            ));
        }
        if let Some(parent) = &ui.parent
            && !ui.columns.iter().any(|column| column.key == *parent)
        {
            problems.push(format!(
                "ui.parent names {parent}, which is not a column of the list"
            ));
        }
        if let Some(detail) = &ui.detail {
            if ui.layout == Some(Layout::Tree) {
                problems.push("ui.detail does not go with ui.layout tree".to_owned());
            }
            match self.known.get(&detail.screen) {
                None => self.function("ui.detail screen", &detail.screen, None),
                Some(Kind::Get | Kind::List) => {}
                Some(found) => problems.push(format!(
                    "ui.detail screen names {}, which is a {} function, not get or list",
                    detail.screen,
                    self::kind(*found)
                )),
            }
        }
        for problem in problems {
            self.problems.push(FreezeProblem::Layout {
                function: self.function.to_owned(),
                problem,
            });
        }
    }

    fn scope(&mut self, kind: Kind, ui: &ScreenUi) {
        if !ui.scope.is_empty() && kind != Kind::List {
            self.problems.push(FreezeProblem::ScopeWithoutList {
                function: self.function.to_owned(),
                kind: self::kind(kind),
            });
        }
    }

    fn paging(&mut self, kind: Kind, ui: &ScreenUi) {
        if ui.paging.is_some() && kind != Kind::List {
            self.problems.push(FreezeProblem::PagingWithoutList {
                function: self.function.to_owned(),
                kind: self::kind(kind),
            });
        }
    }

    fn after(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        let Some(after) = &ui.after else {
            return;
        };
        if !matches!(descriptor.kind, Kind::Action | Kind::Get) {
            self.problems.push(FreezeProblem::AfterWithoutAction {
                function: self.function.to_owned(),
                kind: kind(descriptor.kind),
            });
        }
        self.function("ui.after", &after.function, None);
        let Some(target) = self.functions.get(&after.function) else {
            return;
        };
        let screen = &target.descriptor;
        let problem = if target.def().is_internal() {
            "is internal"
        } else if !matches!(screen.kind, Kind::List | Kind::Get | Kind::Form) {
            "is not a list, get or form function"
        } else if screen.ui.is_none() {
            "has no screen description"
        } else if takes_parameters(&screen.params) {
            "takes parameters"
        } else if !opens_to_callers(&descriptor.access, &screen.access) {
            "is closed to some who may call the action"
        } else {
            return;
        };
        self.problems.push(FreezeProblem::After {
            function: self.function.to_owned(),
            target: after.function.clone(),
            problem,
        });
    }

    fn notices(&mut self, descriptor: &Descriptor) {
        for member in members(&descriptor.params) {
            if let Some(Ok(Some(attrs))) = Schema::try_from(member.schema.clone())
                .ok()
                .map(|schema| UiAttrs::of(&schema))
                && attrs.notice
            {
                self.notice(member.path, "it is a parameter");
            }
        }
        let told = matches!(descriptor.kind, Kind::Form | Kind::Action);
        let defs = descriptor
            .result
            .as_object()
            .and_then(|schema| schema.get("$defs"));
        for member in members(&descriptor.result) {
            let Ok(schema) = Schema::try_from(member.schema.clone()) else {
                continue;
            };
            let attrs = match UiAttrs::of(&schema) {
                Ok(Some(attrs)) => attrs,
                Ok(None) => continue,
                Err(error) => {
                    if descriptor.kind != Kind::Get {
                        self.attrs(&member.path, X_UI, error);
                    }
                    continue;
                }
            };
            if !attrs.notice {
                continue;
            }
            let problem = if !told {
                "only a form or an action answers with one"
            } else if member.listed {
                "it stands inside a list, which the interface does not read"
            } else if !is_strings(member.schema, defs) {
                "it is not an array of strings"
            } else {
                continue;
            };
            self.notice(member.path, problem);
        }
    }

    fn notice(&mut self, field: String, problem: &'static str) {
        self.problems.push(FreezeProblem::Notice {
            function: self.function.to_owned(),
            field,
            problem,
        });
    }

    fn result_attrs(&mut self, result: &Schema) {
        let Some(properties) = result
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object)
        else {
            return;
        };
        for (field, property) in properties {
            let Ok(schema) = Schema::try_from(property.clone()) else {
                continue;
            };
            let attrs = match UiAttrs::of(&schema) {
                Ok(Some(attrs)) => attrs,
                Ok(None) => continue,
                Err(error) => {
                    self.attrs(field, X_UI, error);
                    continue;
                }
            };
            for (attr, sibling, wanted) in [
                ("meter", attrs.meter.as_deref(), "a number"),
                ("badge", attrs.badge.as_deref(), "a string"),
            ] {
                let Some(sibling) = sibling else {
                    continue;
                };
                let problem = match properties.get(sibling) {
                    None => Some("is not a field of the result"),
                    Some(_) if sibling == field => Some("is the field itself"),
                    Some(found) if !has_type(found, wanted) => Some(if wanted == "a number" {
                        "is not a number"
                    } else {
                        "is not a string"
                    }),
                    Some(_) => None,
                };
                if let Some(problem) = problem {
                    self.problems.push(FreezeProblem::ResultAttr {
                        function: self.function.to_owned(),
                        field: field.clone(),
                        attr,
                        sibling: sibling.to_owned(),
                        problem,
                    });
                }
            }
        }
    }

    fn params(&mut self, params: &Schema) {
        let properties = params
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object);
        let defs = params.as_object().and_then(|schema| schema.get("$defs"));
        let required = params
            .as_object()
            .and_then(|schema| schema.get("required"))
            .and_then(Value::as_array);
        for (field, schema) in properties.into_iter().flatten() {
            let property = schema;
            let Ok(schema) = Schema::try_from(schema.clone()) else {
                continue;
            };
            let mut file = false;
            let mut options_named = false;
            match KeelAttrs::of(&schema) {
                Ok(Some(attrs)) => {
                    if let Some(by) = &attrs.check_by
                        && (by.field == *field
                            || !properties.is_some_and(|all| all.contains_key(&by.field)))
                    {
                        self.problems.push(FreezeProblem::CheckBySibling {
                            function: self.function.to_owned(),
                            field: field.clone(),
                            sibling: by.field.clone(),
                        });
                    }
                    if let Some(options) = &attrs.options {
                        options_named = true;
                        self.function(
                            &format!("field {field} {X_KEEL}.options"),
                            options,
                            Some(Kind::Options),
                        );
                    }
                    if let Some(by) = &attrs.options_by {
                        let beside = by.field != *field
                            && properties.is_some_and(|all| all.contains_key(&by.field));
                        self.options_by(field, by, beside, options_named);
                    }
                    if let Some(upload) = &attrs.upload {
                        self.upload(field, property, defs, &attrs, upload);
                    }
                    file = attrs.file.is_some();
                }
                Ok(None) => {}
                Err(error) => self.attrs(field, X_KEEL, error),
            }
            match UiAttrs::of(&schema) {
                Ok(Some(attrs)) if attrs.control == Some(Control::File) && !file => {
                    self.problems.push(FreezeProblem::FileAttrsMissing {
                        function: self.function.to_owned(),
                        field: field.clone(),
                    });
                }
                Ok(Some(attrs)) if attrs.control == Some(Control::Matrix) => {
                    self.matrix(field, property, defs, options_named);
                }
                Ok(Some(attrs))
                    if attrs.control == Some(Control::Select) && is_array(property, defs) =>
                {
                    self.select_array(field, property, defs, options_named);
                }
                Ok(Some(attrs))
                    if attrs.control == Some(Control::Textarea)
                        && !is_string(property, defs, 0) =>
                {
                    self.problems.push(FreezeProblem::TextareaNotString {
                        function: self.function.to_owned(),
                        field: field.clone(),
                    });
                }
                Ok(_) => {}
                Err(error) => self.attrs(field, X_UI, error),
            }
            self.checkbox(field, &schema, property, defs);
            let is_required = required.is_some_and(|names| {
                names
                    .iter()
                    .any(|name| name.as_str() == Some(field.as_str()))
            });
            self.clearable(field, &schema, property, defs, is_required);
        }
    }

    fn options_by(&mut self, field: &str, by: &OptionsBy, beside: bool, options: bool) {
        if !beside {
            self.problems.push(FreezeProblem::OptionsBySibling {
                function: self.function.to_owned(),
                field: field.to_owned(),
                sibling: by.field.clone(),
            });
        }
        if by.cases.is_empty() {
            self.problems.push(FreezeProblem::OptionsByWithoutCases {
                function: self.function.to_owned(),
                field: field.to_owned(),
            });
        }
        if options {
            self.problems.push(FreezeProblem::OptionsByWithOptions {
                function: self.function.to_owned(),
                field: field.to_owned(),
            });
        }
        for (case, target) in &by.cases {
            self.function(
                &format!("field {field} {X_KEEL}.optionsBy.cases.{case}"),
                target,
                Some(Kind::Options),
            );
        }
    }

    fn component_fields(&mut self, descriptor: &Descriptor) {
        for field in Plan::of_params(descriptor).required_component_fields() {
            self.problems.push(FreezeProblem::ComponentFieldRequired {
                function: self.function.to_owned(),
                field,
            });
        }
    }

    fn checkbox(&mut self, field: &str, schema: &Schema, property: &Value, defs: Option<&Value>) {
        let Ok(Some(attrs)) = UiAttrs::of(schema) else {
            return;
        };
        let checkbox = attrs.control == Some(Control::Checkbox);
        if checkbox && !has_plain_type(property, defs, "boolean") {
            self.problems.push(FreezeProblem::CheckboxNotBoolean {
                function: self.function.to_owned(),
                field: field.to_owned(),
            });
        }
        if attrs.caption.is_some() && !checkbox {
            self.problems.push(FreezeProblem::CaptionWithoutCheckbox {
                function: self.function.to_owned(),
                field: field.to_owned(),
            });
        }
    }

    fn clearable(
        &mut self,
        field: &str,
        schema: &Schema,
        property: &Value,
        defs: Option<&Value>,
        is_required: bool,
    ) {
        let Ok(Some(attrs)) = UiAttrs::of(schema) else {
            return;
        };
        if !attrs.clearable {
            return;
        }
        let problem = if !admits_null(property, defs, 0) {
            "it cannot be null"
        } else if is_required {
            "it is required"
        } else {
            return;
        };
        self.problems.push(FreezeProblem::Clearable {
            function: self.function.to_owned(),
            field: field.to_owned(),
            problem,
        });
    }

    fn select_array(&mut self, field: &str, property: &Value, defs: Option<&Value>, options: bool) {
        let problem = if !is_strings(property, defs) {
            "its items are not strings"
        } else if !options && !has_enum_items(property, defs) {
            "it has neither x-keel.options nor an enum"
        } else {
            return;
        };
        self.problems.push(FreezeProblem::SelectArray {
            function: self.function.to_owned(),
            field: field.to_owned(),
            problem,
        });
    }

    fn beside(&mut self, descriptor: &Descriptor) {
        let Some(properties) = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object)
        else {
            return;
        };
        let attrs: BTreeMap<&str, UiAttrs> = properties
            .iter()
            .filter_map(|(name, property)| {
                let schema = Schema::try_from(property.clone()).ok()?;
                let attrs = UiAttrs::of(&schema).ok().flatten()?;
                Some((name.as_str(), attrs))
            })
            .collect();
        let pages = drawn_pages(descriptor, properties, &attrs);
        for (&field, own) in &attrs {
            let Some(target) = own.beside.as_deref() else {
                continue;
            };
            let named = attrs.get(target);
            let checkbox = Some(Control::Checkbox);
            let problem = if own.control != checkbox {
                "it is not a checkbox itself"
            } else if own.caption.is_none() {
                "it has no x-ui.caption to be read by"
            } else if target == field {
                "that is the field itself"
            } else if !properties.contains_key(target) {
                "that is not a parameter"
            } else if named.is_none_or(|named| named.control != checkbox) {
                "that is not a checkbox"
            } else if named.is_some_and(|named| named.beside.is_some()) {
                "that one stands beside another field itself"
            } else {
                let places = pages.iter().find_map(|page| {
                    let own = page.iter().position(|name| *name == field)?;
                    let named = page.iter().position(|name| *name == target)?;
                    Some((own, named))
                });
                match places {
                    None => "the two are not on one page",
                    Some((own, named)) if named > own => "that one is not declared before it",
                    Some(_) => continue,
                }
            };
            self.problems.push(FreezeProblem::Beside {
                function: self.function.to_owned(),
                field: field.to_owned(),
                target: target.to_owned(),
                problem,
            });
        }
    }

    fn help_sources(&mut self, descriptor: &Descriptor) {
        let Some(properties) = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object)
        else {
            return;
        };
        let read = descriptor.ui.as_ref().and_then(|ui| ui.read.as_deref());
        for (field, property) in properties {
            let Some(member) = Schema::try_from(property.clone())
                .ok()
                .and_then(|schema| UiAttrs::of(&schema).ok().flatten())
                .and_then(|attrs| attrs.help_from)
            else {
                continue;
            };
            let problem = self.read_member(read, &member, is_text, NOT_A_STRING);
            if let Some(problem) = problem {
                self.problems.push(FreezeProblem::HelpFrom {
                    function: self.function.to_owned(),
                    field: field.clone(),
                    member,
                    problem,
                });
            }
        }
    }

    fn read_member(
        &self,
        read: Option<&str>,
        member: &str,
        fits: fn(&Value, Option<&Value>) -> bool,
        unfit: &'static str,
    ) -> Option<&'static str> {
        let Some(read) = read else {
            return Some("the form has no ui.read");
        };
        self.functions.get(read).and_then(|answer| {
            let result = answer.descriptor.result.as_value();
            match result
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|members| members.get(member))
            {
                None => Some("the answer of ui.read has no member of that name"),
                Some(found) if !fits(found, result.get("$defs")) => Some(unfit),
                Some(_) => None,
            }
        })
    }

    fn page_hints(&mut self, ui: &ScreenUi) {
        for page in &ui.pages {
            let Some(member) = &page.hint_from else {
                continue;
            };
            let read = ui.read.as_deref();
            if let Some(problem) = self.read_member(read, member, is_text, NOT_A_STRING) {
                self.problems.push(FreezeProblem::PageHintFrom {
                    function: self.function.to_owned(),
                    page: page.id.clone(),
                    member: member.clone(),
                    problem,
                });
            }
        }
    }

    fn page_notes(&mut self, ui: &ScreenUi) {
        for page in &ui.pages {
            let Some(member) = &page.notes_from else {
                continue;
            };
            let read = ui.read.as_deref();
            if let Some(problem) = self.read_member(read, member, is_notices, NOT_NOTICES) {
                self.problems.push(FreezeProblem::PageNotesFrom {
                    function: self.function.to_owned(),
                    page: page.id.clone(),
                    member: member.clone(),
                    problem,
                });
            }
        }
    }

    fn matrix(&mut self, field: &str, property: &Value, defs: Option<&Value>, options: bool) {
        if !options {
            self.problems.push(FreezeProblem::MatrixWithoutOptions {
                function: self.function.to_owned(),
                field: field.to_owned(),
            });
        }
        let items = dereferenced(property, defs)
            .filter(|array| array.get("type").and_then(Value::as_str) == Some("array"))
            .and_then(|array| array.get("items"))
            .and_then(|items| dereferenced(items, defs))
            .filter(|items| items.get("type").and_then(Value::as_str) == Some("object"));
        let Some(items) = items else {
            self.matrix_shape(field, "it is not an array of objects");
            return;
        };
        let mut keys = Vec::new();
        let mut booleans = Vec::new();
        let mut strangers = false;
        let mut implied = Vec::new();
        let properties = items.get("properties").and_then(Value::as_object);
        for (name, schema) in properties.into_iter().flatten() {
            let attrs = match Schema::try_from(schema.clone())
                .map_err(|error| error.to_string())
                .and_then(|schema| UiAttrs::of(&schema).map_err(|error| error.to_string()))
            {
                Ok(attrs) => attrs.unwrap_or_default(),
                Err(reason) => {
                    self.problems.push(FreezeProblem::Attrs {
                        function: self.function.to_owned(),
                        field: format!("{field}.{name}"),
                        namespace: X_UI,
                        reason,
                    });
                    UiAttrs::default()
                }
            };
            if attrs.key {
                keys.push(schema);
            } else if has_plain_type(schema, defs, "boolean") {
                booleans.push(name.as_str());
            } else {
                strangers = true;
            }
            for target in attrs.implies {
                implied.push((name.clone(), target));
            }
        }
        match keys.as_slice() {
            [schema] if !has_plain_type(schema, defs, "string") => {
                self.matrix_shape(field, "its key property is not a string");
            }
            [_] => {}
            _ => self.matrix_shape(
                field,
                "its items do not have exactly one property marked x-ui.key",
            ),
        }
        if strangers && keys.len() == 1 {
            self.matrix_shape(
                field,
                "its items hold a property besides the key that is not a boolean",
            );
        }
        if booleans.is_empty() {
            self.matrix_shape(field, "its items hold no boolean property");
        }
        for (property, target) in implied {
            if target == property || !booleans.contains(&target.as_str()) {
                self.problems.push(FreezeProblem::MatrixImplies {
                    function: self.function.to_owned(),
                    field: field.to_owned(),
                    property,
                    target,
                });
            }
        }
    }

    fn matrix_shape(&mut self, field: &str, problem: &'static str) {
        self.problems.push(FreezeProblem::MatrixShape {
            function: self.function.to_owned(),
            field: field.to_owned(),
            problem,
        });
    }

    fn upload(
        &mut self,
        field: &str,
        property: &Value,
        defs: Option<&Value>,
        attrs: &KeelAttrs,
        upload: &str,
    ) {
        let function = self.function.to_owned();
        let field = field.to_owned();
        let upload = upload.to_owned();
        if attrs.options.is_none() {
            self.problems.push(FreezeProblem::UploadWithoutOptions {
                function: function.clone(),
                field: field.clone(),
                upload: upload.clone(),
            });
        }
        if !is_string(property, defs, 0) {
            self.problems.push(FreezeProblem::UploadNotString {
                function: function.clone(),
                field: field.clone(),
                upload: upload.clone(),
            });
        }
        self.function(
            &format!("field {field} {X_KEEL}.upload"),
            &upload,
            Some(Kind::Upload),
        );
        let functions = self.functions;
        let Some(target) = functions
            .get(&upload)
            .filter(|target| target.descriptor.kind == Kind::Upload)
        else {
            return;
        };
        let descriptor = &target.descriptor;
        let properties = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object);
        let defs = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("$defs"));
        let required: BTreeSet<&str> = descriptor
            .params
            .as_object()
            .and_then(|schema| schema.get("required"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let mut files = 0;
        let mut others = Vec::new();
        for (name, schema) in properties.into_iter().flatten() {
            let is_file = Schema::try_from(schema.clone())
                .ok()
                .and_then(|schema| KeelAttrs::of(&schema).ok().flatten())
                .is_some_and(|attrs| attrs.file.is_some());
            if is_file {
                files += 1;
            } else if required.contains(name.as_str()) {
                others.push((name, schema));
            }
        }
        if files != 1 {
            self.problems.push(FreezeProblem::UploadFileFields {
                function,
                field,
                upload,
                found: files,
            });
            return;
        }
        match others.as_slice() {
            [] => self.problems.push(FreezeProblem::UploadNameMissing {
                function,
                field,
                upload,
            }),
            [(name, schema)] => {
                if !is_string(schema, defs, 0) {
                    self.problems.push(FreezeProblem::UploadNameType {
                        function,
                        field,
                        upload,
                        name: (*name).clone(),
                    });
                    return;
                }
                let result = descriptor.result.as_value();
                let answered = result
                    .get("properties")
                    .and_then(Value::as_object)
                    .and_then(|properties| properties.get(name.as_str()))
                    .is_some_and(|schema| is_string(schema, result.get("$defs"), 0));
                if !answered {
                    self.problems.push(FreezeProblem::UploadResult {
                        function,
                        field,
                        upload,
                        name: (*name).clone(),
                    });
                }
            }
            _ => {
                let mut names: Vec<String> =
                    others.iter().map(|(name, _)| (*name).clone()).collect();
                names.sort();
                self.problems.push(FreezeProblem::UploadNameFields {
                    function,
                    field,
                    upload,
                    names,
                });
            }
        }
    }

    fn screen(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        if let Some(read) = &ui.read {
            self.function("ui.read", read, Some(Kind::Get));
        }
        self.page_hints(ui);
        self.page_notes(ui);
        if let Some(icon) = &ui.submit_icon {
            self.icon("ui.submit_icon", icon);
        }
        for page in &ui.pages {
            if let Some(validate) = &page.validate {
                self.function(&format!("page {} validate", page.id), validate, None);
            }
            if let Some(download) = page.note.as_ref().and_then(|note| note.download.as_ref()) {
                self.function(
                    &format!("page {} note download", page.id),
                    download,
                    Some(Kind::Download),
                );
            }
        }
        for (name, field) in &ui.fields {
            if let Some(recompute) = &field.recompute {
                self.function(&format!("field {name} recompute"), recompute, None);
            }
        }
        let actions: BTreeSet<&str> = ui.actions.iter().map(|action| action.id.as_str()).collect();
        for action in &ui.actions {
            self.confirm_name(descriptor, ui, action);
            if let Some(Confirm::Detailed(details)) = &action.confirm
                && let Some(from) = &details.from
            {
                self.function(
                    &format!("action {} confirm.from", action.id),
                    from,
                    Some(Kind::Get),
                );
            }
            if let Some(function) = &action.function {
                self.function(&format!("action {} function", action.id), function, None);
            }
            if let Some(screen) = &action.screen {
                self.function(&format!("action {} screen", action.id), screen, None);
            }
            if let Some(icon) = &action.icon {
                self.icon(&format!("action {}", action.id), icon);
            }
            let on_empty = ui.empty.as_ref().and_then(|empty| empty.action.as_ref());
            if action.row_only
                && (!ui.row_actions.contains(&action.id) || on_empty == Some(&action.id))
            {
                self.problems.push(FreezeProblem::ActionRowOnly {
                    function: self.function.to_owned(),
                    action: action.id.clone(),
                });
            }
        }
        for column in &ui.columns {
            self.column("column", column);
        }
        for band in &ui.bands {
            let member = format!("band {} column", band.id);
            for column in &band.columns {
                self.column(&member, column);
            }
        }
        for chart in &ui.charts {
            self.function(
                &format!("chart {} series", chart.id),
                &chart.series,
                Some(Kind::Get),
            );
        }
        if let Some(action) = ui.empty.as_ref().and_then(|empty| empty.action.as_ref()) {
            self.action("ui.empty.action", action, &actions);
        }
        for action in &ui.row_actions {
            self.action("ui.row_actions", action, &actions);
        }
    }

    fn column_levels(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        let result = descriptor.result.as_value();
        let listed = ui.columns.iter().map(|column| {
            let described = describes_row(result, &column.key);
            ("column".to_owned(), column, described)
        });
        let banded = ui.bands.iter().flat_map(|band| {
            band.columns.iter().map(move |column| {
                let described = describes_band_row(result, &band.id, &column.key);
                (format!("band {} column", band.id), column, described)
            })
        });
        for (member, column, described) in listed.chain(banded) {
            let levelled = column
                .access
                .as_ref()
                .is_some_and(|access| access.level.is_some());
            if levelled && !described {
                self.problems.push(FreezeProblem::ColumnLevel {
                    module: descriptor.module.clone(),
                    function: self.function.to_owned(),
                    member,
                    column: column.key.clone(),
                });
            }
        }
    }

    fn nested_rows(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        let result = descriptor.result.as_value();
        let defs = result.get("$defs");
        let row = result
            .get("properties")
            .and_then(|members| members.get("data"))
            .and_then(|data| dereferenced(data, defs))
            .and_then(|data| data.get("items"))
            .and_then(|items| dereferenced(items, defs))
            .and_then(|row| row.get("properties"));
        for column in &ui.columns {
            let Some(member) = &column.nested_from else {
                continue;
            };
            let problem = match row.and_then(|members| members.get(member)) {
                _ if !column.primary => Some("it is not the primary column"),
                None => Some("the row schema has no member of that name"),
                Some(found) if !has_plain_type(found, defs, "boolean") => {
                    Some("that member of the row is not a boolean")
                }
                Some(_) => None,
            };
            if let Some(problem) = problem {
                self.problems.push(FreezeProblem::NestedFrom {
                    function: self.function.to_owned(),
                    column: column.key.clone(),
                    member: member.clone(),
                    problem,
                });
            }
        }
    }

    fn worded_rows(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        let result = descriptor.result.as_value();
        let listed = ui.columns.iter().map(|column| (None, column));
        let banded = ui.bands.iter().flat_map(|band| {
            let columns = band.columns.iter();
            columns.map(move |column| (Some(band.id.as_str()), column))
        });
        for (band, column) in listed.chain(banded) {
            let Some(member) = &column.words_from else {
                continue;
            };
            let described = match band {
                Some(band) => describes_band_row(result, band, member),
                None => describes_row(result, member),
            };
            if !described {
                self.problems.push(FreezeProblem::WordsFrom {
                    function: self.function.to_owned(),
                    column: column.key.clone(),
                    member: member.clone(),
                });
            }
        }
    }

    fn selected_rows(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        for action in &ui.actions {
            let passed: Vec<&str> = action.params.values().filter_map(Value::as_str).collect();
            if !passed.contains(&SELECTED_TOKEN) {
                continue;
            }
            let fields: Vec<&str> = action
                .params
                .iter()
                .filter(|(_, value)| value.as_str() == Some(SELECTED_TOKEN))
                .map(|(name, _)| name.as_str())
                .collect();
            let mut problems = Vec::new();
            match list_problem(descriptor.kind, ui) {
                Some(problem) => problems.push(problem.to_owned()),
                None if descriptor.key.is_none() => problems.push("the list has no key".to_owned()),
                None => {}
            }
            match &action.screen {
                Some(screen) if action.role == ActionRole::Button => {
                    problems.extend(self.receiver_problems(screen, &fields));
                }
                _ => problems.push("it is not a button that opens a screen".to_owned()),
            }
            if ui.row_actions.contains(&action.id) || action.default {
                problems.push("it is an action of a row".to_owned());
            }
            problems.extend(
                passed
                    .iter()
                    .filter(|value| {
                        value.starts_with('$')
                            && **value != SELECTED_TOKEN
                            && !value.starts_with("$screen.params.")
                    })
                    .map(|value| format!("it also passes {value} of a row")),
            );
            for problem in problems {
                self.problems.push(FreezeProblem::SelectedRows {
                    function: self.function.to_owned(),
                    action: action.id.clone(),
                    problem,
                });
            }
        }
    }

    fn receiver_problems(&self, screen: &str, fields: &[&str]) -> Vec<String> {
        if self.views.contains_key(screen) {
            return vec![format!("{screen} is a view of its own")];
        }
        let Some(target) = self.functions.get(screen) else {
            return Vec::new();
        };
        let descriptor = &target.descriptor;
        if !matches!(descriptor.kind, Kind::Form | Kind::Upload | Kind::Wizard) {
            return vec![format!("{screen} is not a form, an upload or a wizard")];
        }
        let Some(ui) = &descriptor.ui else {
            return vec![format!("{screen} has no screen description")];
        };
        let schema = descriptor.params.as_object();
        let properties = schema
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object);
        let defs = schema.and_then(|schema| schema.get("$defs"));
        fields
            .iter()
            .filter_map(|field| {
                let Some(property) = properties.and_then(|properties| properties.get(*field))
                else {
                    return Some(format!("{screen} declares no parameter {field}"));
                };
                let placed = ui.pages.is_empty()
                    || ui
                        .pages
                        .iter()
                        .any(|page| page.fields.iter().any(|name| name == field));
                if descriptor.key.as_deref() == Some(*field) {
                    Some(format!("{field} is the key of {screen}"))
                } else if !is_strings(property, defs) {
                    Some(format!(
                        "the parameter {field} of {screen} is not an array of strings"
                    ))
                } else if !placed {
                    Some(format!("no page of {screen} shows {field}"))
                } else {
                    None
                }
            })
            .collect()
    }

    fn action_counts(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        for action in &ui.actions {
            let Some(count_from) = &action.count_from else {
                continue;
            };
            let toolbar_button = matches!(action.role, ActionRole::New | ActionRole::Button)
                && !ui.row_actions.contains(&action.id);
            let place = list_problem(descriptor.kind, ui)
                .or((!toolbar_button).then_some("it is not a button of the toolbar"));
            if let Some(problem) = place {
                self.problems.push(FreezeProblem::ActionCountPlace {
                    function: self.function.to_owned(),
                    action: action.id.clone(),
                    problem,
                });
            }
            let problem = match self.functions.get(count_from) {
                None => Some("is not registered"),
                Some(found) if found.def().is_internal() => Some("is internal"),
                Some(found) if found.descriptor.kind != Kind::Get => Some("is not a get function"),
                Some(found) if takes_parameters(&found.descriptor.params) => {
                    Some("takes parameters")
                }
                Some(_) => None,
            };
            if let Some(problem) = problem {
                self.problems.push(FreezeProblem::ActionCount {
                    function: self.function.to_owned(),
                    action: action.id.clone(),
                    count_from: count_from.clone(),
                    problem,
                });
            }
        }
    }

    fn notice_actions(&mut self, descriptor: &Descriptor, ui: &ScreenUi) {
        let on_empty = ui.empty.as_ref().and_then(|empty| empty.action.as_ref());
        for action in ui.actions.iter().filter(|action| action.notice_only) {
            let elsewhere = ui.row_actions.contains(&action.id)
                || on_empty == Some(&action.id)
                || action.default;
            let by_rows = matches!(
                action.role,
                ActionRole::Delete | ActionRole::Group | ActionRole::Export | ActionRole::Edit
            );
            let selected = action
                .params
                .values()
                .any(|value| value.as_str() == Some(SELECTED_TOKEN));
            let problem = list_problem(descriptor.kind, ui)
                .or(elsewhere.then_some("it is offered elsewhere too"))
                .or(by_rows.then_some("its role works on rows"))
                .or(selected.then_some("it passes the selected rows"))
                .or((action.function.is_none() && action.screen.is_none())
                    .then_some("it neither calls a function nor opens a screen"));
            if let Some(problem) = problem {
                self.problems.push(FreezeProblem::ActionNoticeOnly {
                    function: self.function.to_owned(),
                    action: action.id.clone(),
                    problem,
                });
            }
        }
    }

    fn confirm_name(
        &mut self,
        descriptor: &Descriptor,
        ui: &ScreenUi,
        action: &keel_types::Action,
    ) {
        let by_name = matches!(
            &action.confirm,
            Some(Confirm::Detailed(details)) if details.input == Some(ConfirmInput::Name)
        );
        if !by_name {
            return;
        }
        let mut problems = Vec::new();
        if action.role == ActionRole::Group {
            problems.push("it is a batch action");
        }
        if descriptor.kind == Kind::Get && ui.columns.is_empty() {
            if !has_name(&descriptor.result) {
                problems.push("the result of the screen has no name");
            }
        } else {
            if action.role != ActionRole::Delete && !ui.row_actions.contains(&action.id) {
                problems.push("it is not a row action");
            }
            if !ui.columns.iter().any(|column| column.primary) {
                problems.push("the list has no primary column");
            }
        }
        for problem in problems {
            self.problems.push(FreezeProblem::ConfirmName {
                function: self.function.to_owned(),
                action: action.id.clone(),
                problem,
            });
        }
    }

    fn column(&mut self, member: &str, column: &keel_types::Column) {
        if column.kind == ColumnType::Tags {
            for (declared, what) in [
                (column.sortable, "sorting"),
                (column.edit.is_some(), "editing"),
                (column.total.is_some(), "total"),
                (column.filter.is_some(), "filter"),
            ] {
                if declared {
                    self.problems.push(FreezeProblem::TagsColumn {
                        function: self.function.to_owned(),
                        member: member.to_owned(),
                        column: column.key.clone(),
                        what,
                    });
                }
            }
        }
        if let Some(edit) = &column.edit {
            self.function(
                &format!("{member} {} edit", column.key),
                &edit.function,
                None,
            );
        }
        if let Some(ColumnFilter::Remote { remote, .. }) = &column.filter {
            self.function(
                &format!("{member} {} filter", column.key),
                remote,
                Some(Kind::Options),
            );
        }
        if let Some(link) = &column.to {
            self.function(&format!("{member} {} to", column.key), &link.screen, None);
        }
        for (index, link) in column.links.iter().enumerate() {
            if let Some(screen) = &link.screen {
                self.function(
                    &format!("{member} {} links[{index}]", column.key),
                    screen,
                    None,
                );
            }
        }
        if let Some(permission) = column
            .access
            .as_ref()
            .and_then(|access| access.permission.as_ref())
        {
            self.permission(
                &format!("{member} {} access.permission", column.key),
                permission,
            );
        }
    }

    fn function(&mut self, member: &str, target: &str, expected: Option<Kind>) {
        match (self.known.get(target), expected) {
            (None, _) => self.problems.push(FreezeProblem::Reference {
                function: self.function.to_owned(),
                member: member.to_owned(),
                target: target.to_owned(),
            }),
            (Some(found), Some(expected)) if *found != expected => {
                self.problems.push(FreezeProblem::ReferenceKind {
                    function: self.function.to_owned(),
                    member: member.to_owned(),
                    target: target.to_owned(),
                    expected,
                    found: *found,
                })
            }
            _ => {}
        }
    }

    fn action(&mut self, member: &str, action: &str, actions: &BTreeSet<&str>) {
        if !actions.contains(action) {
            self.problems.push(FreezeProblem::ActionUnknown {
                function: self.function.to_owned(),
                member: member.to_owned(),
                action: action.to_owned(),
            });
        }
    }

    fn permission(&mut self, member: &str, permission: &str) {
        if !self.permissions.contains_key(permission) {
            self.problems.push(FreezeProblem::PermissionUnknown {
                function: self.function.to_owned(),
                member: member.to_owned(),
                permission: permission.to_owned(),
            });
        }
    }

    fn icon(&mut self, member: &str, icon: &str) {
        if !self.icons.admits(icon) {
            self.problems.push(FreezeProblem::Icon {
                function: self.function.to_owned(),
                member: member.to_owned(),
                icon: icon.to_owned(),
            });
        }
    }

    fn attrs(&mut self, field: &str, namespace: &'static str, error: serde_json::Error) {
        self.problems.push(FreezeProblem::Attrs {
            function: self.function.to_owned(),
            field: field.to_owned(),
            namespace,
            reason: error.to_string(),
        });
    }
}

impl Frozen {
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }
}

impl fmt::Debug for Frozen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frozen")
            .field("graph", &self.graph)
            .field("registry", &self.registry)
            .finish()
    }
}

impl FreezeError {
    pub fn problems(&self) -> &[FreezeProblem] {
        &self.problems
    }
}

impl fmt::Display for FreezeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the registries cannot be frozen:")?;
        for problem in &self.problems {
            write!(f, "\n  - {problem}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use futures::future::BoxFuture;
    use keel_sdk::prelude::*;
    use keel_sdk::runtime::{CallHandle, Invoker, UiError};
    use keel_sdk::ui::{Band, Chart, Report};
    use keel_sdk::{
        ComponentServices, DescriptorPatch, Registrar, ServiceNow, ServiceOutcome, ServiceTarget,
    };
    use keel_types::{ChartType, Principal};
    use schemars::json_schema;

    use super::*;
    use crate::http::Projection;
    use crate::loader::Composition;
    use crate::loader::testing::{Captured, Item, Nothing, form, get, module, options};

    trait Clock: Send + Sync {
        fn now(&self) -> u64;
    }

    struct Fixed;

    impl Clock for Fixed {
        fn now(&self) -> u64 {
            7
        }
    }

    struct Widget(&'static str);

    struct Local;

    impl Invoker for Local {
        fn invoke(
            &self,
            _: CallHandle,
            _: &str,
            params: Value,
        ) -> BoxFuture<'static, Result<Value>> {
            Box::pin(async move { Ok(params) })
        }
    }

    const EN: &str = r#"{
        "base": { "item": { "edit": { "title": "Item" }, "list": { "title": "Items" }, "empty": "Nothing",
                            "weight": "Weight", "page": { "more": "More" } } },
        "menu": { "base": "Base" }
    }"#;

    static BASE_BUNDLE: ProductManifest = ProductManifest {
        id: "base",
        name: "product.base.brand",
        version: "0.1.0",
        api: API,
        brand: Brand {
            logo: "product.base.logo",
            hue: 30,
            chroma: 0.1,
        },
        modules: &[&BASE],
        companion: false,
        bridges: &[],
        menu: &[MenuGroup {
            id: "base",
            label: "menu.base",
            icon: "boxes",
            order: 10,
        }],
        levels: LevelLabels {
            labels: &[(Level::User, "product.base.level.user")],
            disabled: &[],
        },
        account_kinds: &["user"],
        i18n: &[
            (
                "en",
                r#"{ "product": { "base": { "brand": "Base", "level": { "user": "Customer" } } } }"#,
            ),
            ("ru", r#"{ "product": { "base": { "brand": "ru:Base" } } }"#),
        ],
        assets: &[],
        setup: None,
    };

    fn base_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "base.item.edit",
            Form::new("base.item.edit.title")
                .read("base.item.get")
                .page("main", ["title", "kind"])
                .page("more", ["weight"])
                .show_if("kind == 'heavy'")
                .field("title")
                .readonly_if("$mode == 'edit'"),
        ))
        .function(get("base.item.get"))
        .function(options("base.item.options"))
        .function(
            function::<ListQuery, Page<Item>>("base.item.list")
                .kind(Kind::List)
                .access(Level::User, "base.item.read")
                .unowned()
                .ui(List::new("base.item.list.title")
                    .column(Column::new("title", ColumnType::Text).permission("base.item.read"))
                    .action(Action::new("edit", ActionRole::Edit).screen("base.item.edit"))
                    .row_actions(["edit"])
                    .empty("base.item.empty", Some("edit")))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .permission("base.item.read", &[Level::User])
        .permission("base.item.manage", &[Level::User])
        .menu(MenuNode::new("base/items", "base.item.list").icon("boxes"))
        .i18n("en", EN)
        .provide::<dyn Clock>(Arc::new(Fixed))
        .contribute(Widget("base"))
        .invoker(Arc::new(Local));
        Ok(())
    }

    module!(BASE, "base", [], base_init);

    fn freeze(
        modules: &[&'static keel_sdk::ModuleDef],
        products: &[&'static ProductManifest],
    ) -> Result<Frozen, FreezeError> {
        let mut composition = Composition::new();
        for module in modules {
            composition = composition.module(module);
        }
        for bundle in products {
            composition = composition.product(bundle);
        }
        composition
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
    }

    fn problems(
        modules: &[&'static keel_sdk::ModuleDef],
        products: &[&'static ProductManifest],
    ) -> Vec<String> {
        freeze(modules, products)
            .expect_err("the freeze fails")
            .problems()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn init_and_freeze_run_without_a_database_so_init_cannot_do_io() {
        let frozen = freeze(&[&BASE], &[&BASE_BUNDLE]).unwrap();
        let registry = frozen.registry();
        let kernel = crate::keel::FUNCTIONS.len();
        assert_eq!(registry.modules().len(), 2);
        assert_eq!(registry.modules()[0].id, "keel");
        assert_eq!(registry.modules()[1].id, "base");
        assert_eq!(registry.functions().count(), kernel + 4);
        assert!(registry.function("base.item.edit").is_some());
        assert!(registry.function("base.item.delete").is_none());
        assert!(registry.function("keel.account.list").is_some());
        assert_eq!(registry.menu().len(), 7);
        assert_eq!(registry.permissions().len(), 6);
        assert!(registry.permission("base.item.read").is_some());
        assert!(registry.permission("keel.account.manage").is_some());
        assert_eq!(registry.languages().collect::<Vec<_>>(), ["en", "ru"]);
        assert!(registry.i18n("en").is_some());
        assert!(registry.i18n("ru").is_some());
        assert!(registry.i18n("de").is_none());
        assert_eq!(registry.services().get::<dyn Clock>().unwrap().now(), 7);
        assert_eq!(registry.contributions().of::<Widget>().count(), 1);
        assert!(registry.invoker().is_some());
        assert_eq!(frozen.graph().ids(), ["keel", "base"]);
        assert_eq!(frozen.graph().product_ids(), ["base"]);
        assert_eq!(registry.product_ids(), ["base"]);
        assert_eq!(registry.platform().version, env!("CARGO_PKG_VERSION"));
        assert_eq!(registry.platform().api, API);
        assert_eq!(
            registry.services().get::<Platform>().as_deref(),
            Some(registry.platform())
        );
        let groups: Vec<(&str, Option<&str>)> = registry
            .groups()
            .iter()
            .map(|group| (group.id.as_str(), group.product.as_deref()))
            .collect();
        assert_eq!(
            groups,
            [
                ("base", Some("base")),
                ("access", None),
                ("monitor", None),
                ("system", None)
            ]
        );
        assert!(registry.i18n("en").unwrap()["product"]["base"]["brand"].is_string());
        assert!(registry.i18n("ru").unwrap()["product"]["base"]["brand"].is_string());
        assert!(format!("{frozen:?}").contains("Registry"));
        assert!(format!("{registry:?}").contains("\"base.item.edit\""));
    }

    static ORDERED_BUNDLE: ProductManifest = ProductManifest {
        id: "ordered",
        name: "product.ordered.brand",
        version: "0.1.0",
        api: API,
        brand: Brand {
            logo: "product.ordered.logo",
            hue: 90,
            chroma: 0.1,
        },
        modules: &[],
        companion: false,
        bridges: &[],
        menu: &[
            MenuGroup {
                id: "late",
                label: "menu.late",
                icon: "clock",
                order: 50,
            },
            MenuGroup {
                id: "early",
                label: "menu.early",
                icon: "sun",
                order: 5,
            },
        ],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[(
            "en",
            r#"{ "product": { "ordered": { "brand": "Ordered" } }, "menu": { "late": "Late", "early": "Early" } }"#,
        )],
        assets: &[],
        setup: None,
    };

    #[test]
    fn groups_follow_their_order_across_the_products_whatever_the_composition_with_the_platform_last()
     {
        let frozen = freeze(&[], &[&ORDERED_BUNDLE, &BASE_BUNDLE]).unwrap();
        let ids: Vec<&str> = frozen
            .registry()
            .groups()
            .iter()
            .map(|group| group.id.as_str())
            .collect();
        assert_eq!(
            ids,
            ["early", "base", "late", "access", "monitor", "system"]
        );
        assert_eq!(frozen.registry().product_ids(), ["ordered", "base"]);
        assert_eq!(frozen.graph().ids(), ["keel", "base"]);
    }

    static SYSTEM_AGAIN: ProductManifest = ProductManifest {
        id: "again",
        name: "product.again.brand",
        version: "0.1.0",
        api: API,
        brand: Brand {
            logo: "product.again.logo",
            hue: 0,
            chroma: 0.0,
        },
        modules: &[],
        companion: false,
        bridges: &[],
        menu: &[
            MenuGroup {
                id: "system",
                label: "menu.system",
                icon: "cog",
                order: 1,
            },
            MenuGroup {
                id: "base",
                label: "menu.base",
                icon: "boxes",
                order: 2,
            },
        ],
        levels: LevelLabels {
            labels: &[(Level::Reseller, "product.again.level.reseller")],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[(
            "ru",
            r#"{ "product": { "again": { "brand": "ru:Again" } } }"#,
        )],
        assets: &[],
        setup: None,
    };

    #[test]
    fn a_group_declared_twice_and_bundle_keys_without_en_fail_freeze_in_one_error() {
        assert_eq!(
            problems(&[], &[&BASE_BUNDLE, &SYSTEM_AGAIN]),
            [
                "the menu group base is declared by both product base and product again",
                "the menu group system is declared by both product again and the platform",
                "product again: the en dictionary has no entry for product.again.brand",
                "product again level reseller: the en dictionary has no entry for product.again.level.reseller",
            ]
        );
    }

    fn homeless_init(r: &mut Registrar) -> Result<()> {
        r.function(get("homeless.item.get"))
            .menu(MenuNode::new("nowhere/items", "homeless.item.get"))
            .menu(MenuNode::new("system/homeless", "homeless.item.get"));
        Ok(())
    }

    module!(HOMELESS, "homeless", [], homeless_init);

    #[test]
    fn a_menu_node_needs_a_declared_group_and_a_label_or_a_screen_title() {
        assert_eq!(
            problems(&[&HOMELESS], &[]),
            [
                "module homeless: menu node nowhere/items names the group nowhere, which no enabled product declares",
                "module homeless: menu node nowhere/items has no label and homeless.item.get has no screen title to use instead",
                "module homeless: menu node system/homeless has no label and homeless.item.get has no screen title to use instead",
            ]
        );
    }

    fn sectioned(r: &mut Registrar, section: MenuSection, nodes: &[(&str, &str)]) {
        let module = r.module().to_owned();
        r.section(section);
        for (path, label) in nodes {
            let name = format!("{module}.tab.{}", path.replace('/', "_"));
            r.function(get(&name))
                .menu(MenuNode::new(path, &name).label(label));
        }
    }

    fn tidy_init(r: &mut Registrar) -> Result<()> {
        sectioned(
            r,
            MenuSection::new("system/area", "tidy.menu.area", "users").order(3),
            &[
                ("system/area/one", "tidy.one"),
                ("system/area/two", "tidy.two"),
            ],
        );
        r.i18n(
            "en",
            r#"{ "tidy": { "menu": { "area": "Area" }, "one": "One", "two": "Two" } }"#,
        );
        Ok(())
    }

    module!(TIDY, "tidy", [], tidy_init);

    #[test]
    fn a_declared_section_with_tabs_in_a_platform_group_freezes_and_is_kept_in_the_registry() {
        let frozen = freeze(&[&TIDY], &[]).unwrap();
        let sections = frozen.registry().sections();
        let area: Vec<&MenuSection> = sections
            .iter()
            .filter(|section| section.path() == "system/area")
            .collect();
        assert_eq!(area.len(), 1);
        assert_eq!(area[0].order_value(), 3);
        let tabs = frozen
            .registry()
            .menu()
            .iter()
            .filter(|node| node.path().starts_with("system/area/"))
            .count();
        assert_eq!(tabs, 2);
    }

    fn twice_one_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new(
            "system/area",
            "twiceone.menu.area",
            "users",
        ))
        .i18n("en", r#"{ "twiceone": { "menu": { "area": "Area" } } }"#);
        Ok(())
    }

    fn twice_two_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new(
            "system/area",
            "twicetwo.menu.area",
            "users",
        ));
        Ok(())
    }

    module!(TWICE_ONE, "twiceone", [], twice_one_init);
    module!(TWICE_TWO, "twicetwo", [], twice_two_init);

    #[test]
    fn a_section_declared_by_two_modules_fails_freeze() {
        assert_eq!(
            problems(&[&TWICE_ONE, &TWICE_TWO], &[]),
            ["the menu section system/area is declared by both twiceone and twicetwo"]
        );
    }

    fn lost_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("nowhere/area", "lost.menu.area", "users"))
            .i18n("en", r#"{ "lost": { "menu": { "area": "Area" } } }"#);
        Ok(())
    }

    module!(LOST, "lost", [], lost_init);

    #[test]
    fn a_section_needs_a_group_that_a_product_or_the_platform_declares() {
        assert_eq!(
            problems(&[&LOST], &[]),
            [
                "module lost: menu section nowhere/area names the group nowhere, which no enabled product declares"
            ]
        );
    }

    fn icony_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new(
            "system/area",
            "icony.menu.area",
            "notebook",
        ))
        .i18n("en", r#"{ "icony": { "menu": { "area": "Area" } } }"#);
        Ok(())
    }

    module!(ICONY, "icony", [], icony_init);

    #[test]
    fn a_section_icon_outside_the_phoenix_set_fails_freeze() {
        assert_eq!(
            problems(&[&ICONY], &[]),
            [
                "module icony: menu section system/area names the icon notebook, which is outside the phoenix icon set"
            ]
        );
    }

    fn bare_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("system/area", "bare.menu.area", "users"));
        Ok(())
    }

    module!(BARE, "bare", [], bare_init);

    #[test]
    fn a_section_label_needs_an_en_entry() {
        assert_eq!(
            problems(&[&BARE], &[]),
            ["menu section system/area: the en dictionary has no entry for bare.menu.area"]
        );
    }

    fn flat_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("system", "flat.menu.one", "users"))
            .section(MenuSection::new(
                "system/area/extra/deep",
                "flat.menu.two",
                "users",
            ))
            .section(MenuSection::new("system/", "flat.menu.three", "users"))
            .i18n(
                "en",
                r#"{ "flat": { "menu": { "one": "One", "two": "Two", "three": "Three" } } }"#,
            );
        Ok(())
    }

    module!(FLAT, "flat", [], flat_init);

    #[test]
    fn a_section_path_is_a_group_and_a_section_with_at_most_a_branch() {
        assert_eq!(
            problems(&[&FLAT], &[]),
            [
                "module flat: menu section system is not a path of the form group/section or group/section/branch",
                "module flat: menu section system/area/extra/deep is not a path of the form group/section or group/section/branch",
                "module flat: menu section system/ is not a path of the form group/section or group/section/branch",
            ]
        );
    }

    fn deep_init(r: &mut Registrar) -> Result<()> {
        sectioned(
            r,
            MenuSection::new("system/area", "deep.menu.area", "users"),
            &[
                ("system/area/tab/deeper", "deep.tab"),
                ("system/area/tab/deeper/still", "deep.tab"),
            ],
        );
        r.i18n(
            "en",
            r#"{ "deep": { "menu": { "area": "Area" }, "tab": "Tab" } }"#,
        );
        Ok(())
    }

    module!(DEEP, "deep", [], deep_init);

    #[test]
    fn a_four_segment_node_needs_a_declared_branch_and_a_longer_path_fails_freeze() {
        assert_eq!(
            problems(&[&DEEP], &[]),
            [
                "module deep: menu node system/area/tab/deeper is an entry of the branch system/area/tab, which no module declares",
                "module deep: menu node system/area/tab/deeper/still is deeper than four segments",
            ]
        );
    }

    fn twig_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("system/area", "twig.menu.one", "users").own_menu())
            .section(MenuSection::new("system/plain", "twig.menu.one", "users"))
            .section(MenuSection::new(
                "system/area/good",
                "twig.menu.one",
                "users",
            ))
            .section(MenuSection::new(
                "system/plain/lone",
                "twig.menu.one",
                "users",
            ))
            .section(MenuSection::new("system/area/own", "twig.menu.one", "users").own_menu())
            .section(
                MenuSection::new("system/area/pick", "twig.menu.one", "users")
                    .switcher(MenuSwitcher::new("twig.menu.one", "twig.options", "place")),
            )
            .function(options("twig.options"))
            .function(get("twig.tab"))
            .menu(MenuNode::new("system/area/good/one", "twig.tab").label("twig.menu.one"))
            .menu(MenuNode::new("system/area/good", "twig.tab").label("twig.menu.one"))
            .i18n("en", r#"{ "twig": { "menu": { "one": "One" } } }"#);
        Ok(())
    }

    module!(TWIG, "twig", [], twig_init);

    #[test]
    fn a_branch_belongs_to_a_section_with_its_own_menu_and_has_neither_a_menu_nor_a_switcher() {
        assert_eq!(
            problems(&[&TWIG], &[]),
            [
                "module twig: menu node system/area/good takes the path of a menu section",
                "module twig: menu section system/plain/lone is a branch of system/plain, which is not a section with a menu of its own",
                "module twig: menu section system/area/own is a branch, which cannot have a menu of its own",
                "module twig: menu section system/area/pick is a branch, which cannot have a switcher",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Placed {
        place: Option<String>,
        rows: Option<String>,
    }

    fn placed(name: &str) -> FunctionDef {
        function::<Placed, Nothing>(name)
            .kind(Kind::Get)
            .handler(|_: Call<Placed>| async { Ok(Nothing {}) })
    }

    fn listed(name: &str, ui: List) -> FunctionDef {
        function::<ListQuery, Page<Item>>(name)
            .kind(Kind::List)
            .unowned()
            .ui(ui)
            .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
    }

    fn pick_init(r: &mut Registrar) -> Result<()> {
        r.section(
            MenuSection::new("system/flat", "pick.menu.one", "users").switcher(MenuSwitcher::new(
                "pick.menu.one",
                "pick.options",
                "place",
            )),
        )
        .section(
            MenuSection::new("system/wild", "pick.menu.one", "users")
                .own_menu()
                .switcher(
                    MenuSwitcher::new("pick.menu.one", "pick.tab", "place")
                        .all("pick.tab", "pick.menu.one")
                        .edit("pick.gone", "pick.menu.one"),
                ),
        )
        .function(options("pick.options"))
        .function(placed("pick.placed"))
        .function(listed(
            "pick.listed",
            List::new("pick.menu.one").scope(["row"]),
        ))
        .function(get("pick.tab"))
        .menu(MenuNode::new("system/flat/one", "pick.placed").label("pick.menu.one"))
        .menu(MenuNode::new("system/wild/one", "pick.tab").label("pick.menu.one"))
        .menu(MenuNode::new("system/wild/two", "pick.listed").label("pick.menu.one"))
        .i18n("en", r#"{ "pick": { "menu": { "one": "One" } } }"#);
        Ok(())
    }

    module!(PICK, "pick", [], pick_init);

    #[test]
    fn a_switcher_needs_a_menu_of_its_section_options_registered_links_and_a_scoped_entry() {
        assert_eq!(
            problems(&[&PICK], &[]),
            [
                "module pick: menu section system/flat has a switcher but no menu of its own",
                "module pick: the switcher of menu section system/wild takes its choices from pick.tab, which is not a registered options function",
                "module pick: the switcher of menu section system/wild names pick.gone for edit, which is not a registered function",
                "module pick: the switcher of menu section system/wild chooses the parameter place, which no entry of the section takes",
            ]
        );
    }

    fn hold_init(r: &mut Registrar) -> Result<()> {
        r.section(
            MenuSection::new("system/hold", "hold.menu.one", "users")
                .own_menu()
                .switcher(MenuSwitcher::new("hold.menu.one", "hold.options", "place")),
        )
        .function(options("hold.options"))
        .function(listed(
            "hold.listed",
            List::new("hold.menu.one").scope(["place"]),
        ))
        .menu(MenuNode::new("system/hold/one", "hold.listed"))
        .i18n("en", r#"{ "hold": { "menu": { "one": "One" } } }"#);
        Ok(())
    }

    module!(HOLD, "hold", [], hold_init);

    #[test]
    fn a_list_with_the_parameter_of_the_switcher_in_its_scope_is_a_scoped_entry() {
        freeze(&[&HOLD], &[]).expect("the list takes the parameter");
    }

    fn options_named(name: &str) -> FunctionDef {
        function::<OptionsQuery, Choices>(name)
            .kind(Kind::Options)
            .unowned()
            .handler(|_: Call<OptionsQuery>| async { Ok(Choices::default()) })
    }

    fn thin_init(r: &mut Registrar) -> Result<()> {
        let narrows = [
            ("system/good", "thin.options", "rows"),
            ("system/lone", "thin.options", "shelves"),
            ("system/lost", "thin.gone", "rows"),
            ("system/other", "thin.placed", "rows"),
            ("system/same", "thin.options", "place"),
            ("system/shut", "thin.shut", "rows"),
        ];
        for (path, func, param) in narrows {
            r.section(
                MenuSection::new(path, "thin.menu.one", "users")
                    .own_menu()
                    .switcher(
                        MenuSwitcher::new("thin.menu.one", "thin.options", "place").narrow(
                            "thin.menu.one",
                            func,
                            param,
                        ),
                    ),
            )
            .menu(MenuNode::new(&format!("{path}/one"), "thin.placed").label("thin.menu.one"));
        }
        r.function(options_named("thin.options"))
            .function(options("thin.shut"))
            .function(placed("thin.placed"))
            .i18n("en", r#"{ "thin": { "menu": { "one": "One" } } }"#);
        Ok(())
    }

    module!(THIN, "thin", [], thin_init);

    #[test]
    fn a_narrowing_choice_needs_options_that_take_the_scope_and_an_own_parameter_an_entry_takes() {
        assert_eq!(
            problems(&[&THIN], &[]),
            [
                "module thin: the switcher of menu section system/lone narrows by the parameter shelves, which no entry of the section takes",
                "module thin: the switcher of menu section system/lost narrows by thin.gone, which is not a registered options function",
                "module thin: the switcher of menu section system/other narrows by thin.placed, which is not a registered options function",
                "module thin: the switcher of menu section system/same narrows by the parameter place, which it already chooses",
                "module thin: the switcher of menu section system/shut narrows by thin.shut, which does not take scope.place",
            ]
        );
    }

    fn vine_init(r: &mut Registrar) -> Result<()> {
        let one = "vine.menu.one";
        r.section(
            MenuSection::new("system/area", one, "users")
                .own_menu()
                .switcher(MenuSwitcher::new(one, "vine.options", "place").narrow(
                    one,
                    "vine.options",
                    "rows",
                )),
        )
        .section(MenuSection::new("system/bare", one, "users").own_menu())
        .section(MenuSection::new("system/bare/low", one, "users").grows(
            "vine.options",
            "vine.listed",
            "sort",
        ))
        .section(MenuSection::new("system/top", one, "users").grows(
            "vine.options",
            "vine.listed",
            "sort",
        ))
        .menu(MenuNode::new("system/area/one", "vine.listed").label(one));
        for (name, func, to, param) in [
            ("good", "vine.options", "vine.listed", "sort"),
            ("half", "vine.options", "vine.half", "sort"),
            ("list", "vine.options", "vine.placed", "sort"),
            ("lost", "vine.gone", "vine.gone", "sort"),
            ("narrow", "vine.options", "vine.listed", "rows"),
            ("other", "vine.placed", "vine.listed", "sort"),
            ("same", "vine.options", "vine.listed", "place"),
            ("shut", "vine.shut", "vine.listed", "sort"),
            ("untold", "vine.options", "vine.listed", "shelf"),
        ] {
            let path = format!("system/area/{name}");
            r.section(MenuSection::new(&path, one, "users").grows(func, to, param));
        }
        r.function(options_named("vine.options"))
            .function(options("vine.shut"))
            .function(placed("vine.placed"))
            .function(listed(
                "vine.listed",
                List::new(one).scope(["place", "rows", "sort"]),
            ))
            .function(listed("vine.half", List::new(one).scope(["sort"])))
            .i18n("en", r#"{ "vine": { "menu": { "one": "One" } } }"#);
        Ok(())
    }

    module!(VINE, "vine", [], vine_init);

    #[test]
    fn a_branch_grows_under_a_switcher_from_options_into_a_list_that_takes_both_parameters() {
        assert_eq!(
            problems(&[&VINE], &[]),
            [
                "module vine: menu section system/bare/low grows, but it is not a branch of a section with a menu of its own and a switcher",
                "module vine: menu section system/top grows, but it is not a branch of a section with a menu of its own and a switcher",
                "module vine: menu section system/area/half grows into vine.half, which does not take the parameter place",
                "module vine: menu section system/area/list grows into vine.placed, which is not a registered list function",
                "module vine: menu section system/area/lost grows from vine.gone, which is not a registered options function",
                "module vine: menu section system/area/lost grows into vine.gone, which is not a registered list function",
                "module vine: menu section system/area/narrow grows by the parameter rows, which the switcher of its section already chooses",
                "module vine: menu section system/area/other grows from vine.placed, which is not a registered options function",
                "module vine: menu section system/area/same grows by the parameter place, which the switcher of its section already chooses",
                "module vine: menu section system/area/shut grows from vine.shut, which does not take scope.place",
                "module vine: menu section system/area/untold grows into vine.listed, which does not take the parameter shelf",
            ]
        );
    }

    fn astray_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Nothing, Nothing>("astray.item.get")
                .kind(Kind::Get)
                .ui(List::new("astray.item.get.title").scope(["place"]))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .i18n(
            "en",
            r#"{ "astray": { "item": { "get": { "title": "Item" } } } }"#,
        );
        Ok(())
    }

    module!(ASTRAY, "astray", [], astray_init);

    #[test]
    fn a_scope_on_a_function_that_is_not_a_list_fails_freeze() {
        assert_eq!(
            problems(&[&ASTRAY], &[]),
            ["function astray.item.get: ui.scope needs a list function, not get"]
        );
    }

    async fn nothing_listed(_: Call<ListQuery>) -> Result<Page<Item>> {
        Ok(Page::new(Vec::new(), 0))
    }

    fn departing_init(r: &mut Registrar) -> Result<()> {
        let action = |name: &str, level: Level, screen: &str| {
            function::<Nothing, Nothing>(name)
                .kind(Kind::Action)
                .level(level)
                .unowned()
                .ui(ActionScreen::new("departing.title").after(screen))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
        };
        let list = |name: &str| {
            function::<ListQuery, Page<Item>>(name)
                .kind(Kind::List)
                .unowned()
                .ui(List::new("departing.title")
                    .column(Column::new("title", ColumnType::Text))
                    .continuous())
        };
        r.permission("departing.item.read", &[Level::User])
            .function(
                list("departing.item.all")
                    .level(Level::User)
                    .handler(nothing_listed),
            )
            .function(
                list("departing.item.high")
                    .level(Level::Admin)
                    .handler(nothing_listed),
            )
            .function(
                list("departing.item.kept")
                    .access(Level::User, "departing.item.read")
                    .handler(nothing_listed),
            )
            .function(
                list("departing.item.inner")
                    .level(Level::User)
                    .internal()
                    .handler(nothing_listed),
            )
            .function(form("departing.item.edit", Form::new("departing.title")))
            .function(
                function::<Nothing, Nothing>("departing.item.bare")
                    .kind(Kind::Get)
                    .level(Level::User)
                    .unowned()
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("departing.item.paged")
                    .kind(Kind::Get)
                    .level(Level::User)
                    .unowned()
                    .ui(List::new("departing.title").continuous())
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("departing.go.form")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .unowned()
                    .ui(ActionScreen::new("departing.title").after("departing.item.all"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("departing.go.object")
                    .kind(Kind::Get)
                    .level(Level::User)
                    .unowned()
                    .ui(ObjectScreen::new("departing.title").after("departing.item.all"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(action(
                "departing.go.fine",
                Level::User,
                "departing.item.all",
            ))
            .function(action(
                "departing.go.trusted",
                Level::Admin,
                "departing.item.kept",
            ))
            .function(action(
                "departing.go.action",
                Level::User,
                "departing.go.fine",
            ))
            .function(action(
                "departing.go.bare",
                Level::User,
                "departing.item.bare",
            ))
            .function(action(
                "departing.go.edit",
                Level::User,
                "departing.item.edit",
            ))
            .function(action(
                "departing.go.high",
                Level::User,
                "departing.item.high",
            ))
            .function(action(
                "departing.go.inner",
                Level::User,
                "departing.item.inner",
            ))
            .function(action(
                "departing.go.kept",
                Level::User,
                "departing.item.kept",
            ))
            .function(action(
                "departing.go.lost",
                Level::User,
                "departing.item.gone",
            ))
            .i18n(
                "en",
                r#"{ "departing": { "title": "T", "item": { "column": { "title": "T" } } } }"#,
            );
        Ok(())
    }

    module!(DEPARTING, "departing", [], departing_init);

    #[test]
    fn a_screen_after_an_action_opens_without_parameters_to_everyone_who_may_call_the_action() {
        let listed: Vec<String> = problems(&[&DEPARTING], &[])
            .into_iter()
            .filter(|problem| problem.contains("ui.after"))
            .collect();
        assert_eq!(
            listed,
            [
                "function departing.go.action: ui.after names departing.go.fine, which is not a list, get or form function",
                "function departing.go.bare: ui.after names departing.item.bare, which has no screen description",
                "function departing.go.edit: ui.after names departing.item.edit, which takes parameters",
                "function departing.go.form: ui.after needs an action or a get function, not form",
                "function departing.go.high: ui.after names departing.item.high, which is closed to some who may call the action",
                "function departing.go.inner: ui.after names departing.item.inner, which is internal",
                "function departing.go.kept: ui.after names departing.item.kept, which is closed to some who may call the action",
                "function departing.go.lost: ui.after names departing.item.gone, which is not registered",
            ]
        );
    }

    #[test]
    fn a_screen_without_pages_is_a_list() {
        let listed: Vec<String> = problems(&[&DEPARTING], &[])
            .into_iter()
            .filter(|problem| problem.contains("ui.paging"))
            .collect();
        assert_eq!(
            listed,
            ["function departing.item.paged: ui.paging needs a list function, not get"]
        );
    }

    fn mute_init(r: &mut Registrar) -> Result<()> {
        r.section(
            MenuSection::new("system/area", "mute.menu.area", "users")
                .own_menu()
                .switcher(
                    MenuSwitcher::new("mute.menu.pick", "mute.options", "place")
                        .all("mute.placed", "mute.menu.all")
                        .edit("mute.placed", "mute.menu.edit")
                        .create("mute.placed", "mute.menu.create")
                        .narrow("mute.menu.narrow", "mute.chosen", "rows"),
                ),
        )
        .section(MenuSection::new(
            "system/area/more",
            "mute.menu.more",
            "users",
        ))
        .function(options("mute.options"))
        .function(options_named("mute.chosen"))
        .function(placed("mute.placed"))
        .menu(MenuNode::new("system/area/more/one", "mute.placed").label("mute.menu.area"))
        .i18n("en", r#"{ "mute": { "menu": { "area": "Area" } } }"#);
        Ok(())
    }

    module!(MUTE, "mute", [], mute_init);

    #[test]
    fn the_labels_of_a_branch_of_a_switcher_and_of_its_links_need_an_en_entry() {
        assert_eq!(
            problems(&[&MUTE], &[]),
            [
                "menu switcher system/area: the en dictionary has no entry for mute.menu.pick",
                "menu switcher system/area all: the en dictionary has no entry for mute.menu.all",
                "menu switcher system/area edit: the en dictionary has no entry for mute.menu.edit",
                "menu switcher system/area create: the en dictionary has no entry for mute.menu.create",
                "menu switcher system/area narrow: the en dictionary has no entry for mute.menu.narrow",
                "menu section system/area/more: the en dictionary has no entry for mute.menu.more",
            ]
        );
    }

    fn gappy_init(r: &mut Registrar) -> Result<()> {
        sectioned(
            r,
            MenuSection::new("system/area", "gappy.menu.area", "users"),
            &[
                ("system/area/", "gappy.tab"),
                ("system//item", "gappy.tab"),
                ("/item", "gappy.tab"),
            ],
        );
        r.i18n(
            "en",
            r#"{ "gappy": { "menu": { "area": "Area" }, "tab": "Tab" } }"#,
        );
        Ok(())
    }

    module!(GAPPY, "gappy", [], gappy_init);

    #[test]
    fn a_menu_path_with_an_empty_segment_fails_freeze() {
        let found = problems(&[&GAPPY], &[]);
        for path in ["system/area/", "system//item", "/item"] {
            let expected = format!("module gappy: menu node {path} has an empty path segment");
            assert!(
                found.contains(&expected),
                "{expected:?} is not among {found:?}"
            );
        }
        assert!(
            found
                .iter()
                .all(|problem| !problem.contains("no module declares"))
        );
    }

    fn orphan_init(r: &mut Registrar) -> Result<()> {
        sectioned(
            r,
            MenuSection::new("system/other", "orphan.menu.other", "users"),
            &[("system/area/tab", "orphan.tab")],
        );
        r.i18n(
            "en",
            r#"{ "orphan": { "menu": { "other": "Other" }, "tab": "Tab" } }"#,
        );
        Ok(())
    }

    module!(ORPHAN, "orphan", [], orphan_init);

    #[test]
    fn a_three_segment_node_needs_a_declared_section() {
        assert_eq!(
            problems(&[&ORPHAN], &[]),
            [
                "module orphan: menu node system/area/tab is a tab of the section system/area, which no module declares"
            ]
        );
    }

    fn clash_init(r: &mut Registrar) -> Result<()> {
        sectioned(
            r,
            MenuSection::new("system/area", "clash.menu.area", "users"),
            &[("system/area", "clash.tab")],
        );
        r.i18n(
            "en",
            r#"{ "clash": { "menu": { "area": "Area" }, "tab": "Tab" } }"#,
        );
        Ok(())
    }

    module!(CLASH, "clash", [], clash_init);

    #[test]
    fn a_two_segment_node_cannot_take_the_path_of_a_section() {
        assert_eq!(
            problems(&[&CLASH], &[]),
            ["module clash: menu node system/area takes the path of a menu section"]
        );
    }

    fn sparse_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "sparse.item.edit",
            Form::new("sparse.item.edit.title").page("main", ["title", "kind", "weight"]),
        ))
        .function(
            function::<ListQuery, Page<Item>>("sparse.item.list")
                .kind(Kind::List)
                .unowned()
                .ui(List::new("sparse.item.list.title")
                    .column(Column::new("title", ColumnType::Text))
                    .column(
                        Column::new("kind", ColumnType::Status)
                            .map([("heavy", Tone::Warning)])
                            .filter_options(["heavy", "light"]),
                    )
                    .action(Action::new("edit", ActionRole::Edit).screen("sparse.item.edit"))
                    .action(Action::new("weigh", ActionRole::Button).function("sparse.item.edit")))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .i18n(
            "en",
            r#"{ "sparse": { "item": { "edit": { "title": "Item" }, "list": { "title": "Items" }, "kind": { "heavy": "Heavy" } } } }"#,
        );
        Ok(())
    }

    module!(SPARSE, "sparse", [], sparse_init);

    #[test]
    fn derived_keys_fall_back_to_the_shared_keel_keys_and_name_both_when_missing() {
        assert_eq!(
            problems(&[&SPARSE], &[]),
            [
                "function sparse.item.edit field weight: the en dictionary has no entry for sparse.item.weight nor for the shared keel.weight",
                "function sparse.item.list action weigh: the en dictionary has no entry for sparse.item.action.weigh nor for the shared keel.action.weigh",
                "function sparse.item.list column kind value light: the en dictionary has no entry for sparse.item.kind.light nor for the shared keel.kind.light",
            ]
        );
    }

    fn shouting_init(r: &mut Registrar) -> Result<()> {
        r.i18n(
            "en",
            r#"{ "shouting": { "a": "Hello %s", "b": "Hello {{name}}", "c": "Hello {name}", "nested": { "d": "Item {0}" } } }"#,
        )
        .i18n("ru", r#"{ "shouting": { "a": "ru:Hello { name }" } }"#);
        Ok(())
    }

    module!(SHOUTING, "shouting", [], shouting_init);

    static SHOUTING_BUNDLE: ProductManifest = ProductManifest {
        id: "shout",
        name: "product.shout.brand",
        version: "0.1.0",
        api: API,
        brand: Brand {
            logo: "product.shout.logo",
            hue: 0,
            chroma: 0.0,
        },
        modules: &[&SHOUTING],
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[
            (
                "en",
                r#"{ "product": { "shout": { "brand": "%d shouts" } } }"#,
            ),
            ("ru", r#"[1, 2]"#),
            ("de", r#"{ not json"#),
        ],
        assets: &[
            Asset {
                id: "product.shout.logo",
                content_type: "image/svg+xml",
                bytes: b"<svg/>",
            },
            Asset {
                id: "product.shout.logo",
                content_type: "image/png",
                bytes: b"",
            },
        ],
        setup: None,
    };

    #[test]
    fn placeholders_outside_the_single_brace_form_and_a_twice_shipped_asset_fail_freeze() {
        assert_eq!(
            problems(&[], &[&SHOUTING_BUNDLE]),
            [
                "module shouting: the en entry shouting.a carries the placeholder \"%s\"; placeholders are written {name}",
                "module shouting: the en entry shouting.b carries the placeholder \"{{\"; placeholders are written {name}",
                "module shouting: the en entry shouting.nested.d carries the placeholder \"{0}\"; placeholders are written {name}",
                "module shouting: the ru entry shouting.a carries the placeholder \"{ name }\"; placeholders are written {name}",
                "product shout: the en entry product.shout.brand carries the placeholder \"%d\"; placeholders are written {name}",
                "product shout: the ru dictionary is not a JSON object: the document is not an object",
                "product shout: the de dictionary is not a JSON object: key must be a string at line 1 column 3",
                "product shout: the asset product.shout.logo is shipped twice",
            ]
        );
    }

    #[test]
    fn a_compiled_descriptor_carries_the_conditions_as_ast() {
        let frozen = freeze(&[&BASE], &[&BASE_BUNDLE]).unwrap();
        let function = frozen.registry().function("base.item.edit").unwrap();
        assert_eq!(function.name(), "base.item.edit");
        assert_eq!(function.module(), "base");
        assert_eq!(function.def().kind(), Kind::Form);
        let ui = function.descriptor().ui.as_ref().unwrap();
        assert_eq!(
            serde_json::to_value(&ui.pages[1].show_if).unwrap(),
            json!({ "eq": ["kind", "heavy"] })
        );
        assert!(function.before().is_empty());
        assert!(function.within().is_empty());
        assert!(function.patched().is_empty());
        assert!(format!("{function:?}").starts_with("Function"));
    }

    fn needy_init(r: &mut Registrar) -> Result<()> {
        r.require::<dyn Clock>();
        Ok(())
    }

    module!(NEEDY, "needy", [], needy_init);

    #[test]
    fn require_of_a_service_nobody_provides_fails_at_freeze_not_at_the_first_call() {
        let listed = problems(&[&NEEDY], &[]);
        assert_eq!(listed.len(), 1);
        assert!(
            listed[0].starts_with("module needy requires the service "),
            "{listed:?}"
        );
        assert!(
            listed[0].ends_with("Clock, which no module provides"),
            "{listed:?}"
        );
        let frozen = freeze(&[&NEEDY, &BASE], &[&BASE_BUNDLE]).unwrap();
        assert!(frozen.registry().services().get::<dyn Clock>().is_some());
    }

    fn second_clock_init(r: &mut Registrar) -> Result<()> {
        r.provide::<dyn Clock>(Arc::new(Fixed))
            .invoker(Arc::new(Local));
        Ok(())
    }

    module!(SECOND_CLOCK, "second_clock", [], second_clock_init);

    #[test]
    fn a_service_and_the_invoker_can_have_one_provider_only() {
        let listed = problems(&[&BASE, &SECOND_CLOCK], &[&BASE_BUNDLE]);
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed[0].starts_with("the service "), "{listed:?}");
        assert!(
            listed[0].ends_with("Clock is provided by both base and second_clock"),
            "{listed:?}"
        );
        assert_eq!(
            listed[1],
            "an invoker is registered by both base and second_clock; the kernel has one invoker slot"
        );
    }

    fn typo_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "typo.item.edit",
            Form::new("typo.item.edit.title")
                .page("main", ["title", "kind"])
                .field("title")
                .readonly_if("kindd == 'x'"),
        ))
        .i18n(
            "en",
            r#"{ "typo": { "item": { "edit": { "title": "Item" } } } }"#,
        );
        Ok(())
    }

    module!(TYPO, "typo", [], typo_init);

    #[test]
    fn a_condition_naming_an_unknown_field_fails_start_with_the_function_and_field_named() {
        let error = freeze(&[&TYPO], &[]).unwrap_err();
        assert!(matches!(
            error.problems(),
            [FreezeProblem::Descriptor {
                function,
                source: UiError::UnknownField { field, .. }
            }] if function == "typo.item.edit" && field == "kindd"
        ));
        assert_eq!(
            error.to_string(),
            "the registries cannot be frozen:\n  - function typo.item.edit: field title readonly_if: \"kindd == 'x'\" refers to an unknown field \"kindd\""
        );
    }

    fn noted_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "noted.item.edit",
            Form::new("noted.item.edit.title")
                .page("main", ["title", "kind"])
                .note_after("noted.item.edit.warning")
                .note_if("kindd == 'x'"),
        ))
        .i18n(
            "en",
            r#"{ "noted": { "item": { "edit": { "title": "Item" } } } }"#,
        );
        Ok(())
    }

    module!(NOTED, "noted", [], noted_init);

    #[test]
    fn a_note_condition_naming_an_unknown_field_fails_start_with_the_note_named() {
        let error = freeze(&[&NOTED], &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the registries cannot be frozen:\n  - function noted.item.edit: page main note_after 0: \"kindd == 'x'\" refers to an unknown field \"kindd\""
        );
    }

    fn untitled_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "untitled.item.edit",
            Form::new("untitled.item.edit.title").page("main", ["title"]),
        ))
        .i18n(
            "en",
            r#"{ "untitled": { "item": { "edit": { "hint": "no title here" } } } }"#,
        )
        .i18n(
            "ru",
            r#"{ "untitled": { "item": { "edit": { "title": "Item in ru" } } } }"#,
        );
        Ok(())
    }

    module!(UNTITLED, "untitled", [], untitled_init);

    #[test]
    fn a_function_whose_title_key_has_no_en_entry_fails_start() {
        assert_eq!(
            problems(&[&UNTITLED], &[]),
            [
                "function untitled.item.edit: the en dictionary has no entry for untitled.item.edit.title"
            ]
        );
    }

    fn lowering_init(r: &mut Registrar) -> Result<()> {
        r.patch(DescriptorPatch::new("base.item.list").access(Level::Guest, None))
            .patch(
                DescriptorPatch::new("base.item.list")
                    .access(Level::Admin, Some("base.item.manage")),
            )
            .patch(DescriptorPatch::new("base.item.list").access(Level::Admin, None));
        Ok(())
    }

    module!(LOWERING, "lowering", ["base"], lowering_init);

    #[test]
    fn a_patch_that_lowers_access_is_rejected() {
        assert_eq!(
            problems(&[&BASE, &LOWERING], &[&BASE_BUNDLE]),
            [
                "module lowering: patch on base.item.list weakens access from level user, permission base.item.read to level guest",
                "module lowering: patch on base.item.list weakens access from level user, permission base.item.read to level admin, permission base.item.manage",
            ]
        );
    }

    fn raising_init(r: &mut Registrar) -> Result<()> {
        r.patch(DescriptorPatch::new("base.item.list").access(Level::Admin, None))
            .patch(
                DescriptorPatch::new("base.item.edit")
                    .access(Level::User, Some("base.item.manage")),
            );
        Ok(())
    }

    module!(RAISING, "raising", ["base"], raising_init);

    #[test]
    fn a_patch_may_raise_the_level_and_add_a_permission_where_there_was_none() {
        let frozen = freeze(&[&BASE, &RAISING], &[&BASE_BUNDLE]).unwrap();
        let list = frozen.registry().function("base.item.list").unwrap();
        assert_eq!(
            list.descriptor().access,
            Access {
                level: Level::Admin,
                permission: Some("base.item.read".into()),
            }
        );
        let edit = frozen.registry().function("base.item.edit").unwrap();
        assert_eq!(
            edit.descriptor().access,
            Access {
                level: Level::User,
                permission: Some("base.item.manage".into()),
            }
        );
    }

    fn sealing_init(r: &mut Registrar) -> Result<()> {
        r.patch(
            DescriptorPatch::new("base.item.edit")
                .field(
                    "token",
                    json_schema!({ "type": "string", "x-keel": { "secret": true } }),
                )
                .store(|_, _| async { Ok(()) }),
        )
        .i18n("en", r#"{ "sealing": { "item": { "token": "Token" } } }"#);
        Ok(())
    }

    module!(SEALING, "sealing", ["base"], sealing_init);

    #[test]
    fn the_platform_masks_the_parameters_of_a_function_including_a_patched_secret_field() {
        let frozen = freeze(&[&BASE, &SEALING], &[&BASE_BUNDLE]).unwrap();
        let masker = frozen
            .registry()
            .services()
            .get::<dyn ParamMasker>()
            .expect("the platform provides the masker");
        let mut params = json!({ "title": "x", "kind": "plain", "token": "hunter2" });
        masker.mask("base.item.edit", &mut params).unwrap();
        assert_eq!(
            params,
            json!({ "title": "x", "kind": "plain", "token": crate::dispatcher::MASK })
        );
        let mut absent = json!({ "title": "x", "token": null });
        masker.mask("base.item.edit", &mut absent).unwrap();
        assert_eq!(absent["token"], Value::Null);
        let mut untouched = json!({ "token": "kept" });
        let missing = masker
            .mask("base.item.nothing", &mut untouched)
            .unwrap_err();
        assert_eq!(missing.key(), "keel.error.function_not_found");
        assert_eq!(missing.params()["function"], json!("base.item.nothing"));
        assert_eq!(untouched["token"], json!("kept"));
    }

    fn storeless_init(r: &mut Registrar) -> Result<()> {
        r.patch(
            DescriptorPatch::new("base.item.edit")
                .field("extra", json_schema!({ "type": "string" })),
        );
        Ok(())
    }

    module!(STORELESS, "storeless", ["base"], storeless_init);

    #[test]
    fn a_patch_that_adds_a_field_without_store_is_rejected() {
        assert_eq!(
            problems(&[&BASE, &STORELESS], &[&BASE_BUNDLE]),
            ["module storeless: patch on base.item.edit adds the field extra without a store hook"]
        );
    }

    fn storing_init(r: &mut Registrar) -> Result<()> {
        r.patch(
            DescriptorPatch::new("base.item.edit")
                .field("sync", json_schema!({ "type": "boolean", "default": true }))
                .after("title")
                .store(|_, _| async { Ok(()) })
                .field("note", json_schema!({ "type": "string" }))
                .store(|_, _| async { Ok(()) }),
        )
        .i18n(
            "en",
            r#"{ "storing": { "item": { "sync": "Synchronise", "note": "Note" } } }"#,
        );
        Ok(())
    }

    module!(STORING, "storing", ["base"], storing_init);

    #[test]
    fn a_patch_inserts_its_field_after_the_named_one_and_records_the_store_hook() {
        let frozen = freeze(&[&BASE, &STORING], &[&BASE_BUNDLE]).unwrap();
        let edit = frozen.registry().function("base.item.edit").unwrap();
        let properties: Vec<&String> = edit.descriptor().params.as_value()["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(
            properties,
            ["id", "title", "sync", "kind", "weight", "note"]
        );
        assert_eq!(
            edit.descriptor().params.as_value()["properties"]["sync"],
            json!({ "type": "boolean", "default": true })
        );
        let ui = edit.descriptor().ui.as_ref().unwrap();
        assert_eq!(ui.pages[0].fields, ["title", "sync", "kind"]);
        assert_eq!(ui.pages[1].fields, ["weight", "note"]);
        let patched: Vec<(&str, &str)> = edit
            .patched()
            .iter()
            .map(|field| (field.name.as_str(), field.module.as_str()))
            .collect();
        assert_eq!(patched, [("sync", "storing"), ("note", "storing")]);
        assert!(
            edit.def().params().as_value()["properties"]
                .get("sync")
                .is_none()
        );
        assert_eq!(
            format!("{:?}", edit.patched()[0]),
            "PatchedField { name: \"sync\", module: \"storing\" }"
        );
    }

    fn misplaced_init(r: &mut Registrar) -> Result<()> {
        r.patch(
            DescriptorPatch::new("base.item.edit")
                .field("title", json_schema!({ "type": "string" }))
                .store(|_, _| async { Ok(()) })
                .field("late", json_schema!({ "type": "string" }))
                .after("nowhere")
                .store(|_, _| async { Ok(()) }),
        )
        .patch(
            DescriptorPatch::new("base.item.list")
                .field("x", json_schema!({ "type": "string" }))
                .store(|_, _| async { Ok(()) }),
        )
        .patch(DescriptorPatch::new("base.item.drop").access(Level::Admin, None));
        Ok(())
    }

    module!(MISPLACED, "misplaced", ["base"], misplaced_init);

    #[test]
    fn a_patch_must_name_a_registered_function_a_new_field_and_an_existing_anchor() {
        assert_eq!(
            problems(&[&BASE, &MISPLACED], &[&BASE_BUNDLE]),
            [
                "module misplaced: patch on base.item.edit adds the field title, which the function already has",
                "module misplaced: patch on base.item.edit places late after nowhere, which the function does not have",
                "module misplaced: patch on base.item.list, whose parameters have no properties to add a field to",
                "module misplaced: patch on base.item.drop, which is not registered",
            ]
        );
    }

    fn hooked_init(r: &mut Registrar) -> Result<()> {
        r.before("base.item.edit", |_: Call<Value>| async {
            Ok(Before::Proceed)
        })
        .within("base.item.edit", |_: Call<Value>| async { Ok(()) })
        .before("base.item.vanish", |_: Call<Value>| async {
            Ok(Before::Proceed)
        })
        .within("base.item.vanish", |_: Call<Value>| async { Ok(()) });
        Ok(())
    }

    module!(HOOKED, "hooked", ["base"], hooked_init);

    #[test]
    fn hooks_attach_to_registered_functions_and_fail_on_unknown_ones() {
        assert_eq!(
            problems(&[&BASE, &HOOKED], &[&BASE_BUNDLE]),
            [
                "module hooked: before hook on base.item.vanish, which is not registered",
                "module hooked: within hook on base.item.vanish, which is not registered",
            ]
        );
    }

    fn well_hooked_init(r: &mut Registrar) -> Result<()> {
        r.before("base.item.edit", |_: Call<Value>| async {
            Ok(Before::Proceed)
        })
        .within("base.item.edit", |_: Call<Value>| async { Ok(()) });
        Ok(())
    }

    module!(WELL_HOOKED, "well_hooked", ["base"], well_hooked_init);

    #[test]
    fn attached_hooks_remember_the_module_that_registered_them() {
        let frozen = freeze(&[&BASE, &WELL_HOOKED], &[&BASE_BUNDLE]).unwrap();
        let edit = frozen.registry().function("base.item.edit").unwrap();
        assert_eq!(edit.before().len(), 1);
        assert_eq!(edit.before()[0].module, "well_hooked");
        assert_eq!(edit.within().len(), 1);
        assert_eq!(
            format!("{:?}", edit.within()[0]),
            "Hook { module: \"well_hooked\" }"
        );
    }

    fn outside_init(r: &mut Registrar) -> Result<()> {
        for function in [
            "base.item.edit",
            "base.item.vanish",
            "keel.account.list",
            "auth.session.list",
        ] {
            r.contribute(ExternalHook::new(function, |_: Call<Value>| async {
                Ok(Before::Proceed)
            }));
        }
        Ok(())
    }

    module!(OUTSIDE, "outside", ["base"], outside_init);

    #[test]
    fn an_external_hook_attaches_apart_from_the_compiled_ones_and_never_to_keel_or_auth() {
        assert_eq!(
            problems(&[&BASE, &OUTSIDE], &[&BASE_BUNDLE]),
            [
                "module outside: external hook on base.item.vanish, which is not registered",
                "module outside: external hook on keel.account.list; keel.* and auth.* take none",
                "module outside: external hook on auth.session.list; keel.* and auth.* take none",
            ]
        );
        let frozen = freeze(&[&BASE, &WELL_HOOKED, &OUTSIDE_ON_EDIT], &[&BASE_BUNDLE]).unwrap();
        let edit = frozen.registry().function("base.item.edit").unwrap();
        assert_eq!(edit.before().len(), 1);
        assert_eq!(edit.before()[0].module, "well_hooked");
        assert_eq!(edit.external.len(), 1);
        assert_eq!(edit.external[0].module, "outside_edit");
    }

    fn outside_on_edit_init(r: &mut Registrar) -> Result<()> {
        r.contribute(ExternalHook::new(
            "base.item.edit",
            |_: Call<Value>| async { Ok(Before::Proceed) },
        ));
        Ok(())
    }

    module!(
        OUTSIDE_ON_EDIT,
        "outside_edit",
        ["base"],
        outside_on_edit_init
    );

    mod piped {
        use keel_sdk::Owned;
        use keel_sdk::sea_orm::entity::prelude::*;

        #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
        #[sea_orm(table_name = "piping_key")]
        pub struct Model {
            #[sea_orm(primary_key, auto_increment = false)]
            pub id: String,
            pub account_id: String,
        }

        #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
        pub enum Relation {}

        impl ActiveModelBehavior for ActiveModel {}

        impl Owned for Entity {
            fn account_column() -> Self::Column {
                Column::AccountId
            }
        }
    }

    #[derive(Deserialize, JsonSchema)]
    struct Loose {
        #[serde(default, rename = "id")]
        _id: String,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Nullable {
        #[serde(rename = "id")]
        #[schemars(required, extend("type" = ["string", "null"]))]
        _id: Option<String>,
    }

    fn piping_init(r: &mut Registrar) -> Result<()> {
        let pipe = |name: &str| function::<Item, PipeTicket>(name).level(Level::User);
        let open = |_: Call<Item>| async { Ok(ByteStream::new(keel_sdk::tokio::io::empty())) };
        r.pipe(pipe("piping.item.open").unowned(), open)
            .pipe(pipe("piping.item.read").unowned().mode(Mode::Read), open)
            .pipe(
                pipe("piping.item.guest").unowned().level(Level::Guest),
                open,
            )
            .pipe(pipe("piping.item.nobody"), open)
            .pipe(pipe("piping.item.hooked").unowned(), open)
            .within("piping.item.hooked", |_: Call<Value>| async { Ok(()) })
            .pipe(pipe("piping.item.stored").unowned(), open)
            .patch(
                DescriptorPatch::new("piping.item.stored")
                    .field("late", json_schema!({ "type": "string" }))
                    .store(|_, _| async { Ok(()) }),
            )
            .pipe(
                pipe("piping.item.keyed")
                    .unowned()
                    .idempotent(Idempotency::Required),
                open,
            )
            .pipe(
                function::<Loose, PipeTicket>("piping.key.loose")
                    .level(Level::User)
                    .owned::<piped::Entity>(),
                |_: Call<Loose>| async { Ok(ByteStream::new(keel_sdk::tokio::io::empty())) },
            )
            .pipe(
                function::<Nullable, PipeTicket>("piping.key.nullable")
                    .level(Level::User)
                    .owned::<piped::Entity>(),
                |_: Call<Nullable>| async { Ok(ByteStream::new(keel_sdk::tokio::io::empty())) },
            )
            .pipe(
                function::<Nothing, PipeTicket>("piping.key.undeclared")
                    .level(Level::User)
                    .owned::<piped::Entity>(),
                |_: Call<Nothing>| async { Ok(ByteStream::new(keel_sdk::tokio::io::empty())) },
            );
        Ok(())
    }

    module!(PIPING, "piping", [], piping_init);

    #[test]
    fn a_byte_stream_is_an_owned_or_unowned_write_action_of_a_signed_in_caller_and_no_more() {
        assert_eq!(
            problems(&[&PIPING], &[]),
            [
                "function piping.item.guest: a byte stream needs a signed-in caller",
                "function piping.item.hooked: a byte stream runs outside a transaction and takes no within hook or stored field",
                "function piping.item.keyed: a byte stream is opened anew by every call and requires no idempotency key",
                "function piping.item.nobody: a byte stream declares neither owned nor unowned",
                "function piping.item.read: a byte stream is a write action",
                "function piping.item.stored: a byte stream runs outside a transaction and takes no within hook or stored field",
                "function piping.key.loose: a byte stream opens one object, so its key is a required string",
                "function piping.key.nullable: a byte stream opens one object, so its key is a required string",
                "function piping.key.undeclared: a byte stream opens one object, so its key is a required string",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Receipt {
        #[schemars(extend("x-keel" = json!({ "once": true })))]
        code: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Receipts {
        found: Option<Vec<Receipt>>,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Keyed {
        #[schemars(extend("x-keel" = json!({ "secret": true })))]
        key: Option<String>,
    }

    fn open_init(r: &mut Registrar) -> Result<()> {
        r.for_assistants(
            AssistantRight::Read,
            &["open.item.get", "open.item.list", "open.item.options"],
        )
        .function(get("open.item.get"))
        .function(options("open.item.options"))
        .function(get("open.item.other"))
        .function(
            function::<ListQuery, Page<Item>>("open.item.list")
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        );
        Ok(())
    }

    fn peeking_init(r: &mut Registrar) -> Result<()> {
        let action = |name: &str| function::<Nothing, Nothing>(name).kind(Kind::Action);
        r.function(get("peeking.item.change"))
            .function(get("peeking.item.remove"))
            .function(
                function::<Nothing, Nothing>("peeking.item.inner")
                    .kind(Kind::Get)
                    .internal()
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Keyed, Nothing>("peeking.item.keyed")
                    .kind(Kind::Get)
                    .handler(|_: Call<Keyed>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Receipts>("peeking.item.once")
                    .kind(Kind::Get)
                    .handler(|_: Call<Nothing>| async { Ok(Receipts { found: None }) }),
            )
            .function(
                function::<Item, Nothing>("peeking.item.patched")
                    .kind(Kind::Get)
                    .handler(|_: Call<Item>| async { Ok(Nothing {}) }),
            )
            .patch(
                DescriptorPatch::new("peeking.item.patched")
                    .field(
                        "pin",
                        json_schema!({ "type": "string", "x-keel": { "secret": true } }),
                    )
                    .store(|_, _| async { Ok(()) }),
            )
            .function(
                action("peeking.item.run")
                    .mode(Mode::Read)
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                action("peeking.item.write").handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .for_assistants(AssistantRight::Change, &["peeking.item.change"])
            .for_assistants(AssistantRight::Remove, &["peeking.item.remove"])
            .for_assistants(
                AssistantRight::Read,
                &[
                    "peeking.item.inner",
                    "peeking.item.keyed",
                    "peeking.item.once",
                    "peeking.item.patched",
                    "peeking.item.run",
                    "peeking.item.write",
                ],
            );
        Ok(())
    }

    fn cron_init(r: &mut Registrar) -> Result<()> {
        r.function(get("cron.job.get"))
            .for_assistants(AssistantRight::Read, &["cron.job.get"]);
        Ok(())
    }

    fn stepping_init(r: &mut Registrar) -> Result<()> {
        let action = |name: &str| function::<Nothing, Nothing>(name).kind(Kind::Action);
        r.function(
            action("stepping.item.run")
                .internal()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .steps_for_assistants(&["stepping.item.run"]);
        Ok(())
    }

    fn tripping_init(r: &mut Registrar) -> Result<()> {
        let action = |name: &str| function::<Nothing, Nothing>(name).kind(Kind::Action);
        r.function(
            action("tripping.item.open").handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(get("tripping.item.read"))
        .for_assistants(AssistantRight::Read, &["tripping.item.read"])
        .steps_for_assistants(&["tripping.item.open", "tripping.item.read"]);
        Ok(())
    }

    fn webhook_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Nothing, Nothing>("webhook.item.run")
                .kind(Kind::Action)
                .internal()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .steps_for_assistants(&["webhook.item.run"]);
        Ok(())
    }

    module!(STEPPING, "stepping", [], stepping_init);
    module!(TRIPPING, "tripping", [], tripping_init);
    module!(WEBHOOK, "webhook", [], webhook_init);

    #[test]
    fn a_step_for_assistants_is_an_internal_function_without_a_right_and_outside_the_closed_ones() {
        let frozen = freeze(&[&STEPPING], &[]).expect("an internal step freezes");
        let steps: Vec<&str> = frozen
            .registry()
            .functions()
            .filter(|function| function.def().is_assistant_step())
            .map(Function::name)
            .collect();
        assert_eq!(steps, ["stepping.item.run"]);
        assert_eq!(
            problems(&[&TRIPPING, &WEBHOOK], &[]),
            [
                "module tripping: assistants cannot be given tripping.item.open: a step is an internal function",
                "module tripping: assistants cannot be given tripping.item.read: a step is an internal function",
                "module tripping: assistants cannot be given tripping.item.read: a step has no right of its own",
                "module webhook: assistants cannot be given webhook.item.run: it is closed to assistants for good",
            ]
        );
    }

    module!(OPEN, "open", [], open_init);
    module!(PEEKING, "peeking", [], peeking_init);
    module!(CRON, "cron", [], cron_init);

    #[test]
    fn only_a_plain_read_that_tells_no_secret_can_be_given_to_assistants() {
        let frozen = freeze(&[&OPEN], &[]).expect("plain reads freeze");
        let given: Vec<&str> = frozen
            .registry()
            .functions()
            .filter(|function| function.module() == "open" && function.def().assistant().is_some())
            .map(Function::name)
            .collect();
        assert_eq!(
            given,
            ["open.item.get", "open.item.list", "open.item.options"]
        );
        assert_eq!(
            problems(&[&PEEKING, &CRON], &[]),
            [
                "module cron: assistants cannot be given cron.job.get: it is closed to assistants for good",
                "module peeking: assistants cannot be given peeking.item.change: it is not a write function",
                "module peeking: assistants cannot be given peeking.item.change: it is not an action or a form",
                "module peeking: assistants cannot be given peeking.item.inner: it is internal",
                "module peeking: assistants cannot be given peeking.item.keyed: its parameters may hold a secret",
                "module peeking: assistants cannot be given peeking.item.once: its result may hold a value shown once",
                "module peeking: assistants cannot be given peeking.item.patched: its parameters may hold a secret",
                "module peeking: assistants cannot be given peeking.item.remove: it is not a write function",
                "module peeking: assistants cannot be given peeking.item.remove: it is not an action or a form",
                "module peeking: assistants cannot be given peeking.item.run: it is not a list, a get, a report or an options function",
                "module peeking: assistants cannot be given peeking.item.write: it is not a read function",
                "module peeking: assistants cannot be given peeking.item.write: it is not a list, a get, a report or an options function",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Several {
        ids: Vec<String>,
    }

    fn acting<P>(name: &str) -> FunctionDef
    where
        P: keel_sdk::serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    {
        function::<P, Nothing>(name)
            .kind(Kind::Action)
            .handler(|_: Call<P>| async { Ok(Nothing {}) })
    }

    fn dropping(name: &str) -> FunctionDef {
        function::<Several, Nothing>(name)
            .kind(Kind::Action)
            .key("ids")
            .unowned()
            .handler(|_: Call<Several>| async { Ok(Nothing {}) })
    }

    fn breaking_init(r: &mut Registrar) -> Result<()> {
        let nothing = |_: Call<Nothing>| async { Ok(Nothing {}) };
        let destructive = ConfirmDetails {
            destructive: true,
            ..ConfirmDetails::default()
        };
        r.function(acting::<Several>("breaking.item.batch"))
            .function(dropping("breaking.item.delete"))
            .function(acting::<Nothing>("breaking.item.erase"))
            .function(
                function::<Nothing, Nothing>("breaking.item.fetch")
                    .kind(Kind::Get)
                    .mode(Mode::Write)
                    .handler(nothing),
            )
            .function(
                function::<Nothing, Nothing>("breaking.item.inner")
                    .kind(Kind::Action)
                    .internal()
                    .handler(nothing),
            )
            .function(acting::<Keyed>("breaking.item.keyed"))
            .function(
                function::<Nothing, Nothing>("breaking.item.look")
                    .kind(Kind::Action)
                    .mode(Mode::Read)
                    .handler(nothing),
            )
            .function(acting::<Value>("breaking.item.loose"))
            .function(
                function::<Nothing, Receipts>("breaking.item.once")
                    .kind(Kind::Action)
                    .handler(|_: Call<Nothing>| async { Ok(Receipts { found: None }) }),
            )
            .pipe(
                function::<Item, PipeTicket>("breaking.item.open")
                    .level(Level::User)
                    .unowned(),
                |_: Call<Item>| async { Ok(ByteStream::new(keel_sdk::tokio::io::empty())) },
            )
            .function(acting::<Nothing>("breaking.item.purge"))
            .function(acting::<Nothing>("breaking.item.wipe"))
            .function(
                function::<ListQuery, Page<Item>>("breaking.item.list")
                    .kind(Kind::List)
                    .unowned()
                    .ui(List::new("breaking.item.title")
                        .column(Column::new("title", ColumnType::Text))
                        .action(
                            Action::new("delete", ActionRole::Delete)
                                .function("breaking.item.delete"),
                        )
                        .action(
                            Action::new("erase", ActionRole::Delete)
                                .function("breaking.item.erase"),
                        )
                        .action(
                            Action::new("wipe", ActionRole::Button)
                                .screen("breaking.item.wipe")
                                .confirm_with(destructive),
                        ))
                    .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
            )
            .for_assistants(AssistantRight::Remove, &["breaking.item.delete"])
            .for_assistants(
                AssistantRight::Change,
                &[
                    "breaking.item.batch",
                    "breaking.item.erase",
                    "breaking.item.fetch",
                    "breaking.item.inner",
                    "breaking.item.keyed",
                    "breaking.item.look",
                    "breaking.item.loose",
                    "breaking.item.once",
                    "breaking.item.open",
                    "breaking.item.purge",
                    "breaking.item.wipe",
                ],
            );
        Ok(())
    }

    module!(BREAKING, "breaking", [], breaking_init);

    #[test]
    fn a_right_to_change_is_for_a_write_that_destroys_nothing_and_takes_one_object_and_no_secret() {
        let listed: Vec<String> = problems(&[&BREAKING], &[])
            .into_iter()
            .filter(|problem| problem.contains("assistants cannot be given"))
            .collect();
        assert_eq!(
            listed,
            [
                "module breaking: assistants cannot be given breaking.item.batch: its parameters may hold a list beside its key",
                "module breaking: assistants cannot be given breaking.item.erase: an action of the interface deletes or destroys with it, so it takes the right to remove",
                "module breaking: assistants cannot be given breaking.item.fetch: it is not an action or a form",
                "module breaking: assistants cannot be given breaking.item.inner: it is internal",
                "module breaking: assistants cannot be given breaking.item.keyed: its parameters may hold a secret",
                "module breaking: assistants cannot be given breaking.item.look: it is not a write function",
                "module breaking: assistants cannot be given breaking.item.loose: its parameters may hold a list beside its key",
                "module breaking: assistants cannot be given breaking.item.once: its result may hold a value shown once",
                "module breaking: assistants cannot be given breaking.item.open: it opens a byte stream",
                "module breaking: assistants cannot be given breaking.item.purge: its name says that it destroys, so it takes the right to remove",
                "module breaking: assistants cannot be given breaking.item.wipe: an action of the interface deletes or destroys with it, so it takes the right to remove",
            ]
        );
    }

    fn mending_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Item, Nothing>("mending.item.look")
                .kind(Kind::Get)
                .handler(|_: Call<Item>| async { Ok(Nothing {}) }),
        )
        .function(acting::<Item>("mending.item.edit"))
        .function(acting::<Item>("mending.item.gather"))
        .function(acting::<Item>("mending.item.mark"))
        .function(acting::<Item>("mending.item.rename"))
        .function(dropping("mending.item.delete"))
        .for_assistants(AssistantRight::Read, &["mending.item.look"])
        .for_assistants(
            AssistantRight::Change,
            &[
                "mending.item.edit",
                "mending.item.gather",
                "mending.item.mark",
                "mending.item.rename",
            ],
        )
        .for_assistants(AssistantRight::Remove, &["mending.item.delete"]);
        Ok(())
    }

    fn intruding_init(r: &mut Registrar) -> Result<()> {
        let adding = |target: &str, schema: Schema| {
            DescriptorPatch::new(target)
                .field("extra", schema)
                .store(|_, _| async { Ok(()) })
        };
        let secret = || json_schema!({ "type": "string", "x-keel": { "secret": true } });
        r.patch(adding("mending.item.edit", secret()))
            .patch(adding("mending.item.look", secret()))
            .patch(adding(
                "mending.item.gather",
                json_schema!({ "type": "array", "items": { "type": "string" } }),
            ))
            .patch(adding(
                "mending.item.rename",
                json_schema!({ "type": "string" }),
            ))
            .function(
                function::<ListQuery, Page<Item>>("intruding.item.list")
                    .kind(Kind::List)
                    .unowned()
                    .ui(List::new("intruding.item.heading")
                        .column(Column::new("title", ColumnType::Text))
                        .action(
                            Action::new("mark", ActionRole::Delete).function("mending.item.mark"),
                        )
                        .action(
                            Action::new("delete", ActionRole::Delete)
                                .function("mending.item.delete"),
                        ))
                    .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
            )
            .i18n(
                "en",
                r#"{ "intruding": { "item": {
                    "heading": "Items",
                    "column": { "title": "Title" },
                    "action": { "mark": "Mark", "delete": "Delete" }
                } } }"#,
            );
        Ok(())
    }

    module!(MENDING, "mending", [], mending_init);
    module!(INTRUDING, "intruding", ["mending"], intruding_init);

    fn given_in_mending(frozen: &Frozen) -> Vec<(&str, AssistantRight)> {
        frozen
            .registry()
            .functions()
            .filter(|function| function.module() == "mending")
            .filter_map(|function| Some((function.name(), function.def().assistant()?)))
            .collect()
    }

    #[test]
    fn a_function_another_module_makes_unfit_loses_its_right_and_the_server_starts() {
        let alone = freeze(&[&MENDING], &[]).expect("the declared rights freeze");
        assert_eq!(
            given_in_mending(&alone),
            [
                ("mending.item.delete", AssistantRight::Remove),
                ("mending.item.edit", AssistantRight::Change),
                ("mending.item.gather", AssistantRight::Change),
                ("mending.item.look", AssistantRight::Read),
                ("mending.item.mark", AssistantRight::Change),
                ("mending.item.rename", AssistantRight::Change),
            ]
        );

        let captured = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish();
        let frozen = tracing::subscriber::with_default(subscriber, || {
            freeze(&[&MENDING, &INTRUDING], &[]).expect("a foreign change stops nothing")
        });
        assert_eq!(
            given_in_mending(&frozen),
            [
                ("mending.item.delete", AssistantRight::Remove),
                ("mending.item.rename", AssistantRight::Change),
            ]
        );
        let logged = captured.text();
        let warned: Vec<&str> = logged
            .lines()
            .filter(|line| line.contains("closed to them"))
            .collect();
        assert_eq!(warned.len(), 4, "{logged}");
        for (line, function) in warned.iter().zip([
            "mending.item.edit",
            "mending.item.gather",
            "mending.item.look",
            "mending.item.mark",
        ]) {
            assert!(line.contains("WARN"), "{line}");
            assert!(line.contains(function), "{line}");
            assert!(line.contains("modules=intruding"), "{line}");
        }
    }

    fn dangling_init(r: &mut Registrar) -> Result<()> {
        r.function(form(
            "dangling.item.edit",
            Form::new("dangling.item.edit.title")
                .read("dangling.item.fetch")
                .page("main", ["title"])
                .validate("dangling.item.check")
                .page("help", [] as [&str; 0])
                .note("dangling.item.edit.help")
                .note_download("dangling.item.guide", "dangling.item.edit.guide")
                .page("sheet", [] as [&str; 0])
                .note("dangling.item.edit.sheet")
                .note_download("dangling.item.list", "dangling.item.edit.sheet_get")
                .field("title")
                .recompute("dangling.item.recompute"),
        ))
        .function(
            function::<ListQuery, Page<Item>>("dangling.item.list")
                .kind(Kind::List)
                .access(Level::User, "dangling.item.read")
                .unowned()
                .ui(List::new("dangling.item.list.title")
                    .column(Column::new("title", ColumnType::Link).to("dangling.item.open", []).to_if("weight == 1", "dangling.item.gone", []))
                    .column(Column::new("kind", ColumnType::Text).filter_remote("dangling.item.edit"))
                    .column(Column::new("weight", ColumnType::Number).edit("dangling.item.bump").permission("dangling.item.write"))
                    .action(Action::new("new", ActionRole::New).screen("dangling.item.create"))
                    .action(Action::new("drop", ActionRole::Delete).function("dangling.item.delete")
                        .confirm_with(ConfirmDetails { from: Some("dangling.item.list".into()), ..ConfirmDetails::default() }))
                    .row_actions(["drop", "ghost"])
                    .empty("dangling.item.empty", Some("phantom")))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .function(
            function::<Nothing, Nothing>("dangling.item.stray")
                .kind(Kind::Form)
                .key("id")
                .unowned()
                .ui(Form::new("dangling.item.wrong.title").read("dangling.item.list"))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Nothing, Nothing>("dangling.item.wrong")
                .kind(Kind::Form)
                .ui(Form::new("dangling.item.wrong.title").read("dangling.item.list"))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Nothing, Nothing>("dangling.report.sums")
                .kind(Kind::Report)
                .unowned()
                .ui(Report::new("dangling.report.sums.title")
                    .band(Band::new("totals").column(Column::new("weight", ColumnType::Link).to("dangling.item.open", [])))
                    .chart(Chart::new("trend", ChartType::Line, "dangling.report.series"))
                    .chart(Chart::new("share", ChartType::Pie, "dangling.item.list")))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .menu(MenuNode::new("system/dangling", "dangling.item.nowhere"))
        .i18n("en", r#"{ "dangling": { "item": { "edit": { "title": "E", "help": "H", "guide": "G", "sheet": "S", "sheet_get": "SG" }, "page": { "help": "H", "sheet": "S" }, "list": { "title": "L" }, "wrong": { "title": "W" }, "empty": "N",
                                          "action": { "new": "New", "drop": "Drop" }, "column": { "weight": "Weight" } },
                                "report": { "sums": { "title": "S" }, "band": { "totals": "T" }, "column": { "weight": "W" },
                                            "chart": { "trend": "Tr", "share": "Sh" } } } }"#);
        Ok(())
    }

    module!(DANGLING, "dangling", [], dangling_init);

    #[test]
    fn every_function_action_and_permission_a_descriptor_names_must_exist() {
        assert_eq!(
            problems(&[&DANGLING], &[]),
            [
                "function dangling.item.edit: ui.read names dangling.item.fetch, which is not registered",
                "function dangling.item.edit: page main validate names dangling.item.check, which is not registered",
                "function dangling.item.edit: page help note download names dangling.item.guide, which is not registered",
                "function dangling.item.edit: page sheet note download names dangling.item.list, which is a list function, not download",
                "function dangling.item.edit: field title recompute names dangling.item.recompute, which is not registered",
                "function dangling.item.list: access.permission names the permission dangling.item.read, which no module registers",
                "function dangling.item.list: action new screen names dangling.item.create, which is not registered",
                "function dangling.item.list: action drop confirm.from names dangling.item.list, which is a list function, not get",
                "function dangling.item.list: action drop function names dangling.item.delete, which is not registered",
                "function dangling.item.list: column title to names dangling.item.open, which is not registered",
                "function dangling.item.list: column title links[0] names dangling.item.gone, which is not registered",
                "function dangling.item.list: column kind filter names dangling.item.edit, which is a form function, not options",
                "function dangling.item.list: column weight edit names dangling.item.bump, which is not registered",
                "function dangling.item.list: column weight access.permission names the permission dangling.item.write, which no module registers",
                "function dangling.item.list: ui.empty.action names the action phantom, which the screen does not have",
                "function dangling.item.list: ui.row_actions names the action ghost, which the screen does not have",
                "function dangling.item.stray: ui.read names dangling.item.list, which is a list function, not get",
                "function dangling.item.stray: ui.read loads the form by the key id, which is not a parameter",
                "function dangling.item.wrong: ui.read names dangling.item.list, which is a list function, not get",
                "function dangling.item.wrong: ui.read loads the form by a key, which the function does not name",
                "function dangling.report.sums: band totals column weight to names dangling.item.open, which is not registered",
                "function dangling.report.sums: chart trend series names dangling.report.series, which is not registered",
                "function dangling.report.sums: chart share series names dangling.item.list, which is a list function, not get",
                "module dangling: menu node system/dangling points at dangling.item.nowhere, which is not registered",
            ]
        );
    }

    fn yard_init(r: &mut Registrar) -> Result<()> {
        r.function(get("yard.site.get"))
            .function(get("yard.ftp.get"))
            .contribute(
                ComponentDef::new("yard.site", "yard.component.title")
                    .icon("globe")
                    .covers(["other_product"]),
            )
            .contribute(ComponentDef::new("yard.ftp", "yard.component.title").needs(["yard.site"]))
            .i18n("en", r#"{ "yard": { "component": { "title": "Part" } } }"#);
        Ok(())
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(crate = "keel_sdk::serde")]
    #[schemars(crate = "keel_sdk::schemars")]
    struct Mailbox {
        #[schemars(extend("x-keel" = json!({ "component": "yard.site" })))]
        site: Option<String>,
        #[schemars(extend("x-keel" = json!({ "component": "yard.site" })))]
        home: String,
        rules: Vec<MailRule>,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(crate = "keel_sdk::serde")]
    #[schemars(crate = "keel_sdk::schemars")]
    struct MailRule {
        #[schemars(extend("x-keel" = json!({ "component": "yard.site" })))]
        target: String,
    }

    fn pinned_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Mailbox, Mailbox>("pinned.box.save")
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Mailbox>| async { unreachable!() }),
        );
        Ok(())
    }

    struct Idle;

    #[async_trait]
    impl ComponentServices for Idle {
        fn names(&self) -> Vec<String> {
            Vec::new()
        }

        async fn look(&self, _: Call<()>) -> Result<Vec<ServiceNow>> {
            Ok(Vec::new())
        }

        async fn bring(
            &self,
            _: Call<()>,
            _: ServiceTarget,
            _: &[String],
        ) -> Result<Vec<ServiceOutcome>> {
            Ok(Vec::new())
        }
    }

    fn torn_init(r: &mut Registrar) -> Result<()> {
        let part = |id: &str| ComponentDef::new(id, "yard.component.title");
        r.function(get("torn.site.get"))
            .function(get("torn.log.get"))
            .function(get("torn.loop.get"))
            .function(get("torn.back.get"))
            .contribute(part("torn.site"))
            .contribute(part("torn.site"))
            .contribute(part("torn.log").icon("no-such-icon"))
            .contribute(part("torn.disk").covers(["torn.log.get"]))
            .contribute(part("torn.void").covers(["torn.lo", "torn.log-old"]))
            .contribute(part("torn.back").covers(["keel.component", "hall.way.door"]))
            .contribute(part("torn.loop").needs(["torn.ring", "torn.gone"]))
            .contribute(
                ComponentDef::new("torn.ring", "torn.component.title")
                    .needs(["torn.loop"])
                    .switch("torn.component.keeps", Idle),
            );
        Ok(())
    }

    fn hall_init(r: &mut Registrar) -> Result<()> {
        r.function(get("hall.way.door"));
        Ok(())
    }

    module!(YARD, "yard", [], yard_init);
    module!(TORN, "torn", [], torn_init);
    module!(HALL_WAY, "hall_way", [], hall_init);
    module!(PINNED, "pinned", [], pinned_init);

    static WHOLE_YARD: &[&keel_sdk::ModuleDef] = &[&YARD];
    static TORN_YARD: &[&keel_sdk::ModuleDef] = &[&YARD, &TORN];

    fn yard_bundle(modules: &'static [&'static keel_sdk::ModuleDef]) -> &'static ProductManifest {
        Box::leak(Box::new(ProductManifest {
            id: "yard",
            name: "yard.component.title",
            version: "0.1.0",
            api: API,
            brand: Brand {
                logo: "yard.logo",
                hue: 30,
                chroma: 0.1,
            },
            modules,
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
        }))
    }

    #[test]
    fn components_of_product_modules_freeze_and_everything_is_shown_until_one_is_turned_off() {
        let frozen = freeze(&[&HALL_WAY], &[yard_bundle(WHOLE_YARD)]).unwrap();
        let ids: Vec<&str> = frozen
            .registry()
            .components()
            .definitions()
            .iter()
            .map(ComponentDef::id)
            .collect();
        assert_eq!(ids, ["yard.ftp", "yard.site"]);
        let components = frozen
            .registry()
            .services()
            .get::<dyn Components>()
            .unwrap();
        assert!(components.shown("yard.site.get") && components.shown("other_product"));
    }

    #[test]
    fn a_component_that_clashes_covers_nothing_or_the_platform_or_needs_wrongly_fails_freeze() {
        assert_eq!(
            problems(&[&HALL_WAY], &[yard_bundle(TORN_YARD)]),
            [
                "the component torn.site is declared twice",
                "the component torn.disk covers torn.log.get, which overlaps torn.log of the component torn.log",
                "the component torn.void covers no registered function or view",
                "the component torn.back covers keel.component, which belongs to the platform module keel",
                "the component torn.back covers hall.way.door, which belongs to the platform module hall_way",
                "the component torn.loop needs itself through torn.ring",
                "the component torn.loop needs torn.gone, which no module declares",
                "the component torn.ring covers no registered function or view",
                "the component torn.ring needs itself through torn.loop",
                "the component torn.log names the icon no-such-icon, which is outside the phoenix icon set",
                "component torn.ring: the en dictionary has no entry for torn.component.title",
                "component torn.ring when it stops: the en dictionary has no entry for torn.component.keeps",
            ]
        );
    }

    fn loose_init(r: &mut Registrar) -> Result<()> {
        let alone = |program, service: &str| {
            ProgramSwitch::new(program, program, [service], "loose.keeps", |_| async {
                Ok(ComponentFacts::new())
            })
        };
        r.function(get("loose.one.get"))
            .function(get("loose.two.get"))
            .contribute(
                ComponentDef::new("loose.one", "yard.component.title")
                    .program_switch(alone("a", "a")),
            )
            .contribute(
                ComponentDef::new("loose.two", "yard.component.title")
                    .switch("yard.component.title", Idle)
                    .may_carry_panel()
                    .program_switch(alone("a", "s"))
                    .program_switch(alone("b", "s")),
            );
        Ok(())
    }

    module!(LOOSE, "loose", [], loose_init);

    static LOOSE_YARD: &[&keel_sdk::ModuleDef] = &[&YARD, &LOOSE];

    #[test]
    fn a_program_turned_off_alone_belongs_to_its_part_with_services_of_its_own() {
        assert_eq!(
            problems(&[&HALL_WAY], &[yard_bundle(LOOSE_YARD)]),
            [
                "the component loose.one lets a be turned off alone, but has no services to stop itself",
                "the component loose.two lets a be turned off alone, but the panel may be reached through it",
                "the component loose.two lets a be turned off alone, which is not one of its programs",
                "the component loose.two stops s with a, which is not one of its services",
                "the component loose.two lets b be turned off alone, but the panel may be reached through it",
                "the component loose.two lets b be turned off alone, which is not one of its programs",
                "the component loose.two stops s with b, which is not one of its services",
                "the component loose.two stops s with b and with a",
                "component loose.one when a stops: the en dictionary has no entry for loose.keeps",
                "component loose.two when a stops: the en dictionary has no entry for loose.keeps",
                "component loose.two when b stops: the en dictionary has no entry for loose.keeps",
            ]
        );
    }

    struct Installer {
        modules: &'static str,
        install: &'static str,
        removals: &'static [(&'static str, Option<&'static str>)],
    }

    #[async_trait]
    impl ComponentPrograms for Installer {
        fn opens(&self) -> Vec<ProgramOpen> {
            let open = |when, screen: &str| ProgramOpen {
                when,
                label_key: "yard.component.title".to_owned(),
                screen: screen.to_owned(),
            };
            vec![
                open(ProgramState::Absent, self.install),
                open(ProgramState::Running, self.modules),
            ]
        }

        fn removals(&self) -> Vec<ProgramRemoval> {
            self.removals
                .iter()
                .map(|&(function, preview)| ProgramRemoval {
                    function: function.to_owned(),
                    confirm_key: "yard.component.title".to_owned(),
                    preview: preview.map(str::to_owned),
                })
                .collect()
        }

        async fn list(&self, _: &Call<()>) -> Result<Vec<ProgramNow>> {
            Ok(Vec::new())
        }
    }

    fn twin_init(r: &mut Registrar) -> Result<()> {
        let part = |id: &str, programs: Installer| {
            ComponentDef::new(id, "yard.component.title").programs(programs)
        };
        r.function(get("twin.a.get"))
            .function(get("twin.a.edit"))
            .function(get("twin.b.get"))
            .function(get("twin.b.edit"))
            .function(get("twin.c.get"))
            .function(options("twin.c.options"))
            .contribute(part(
                "twin.a",
                Installer {
                    modules: "twin.a.edit",
                    install: "twin.a.get",
                    removals: &[("twin.a.get", None)],
                },
            ))
            .contribute(part(
                "twin.b",
                Installer {
                    modules: "twin.b.edit",
                    install: "twin.b.get",
                    removals: &[("twin.b.get", None)],
                },
            ))
            .contribute(part(
                "twin.c",
                Installer {
                    modules: "twin.a.edit",
                    install: "twin.c.get",
                    removals: &[
                        ("twin.c.get", Some("twin.c.options")),
                        ("twin.a.get", Some("twin.b.get")),
                    ],
                },
            ));
        Ok(())
    }

    module!(TWIN, "twin", [], twin_init);

    static TWIN_YARD: &[&keel_sdk::ModuleDef] = &[&YARD, &TWIN];

    #[test]
    fn the_list_of_components_takes_many_installations_and_only_removals_it_can_ask_about() {
        assert_eq!(
            problems(&[&HALL_WAY], &[yard_bundle(TWIN_YARD)]),
            [
                "the component twin.b names twin.b.edit for Modules of a program, while the list of components already has twin.a.edit there",
                "the component twin.b names twin.b.get for Remove of a program without a window of its own, while twin.a.get is already removed that way",
                "the component twin.c asks twin.c.options before twin.c.get removes a program, which is not a get function",
                "the component twin.c asks twin.b.get before twin.a.get removes a program, while the list of components already asks keel.component.removal there",
            ]
        );
    }

    #[test]
    fn a_required_parameter_that_belongs_to_a_component_fails_freeze_at_any_depth() {
        assert_eq!(
            problems(&[&PINNED], &[]),
            [
                "function pinned.box.save: field home has x-keel.component but is required, so no call could pass while the component is off",
                "function pinned.box.save: field rules[].target has x-keel.component but is required, so no call could pass while the component is off",
            ]
        );
    }

    fn keyless_init(r: &mut Registrar) -> Result<()> {
        r.function(get("keyless.settings.get"))
            .function(
                function::<Item, Nothing>("keyless.item.get")
                    .kind(Kind::Get)
                    .handler(|_: Call<Item>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("keyless.settings.edit")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .unowned()
                    .ui(Form::new("keyless.settings.edit.title").read("keyless.settings.get"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("keyless.item.edit")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .unowned()
                    .ui(Form::new("keyless.item.edit.title").read("keyless.item.get"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("keyless.item.create")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .owned::<piped::Entity>()
                    .ui(Form::new("keyless.item.edit.title").read("keyless.settings.get"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("keyless.item.copy")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .owned::<piped::Entity>()
                    .ui(Form::new("keyless.item.edit.title").read("keyless.item.get"))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .i18n(
                "en",
                r#"{ "keyless": { "settings": { "edit": { "title": "S" } }, "item": { "edit": { "title": "I" } } } }"#,
            );
        Ok(())
    }

    module!(KEYLESS, "keyless", [], keyless_init);

    #[test]
    fn a_form_without_its_key_among_the_parameters_reads_through_a_get_without_required_ones_only()
    {
        assert_eq!(
            problems(&[&KEYLESS], &[]),
            [
                "function keyless.item.copy: ui.read loads the form by the key id, which is not a parameter",
                "function keyless.item.edit: ui.read loads the form by a key, which the function does not name"
            ]
        );
    }

    fn layered_init(r: &mut Registrar) -> Result<()> {
        let list = |name: &str, ui: List| {
            function::<ListQuery, Page<Item>>(name)
                .kind(Kind::List)
                .unowned()
                .ui(ui)
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
        };
        r.function(list(
            "layered.item.list",
            List::new("layered.item.list.title")
                .column(Column::new("title", ColumnType::Text))
                .column(Column::new("parentId", ColumnType::Text))
                .tree("parentId"),
        ))
        .function(list(
            "layered.item.split",
            List::new("layered.item.split.title")
                .column(Column::new("title", ColumnType::Text))
                .master_detail("layered.item.list", [("parent", "$id")]),
        ))
        .function(list(
            "layered.item.orphan",
            List::new("layered.item.orphan.title")
                .column(Column::new("title", ColumnType::Text))
                .tree("parentId"),
        ))
        .function(list(
            "layered.item.stray",
            List::new("layered.item.stray.title")
                .column(Column::new("title", ColumnType::Text))
                .master_detail("layered.item.save", []),
        ))
        .function(list(
            "layered.item.lost",
            List::new("layered.item.lost.title")
                .column(Column::new("title", ColumnType::Text))
                .master_detail("layered.item.nowhere", []),
        ))
        .function(list(
            "layered.item.aside",
            List::new("layered.item.aside.title")
                .column(Column::new("title", ColumnType::Text))
                .aside("layered.item.list", [("parent", "$id")]),
        ))
        .function(list(
            "layered.item.both",
            List::new("layered.item.both.title")
                .column(Column::new("parentId", ColumnType::Text))
                .tree("parentId")
                .aside("layered.item.list", []),
        ))
        .function(list(
            "layered.item.gone",
            List::new("layered.item.gone.title")
                .column(Column::new("title", ColumnType::Text))
                .aside("layered.item.nowhere", []),
        ))
        .function(list(
            "layered.item.odd",
            List::new("layered.item.odd.title")
                .column(Column::new("title", ColumnType::Text))
                .aside("layered.item.save", []),
        ))
        .function(
            function::<Nothing, Nothing>("layered.item.write")
                .kind(Kind::Form)
                .unowned()
                .ui(List::new("layered.item.write.title").aside("layered.item.list", []))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Nothing, Nothing>("layered.item.save")
                .kind(Kind::Form)
                .unowned()
                .ui(List::new("layered.item.save.title")
                    .column(Column::new("title", ColumnType::Text))
                    .tree("title"))
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .i18n(
            "en",
            r#"{ "layered": { "item": { "list": { "title": "L" }, "split": { "title": "S" }, "orphan": { "title": "O" },
                                          "stray": { "title": "St" }, "lost": { "title": "Lo" }, "save": { "title": "Sa" },
                                          "aside": { "title": "A" }, "both": { "title": "B" }, "gone": { "title": "G" },
                                          "odd": { "title": "Od" }, "write": { "title": "W" },
                                          "column": { "title": "T", "parentId": "P" } } } }"#,
        );
        Ok(())
    }

    module!(LAYERED, "layered", [], layered_init);

    #[test]
    fn a_layout_names_a_parent_column_or_a_detail_screen_of_a_list() {
        assert_eq!(
            problems(&[&LAYERED], &[]),
            [
                "function layered.item.both: ui.detail does not go with ui.layout tree",
                "function layered.item.gone: ui.detail screen names layered.item.nowhere, which is not registered",
                "function layered.item.lost: ui.detail screen names layered.item.nowhere, which is not registered",
                "function layered.item.odd: ui.detail screen names layered.item.save, which is a form function, not get or list",
                "function layered.item.orphan: ui.parent names parentId, which is not a column of the list",
                "function layered.item.save: ui.layout tree needs a list function, not form",
                "function layered.item.stray: ui.detail screen names layered.item.save, which is a form function, not get or list",
                "function layered.item.write: ui.detail needs a list function, not form",
            ]
        );
    }

    fn iconic_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<ListQuery, Page<Item>>("iconic.item.list")
                .kind(Kind::List)
                .unowned()
                .ui(List::new("iconic.item.list.title")
                    .column(Column::new("title", ColumnType::Text))
                    .action(
                        Action::new("new", ActionRole::New)
                            .screen("iconic.item.list")
                            .icon("plus"),
                    )
                    .action(
                        Action::new("weigh", ActionRole::Button)
                            .function("iconic.item.list")
                            .icon("scale-balanced"),
                    ))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .menu(MenuNode::new("iconic/items", "iconic.item.list").icon("notebook"))
        .menu(
            MenuNode::new("iconic/tags", "iconic.item.list")
                .label("iconic.tags")
                .icon("tag"),
        )
        .i18n(
            "en",
            r#"{ "iconic": { "item": { "list": { "title": "Items" }, "action": { "new": "New", "weigh": "Weigh" } }, "tags": "Tags" } }"#,
        );
        Ok(())
    }

    module!(ICONIC, "iconic", [], iconic_init);

    static ICONIC_BUNDLE: ProductManifest = ProductManifest {
        id: "iconic",
        name: "product.iconic.brand",
        version: "0.1.0",
        api: API,
        brand: Brand {
            logo: "product.iconic.logo",
            hue: 200,
            chroma: 0.1,
        },
        modules: &[&ICONIC],
        companion: false,
        bridges: &[],
        menu: &[MenuGroup {
            id: "iconic",
            label: "menu.iconic",
            icon: "flask",
            order: 10,
        }],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[(
            "en",
            r#"{ "product": { "iconic": { "brand": "Iconic" } }, "menu": { "iconic": "Iconic" } }"#,
        )],
        assets: &[],
        setup: None,
    };

    #[test]
    fn an_icon_outside_the_phoenix_set_in_a_descriptor_or_a_menu_node_fails_freeze() {
        assert_eq!(
            problems(&[], &[&ICONIC_BUNDLE]),
            [
                "module iconic: menu node iconic/items names the icon notebook, which is outside the phoenix icon set",
                "product iconic: the menu group iconic names the icon flask, which is outside the phoenix icon set",
                "function iconic.item.list: action weigh names the icon scale-balanced, which is outside the phoenix icon set",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Attributed {
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" })))]
        account: Option<Id>,
        #[schemars(extend("x-keel" = json!({ "level": "boss" })))]
        broken: String,
        #[schemars(extend("x-ui" = json!({ "control": "knob" })))]
        knob: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.get" })))]
        wrong: String,
        #[schemars(extend("x-keel" = json!({ "checkBy": { "field": "knob", "cases": { "v4": "ipv4" } } })))]
        x_chosen: String,
        #[schemars(extend("x-keel" = json!({ "checkBy": { "field": "x_self", "cases": { "v4": "ipv4" } } })))]
        x_self: String,
        #[schemars(extend("x-keel" = json!({ "checkBy": { "field": "missing", "cases": { "v4": "ipv4" } } })))]
        x_stray: String,
    }

    fn attributed_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Attributed, Nothing>("attributed.item.edit")
                .kind(Kind::Form)
                .handler(|_: Call<Attributed>| async { Ok(Nothing {}) }),
        );
        Ok(())
    }

    module!(ATTRIBUTED, "attributed", ["base"], attributed_init);

    #[test]
    fn field_attributes_are_checked_for_membership_and_the_options_function_for_its_kind() {
        let listed = problems(&[&BASE, &ATTRIBUTED], &[&BASE_BUNDLE]);
        assert_eq!(listed.len(), 5, "{listed:?}");
        assert!(listed[0].starts_with("function attributed.item.edit: field broken carries an invalid x-keel attribute: unknown variant `boss`"), "{listed:?}");
        assert!(listed[1].starts_with("function attributed.item.edit: field knob carries an invalid x-ui attribute: unknown variant `knob`"), "{listed:?}");
        assert_eq!(
            listed[2..],
            [
                "function attributed.item.edit: field wrong x-keel.options names base.item.get, which is a get function, not options",
                "function attributed.item.edit: field x_self chooses its check by x_self, which is not a parameter beside it",
                "function attributed.item.edit: field x_stray chooses its check by missing, which is not a parameter beside it",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Sourced {
        kind: String,
        #[schemars(extend("x-keel" = json!({
            "checkBy": { "field": "kind", "cases": { "v4": "ipv4" } },
            "optionsBy": { "field": "kind", "cases": { "v4": "base.item.options" } }
        })))]
        picked: String,
        #[schemars(extend("x-keel" = json!({
            "options": "base.item.options",
            "optionsBy": { "field": "kind", "cases": { "v4": "base.item.options" } }
        })))]
        x_both: String,
        #[schemars(extend("x-keel" = json!({ "optionsBy": { "field": "kind", "cases": {} } })))]
        x_empty: String,
        #[schemars(extend("x-keel" = json!({ "optionsBy": { "field": "kind", "cases": { "v4": "base.item.options", "v6": "base.item.get" } } })))]
        x_get: String,
        #[schemars(extend("x-keel" = json!({ "optionsBy": { "field": "kind", "cases": { "v4": "base.item.lost" } } })))]
        x_lost: String,
        #[schemars(extend("x-keel" = json!({ "optionsBy": { "field": "x_self", "cases": { "v4": "base.item.options" } } })))]
        x_self: String,
        #[schemars(extend("x-keel" = json!({ "optionsBy": { "field": "missing", "cases": { "v4": "base.item.options" } } })))]
        x_stray: String,
    }

    fn sourced_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Sourced, Nothing>("sourced.item.edit")
                .kind(Kind::Form)
                .handler(|_: Call<Sourced>| async { Ok(Nothing {}) }),
        );
        Ok(())
    }

    module!(SOURCED, "sourced", ["base"], sourced_init);

    #[test]
    fn options_by_a_sibling_name_a_field_beside_and_an_options_function_per_case() {
        assert_eq!(
            problems(&[&BASE, &SOURCED], &[&BASE_BUNDLE]),
            [
                "function sourced.item.edit: field x_both has both x-keel.options and x-keel.optionsBy",
                "function sourced.item.edit: field x_empty has x-keel.optionsBy without a case",
                "function sourced.item.edit: field x_get x-keel.optionsBy.cases.v6 names base.item.get, which is a get function, not options",
                "function sourced.item.edit: field x_lost x-keel.optionsBy.cases.v4 names base.item.lost, which is not registered",
                "function sourced.item.edit: field x_self chooses its options by x_self, which is not a parameter beside it",
                "function sourced.item.edit: field x_stray chooses its options by missing, which is not a parameter beside it",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Stored {
        name: String,
        size: i64,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Sized {
        size: i64,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Counted {
        name: i32,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Named {
        name: String,
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        file: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Twofold {
        name: String,
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        file: String,
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        spare: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Fileless {
        name: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Anonymous {
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        file: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Crowded {
        name: String,
        label: String,
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        file: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Numbered {
        name: i32,
        #[schemars(extend("x-keel" = json!({ "file": { "maxBytes": 1024, "types": ["text/plain"] } }), "x-ui" = json!({ "control": "file" })))]
        file: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Uploading {
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.put" })))]
        pick: Option<String>,
        #[schemars(extend("x-keel" = json!({ "upload": "uploading.file.put" })))]
        lone: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.put" })))]
        number: i32,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.missing" })))]
        ghost: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "base.item.options" })))]
        misfiled: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.twofold" })))]
        twofold: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.fileless" })))]
        fileless: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.anonymous" })))]
        anonymous: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.crowded" })))]
        crowded: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.numbered" })))]
        numbered: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.silent" })))]
        silent: String,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "uploading.file.mistyped" })))]
        mistyped: String,
    }

    fn uploader<P, R>(name: &str, title: &str, fields: &[&'static str]) -> FunctionDef
    where
        P: for<'de> Deserialize<'de> + JsonSchema + Send + 'static,
        R: Serialize + JsonSchema + Send + 'static,
    {
        function::<P, R>(name)
            .level(Level::Admin)
            .unowned()
            .ui(Form::new(title).page("main", fields.iter().copied()))
            .upload(|_: Call<P>| async { unreachable!() })
    }

    fn uploading_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Uploading, Nothing>("uploading.item.edit")
                .kind(Kind::Form)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Uploading>| async { Ok(Nothing {}) }),
        )
        .function(uploader::<Named, Stored>(
            "uploading.file.put",
            "uploading.file.title",
            &["name", "file"],
        ))
        .function(uploader::<Twofold, Stored>(
            "uploading.file.twofold",
            "uploading.file.title",
            &["name", "file", "spare"],
        ))
        .function(uploader::<Fileless, Stored>(
            "uploading.file.fileless",
            "uploading.file.title",
            &["name"],
        ))
        .function(uploader::<Anonymous, Stored>(
            "uploading.file.anonymous",
            "uploading.file.title",
            &["file"],
        ))
        .function(uploader::<Crowded, Stored>(
            "uploading.file.crowded",
            "uploading.file.title",
            &["name", "label", "file"],
        ))
        .function(uploader::<Numbered, Stored>(
            "uploading.file.numbered",
            "uploading.file.title",
            &["name", "file"],
        ))
        .function(uploader::<Named, Sized>(
            "uploading.file.silent",
            "uploading.file.title",
            &["name", "file"],
        ))
        .function(uploader::<Named, Counted>(
            "uploading.file.mistyped",
            "uploading.file.title",
            &["name", "file"],
        ));
        Ok(())
    }

    module!(UPLOADING, "uploading", ["base"], uploading_init);

    fn upload_problems(field: &str) -> Vec<String> {
        let marker = format!(": field {field} ");
        problems(&[&BASE, &UPLOADING], &[&BASE_BUNDLE])
            .into_iter()
            .filter(|problem| problem.contains(&marker))
            .collect()
    }

    #[test]
    fn an_upload_function_with_one_file_one_name_and_a_string_result_freezes_clean() {
        assert_eq!(upload_problems("pick"), Vec::<String>::new());
    }

    #[test]
    fn an_upload_attribute_without_options_fails_freeze() {
        assert_eq!(
            upload_problems("lone"),
            [
                "function uploading.item.edit: field lone names the upload function uploading.file.put without x-keel.options"
            ]
        );
    }

    #[test]
    fn an_upload_attribute_on_a_field_that_is_not_a_string_fails_freeze() {
        assert_eq!(
            upload_problems("number"),
            [
                "function uploading.item.edit: field number names the upload function uploading.file.put but is not a string field"
            ]
        );
    }

    #[test]
    fn an_upload_function_that_is_not_registered_fails_freeze() {
        assert_eq!(
            upload_problems("ghost"),
            [
                "function uploading.item.edit: field ghost x-keel.upload names uploading.file.missing, which is not registered"
            ]
        );
    }

    #[test]
    fn an_upload_function_of_another_kind_fails_freeze() {
        assert_eq!(
            upload_problems("misfiled"),
            [
                "function uploading.item.edit: field misfiled x-keel.upload names base.item.options, which is a options function, not upload"
            ]
        );
    }

    #[test]
    fn an_upload_function_with_two_file_fields_or_none_fails_freeze() {
        assert_eq!(
            upload_problems("twofold"),
            [
                "function uploading.item.edit: field twofold names the upload function uploading.file.twofold, which has 2 file fields, not exactly one"
            ]
        );
        assert_eq!(
            upload_problems("fileless"),
            [
                "function uploading.item.edit: field fileless names the upload function uploading.file.fileless, which has 0 file fields, not exactly one"
            ]
        );
    }

    #[test]
    fn an_upload_function_without_a_required_field_beside_the_file_fails_freeze() {
        assert_eq!(
            upload_problems("anonymous"),
            [
                "function uploading.item.edit: field anonymous names the upload function uploading.file.anonymous, which has no required field beside the file to carry its name"
            ]
        );
    }

    #[test]
    fn an_upload_function_with_two_required_fields_beside_the_file_fails_freeze() {
        assert_eq!(
            upload_problems("crowded"),
            [
                "function uploading.item.edit: field crowded names the upload function uploading.file.crowded, which has 2 required fields beside the file (label, name), not one"
            ]
        );
    }

    #[test]
    fn an_upload_function_whose_other_required_field_is_not_a_string_fails_freeze() {
        assert_eq!(
            upload_problems("numbered"),
            [
                "function uploading.item.edit: field numbered names the upload function uploading.file.numbered, whose required field name beside the file is not a string"
            ]
        );
    }

    #[test]
    fn an_upload_result_without_a_string_property_of_the_name_field_fails_freeze() {
        assert_eq!(
            upload_problems("silent"),
            [
                "function uploading.item.edit: field silent names the upload function uploading.file.silent, whose result has no string property name"
            ]
        );
        assert_eq!(
            upload_problems("mistyped"),
            [
                "function uploading.item.edit: field mistyped names the upload function uploading.file.mistyped, whose result has no string property name"
            ]
        );
    }

    fn someone(level: Level) -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().unwrap(),
            login: "alice".into(),
            level,
            account_id: keel_types::Id::ROOT_ACCOUNT,
            role: "owner".into(),
            actor: None,
            scope: keel_types::Scope::Full,
            assistant: None,
            via: keel_types::Via::Http,
            external_id: None,
            origin: None,
            lang: "en".into(),
            grants: BTreeMap::new(),
        }
    }

    fn valid_upload_init(r: &mut Registrar) -> Result<()> {
        #[derive(Deserialize, Serialize, JsonSchema)]
        struct Picking {
            #[schemars(extend("x-keel" = json!({ "options": "base.item.options", "upload": "valid.file.put" })))]
            pick: String,
        }
        r.function(
            function::<Picking, Nothing>("valid.item.edit")
                .kind(Kind::Form)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Picking>| async { Ok(Nothing {}) }),
        )
        .function(uploader::<Named, Stored>(
            "valid.file.put",
            "valid.file.title",
            &["name", "file"],
        ))
        .i18n(
            "en",
            r#"{ "valid": { "file": { "title": "Put", "file": "File" } } }"#,
        );
        Ok(())
    }

    module!(VALID, "valid", ["base"], valid_upload_init);

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowGrant {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
        read: bool,
        #[schemars(extend("x-ui" = json!({ "implies": ["read"] })))]
        write: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowKeyless {
        database: String,
        read: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowTwokeys {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        server: String,
        read: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowNumbered {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: i32,
        read: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowStranger {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
        read: bool,
        note: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowBoolless {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowDangling {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
        read: bool,
        #[schemars(extend("x-ui" = json!({ "implies": ["ghost"] })))]
        write: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct RowSelfish {
        #[schemars(extend("x-ui" = json!({ "key": true })))]
        database: String,
        #[schemars(extend("x-ui" = json!({ "implies": ["read"] })))]
        read: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Matrices {
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        fine: Vec<RowGrant>,
        #[schemars(extend("x-ui" = json!({ "control": "matrix" })))]
        unfed: Vec<RowGrant>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        flat: Vec<String>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        keyless: Vec<RowKeyless>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        twokeys: Vec<RowTwokeys>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        numbered: Vec<RowNumbered>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        stranger: Vec<RowStranger>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        boolless: Vec<RowBoolless>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        dangling: Vec<RowDangling>,
        #[schemars(extend("x-keel" = json!({ "options": "base.item.options" }), "x-ui" = json!({ "control": "matrix" })))]
        selfish: Vec<RowSelfish>,
    }

    fn matrices_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Matrices, Nothing>("matrices.item.edit")
                .kind(Kind::Form)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Matrices>| async { Ok(Nothing {}) }),
        );
        Ok(())
    }

    module!(MATRICES, "matrices", ["base"], matrices_init);

    fn matrix_problems(field: &str) -> Vec<String> {
        let marker = format!(": field {field} ");
        problems(&[&BASE, &MATRICES], &[&BASE_BUNDLE])
            .into_iter()
            .filter(|problem| problem.contains(&marker))
            .collect()
    }

    #[test]
    fn a_matrix_of_rows_with_one_string_key_and_booleans_freezes_clean() {
        assert_eq!(matrix_problems("fine"), Vec::<String>::new());
    }

    #[test]
    fn a_matrix_without_an_options_function_fails_freeze() {
        assert_eq!(
            matrix_problems("unfed"),
            [
                "function matrices.item.edit: field unfed has the matrix control without x-keel.options"
            ]
        );
    }

    #[test]
    fn a_matrix_that_is_not_an_array_of_objects_fails_freeze() {
        assert_eq!(
            matrix_problems("flat"),
            [
                "function matrices.item.edit: field flat has the matrix control, but it is not an array of objects"
            ]
        );
    }

    #[test]
    fn a_matrix_whose_rows_mark_no_key_or_two_fails_freeze() {
        for field in ["keyless", "twokeys"] {
            assert_eq!(
                matrix_problems(field),
                [format!(
                    "function matrices.item.edit: field {field} has the matrix control, but its items do not have exactly one property marked x-ui.key"
                )]
            );
        }
    }

    #[test]
    fn a_matrix_whose_key_is_not_a_string_fails_freeze() {
        assert_eq!(
            matrix_problems("numbered"),
            [
                "function matrices.item.edit: field numbered has the matrix control, but its key property is not a string"
            ]
        );
    }

    #[test]
    fn a_matrix_whose_rows_hold_a_property_that_is_not_a_boolean_fails_freeze() {
        assert_eq!(
            matrix_problems("stranger"),
            [
                "function matrices.item.edit: field stranger has the matrix control, but its items hold a property besides the key that is not a boolean"
            ]
        );
    }

    #[test]
    fn a_matrix_whose_rows_hold_no_boolean_fails_freeze() {
        assert_eq!(
            matrix_problems("boolless"),
            [
                "function matrices.item.edit: field boolless has the matrix control, but its items hold no boolean property"
            ]
        );
    }

    #[test]
    fn an_implication_must_name_another_boolean_property_of_the_rows() {
        assert_eq!(
            matrix_problems("dangling"),
            [
                "function matrices.item.edit: field dangling names ghost in x-ui.implies of write, which is not another boolean property of its items"
            ]
        );
        assert_eq!(
            matrix_problems("selfish"),
            [
                "function matrices.item.edit: field selfish names read in x-ui.implies of read, which is not another boolean property of its items"
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Hints {
        hint: String,
        count: i64,
        maybe: Option<String>,
        told: Vec<Notice>,
        words: Vec<String>,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Helped {
        id: Option<Id>,
        #[schemars(extend("x-ui" = json!({ "helpFrom": "hint" })))]
        fine: String,
        #[schemars(extend("x-ui" = json!({ "helpFrom": "maybe" })))]
        optional: String,
        #[schemars(extend("x-ui" = json!({ "helpFrom": "gone" })))]
        missing: String,
        #[schemars(extend("x-ui" = json!({ "helpFrom": "count" })))]
        numeric: String,
        #[schemars(extend("x-ui" = json!({ "control": "textarea" })))]
        notes: String,
        #[schemars(extend("x-ui" = json!({ "control": "textarea" })))]
        size: i32,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "helping.agree.caption" })))]
        agree: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox" })))]
        bare_box: bool,
        #[schemars(extend("x-ui" = json!({ "caption": "helping.loose.caption" })))]
        loose: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "helping.crooked.caption" })))]
        crooked: String,
        #[schemars(extend("x-ui" = json!({ "clearable": true })))]
        taken_back: Option<String>,
        #[serde(default)]
        #[schemars(extend("x-ui" = json!({ "clearable": true })))]
        never_empty: String,
        #[schemars(extend("type" = ["string", "null"], "x-ui" = json!({ "clearable": true })))]
        always_given: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Unread {
        #[schemars(extend("x-ui" = json!({ "helpFrom": "hint" })))]
        orphan: String,
    }

    fn helping_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Item, Hints>("helping.item.get")
                .kind(Kind::Get)
                .handler(|_: Call<Item>| async {
                    Ok(Hints {
                        hint: String::new(),
                        count: 0,
                        maybe: None,
                        told: Vec::new(),
                        words: Vec::new(),
                    })
                }),
        )
        .function(
            function::<Helped, Nothing>("helping.item.edit")
                .kind(Kind::Form)
                .level(Level::User)
                .key("id")
                .unowned()
                .ui(Form::new("helping.item.edit.title")
                    .read("helping.item.get")
                    .page("main", ["fine", "optional"])
                    .hint_from("hint")
                    .notes_from("told")
                    .page("gone", ["missing"])
                    .hint_from("gone")
                    .notes_from("gone")
                    .page("count", ["numeric"])
                    .hint_from("count")
                    .notes_from("words")
                    .page("static", ["notes"])
                    .hint("helping.static.hint")
                    .submit_icon("plug")
                    .submit("helping.item.edit.submit"))
                .handler(|_: Call<Helped>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Unread, Nothing>("helping.item.bare")
                .kind(Kind::Form)
                .level(Level::User)
                .unowned()
                .ui(Form::new("helping.item.bare.title")
                    .page("only", ["orphan"])
                    .hint_from("hint")
                    .notes_from("told")
                    .submit_icon("ghost-town"))
                .handler(|_: Call<Unread>| async { Ok(Nothing {}) }),
        );
        Ok(())
    }

    module!(HELPING, "helping", [], helping_init);

    fn helping_problems(field: &str) -> Vec<String> {
        let marker = format!(": field {field} ");
        problems(&[&HELPING], &[])
            .into_iter()
            .filter(|problem| problem.contains(&marker))
            .collect()
    }

    #[test]
    fn help_may_come_from_a_string_member_of_the_read_answer_nullable_or_not() {
        assert_eq!(helping_problems("fine"), Vec::<String>::new());
        assert_eq!(helping_problems("optional"), Vec::<String>::new());
    }

    #[test]
    fn help_from_a_member_the_answer_lacks_or_that_is_not_a_string_fails_freeze() {
        assert_eq!(
            helping_problems("missing"),
            [
                "function helping.item.edit: field missing takes its help from gone in x-ui.helpFrom, but the answer of ui.read has no member of that name"
            ]
        );
        assert_eq!(
            helping_problems("numeric"),
            [
                "function helping.item.edit: field numeric takes its help from count in x-ui.helpFrom, but that member of the answer of ui.read is not a string"
            ]
        );
    }

    #[test]
    fn help_from_a_form_without_a_read_function_fails_freeze() {
        assert_eq!(
            helping_problems("orphan"),
            [
                "function helping.item.bare: field orphan takes its help from hint in x-ui.helpFrom, but the form has no ui.read"
            ]
        );
    }

    #[test]
    fn a_textarea_must_be_a_string_field() {
        assert_eq!(helping_problems("notes"), Vec::<String>::new());
        assert_eq!(
            helping_problems("size"),
            ["function helping.item.edit: field size has the textarea control but is not a string"]
        );
    }

    fn page_problems(page: &str, declared: &str) -> Vec<String> {
        let marker = format!(": page {page} ");
        problems(&[&HELPING], &[])
            .into_iter()
            .filter(|problem| problem.contains(&marker) && problem.contains(declared))
            .collect()
    }

    fn page_hint_problems(page: &str) -> Vec<String> {
        page_problems(page, "in hint_from")
    }

    #[test]
    fn page_notes_come_from_an_array_of_notices_of_the_read_answer_and_nothing_else() {
        assert_eq!(page_problems("main", "in notes_from"), Vec::<String>::new());
        for (function, page, member, problem) in [
            (
                "helping.item.edit",
                "gone",
                "gone",
                "the answer of ui.read has no member of that name",
            ),
            (
                "helping.item.edit",
                "count",
                "words",
                "that member of the answer of ui.read is not an array of Notice",
            ),
            (
                "helping.item.bare",
                "only",
                "told",
                "the form has no ui.read",
            ),
        ] {
            assert_eq!(
                page_problems(page, "in notes_from"),
                [format!(
                    "function {function}: page {page} takes its notes from {member} in notes_from, but {problem}"
                )]
            );
        }
    }

    #[test]
    fn a_page_hint_may_come_from_a_string_member_of_the_read_answer_or_be_static() {
        assert_eq!(page_hint_problems("main"), Vec::<String>::new());
        assert_eq!(page_hint_problems("static"), Vec::<String>::new());
    }

    #[test]
    fn a_page_hint_from_a_member_the_answer_lacks_or_without_a_read_function_fails_freeze() {
        assert_eq!(
            page_hint_problems("gone"),
            [
                "function helping.item.edit: page gone takes its hint from gone in hint_from, but the answer of ui.read has no member of that name"
            ]
        );
        assert_eq!(
            page_hint_problems("count"),
            [
                "function helping.item.edit: page count takes its hint from count in hint_from, but that member of the answer of ui.read is not a string"
            ]
        );
        assert_eq!(
            page_hint_problems("only"),
            [
                "function helping.item.bare: page only takes its hint from hint in hint_from, but the form has no ui.read"
            ]
        );
    }

    #[test]
    fn a_checkbox_is_a_boolean_and_a_caption_needs_a_checkbox() {
        assert_eq!(helping_problems("agree"), Vec::<String>::new());
        assert_eq!(helping_problems("bare_box"), Vec::<String>::new());
        assert_eq!(
            helping_problems("loose"),
            [
                "function helping.item.edit: field loose has x-ui.caption but not the checkbox control"
            ]
        );
        assert_eq!(
            helping_problems("crooked"),
            [
                "function helping.item.edit: field crooked has the checkbox control but is not a boolean"
            ]
        );
    }

    #[test]
    fn only_an_optional_field_that_takes_null_may_be_clearable() {
        assert_eq!(helping_problems("taken_back"), Vec::<String>::new());
        assert_eq!(
            helping_problems("never_empty"),
            [
                "function helping.item.edit: field never_empty has x-ui.clearable, but it cannot be null"
            ]
        );
        assert_eq!(
            helping_problems("always_given"),
            [
                "function helping.item.edit: field always_given has x-ui.clearable, but it is required"
            ]
        );
    }

    #[test]
    fn the_icon_of_the_submit_button_must_be_in_the_icon_set() {
        let found: Vec<String> = problems(&[&HELPING], &[])
            .into_iter()
            .filter(|problem| problem.contains("ui.submit_icon"))
            .collect();
        assert_eq!(
            found,
            [
                "function helping.item.bare: ui.submit_icon names the icon ghost-town, which is outside the phoenix icon set"
            ]
        );
    }

    #[derive(Serialize, JsonSchema)]
    struct NamedResult {
        name: String,
    }

    fn confirming_init(r: &mut Registrar) -> Result<()> {
        let by_name = || ConfirmDetails {
            destructive: true,
            items: None,
            input: Some(ConfirmInput::Name),
            ..ConfirmDetails::default()
        };
        let list = |name: &str, primary: bool, role: ActionRole, row: bool| {
            let title = Column::new("title", ColumnType::Text);
            let ui = List::new("confirming.item.title")
                .column(if primary { title.primary() } else { title })
                .action(
                    Action::new("drop", role)
                        .function("confirming.item.drop")
                        .confirm_with(by_name()),
                );
            function::<ListQuery, Page<Item>>(name)
                .kind(Kind::List)
                .unowned()
                .ui(if row { ui.row_actions(["drop"]) } else { ui })
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
        };
        r.function(get("confirming.item.drop"))
            .function(
                function::<Nothing, NamedResult>("confirming.item.named")
                    .kind(Kind::Get)
                    .unowned()
                    .ui(ObjectScreen::new("confirming.item.title").action(
                        Action::new("drop", ActionRole::Button)
                            .function("confirming.item.drop")
                            .confirm_with(by_name()),
                    ))
                    .handler(|_: Call<Nothing>| async {
                        Ok(NamedResult {
                            name: String::new(),
                        })
                    }),
            )
            .function(
                function::<Nothing, Item>("confirming.item.unnamed")
                    .kind(Kind::Get)
                    .unowned()
                    .ui(ObjectScreen::new("confirming.item.title").action(
                        Action::new("drop", ActionRole::Button)
                            .function("confirming.item.drop")
                            .confirm_with(by_name()),
                    ))
                    .handler(|_: Call<Nothing>| async {
                        Ok(Item {
                            id: None,
                            title: String::new(),
                            kind: String::new(),
                            weight: 0,
                        })
                    }),
            )
            .function(list("confirming.item.fine", true, ActionRole::Button, true))
            .function(list(
                "confirming.item.removing",
                true,
                ActionRole::Delete,
                false,
            ))
            .function(list("confirming.item.batch", true, ActionRole::Group, true))
            .function(list(
                "confirming.item.bare",
                false,
                ActionRole::Delete,
                true,
            ))
            .function(list(
                "confirming.item.toolbar",
                true,
                ActionRole::Button,
                false,
            ));
        Ok(())
    }

    module!(CONFIRMING, "confirming", [], confirming_init);

    #[test]
    fn a_confirmation_by_name_needs_a_primary_column_in_a_list_and_a_name_on_a_screen() {
        let listed: Vec<String> = problems(&[&CONFIRMING], &[])
            .into_iter()
            .filter(|problem| problem.contains("asks for the name of the row"))
            .collect();
        assert_eq!(
            listed,
            [
                "function confirming.item.bare: action drop asks for the name of the row, but the list has no primary column",
                "function confirming.item.batch: action drop asks for the name of the row, but it is a batch action",
                "function confirming.item.toolbar: action drop asks for the name of the row, but it is not a row action",
                "function confirming.item.unnamed: action drop asks for the name of the row, but the result of the screen has no name",
            ]
        );
    }

    fn picking_list(name: &str, key: bool, ui: List) -> FunctionDef {
        let list = function::<ListQuery, Page<Item>>(name)
            .kind(Kind::List)
            .unowned()
            .ui(ui);
        let list = if key { list.key("id") } else { list };
        list.handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
    }

    fn picking_screen() -> List {
        List::new("picking.item.title").column(Column::new("title", ColumnType::Text))
    }

    fn take(params: &[(&'static str, &'static str)]) -> Action {
        take_on("picking.item.take", params)
    }

    fn take_on(screen: &str, params: &[(&'static str, &'static str)]) -> Action {
        Action::new("take", ActionRole::Button)
            .screen(screen)
            .params(params.iter().copied())
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Chosen {
        id: String,
        names: Vec<String>,
        more: Option<Vec<Id>>,
        title: String,
        counts: Vec<u32>,
    }

    fn chosen(name: &str, kind: Kind, ui: Option<Form>) -> FunctionDef {
        let target = function::<Chosen, Nothing>(name)
            .kind(kind)
            .key("id")
            .unowned();
        let target = match ui {
            Some(ui) => target.ui(ui),
            None => target,
        };
        target.handler(|_: Call<Chosen>| async { Ok(Nothing {}) })
    }

    fn picking_init(r: &mut Registrar) -> Result<()> {
        let names = [("names", "$selected")];
        let title = "picking.item.title";
        r.view("picking.board", ViewSpec::new(Level::Admin))
            .function(chosen(
                "picking.item.take",
                Kind::Form,
                Some(Form::new(title)),
            ))
            .function(chosen(
                "picking.item.stepped",
                Kind::Wizard,
                Some(Form::new(title).page("main", ["names"])),
            ))
            .function(chosen(
                "picking.item.paged",
                Kind::Form,
                Some(Form::new(title).page("main", ["title"])),
            ))
            .function(chosen("picking.item.bare", Kind::Form, None))
            .function(get("picking.item.total"))
            .function(picking_list(
                "picking.item.fine",
                true,
                picking_screen().action(take(&[
                    ("names", "$selected"),
                    ("more", "$selected"),
                    ("zone", "$screen.params.zone"),
                    ("mode", "move"),
                ])),
            ))
            .function(picking_list(
                "picking.item.walked",
                true,
                picking_screen().action(take_on("picking.item.stepped", &names)),
            ))
            .function(picking_list(
                "picking.item.inrow",
                true,
                picking_screen().action(take(&names)).row_actions(["take"]),
            ))
            .function(picking_list(
                "picking.item.opening",
                true,
                picking_screen().action(take(&names).default()),
            ))
            .function(picking_list(
                "picking.item.keyless",
                false,
                picking_screen().action(take(&names)),
            ))
            .function(picking_list(
                "picking.item.nested",
                true,
                picking_screen().action(take(&names)).tree("title"),
            ))
            .function(picking_list(
                "picking.item.mixed",
                true,
                picking_screen().action(take(&[
                    ("names", "$selected"),
                    ("one", "$id"),
                    ("title", "$title"),
                ])),
            ))
            .function(picking_list(
                "picking.item.viewed",
                true,
                picking_screen().action(take_on("picking.board", &names)),
            ))
            .function(picking_list(
                "picking.item.reading",
                true,
                picking_screen().action(take_on("picking.item.total", &names)),
            ))
            .function(picking_list(
                "picking.item.blind",
                true,
                picking_screen().action(take_on("picking.item.bare", &names)),
            ))
            .function(picking_list(
                "picking.item.offpage",
                true,
                picking_screen().action(take_on("picking.item.paged", &names)),
            ))
            .function(picking_list(
                "picking.item.unknown",
                true,
                picking_screen().action(take(&[("titles", "$selected")])),
            ))
            .function(picking_list(
                "picking.item.worded",
                true,
                picking_screen().action(take(&[("title", "$selected")])),
            ))
            .function(picking_list(
                "picking.item.counted",
                true,
                picking_screen().action(take(&[("counts", "$selected")])),
            ))
            .function(picking_list(
                "picking.item.keyed",
                true,
                picking_screen().action(take(&[("id", "$selected")])),
            ))
            .function(picking_list(
                "picking.item.running",
                true,
                picking_screen().action(
                    Action::new("take", ActionRole::Group)
                        .function("picking.item.take")
                        .params(names),
                ),
            ))
            .function(
                function::<Nothing, Nothing>("picking.item.card")
                    .kind(Kind::Get)
                    .ui(ObjectScreen::new("picking.item.title").action(take(&names)))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            );
        Ok(())
    }

    module!(PICKING, "picking", [], picking_init);

    #[test]
    fn the_selected_rows_are_passed_by_a_toolbar_button_of_a_keyed_list_alone() {
        let listed: Vec<String> = problems(&[&PICKING], &[])
            .into_iter()
            .filter(|problem| problem.contains("passes $selected"))
            .map(|problem| problem.replace(": action take passes $selected, but", ":"))
            .collect();
        assert_eq!(
            listed,
            [
                "function picking.item.blind: picking.item.bare has no screen description",
                "function picking.item.card: the screen is not a list",
                "function picking.item.counted: the parameter counts of picking.item.take is not an array of strings",
                "function picking.item.inrow: it is an action of a row",
                "function picking.item.keyed: id is the key of picking.item.take",
                "function picking.item.keyless: the list has no key",
                "function picking.item.mixed: it also passes $id of a row",
                "function picking.item.mixed: it also passes $title of a row",
                "function picking.item.nested: the list is a tree",
                "function picking.item.offpage: no page of picking.item.paged shows names",
                "function picking.item.opening: it is an action of a row",
                "function picking.item.reading: picking.item.total is not a form, an upload or a wizard",
                "function picking.item.running: it is not a button that opens a screen",
                "function picking.item.unknown: picking.item.take declares no parameter titles",
                "function picking.item.viewed: picking.board is a view of its own",
                "function picking.item.worded: the parameter title of picking.item.take is not an array of strings",
            ]
        );
    }

    fn counting(count_from: &str) -> Action {
        Action::new("open", ActionRole::Button)
            .screen("tally.item.total")
            .count_from(count_from)
    }

    fn counting_init(r: &mut Registrar) -> Result<()> {
        r.function(get("tally.item.total"))
            .function(
                function::<Item, Nothing>("tally.item.one")
                    .kind(Kind::Get)
                    .unowned()
                    .handler(|_: Call<Item>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Nothing, Nothing>("tally.item.hidden")
                    .kind(Kind::Get)
                    .unowned()
                    .internal()
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            )
            .function(picking_list(
                "tally.item.private",
                true,
                picking_screen().action(counting("tally.item.hidden")),
            ))
            .function(picking_list(
                "tally.item.fine",
                true,
                picking_screen().action(counting("tally.item.total")),
            ))
            .function(picking_list(
                "tally.item.gone",
                true,
                picking_screen().action(counting("tally.item.nothing")),
            ))
            .function(picking_list(
                "tally.item.listed",
                true,
                picking_screen().action(counting("tally.item.fine")),
            ))
            .function(picking_list(
                "tally.item.asking",
                true,
                picking_screen().action(counting("tally.item.one")),
            ))
            .function(picking_list(
                "tally.item.inrow",
                true,
                picking_screen()
                    .action(counting("tally.item.total"))
                    .row_actions(["open"]),
            ))
            .function(
                function::<Nothing, Nothing>("tally.item.card")
                    .kind(Kind::Get)
                    .ui(ObjectScreen::new("tally.item.title").action(counting("tally.item.total")))
                    .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
            );
        Ok(())
    }

    module!(TALLY, "tally", [], counting_init);

    #[test]
    fn a_number_on_a_button_is_read_from_a_get_without_params_on_the_toolbar_of_a_list() {
        let listed: Vec<String> = problems(&[&TALLY], &[])
            .into_iter()
            .filter(|problem| {
                problem.contains("action open counts from")
                    || problem.contains("action open shows a number")
            })
            .collect();
        assert_eq!(
            listed,
            [
                "function tally.item.asking: action open counts from tally.item.one, which takes parameters",
                "function tally.item.card: action open shows a number, but the screen is not a list",
                "function tally.item.gone: action open counts from tally.item.nothing, which is not registered",
                "function tally.item.inrow: action open shows a number, but it is not a button of the toolbar",
                "function tally.item.listed: action open counts from tally.item.fine, which is not a get function",
                "function tally.item.private: action open counts from tally.item.hidden, which is internal",
            ]
        );
    }

    fn row_only_init(r: &mut Registrar) -> Result<()> {
        let only = || {
            Action::new("open", ActionRole::Button)
                .screen("rowed.item.total")
                .row_only()
        };
        r.function(get("rowed.item.total"))
            .function(picking_list(
                "rowed.item.inrow",
                true,
                picking_screen().action(only()).row_actions(["open"]),
            ))
            .function(picking_list(
                "rowed.item.loose",
                true,
                picking_screen().action(only()),
            ))
            .function(picking_list(
                "rowed.item.blank",
                true,
                picking_screen()
                    .action(only())
                    .row_actions(["open"])
                    .empty("rowed.item.empty", Some("open")),
            ));
        Ok(())
    }

    module!(ROWED, "rowed", [], row_only_init);

    fn notice_only_init(r: &mut Registrar) -> Result<()> {
        let only = || {
            Action::new("open", ActionRole::Button)
                .screen("hinted.item.total")
                .notice_only()
        };
        r.function(get("hinted.item.total"))
            .function(picking_list(
                "hinted.item.alone",
                true,
                picking_screen().action(only()),
            ))
            .function(picking_list(
                "hinted.item.inrow",
                true,
                picking_screen().action(only()).row_actions(["open"]),
            ))
            .function(picking_list(
                "hinted.item.inert",
                true,
                picking_screen().action(Action::new("open", ActionRole::Button).notice_only()),
            ))
            .function(picking_list(
                "hinted.item.picked",
                true,
                picking_screen().action(only().params([("ids", "$selected")])),
            ))
            .function(picking_list(
                "hinted.item.purge",
                true,
                picking_screen().action(
                    Action::new("open", ActionRole::Delete)
                        .screen("hinted.item.total")
                        .notice_only(),
                ),
            ));
        Ok(())
    }

    module!(HINTED, "hinted", [], notice_only_init);

    #[test]
    fn an_action_offered_only_by_a_notice_stands_nowhere_else_and_does_something() {
        let listed: Vec<String> = problems(&[&HINTED], &[])
            .into_iter()
            .filter(|problem| problem.contains("offered only by a notice"))
            .collect();
        assert_eq!(
            listed,
            [
                "function hinted.item.inert: the action open is offered only by a notice, but it neither calls a function nor opens a screen",
                "function hinted.item.inrow: the action open is offered only by a notice, but it is offered elsewhere too",
                "function hinted.item.picked: the action open is offered only by a notice, but it passes the selected rows",
                "function hinted.item.purge: the action open is offered only by a notice, but its role works on rows",
            ]
        );
    }

    #[test]
    fn an_action_offered_only_in_a_row_must_be_a_row_action() {
        let listed: Vec<String> = problems(&[&ROWED], &[])
            .into_iter()
            .filter(|problem| problem.contains("offered only in a row"))
            .collect();
        assert_eq!(
            listed,
            [
                "function rowed.item.blank: the action open is offered only in a row but is not a row action",
                "function rowed.item.loose: the action open is offered only in a row but is not a row action",
            ]
        );
    }

    #[test]
    fn a_caller_who_may_not_call_the_upload_function_gets_the_field_without_the_attribute() {
        let frozen = freeze(&[&BASE, &VALID], &[&BASE_BUNDLE]).unwrap();
        let registry = frozen.registry();
        let function = registry.function("valid.item.edit").unwrap();
        let attrs = |level: Level| {
            let principal = someone(level);
            let descriptor = Projection::new(registry, &principal).project(function);
            descriptor.params.as_value()["properties"]["pick"]["x-keel"].clone()
        };
        assert_eq!(
            attrs(Level::User),
            json!({ "options": "base.item.options" })
        );
        assert_eq!(
            attrs(Level::Admin),
            json!({ "options": "base.item.options", "upload": "valid.file.put" })
        );
    }

    fn badging_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Nothing, Nothing>("badging.item.total")
                .kind(Kind::Get)
                .level(Level::Admin)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<ListQuery, Page<Item>>("badging.item.list")
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("badging.item.list.title")
                    .column(Column::new("title", ColumnType::Text))
                    .action(
                        Action::new("open", ActionRole::Button)
                            .screen("badging.item.list")
                            .count_from("badging.item.total"),
                    ))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .i18n(
            "en",
            r#"{ "badging": { "item": { "list": { "title": "L" }, "column": { "title": "T" }, "action": { "open": "O" } } } }"#,
        );
        Ok(())
    }

    module!(BADGING, "badging", ["base"], badging_init);

    #[test]
    fn a_caller_who_may_not_call_the_count_function_gets_the_button_without_the_number() {
        let frozen = freeze(&[&BASE, &BADGING], &[&BASE_BUNDLE]).unwrap();
        let registry = frozen.registry();
        let function = registry.function("badging.item.list").unwrap();
        let buttons = |level: Level| {
            let principal = someone(level);
            let descriptor = Projection::new(registry, &principal).project(function);
            descriptor
                .ui
                .unwrap()
                .actions
                .into_iter()
                .map(|action| (action.id, action.count_from))
                .collect::<Vec<_>>()
        };
        assert_eq!(buttons(Level::User), [("open".to_owned(), None)]);
        assert_eq!(
            buttons(Level::Admin),
            [("open".to_owned(), Some("badging.item.total".to_owned()))]
        );
    }

    fn linking_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Nothing, Nothing>("linking.item.open")
                .kind(Kind::Form)
                .level(Level::Admin)
                .key("id")
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Nothing, Nothing>("linking.item.view")
                .kind(Kind::Form)
                .level(Level::User)
                .key("id")
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<ListQuery, Page<Item>>("linking.item.list")
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("linking.item.list.title")
                    .column(
                        Column::new("title", ColumnType::Link)
                            .to("linking.item.view", [("id", "$id")])
                            .to_if("kind == 'a'", "linking.item.open", [("id", "$id")])
                            .plain_if("weight > 5"),
                    )
                    .fixed_if("weight > 9"))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .i18n(
            "en",
            r#"{ "linking": { "item": { "list": { "title": "L" }, "view": { "title": "V" }, "column": { "title": "T" } } } }"#,
        );
        Ok(())
    }

    module!(LINKING, "linking", ["base"], linking_init);

    #[test]
    fn a_link_alternative_whose_screen_the_caller_cannot_call_is_plain_not_the_default_link() {
        let frozen = freeze(&[&BASE, &LINKING], &[&BASE_BUNDLE]).unwrap();
        let registry = frozen.registry();
        let function = registry.function("linking.item.list").unwrap();
        let links = |level: Level| {
            let principal = someone(level);
            let descriptor = Projection::new(registry, &principal).project(function);
            let ui = descriptor.ui.unwrap();
            let column = ui.columns.into_iter().next().unwrap();
            (
                column.to.map(|link| link.screen),
                column
                    .links
                    .into_iter()
                    .map(|link| (link.screen, link.params.len()))
                    .collect::<Vec<_>>(),
                ui.fixed_if.is_some(),
            )
        };
        assert_eq!(
            links(Level::Admin),
            (
                Some("linking.item.view".to_owned()),
                vec![(Some("linking.item.open".to_owned()), 1), (None, 0)],
                true
            )
        );
        assert_eq!(
            links(Level::User),
            (
                Some("linking.item.view".to_owned()),
                vec![(None, 0), (None, 0)],
                true
            )
        );
    }

    fn clashing_init(r: &mut Registrar) -> Result<()> {
        r.menu(MenuNode::new("base/items", "base.item.list"))
            .menu(MenuNode::new("clashing/items", "base.item.list").label("clashing.menu"))
            .i18n(
                "en",
                r#"{ "menu": { "base": "Again" }, "clashing": { "other": "x" } }"#,
            );
        Ok(())
    }

    module!(CLASHING, "clashing", ["base"], clashing_init);

    #[test]
    fn menu_paths_and_dictionary_leaves_are_owned_by_one_module_and_labels_need_en() {
        assert_eq!(
            problems(&[&BASE, &CLASHING], &[&BASE_BUNDLE]),
            [
                "the menu path base/items is registered by both base and clashing",
                "the en dictionaries of module base and module clashing both define menu.base",
                "module clashing: menu node clashing/items names the group clashing, which no enabled product declares",
                "menu node clashing/items: the en dictionary has no entry for clashing.menu",
            ]
        );
    }

    fn viewing_init(r: &mut Registrar) -> Result<()> {
        r.view(
            "viewing.map",
            ViewSpec::new(Level::Reseller)
                .permission("base.item.read")
                .menu(
                    MenuNode::new("base/map", "viewing.map")
                        .label("viewing.map.title")
                        .icon("map"),
                ),
        )
        .view("viewing.health", ViewSpec::new(Level::Admin))
        .i18n("en", r#"{ "viewing": { "map": { "title": "Map" } } }"#);
        Ok(())
    }

    module!(VIEWING, "viewing", ["base"], viewing_init);

    #[test]
    fn a_view_is_frozen_with_its_access_and_its_menu_node_beside_the_functions() {
        let frozen = freeze(&[&BASE, &VIEWING], &[&BASE_BUNDLE]).unwrap();
        let registry = frozen.registry();
        let names: Vec<&str> = registry.views().map(View::name).collect();
        assert_eq!(names, ["viewing.health", "viewing.map"]);
        let map = registry.view("viewing.map").unwrap();
        assert_eq!(map.module(), "viewing");
        assert_eq!(map.access().level, Level::Reseller);
        assert_eq!(map.access().permission.as_deref(), Some("base.item.read"));
        assert!(registry.function("viewing.map").is_none());
        let node = registry
            .menu()
            .iter()
            .find(|node| node.path() == "base/map")
            .unwrap();
        assert_eq!(node.func(), "viewing.map");
        assert!(format!("{registry:?}").contains("\"viewing.map\""));
    }

    fn misviewing_init(r: &mut Registrar) -> Result<()> {
        r.view(
            "misviewing.map",
            ViewSpec::new(Level::User)
                .permission("misviewing.map.open")
                .menu(MenuNode::new("nowhere/map", "misviewing.map")),
        );
        Ok(())
    }

    module!(MISVIEWING, "misviewing", [], misviewing_init);

    #[test]
    fn a_view_needs_a_registered_permission_a_declared_group_and_a_labelled_menu_node() {
        assert_eq!(
            problems(&[&MISVIEWING], &[]),
            [
                "module misviewing: view misviewing.map names the permission misviewing.map.open, which no module registers",
                "module misviewing: menu node nowhere/map names the group nowhere, which no enabled product declares",
                "module misviewing: menu node nowhere/map has no label and misviewing.map has no screen title to use instead",
            ]
        );
    }

    fn contributing_init(r: &mut Registrar) -> Result<()> {
        r.contribute(Widget("contributing")).contribute(3u8);
        Ok(())
    }

    module!(CONTRIBUTING, "contributing", ["base"], contributing_init);

    #[test]
    fn contributions_of_every_module_land_in_one_typed_bag_in_graph_order() {
        let frozen = freeze(&[&CONTRIBUTING, &BASE], &[&BASE_BUNDLE]).unwrap();
        let widgets: Vec<&str> = frozen
            .registry()
            .contributions()
            .of::<Widget>()
            .map(|widget| widget.0)
            .collect();
        assert_eq!(widgets, ["base", "contributing"]);
        assert_eq!(frozen.registry().contributions().of::<u8>().count(), 1);
        assert_eq!(
            frozen
                .registry()
                .contributions()
                .of::<keel_sdk::StatCollector>()
                .count(),
            2
        );
        assert_eq!(
            frozen
                .registry()
                .contributions()
                .of::<keel_sdk::DashboardWidget>()
                .count(),
            1
        );
        assert_eq!(
            frozen
                .registry()
                .contributions()
                .of::<keel_sdk::SettingDef>()
                .count(),
            2
        );
        assert_eq!(frozen.registry().contributions().len(), 8);
    }

    fn twice_init(r: &mut Registrar) -> Result<()> {
        r.function(get("twice.item.get"))
            .function(get("twice.item.get"));
        Ok(())
    }

    module!(TWICE, "twice", [], twice_init);

    fn failing_init(_: &mut Registrar) -> Result<()> {
        Err(KeelError::internal("failing.error.boom"))
    }

    module!(FAILING, "failing", [], failing_init);

    #[test]
    fn init_errors_and_invalid_registrations_name_the_module() {
        let error = Composition::new()
            .module(&FAILING)
            .resolve()
            .unwrap()
            .init()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "module failing: init failed: internal: failing.error.boom"
        );
        let error = Composition::new()
            .module(&TWICE)
            .resolve()
            .unwrap()
            .init()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "module twice: init registered invalid entries:\n  - module twice: function \"twice.item.get\" is registered twice"
        );
        let initialised = Composition::new()
            .module(&BASE)
            .resolve()
            .unwrap()
            .init()
            .unwrap();
        assert_eq!(initialised.graph().ids(), ["keel", "base"]);
        assert!(format!("{initialised:?}").contains("base"));
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Rights {
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.read" })))]
        read: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.write", "beside": "read" })))]
        write: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.change", "beside": "read" })))]
        change: bool,
        #[schemars(extend("x-ui" = json!({ "beside": "read", "caption": "boxed.toggled" })))]
        toggled: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "beside": "read" })))]
        unnamed: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.astray", "beside": "nowhere" })))]
        astray: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.plain", "beside": "note" })))]
        plain: bool,
        note: String,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.chained", "beside": "write" })))]
        chained: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.early", "beside": "later" })))]
        early: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.later" })))]
        later: bool,
        #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "boxed.apart", "beside": "read" })))]
        apart: bool,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(rename_all = "lowercase")]
    enum Flavour {
        Sweet,
        Sour,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Picked {
        #[schemars(extend("x-keel" = json!({ "options": "boxed.item.options" }), "x-ui" = json!({ "control": "select" })))]
        chosen: Vec<String>,
        #[schemars(extend("x-ui" = json!({ "control": "select" })))]
        flavours: Option<Vec<Flavour>>,
        #[schemars(extend("x-ui" = json!({ "control": "select" })))]
        loose: Vec<String>,
        #[schemars(extend("x-keel" = json!({ "options": "boxed.item.options" }), "x-ui" = json!({ "control": "select" })))]
        counted: Vec<i64>,
    }

    fn boxed_init(r: &mut Registrar) -> Result<()> {
        let tags = |key: &str| Column::new(key, ColumnType::Tags);
        r.function(options("boxed.item.options"))
            .function(
                function::<Rights, Nothing>("boxed.item.rights")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .unowned()
                    .ui(Form::new("boxed.item.rights.title")
                        .page(
                            "main",
                            [
                                "read", "write", "change", "toggled", "unnamed", "astray", "plain",
                                "note", "chained", "early", "later",
                            ],
                        )
                        .page("more", ["apart"]))
                    .handler(|_: Call<Rights>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<Picked, Nothing>("boxed.item.pick")
                    .kind(Kind::Form)
                    .level(Level::User)
                    .unowned()
                    .ui(Form::new("boxed.item.pick.title"))
                    .handler(|_: Call<Picked>| async { Ok(Nothing {}) }),
            )
            .function(
                function::<ListQuery, Page<Item>>("boxed.item.list")
                    .kind(Kind::List)
                    .level(Level::User)
                    .unowned()
                    .ui(List::new("boxed.item.list.title")
                        .column(tags("plain"))
                        .column(tags("sorted").sortable())
                        .column(tags("edited").edit("boxed.item.pick"))
                        .column(tags("summed").total(Total::Count))
                        .column(tags("filtered").filter_options(["a"])))
                    .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
            );
        Ok(())
    }

    module!(BOXED, "boxed", [], boxed_init);

    fn boxed_problems(marker: &str) -> Vec<String> {
        problems(&[&BOXED], &[])
            .into_iter()
            .filter(|problem| problem.contains(marker) && !problem.contains("dictionary"))
            .collect()
    }

    #[test]
    fn a_checkbox_stands_beside_an_earlier_checkbox_of_its_page_that_stands_alone() {
        for (field, target, problem) in [
            ("toggled", "read", "it is not a checkbox itself"),
            ("unnamed", "read", "it has no x-ui.caption to be read by"),
            ("astray", "nowhere", "that is not a parameter"),
            ("plain", "note", "that is not a checkbox"),
            (
                "chained",
                "write",
                "that one stands beside another field itself",
            ),
            ("early", "later", "that one is not declared before it"),
            ("apart", "read", "the two are not on one page"),
        ] {
            let found: Vec<String> = boxed_problems(&format!("rights: field {field} names"));
            assert_eq!(
                found,
                [format!(
                    "function boxed.item.rights: field {field} names {target} in x-ui.beside, but {problem}"
                )]
            );
        }
        for field in ["read", "write", "change"] {
            assert_eq!(
                boxed_problems(&format!("rights: field {field} names")),
                Vec::<String>::new()
            );
        }
    }

    #[test]
    fn the_select_control_takes_an_array_of_strings_only_with_options_or_an_enum() {
        assert_eq!(
            boxed_problems("the select control on an array"),
            [
                "function boxed.item.pick: field loose has the select control on an array, but it has neither x-keel.options nor an enum",
                "function boxed.item.pick: field counted has the select control on an array, but its items are not strings",
            ]
        );
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Telling {
        #[schemars(extend("x-ui" = json!({ "notice": true })))]
        lines: Vec<String>,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Told {
        #[schemars(extend("x-ui" = json!({ "notice": true })))]
        lines: Vec<String>,
        #[schemars(extend("x-ui" = json!({ "notice": true })))]
        maybe: Option<Vec<String>>,
        #[schemars(extend("x-ui" = json!({ "notice": true })))]
        single: String,
        #[schemars(extend("x-ui" = json!({ "notice": true })))]
        counts: Vec<i64>,
        nested: Telling,
        rows: Vec<Telling>,
    }

    fn told_init(r: &mut Registrar) -> Result<()> {
        r.function(
            function::<Telling, Told>("told.item.save")
                .kind(Kind::Form)
                .level(Level::User)
                .unowned()
                .ui(Form::new("told.item.save.title"))
                .handler(|_: Call<Telling>| async { Err(KeelError::internal("told.error.boom")) }),
        )
        .function(
            function::<Nothing, Telling>("told.item.get")
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Telling { lines: Vec::new() }) }),
        );
        Ok(())
    }

    module!(TOLD, "told", [], told_init);

    fn told_problems(marker: &str) -> Vec<String> {
        problems(&[&TOLD], &[])
            .into_iter()
            .filter(|problem| problem.contains("x-ui.notice") && problem.contains(marker))
            .collect()
    }

    #[test]
    fn a_parameter_takes_no_notice() {
        assert_eq!(
            told_problems("it is a parameter"),
            ["function told.item.save: field lines has x-ui.notice, but it is a parameter"]
        );
    }

    #[test]
    fn a_result_of_a_kind_that_is_neither_a_form_nor_an_action_takes_no_notice() {
        assert_eq!(
            told_problems("told.item.get"),
            [
                "function told.item.get: field lines has x-ui.notice, but only a form or an action answers with one"
            ]
        );
    }

    #[test]
    fn a_notice_is_an_array_of_strings_outside_any_list() {
        let found = told_problems("told.item.save");
        let refused: Vec<&str> = found
            .iter()
            .map(String::as_str)
            .filter(|problem| !problem.ends_with("it is a parameter"))
            .collect();
        assert_eq!(refused.len(), 3, "{refused:?}");
        for expected in [
            "field single has x-ui.notice, but it is not an array of strings",
            "field counts has x-ui.notice, but it is not an array of strings",
            "field rows.lines has x-ui.notice, but it stands inside a list, which the interface does not read",
        ] {
            assert!(
                refused.iter().any(|problem| problem.ends_with(expected)),
                "{expected}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_column_of_tags_takes_no_sorting_editing_total_or_filter() {
        assert_eq!(
            boxed_problems("holds tags"),
            [
                "function boxed.item.list: column sorted holds tags, which take no sorting",
                "function boxed.item.list: column edited holds tags, which take no editing",
                "function boxed.item.list: column summed holds tags, which take no total",
                "function boxed.item.list: column filtered holds tags, which take no filter",
            ]
        );
    }

    #[derive(Serialize, JsonSchema)]
    struct Shaded {
        bands: ShadedBands,
    }

    #[derive(Serialize, JsonSchema)]
    struct ShadedBands {
        totals: Vec<Item>,
    }

    fn shaded_init(r: &mut Registrar) -> Result<()> {
        let admin = |key: &str| Column::new(key, ColumnType::Text).level(Level::Admin);
        r.function(
            function::<ListQuery, Page<Item>>("shaded.item.list")
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("shaded.item.list.title")
                    .column(admin("title"))
                    .column(Column::new("computed", ColumnType::Text))
                    .column(admin("owner")))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .function(
            function::<Nothing, Shaded>("shaded.item.report")
                .kind(Kind::Report)
                .level(Level::User)
                .unowned()
                .ui(Report::new("shaded.item.report.title").band(
                    Band::new("totals")
                        .column(admin("title"))
                        .column(admin("sum")),
                ))
                .handler(|_: Call<Nothing>| async {
                    Ok(Shaded {
                        bands: ShadedBands { totals: Vec::new() },
                    })
                }),
        );
        Ok(())
    }

    module!(SHADED, "shaded", [], shaded_init);

    #[derive(Serialize, JsonSchema)]
    struct Nestable {
        name: String,
        program: bool,
    }

    fn nested_init(r: &mut Registrar) -> Result<()> {
        let list = |name: &str, field: &str, primary: bool| {
            let column = Column::new("name", ColumnType::Text).nested_from(field);
            function::<ListQuery, Page<Nestable>>(name)
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("nested.item.list.title").column(if primary {
                    column.primary()
                } else {
                    column
                }))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
        };
        r.function(list("nested.item.list", "program", true))
            .function(list("nested.missing.list", "gone", true))
            .function(list("nested.word.list", "name", true))
            .function(list("nested.aside.list", "program", false));
        Ok(())
    }

    module!(NESTED, "nested", [], nested_init);

    #[test]
    fn a_nesting_column_is_the_primary_one_and_names_a_boolean_of_the_row() {
        let found: Vec<String> = problems(&[&NESTED], &[])
            .into_iter()
            .filter(|problem| problem.contains("nested_from"))
            .collect();
        assert_eq!(
            found,
            [
                "function nested.aside.list: column name nests rows by program in nested_from, but it is not the primary column",
                "function nested.missing.list: column name nests rows by gone in nested_from, but the row schema has no member of that name",
                "function nested.word.list: column name nests rows by name in nested_from, but that member of the row is not a boolean",
            ]
        );
    }

    fn worded_init(r: &mut Registrar) -> Result<()> {
        let list = |name: &str, field: &str| {
            let column = Column::new("name", ColumnType::Text);
            function::<ListQuery, Page<Nestable>>(name)
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("worded.item.list.title").column(column.message().words_from(field)))
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) })
        };
        r.function(list("worded.item.list", "program"))
            .function(list("worded.missing.list", "gone"));
        Ok(())
    }

    module!(WORDED, "worded", [], worded_init);

    #[test]
    fn a_column_takes_its_words_from_a_member_of_the_row() {
        let found: Vec<String> = problems(&[&WORDED], &[])
            .into_iter()
            .filter(|problem| problem.contains("words_from"))
            .collect();
        assert_eq!(
            found,
            [
                "function worded.missing.list: column name takes its words from gone in words_from, but the row schema has no member of that name"
            ]
        );
    }

    #[test]
    fn a_column_with_a_level_is_described_by_the_row_schema() {
        let found: Vec<String> = problems(&[&SHADED], &[])
            .into_iter()
            .filter(|problem| problem.contains("row schema"))
            .collect();
        assert_eq!(
            found,
            [
                "module shaded: function shaded.item.list: column owner has a level, but the row schema does not describe it",
                "module shaded: function shaded.item.report: band totals column sum has a level, but the row schema does not describe it",
            ]
        );
    }
}

#[cfg(test)]
mod section_tests {
    use keel_sdk::prelude::*;
    use keel_sdk::system::Backups;
    use keel_sdk::{ConfigSection, Registrar};

    use crate::loader::Composition;
    use crate::loader::Sections;
    use crate::loader::testing::{Captured, module};

    #[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Host {
        socket: String,
    }

    fn host_init(r: &mut Registrar) -> Result<()> {
        r.contribute(ConfigSection::new::<Host>("host"));
        Ok(())
    }

    fn host_again_init(r: &mut Registrar) -> Result<()> {
        r.contribute(ConfigSection::new::<Host>("host"));
        Ok(())
    }

    module!(HOST, "host", [], host_init);
    module!(HOST_AGAIN, "host_again", [], host_again_init);

    #[test]
    fn a_claimed_section_is_parsed_into_the_services_and_an_unclaimed_key_is_logged() {
        let captured = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish();
        let frozen = tracing::subscriber::with_default(subscriber, || {
            Composition::new()
                .module(&HOST)
                .sections(Sections::new(
                    "/etc/keel/config.yaml",
                    [
                        ("host".to_owned(), json!({ "socket": "/tmp/agent.sock" })),
                        ("plugins".to_owned(), json!({ "dir": "/tmp" })),
                    ]
                    .into_iter()
                    .collect(),
                ))
                .resolve()
                .expect("the composition resolves")
                .init()
                .expect("init registers")
                .freeze()
                .expect("the sections freeze")
        });
        let host = frozen
            .registry()
            .services()
            .get::<Host>()
            .expect("the section is a service");
        assert_eq!(host.socket, "/tmp/agent.sock");
        let logged = captured.text();
        assert!(logged.contains("WARN"), "{logged}");
        assert!(logged.contains("section=\"plugins\""), "{logged}");
        assert!(logged.contains("/etc/keel/config.yaml"), "{logged}");
        assert!(!logged.contains("section=\"host\""), "{logged}");

        let absent = Composition::new()
            .module(&HOST)
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect("an absent section is the default");
        assert_eq!(
            *absent.registry().services().get::<Host>().expect("a Host"),
            Host::default()
        );
    }

    #[test]
    fn a_section_claimed_twice_and_one_of_the_wrong_shape_are_freeze_problems() {
        let twice = Composition::new()
            .module(&HOST)
            .module(&HOST_AGAIN)
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect_err("two claims fail");
        let listed: Vec<String> = twice.problems().iter().map(ToString::to_string).collect();
        assert_eq!(
            listed,
            ["the section host of config.yaml is claimed by both host and host_again"]
        );
        let wrong = Composition::new()
            .module(&HOST)
            .section("host", json!({ "socket": 7 }))
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect_err("a wrong shape fails");
        let listed: Vec<String> = wrong.problems().iter().map(ToString::to_string).collect();
        assert_eq!(listed.len(), 1);
        assert!(
            listed[0].starts_with(
                "module host: the section host of config.yaml does not fit at host.socket: "
            ),
            "{}",
            listed[0]
        );
    }

    fn zones_init(r: &mut Registrar) -> Result<()> {
        r.contribute(BackupSource::new("zones.files", |_| async { Ok(()) }));
        Ok(())
    }

    fn zones_again_init(r: &mut Registrar) -> Result<()> {
        r.contribute(BackupSource::new("zones.files", |_| async { Ok(()) }))
            .contribute(BackupSource::new("other.files", |_| async { Ok(()) }));
        Ok(())
    }

    fn forgetful_init(r: &mut Registrar) -> Result<()> {
        r.contribute(
            BackupSource::new("zones.state", |_| async { Ok(()) })
                .forget("zones", "digest")
                .forget("zones_zone", "loaded_at")
                .forget("zones_zone\"; --", "digest")
                .forget("zonesx_zone", "digest")
                .forget("keel_kv", "value"),
        );
        Ok(())
    }

    module!(ZONES, "zones", [], zones_init);
    module!(ZONES_AGAIN, "zones_again", [], zones_again_init);
    module!(FORGETFUL, "zones", [], forgetful_init);

    #[test]
    fn a_backup_source_forgets_columns_of_its_own_tables_by_plain_names_only() {
        let refused = Composition::new()
            .module(&FORGETFUL)
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect_err("foreign tables and odd names fail");
        let listed: Vec<String> = refused.problems().iter().map(ToString::to_string).collect();
        assert_eq!(
            listed,
            [
                "module zones: the backup source zones.state forgets zones_zone\"; --.digest, which is not a lowercase ascii name",
                "module zones: the backup source zones.state forgets a column of zonesx_zone, which does not carry the module prefix",
                "module zones: the backup source zones.state forgets a column of keel_kv, which does not carry the module prefix",
            ]
        );
    }

    #[test]
    fn a_backup_source_carries_its_module_prefix_and_is_contributed_once() {
        let alone = Composition::new()
            .module(&ZONES)
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect("one source freezes");
        assert!(
            alone.registry().services().get::<dyn Backups>().is_some(),
            "the kernel provides the backups service"
        );
        assert_eq!(
            alone
                .registry()
                .contributions()
                .of::<BackupSource>()
                .map(BackupSource::name)
                .collect::<Vec<_>>(),
            ["zones.files"]
        );
        let twice = Composition::new()
            .module(&ZONES)
            .module(&ZONES_AGAIN)
            .resolve()
            .expect("the composition resolves")
            .init()
            .expect("init registers")
            .freeze()
            .expect_err("a foreign prefix and a second claim fail");
        let listed: Vec<String> = twice.problems().iter().map(ToString::to_string).collect();
        assert_eq!(
            listed,
            [
                "module zones_again: the backup source zones.files does not carry the module prefix",
                "the backup source zones.files is contributed by both zones and zones_again",
                "module zones_again: the backup source other.files does not carry the module prefix",
            ]
        );
    }
}

fn dereferenced<'a>(schema: &'a Value, defs: Option<&'a Value>) -> Option<&'a Value> {
    const DEPTH: usize = 8;
    let mut current = schema;
    for _ in 0..DEPTH {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            return Some(current);
        };
        current = reference
            .strip_prefix("#/$defs/")
            .and_then(|name| defs.and_then(|defs| defs.get(name)))?;
    }
    None
}

fn has_plain_type(schema: &Value, defs: Option<&Value>, wanted: &str) -> bool {
    dereferenced(schema, defs)
        .and_then(|schema| schema.get("type"))
        .and_then(Value::as_str)
        == Some(wanted)
}

fn has_type(schema: &Value, wanted: &str) -> bool {
    let names: &[&str] = if wanted == "a number" {
        &["number", "integer"]
    } else {
        &["string"]
    };
    match schema.get("type") {
        Some(Value::String(name)) => names.contains(&name.as_str()),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .any(|name| names.contains(&name)),
        _ => false,
    }
}

fn list_problem(kind: Kind, ui: &ScreenUi) -> Option<&'static str> {
    if kind != Kind::List {
        Some("the screen is not a list")
    } else if ui.layout == Some(Layout::Tree) {
        Some("the list is a tree")
    } else {
        None
    }
}

fn takes(function: &Function, param: &str) -> bool {
    function.scoped_by(param) || property_names(&function.descriptor.params).contains(param)
}

fn admits_scope(params: &Schema, name: &str) -> bool {
    let params = params.as_value();
    let defs = params.get("$defs");
    let Some(scope) = params
        .get("properties")
        .and_then(|properties| properties.get("scope"))
        .and_then(|scope| dereferenced(scope, defs))
    else {
        return false;
    };
    let named = scope
        .get("properties")
        .is_some_and(|properties| properties.get(name).is_some());
    let open = scope
        .get("additionalProperties")
        .is_some_and(|rest| rest != &Value::Bool(false));
    named || open
}

fn opens_to_callers(action: &Access, screen: &Access) -> bool {
    action.level >= screen.level
        && (action.level >= Level::Admin
            || screen.permission.is_none()
            || screen.permission == action.permission)
}

fn takes_parameters(params: &Schema) -> bool {
    params
        .as_object()
        .and_then(|schema| schema.get("required"))
        .and_then(Value::as_array)
        .is_some_and(|required| !required.is_empty())
}
