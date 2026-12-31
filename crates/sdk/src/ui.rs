use std::collections::{BTreeMap, BTreeSet};

use keel_types::expr::ParseError;
use keel_types::ui::{
    Action as WireAction, AfterAction, Band as WireBand, Chart as WireChart, ChartType,
    Column as WireColumn, ColumnFilter, ColumnType, Confirm, ConfirmDetails, Empty, ExportFormat,
    FieldUi, InlineEdit, Layout, Link, NoteTone, PageNote, Paging, ScreenPage, ScreenResult,
    ScreenUi, Tone, Total,
};
use keel_types::ui::{ColumnLink, HUE_MAX, HUE_MIN};
use keel_types::{Access, Expr, Level, MemberAccess};
use serde_json::{Map, Value};

use crate::registrar::MenuNode;

const RESERVED_SCOPE: &str = "search";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiDef {
    screen: ScreenUi,
    conditions: Vec<ConditionSource>,
    links: Vec<LinkSource>,
    mistakes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct LinkSource {
    column: String,
    when: String,
    screen: Option<String>,
    params: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionSource {
    pub target: ConditionTarget,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConditionTarget {
    Page(String),
    Note(String, NoteSlot),
    Field(String, FieldCondition),
    Action(String),
    Link(String, usize),
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteSlot {
    Before,
    After(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldCondition {
    ShowIf,
    RequiredIf,
    ReadonlyIf,
}

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error("{target}: {source_text:?} does not parse: {error}")]
    Condition {
        target: String,
        source_text: String,
        #[source]
        error: ParseError,
    },
    #[error("{target}: {source_text:?} refers to an unknown field {field:?}")]
    UnknownField {
        target: String,
        source_text: String,
        field: String,
    },
    #[error(
        "{target}: {source_text:?} refers to an unknown variable {variable:?}; the variables allowed here are {allowed}"
    )]
    UnknownVariable {
        target: String,
        source_text: String,
        variable: String,
        allowed: &'static str,
    },
    #[error("{target}: {source_text:?} has no {target_kind} to attach to")]
    Detached {
        target: String,
        source_text: String,
        target_kind: &'static str,
    },
    #[error("{0}")]
    Misuse(String),
}

impl std::fmt::Display for ConditionTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConditionTarget::Page(id) => write!(f, "page {id}"),
            ConditionTarget::Note(id, NoteSlot::Before) => write!(f, "page {id} note"),
            ConditionTarget::Note(id, NoteSlot::After(index)) => {
                write!(f, "page {id} note_after {index}")
            }
            ConditionTarget::Field(name, slot) => write!(f, "field {name} {slot}"),
            ConditionTarget::Action(id) => write!(f, "action {id}"),
            ConditionTarget::Link(column, index) => write!(f, "column {column} link {index}"),
            ConditionTarget::Fixed => f.write_str("fixed_if"),
        }
    }
}

impl std::fmt::Display for FieldCondition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FieldCondition::ShowIf => "show_if",
            FieldCondition::RequiredIf => "required_if",
            FieldCondition::ReadonlyIf => "readonly_if",
        })
    }
}

impl UiDef {
    pub(crate) fn compiled(screen: ScreenUi) -> Self {
        Self {
            screen,
            conditions: Vec::new(),
            links: Vec::new(),
            mistakes: Vec::new(),
        }
    }

    pub fn screen(&self) -> &ScreenUi {
        &self.screen
    }

    pub fn conditions(&self) -> &[ConditionSource] {
        &self.conditions
    }

    pub fn field_names(&self) -> BTreeSet<String> {
        let mut names: BTreeSet<String> = self
            .screen
            .pages
            .iter()
            .flat_map(|page| page.fields.iter().cloned())
            .collect();
        names.extend(self.screen.fields.keys().cloned());
        names.extend(self.screen.multi.iter().cloned());
        names.extend(self.screen.search.iter().cloned());
        names
    }

    pub fn column_keys(&self) -> BTreeSet<String> {
        self.screen
            .columns
            .iter()
            .map(|column| column.key.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn compile(&self, known: &BTreeSet<String>) -> Result<ScreenUi, UiError> {
        self.compile_in(known, &BTreeSet::new())
    }

    pub(crate) fn compile_in(
        &self,
        known: &BTreeSet<String>,
        row_fields: &BTreeSet<String>,
    ) -> Result<ScreenUi, UiError> {
        if let Some(mistake) = self.mistakes.first() {
            return Err(UiError::Misuse(mistake.clone()));
        }
        check_scope(&self.screen.scope)?;
        check_pinned(&self.screen)?;
        check_unless(&self.screen)?;
        let mut screen = self.screen.clone();
        let row_known: BTreeSet<String> = known.union(row_fields).cloned().collect();
        for source in &self.links {
            let target = ConditionTarget::Link(
                source.column.clone(),
                screen
                    .columns
                    .iter()
                    .find(|column| column.key == source.column)
                    .map_or(0, |column| column.links.len()),
            );
            let label = target.to_string();
            let when = Expr::parse(&source.when).map_err(|error| UiError::Condition {
                target: label.clone(),
                source_text: source.when.clone(),
                error,
            })?;
            let column = screen
                .columns
                .iter_mut()
                .find(|column| column.key == source.column)
                .ok_or_else(|| UiError::Detached {
                    target: label,
                    source_text: source.when.clone(),
                    target_kind: "column",
                })?;
            column.links.push(ColumnLink {
                when,
                screen: source.screen.clone(),
                params: source.params.clone(),
            });
        }
        for action in &screen.actions {
            for (key, value) in &action.params {
                check_token(
                    &format!("action {} param {key}", action.id),
                    value,
                    ACTION_VARIABLES,
                    |token| {
                        token == SELECTED_TOKEN
                            || row_token(token, row_fields)
                            || screen_token(token)
                    },
                )?;
            }
        }
        for column in &screen.columns {
            if let Some(link) = &column.to {
                for (key, value) in &link.params {
                    check_token(
                        &format!("column {} link param {key}", column.key),
                        value,
                        LINK_VARIABLES,
                        |token| link_token(token, row_fields),
                    )?;
                }
            }
            for (index, link) in column.links.iter().enumerate() {
                for (key, value) in &link.params {
                    check_token(
                        &format!("column {} link {index} param {key}", column.key),
                        value,
                        LINK_VARIABLES,
                        |token| link_token(token, row_fields),
                    )?;
                }
            }
        }
        if let Some(link) = &screen.detail {
            let keyed = screen.layout == Some(Layout::MasterDetail);
            let allowed = if keyed {
                DETAIL_VARIABLES
            } else {
                LINK_VARIABLES
            };
            for (key, value) in &link.params {
                check_token(&format!("detail param {key}"), value, allowed, |token| {
                    if keyed {
                        token == "$id" || linked_screen_token(token)
                    } else {
                        link_token(token, row_fields)
                    }
                })?;
            }
        }
        for (target, expr) in attached(&screen) {
            let source_text = serde_json::to_string(expr).unwrap_or_default();
            check(
                scope_of(&target, known, &row_known),
                &target.to_string(),
                &source_text,
                expr,
            )?;
        }
        for condition in &self.conditions {
            let target = condition.target.to_string();
            let expr = Expr::parse(&condition.source).map_err(|error| UiError::Condition {
                target: target.clone(),
                source_text: condition.source.clone(),
                error,
            })?;
            check(
                scope_of(&condition.target, known, &row_known),
                &target,
                &condition.source,
                &expr,
            )?;
            attach(&mut screen, &condition.target, expr).map_err(|target_kind| {
                UiError::Detached {
                    target: target.clone(),
                    source_text: condition.source.clone(),
                    target_kind,
                }
            })?;
        }
        Ok(screen)
    }

    fn condition(&mut self, target: ConditionTarget, source: &str) {
        self.conditions.push(ConditionSource {
            target,
            source: source.to_owned(),
        });
    }

    fn push_action(&mut self, action: Action) {
        if let Some(source) = action.hidden_if {
            let target = ConditionTarget::Action(action.inner.id.clone());
            self.condition(target, &source);
        }
        self.screen.actions.push(action.inner);
    }
}

fn check_scope(names: &[String]) -> Result<(), UiError> {
    let mut seen = BTreeSet::new();
    for name in names {
        let mistake = if name.trim().is_empty() {
            "the scope of the list has an empty name".to_owned()
        } else if name == RESERVED_SCOPE {
            format!("the scope of the list names {name}, which is the search text of the list")
        } else if !seen.insert(name) {
            format!("the scope of the list names {name} twice")
        } else {
            continue;
        };
        return Err(UiError::Misuse(mistake));
    }
    Ok(())
}

fn check_pinned(screen: &ScreenUi) -> Result<(), UiError> {
    let banded = screen.bands.iter().flat_map(|band| &band.columns);
    match screen
        .columns
        .iter()
        .chain(banded)
        .find(|column| column.pinned.is_some() && column.filter.is_none())
    {
        Some(column) => Err(UiError::Misuse(format!(
            "column {} is pinned but has no filter",
            column.key
        ))),
        None => Ok(()),
    }
}

fn check_unless(screen: &ScreenUi) -> Result<(), UiError> {
    let banded = screen.bands.iter().flat_map(|band| &band.columns);
    for column in screen.columns.iter().chain(banded) {
        if let Some(param) = column.filter.as_ref().and_then(ColumnFilter::unless)
            && !screen.scope.iter().any(|name| name == param)
        {
            return Err(UiError::Misuse(format!(
                "the filter of column {} gives way to {param}, which the scope of the list does not name",
                column.key
            )));
        }
    }
    Ok(())
}

fn check(
    known: &BTreeSet<String>,
    target: &str,
    source_text: &str,
    expr: &Expr,
) -> Result<(), UiError> {
    for variable in variables(expr) {
        if variable.starts_with('$') {
            if !is_system_variable(variable) {
                return Err(UiError::UnknownVariable {
                    target: target.to_owned(),
                    source_text: source_text.to_owned(),
                    variable: variable.to_owned(),
                    allowed: CONDITION_VARIABLES,
                });
            }
        } else if !known.contains(variable) {
            return Err(UiError::UnknownField {
                target: target.to_owned(),
                source_text: source_text.to_owned(),
                field: variable.to_owned(),
            });
        }
    }
    Ok(())
}

fn scope_of<'a>(
    target: &ConditionTarget,
    known: &'a BTreeSet<String>,
    row_known: &'a BTreeSet<String>,
) -> &'a BTreeSet<String> {
    match target {
        ConditionTarget::Action(_) | ConditionTarget::Link(..) | ConditionTarget::Fixed => {
            row_known
        }
        ConditionTarget::Page(_) | ConditionTarget::Note(..) | ConditionTarget::Field(..) => known,
    }
}

fn attached(screen: &ScreenUi) -> Vec<(ConditionTarget, &Expr)> {
    let mut found = Vec::new();
    for column in &screen.columns {
        for (index, link) in column.links.iter().enumerate() {
            found.push((ConditionTarget::Link(column.key.clone(), index), &link.when));
        }
    }
    if let Some(expr) = &screen.fixed_if {
        found.push((ConditionTarget::Fixed, expr));
    }
    for page in &screen.pages {
        if let Some(expr) = &page.show_if {
            found.push((ConditionTarget::Page(page.id.clone()), expr));
        }
        let notes = page.note.iter().map(|note| (NoteSlot::Before, note)).chain(
            page.note_after
                .iter()
                .enumerate()
                .map(|(index, note)| (NoteSlot::After(index), note)),
        );
        for (slot, note) in notes {
            if let Some(expr) = &note.show_if {
                found.push((ConditionTarget::Note(page.id.clone(), slot), expr));
            }
        }
    }
    for (name, field) in &screen.fields {
        for (slot, expr) in [
            (FieldCondition::ShowIf, &field.show_if),
            (FieldCondition::RequiredIf, &field.required_if),
            (FieldCondition::ReadonlyIf, &field.readonly_if),
        ] {
            if let Some(expr) = expr {
                found.push((ConditionTarget::Field(name.clone(), slot), expr));
            }
        }
    }
    for action in &screen.actions {
        if let Some(expr) = &action.hidden_if {
            found.push((ConditionTarget::Action(action.id.clone()), expr));
        }
    }
    found
}

fn attach(screen: &mut ScreenUi, target: &ConditionTarget, expr: Expr) -> Result<(), &'static str> {
    match target {
        ConditionTarget::Page(id) => {
            let page = screen
                .pages
                .iter_mut()
                .find(|page| &page.id == id)
                .ok_or("page")?;
            page.show_if = Some(expr);
        }
        ConditionTarget::Note(id, slot) => {
            let page = screen
                .pages
                .iter_mut()
                .find(|page| &page.id == id)
                .ok_or("page")?;
            let note = match slot {
                NoteSlot::Before => page.note.as_mut(),
                NoteSlot::After(index) => page.note_after.get_mut(*index),
            };
            note.ok_or("note")?.show_if = Some(expr);
        }
        ConditionTarget::Field(name, slot) => {
            let field = screen.fields.entry(name.clone()).or_default();
            match slot {
                FieldCondition::ShowIf => field.show_if = Some(expr),
                FieldCondition::RequiredIf => field.required_if = Some(expr),
                FieldCondition::ReadonlyIf => field.readonly_if = Some(expr),
            }
        }
        ConditionTarget::Action(id) => {
            let action = screen
                .actions
                .iter_mut()
                .find(|action| &action.id == id)
                .ok_or("action")?;
            action.hidden_if = Some(expr);
        }
        ConditionTarget::Link(..) => return Err("link"),
        ConditionTarget::Fixed => screen.fixed_if = Some(expr),
    }
    Ok(())
}

pub fn variables(expr: &Expr) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    collect(expr, &mut found);
    found
}

fn collect<'a>(expr: &'a Expr, into: &mut BTreeSet<&'a str>) {
    match expr {
        Expr::Eq(variable, _)
        | Expr::Ne(variable, _)
        | Expr::Gt(variable, _)
        | Expr::Lt(variable, _)
        | Expr::In(variable, _)
        | Expr::Matches(variable, _)
        | Expr::Truthy(variable)
        | Expr::Empty(variable) => {
            into.insert(root_segment(variable));
        }
        Expr::And(items) | Expr::Or(items) => items.iter().for_each(|item| collect(item, into)),
        Expr::Not(inner) => collect(inner, into),
    }
}

fn is_system_variable(variable: &str) -> bool {
    match variable {
        "$mode" | "$principal.level" => true,
        _ => variable
            .strip_prefix("$screen.params.")
            .is_some_and(|name| !name.is_empty()),
    }
}

const CONDITION_VARIABLES: &str = "$mode, $principal.level and $screen.params.<name>";
pub const SELECTED_TOKEN: &str = "$selected";

const ACTION_VARIABLES: &str = "$id, $selected, $<row field> and $screen.params.<name>";
const LINK_VARIABLES: &str = "$id, $<row field>, $screen.params.<name> and $screen.params.<name>?";
const DETAIL_VARIABLES: &str = "$id, $screen.params.<name> and $screen.params.<name>?";

fn check_token(
    target: &str,
    value: &Value,
    allowed: &'static str,
    admits: impl Fn(&str) -> bool,
) -> Result<(), UiError> {
    let Some(text) = value.as_str() else {
        return Ok(());
    };
    if text.starts_with('$') && !admits(text) {
        return Err(UiError::UnknownVariable {
            target: target.to_owned(),
            source_text: text.to_owned(),
            variable: text.to_owned(),
            allowed,
        });
    }
    Ok(())
}

fn row_token(token: &str, row_fields: &BTreeSet<String>) -> bool {
    token == "$id"
        || token
            .strip_prefix('$')
            .is_some_and(|name| row_fields.contains(name))
}

fn link_token(token: &str, row_fields: &BTreeSet<String>) -> bool {
    token != SELECTED_TOKEN && (row_token(token, row_fields) || linked_screen_token(token))
}

fn linked_screen_token(token: &str) -> bool {
    screen_token(token.strip_suffix('?').unwrap_or(token))
}

fn screen_token(token: &str) -> bool {
    token
        .strip_prefix("$screen.params.")
        .is_some_and(|name| !name.is_empty() && !name.ends_with('?'))
}

fn root_segment(variable: &str) -> &str {
    if variable.starts_with('$') {
        variable
    } else {
        variable.split('.').next().unwrap_or(variable)
    }
}

fn plain_note(text: &str) -> PageNote {
    PageNote {
        text: text.to_owned(),
        command: None,
        download: None,
        download_label: None,
        tone: None,
        show_if: None,
    }
}

#[derive(Clone, Debug)]
pub struct Form {
    def: UiDef,
    cursor: Cursor,
    note: Option<NoteSlot>,
}

#[derive(Clone, Debug)]
enum Cursor {
    Nothing,
    Page(String),
    Field(String),
}

impl Form {
    pub fn new(title: &str) -> Self {
        Self {
            def: UiDef {
                screen: ScreenUi {
                    title: title.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
            cursor: Cursor::Nothing,
            note: None,
        }
    }

    pub fn read(mut self, func: &str) -> Self {
        self.def.screen.read = Some(func.to_owned());
        self
    }

    pub fn page<I, S>(mut self, id: &str, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.pages.push(ScreenPage {
            id: id.to_owned(),
            fields: fields.into_iter().map(Into::into).collect(),
            show_if: None,
            validate: None,
            note: None,
            note_after: Vec::new(),
            hint: None,
            hint_from: None,
            notes_from: None,
        });
        self.cursor = Cursor::Page(id.to_owned());
        self.note = None;
        self
    }

    pub fn hint(mut self, key: &str) -> Self {
        match self.page_mut() {
            Some(page) => page.hint = Some(key.to_owned()),
            None => self
                .def
                .mistakes
                .push(format!("hint({key:?}) follows no page")),
        }
        self
    }

    pub fn hint_from(mut self, member: &str) -> Self {
        match self.page_mut() {
            Some(page) => page.hint_from = Some(member.to_owned()),
            None => self
                .def
                .mistakes
                .push(format!("hint_from({member:?}) follows no page")),
        }
        self
    }

    pub fn notes_from(mut self, member: &str) -> Self {
        match self.page_mut() {
            Some(page) => page.notes_from = Some(member.to_owned()),
            None => self
                .def
                .mistakes
                .push(format!("notes_from({member:?}) follows no page")),
        }
        self
    }

    pub fn submit(mut self, key: &str) -> Self {
        self.def.screen.submit = Some(key.to_owned());
        self
    }

    pub fn submit_icon(mut self, name: &str) -> Self {
        self.def.screen.submit_icon = Some(name.to_owned());
        self
    }

    pub fn validate(mut self, func: &str) -> Self {
        match &self.cursor {
            Cursor::Page(id) => {
                let id = id.clone();
                if let Some(page) = self.def.screen.pages.iter_mut().find(|page| page.id == id) {
                    page.validate = Some(func.to_owned());
                }
            }
            _ => self
                .def
                .mistakes
                .push(format!("validate({func:?}) follows no page")),
        }
        self
    }

    pub fn note(mut self, text: &str) -> Self {
        match self.page_mut() {
            Some(page) => {
                page.note = Some(plain_note(text));
                let target = ConditionTarget::Note(page.id.clone(), NoteSlot::Before);
                self.def
                    .conditions
                    .retain(|condition| condition.target != target);
                self.note = Some(NoteSlot::Before);
            }
            None => self
                .def
                .mistakes
                .push(format!("note({text:?}) follows no page")),
        }
        self
    }

    pub fn note_after(mut self, text: &str) -> Self {
        match self.page_mut() {
            Some(page) => {
                page.note_after.push(plain_note(text));
                let index = page.note_after.len() - 1;
                self.note = Some(NoteSlot::After(index));
            }
            None => self
                .def
                .mistakes
                .push(format!("note_after({text:?}) follows no page")),
        }
        self
    }

    pub fn note_command(mut self, command: &str) -> Self {
        match self.note_mut() {
            Some(note) => note.command = Some(command.to_owned()),
            None => self
                .def
                .mistakes
                .push(format!("note_command({command:?}) follows no note")),
        }
        self
    }

    pub fn note_download(mut self, func: &str, label: &str) -> Self {
        match self.note_mut() {
            Some(note) => {
                note.download = Some(func.to_owned());
                note.download_label = Some(label.to_owned());
            }
            None => self
                .def
                .mistakes
                .push(format!("note_download({func:?}) follows no note")),
        }
        self
    }

    pub fn note_tone(mut self, tone: NoteTone) -> Self {
        match self.note_mut() {
            Some(note) => note.tone = Some(tone),
            None => self
                .def
                .mistakes
                .push(format!("note_tone({tone:?}) follows no note")),
        }
        self
    }

    pub fn note_if(mut self, source: &str) -> Self {
        match (&self.cursor, self.note) {
            (Cursor::Page(id), Some(slot)) => {
                let target = ConditionTarget::Note(id.clone(), slot);
                self.def.condition(target, source);
            }
            _ => self
                .def
                .mistakes
                .push(format!("note_if({source:?}) follows no note")),
        }
        self
    }

    fn note_mut(&mut self) -> Option<&mut PageNote> {
        let slot = self.note?;
        let page = self.page_mut()?;
        match slot {
            NoteSlot::Before => page.note.as_mut(),
            NoteSlot::After(index) => page.note_after.get_mut(index),
        }
    }

    fn page_mut(&mut self) -> Option<&mut ScreenPage> {
        let Cursor::Page(id) = &self.cursor else {
            return None;
        };
        self.def.screen.pages.iter_mut().find(|page| &page.id == id)
    }

    pub fn field(mut self, name: &str) -> Self {
        self.def.screen.fields.entry(name.to_owned()).or_default();
        self.cursor = Cursor::Field(name.to_owned());
        self
    }

    pub fn show_if(mut self, source: &str) -> Self {
        match &self.cursor {
            Cursor::Page(id) => {
                let target = ConditionTarget::Page(id.clone());
                self.def.condition(target, source);
            }
            Cursor::Field(name) => {
                let target = ConditionTarget::Field(name.clone(), FieldCondition::ShowIf);
                self.def.condition(target, source);
            }
            Cursor::Nothing => self.def.mistakes.push(format!(
                "show_if({source:?}) follows neither a page nor a field"
            )),
        }
        self
    }

    pub fn required_if(self, source: &str) -> Self {
        self.field_condition(FieldCondition::RequiredIf, source)
    }

    pub fn readonly_if(self, source: &str) -> Self {
        self.field_condition(FieldCondition::ReadonlyIf, source)
    }

    fn field_condition(mut self, slot: FieldCondition, source: &str) -> Self {
        match &self.cursor {
            Cursor::Field(name) => {
                let target = ConditionTarget::Field(name.clone(), slot);
                self.def.condition(target, source);
            }
            _ => self
                .def
                .mistakes
                .push(format!("{slot}({source:?}) follows no field")),
        }
        self
    }

    pub fn recompute(mut self, func: &str) -> Self {
        match &self.cursor {
            Cursor::Field(name) => {
                let name = name.clone();
                self.def.screen.fields.entry(name).or_default().recompute = Some(func.to_owned());
            }
            _ => self
                .def
                .mistakes
                .push(format!("recompute({func:?}) follows no field")),
        }
        self
    }

    pub fn multi<I, S>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.multi = fields.into_iter().map(Into::into).collect();
        self
    }

    pub fn result(mut self, result: ScreenResult) -> Self {
        self.def.screen.result = Some(result);
        self
    }
}

impl From<Form> for UiDef {
    fn from(form: Form) -> Self {
        let mut def = form.def;
        def.screen
            .fields
            .retain(|_, field| *field != FieldUi::default());
        def
    }
}

#[derive(Clone, Debug)]
pub struct ActionScreen {
    def: UiDef,
}

impl ActionScreen {
    pub fn new(title: &str) -> Self {
        Self {
            def: UiDef {
                screen: ScreenUi {
                    title: title.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    pub fn result(mut self, result: ScreenResult) -> Self {
        self.def.screen.result = Some(result);
        self
    }

    pub fn after(mut self, func: &str) -> Self {
        self.def.screen.after = Some(AfterAction {
            function: func.to_owned(),
        });
        self
    }
}

impl From<ActionScreen> for UiDef {
    fn from(action: ActionScreen) -> Self {
        action.def
    }
}

#[derive(Clone, Debug)]
pub struct ObjectScreen {
    def: UiDef,
}

impl ObjectScreen {
    pub fn new(title: &str) -> Self {
        Self {
            def: UiDef {
                screen: ScreenUi {
                    title: title.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    pub fn action(mut self, action: Action) -> Self {
        self.def.push_action(action);
        self
    }

    pub fn invalidate_on<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.invalidate_on = patterns.into_iter().map(Into::into).collect();
        self
    }

    pub fn after(mut self, func: &str) -> Self {
        self.def.screen.after = Some(AfterAction {
            function: func.to_owned(),
        });
        self
    }
}

impl From<ObjectScreen> for UiDef {
    fn from(object: ObjectScreen) -> Self {
        object.def
    }
}

#[derive(Clone, Debug)]
pub struct List {
    def: UiDef,
}

impl List {
    pub fn new(title: &str) -> Self {
        Self {
            def: UiDef {
                screen: ScreenUi {
                    title: title.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    pub fn search<I, S>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.search = fields.into_iter().map(Into::into).collect();
        self
    }

    pub fn scope<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.scope = names.into_iter().map(Into::into).collect();
        self
    }

    pub fn column(mut self, column: Column) -> Self {
        let column = column.settled();
        self.def.screen.columns.push(column.inner);
        self.def.links.extend(column.links);
        self.def.mistakes.extend(column.mistakes);
        self
    }

    pub fn fixed_if(mut self, source: &str) -> Self {
        self.def.condition(ConditionTarget::Fixed, source);
        self
    }

    pub fn action(mut self, action: Action) -> Self {
        self.def.push_action(action);
        self
    }

    pub fn row_actions<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.row_actions = ids.into_iter().map(Into::into).collect();
        self
    }

    pub fn empty(mut self, title: &str, action: Option<&str>) -> Self {
        self.def.screen.empty = Some(Empty {
            title: title.to_owned(),
            action: action.map(str::to_owned),
        });
        self
    }

    pub fn invalidate_on<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.def.screen.invalidate_on = patterns.into_iter().map(Into::into).collect();
        self
    }

    pub fn continuous(mut self) -> Self {
        self.def.screen.paging = Some(Paging::Scroll);
        self
    }

    pub fn tree(mut self, parent: &str) -> Self {
        self.def.screen.layout = Some(Layout::Tree);
        self.def.screen.parent = Some(parent.to_owned());
        self
    }

    pub fn master_detail<'a, I>(mut self, screen: &str, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.def.screen.layout = Some(Layout::MasterDetail);
        self.detail(screen, params)
    }

    pub fn aside<'a, I>(self, screen: &str, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.detail(screen, params)
    }

    fn detail<'a, I>(mut self, screen: &str, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        if self.def.screen.detail.is_some() {
            self.def.mistakes.push(format!(
                "detail {screen:?} follows another: a list takes one aside or master_detail"
            ));
        }
        self.def.screen.detail = Some(Link {
            screen: screen.to_owned(),
            params: string_map(params),
        });
        self
    }
}

impl From<List> for UiDef {
    fn from(list: List) -> Self {
        list.def
    }
}

#[derive(Clone, Debug)]
pub struct Report {
    def: UiDef,
}

impl Report {
    pub fn new(title: &str) -> Self {
        Self {
            def: UiDef {
                screen: ScreenUi {
                    title: title.to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    pub fn band(mut self, band: Band) -> Self {
        if !band.links.is_empty() {
            self.def.mistakes.push(format!(
                "band {} has link alternatives, which only a list column carries",
                band.inner.id
            ));
        }
        self.def.mistakes.extend(band.mistakes);
        self.def.screen.bands.push(band.inner);
        self
    }

    pub fn chart(mut self, chart: Chart) -> Self {
        self.def.screen.charts.push(chart.inner);
        self
    }
}

impl From<Report> for UiDef {
    fn from(report: Report) -> Self {
        report.def
    }
}

#[derive(Clone, Debug)]
pub struct Band {
    inner: WireBand,
    links: Vec<LinkSource>,
    mistakes: Vec<String>,
}

impl Band {
    pub fn new(id: &str) -> Self {
        Self {
            links: Vec::new(),
            mistakes: Vec::new(),
            inner: WireBand {
                id: id.to_owned(),
                columns: Vec::new(),
                formats: Vec::new(),
            },
        }
    }

    pub fn column(mut self, column: Column) -> Self {
        let column = column.settled();
        self.inner.columns.push(column.inner);
        self.links.extend(column.links);
        self.mistakes.extend(column.mistakes);
        self
    }

    pub fn formats<I>(mut self, formats: I) -> Self
    where
        I: IntoIterator<Item = ExportFormat>,
    {
        self.inner.formats = formats.into_iter().collect();
        self
    }
}

#[derive(Clone, Debug)]
pub struct Chart {
    inner: WireChart,
}

impl Chart {
    pub fn new(id: &str, kind: ChartType, series: &str) -> Self {
        Self {
            inner: WireChart {
                id: id.to_owned(),
                kind,
                series: series.to_owned(),
                params: Map::new(),
            },
        }
    }

    pub fn params<'a, I>(mut self, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.inner.params = string_map(params);
        self
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    inner: WireColumn,
    unless: Option<String>,
    links: Vec<LinkSource>,
    mistakes: Vec<String>,
}

impl Column {
    pub fn new(key: &str, kind: ColumnType) -> Self {
        Self {
            unless: None,
            links: Vec::new(),
            mistakes: Vec::new(),
            inner: WireColumn {
                key: key.to_owned(),
                kind,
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
            },
        }
    }

    pub fn to<'a, I>(mut self, screen: &str, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.inner.to = Some(Link {
            screen: screen.to_owned(),
            params: string_map(params),
        });
        self
    }

    pub fn to_if<'a, I>(mut self, condition: &str, screen: &str, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.links.push(LinkSource {
            column: self.inner.key.clone(),
            when: condition.to_owned(),
            screen: Some(screen.to_owned()),
            params: string_map(params),
        });
        self
    }

    pub fn plain_if(mut self, condition: &str) -> Self {
        self.links.push(LinkSource {
            column: self.inner.key.clone(),
            when: condition.to_owned(),
            screen: None,
            params: Map::new(),
        });
        self
    }

    pub fn hues<'a, I>(mut self, hues: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, u8)>,
    {
        if self.inner.kind != ColumnType::Tag {
            self.mistakes.push(format!(
                "column {} has hues but is not a tag column",
                self.inner.key
            ));
        }
        let mut map = BTreeMap::new();
        for (value, hue) in hues {
            if !(HUE_MIN..=HUE_MAX).contains(&hue) {
                self.mistakes.push(format!(
                    "column {} gives {value:?} hue {hue}, outside {HUE_MIN} to {HUE_MAX}",
                    self.inner.key
                ));
            }
            map.insert(value.to_owned(), hue);
        }
        self.inner.hues = Some(map);
        self
    }

    pub fn relative(mut self) -> Self {
        if self.inner.kind != ColumnType::Datetime {
            self.mistakes.push(format!(
                "column {} is relative but is not a datetime column",
                self.inner.key
            ));
        }
        self.inner.relative = true;
        self
    }

    pub fn message(mut self) -> Self {
        if !matches!(self.inner.kind, ColumnType::Text | ColumnType::Link) {
            self.mistakes.push(format!(
                "column {} is a message but is not a text or link column",
                self.inner.key
            ));
        }
        self.inner.message = true;
        self
    }

    pub fn icon_from(mut self, field: &str) -> Self {
        if !matches!(self.inner.kind, ColumnType::Text | ColumnType::Link) {
            self.mistakes.push(format!(
                "column {} takes an icon from the row but is not a text or link column",
                self.inner.key
            ));
        }
        self.inner.icon_from = Some(field.to_owned());
        self
    }

    pub fn words_from(mut self, field: &str) -> Self {
        self.inner.words_from = Some(field.to_owned());
        self
    }

    pub fn nested_from(mut self, field: &str) -> Self {
        if !matches!(self.inner.kind, ColumnType::Text | ColumnType::Link) {
            self.mistakes.push(format!(
                "column {} nests rows but is not a text or link column",
                self.inner.key
            ));
        }
        self.inner.nested_from = Some(field.to_owned());
        self
    }

    pub fn empty_text(mut self, key: &str) -> Self {
        if !matches!(
            self.inner.kind,
            ColumnType::Text | ColumnType::Date | ColumnType::Datetime
        ) {
            self.mistakes.push(format!(
                "column {} has a word for an empty value but is not a text, date or datetime column",
                self.inner.key
            ));
        }
        self.inner.empty_text = Some(key.to_owned());
        self
    }

    pub fn component(mut self, key: &str) -> Self {
        self.inner.component = Some(key.to_owned());
        self
    }

    pub fn beside(mut self) -> Self {
        if !matches!(self.inner.kind, ColumnType::Status | ColumnType::Tag) {
            self.mistakes.push(format!(
                "column {} stands beside the name but is not a status or tag column",
                self.inner.key
            ));
        }
        self.inner.beside = true;
        self
    }

    pub fn under(mut self) -> Self {
        if self.inner.kind != ColumnType::Text {
            self.mistakes.push(format!(
                "column {} stands under the name but is not a text column",
                self.inner.key
            ));
        }
        self.inner.under = true;
        self
    }

    pub fn text_from(mut self, field: &str) -> Self {
        if self.inner.kind != ColumnType::Status {
            self.mistakes.push(format!(
                "column {} takes its word from the row but is not a status column",
                self.inner.key
            ));
        }
        self.inner.text_from = Some(field.to_owned());
        self
    }

    pub fn sortable(mut self) -> Self {
        self.inner.sortable = true;
        self
    }

    pub fn primary(mut self) -> Self {
        self.inner.primary = true;
        self
    }

    pub fn total(mut self, total: Total) -> Self {
        self.inner.total = Some(total);
        self
    }

    pub fn map<'a, I>(mut self, tones: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, Tone)>,
    {
        self.inner.map = Some(
            tones
                .into_iter()
                .map(|(value, tone)| (value.to_owned(), tone))
                .collect::<BTreeMap<_, _>>(),
        );
        self
    }

    pub fn filter_options<I, S>(mut self, options: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.inner.filter = Some(ColumnFilter::Options {
            options: options.into_iter().map(Into::into).collect(),
            unless: None,
        });
        self
    }

    pub fn filter_remote(mut self, func: &str) -> Self {
        self.inner.filter = Some(ColumnFilter::Remote {
            remote: func.to_owned(),
            unless: None,
        });
        self
    }

    pub fn filter_unless(mut self, param: &str) -> Self {
        self.unless = Some(param.to_owned());
        self
    }

    fn settled(mut self) -> Self {
        if self.inner.words_from.is_some() && !self.inner.message {
            self.mistakes.push(format!(
                "column {} takes its words from the row but is not a message",
                self.inner.key
            ));
        }
        let Some(param) = self.unless.take() else {
            return self;
        };
        match &mut self.inner.filter {
            Some(ColumnFilter::Options { unless, .. } | ColumnFilter::Remote { unless, .. }) => {
                *unless = Some(param);
            }
            None => self.mistakes.push(format!(
                "column {} names {param} for its filter but has no filter",
                self.inner.key
            )),
        }
        self
    }

    pub fn pinned(mut self, empty: &str) -> Self {
        self.inner.pinned = Some(empty.to_owned());
        self
    }

    pub fn edit(mut self, func: &str) -> Self {
        self.inner.edit = Some(InlineEdit {
            function: func.to_owned(),
        });
        self
    }

    pub fn level(mut self, level: Level) -> Self {
        self.inner.access.get_or_insert_with(Default::default).level = Some(level);
        self
    }

    pub fn permission(mut self, permission: &str) -> Self {
        self.inner
            .access
            .get_or_insert_with(MemberAccess::default)
            .permission = Some(permission.to_owned());
        self
    }
}

#[derive(Clone, Debug)]
pub struct Action {
    inner: WireAction,
    hidden_if: Option<String>,
}

impl Action {
    pub fn new(id: &str, role: keel_types::ActionRole) -> Self {
        Self {
            inner: WireAction {
                id: id.to_owned(),
                role,
                screen: None,
                function: None,
                icon: None,
                default: false,
                params: Map::new(),
                confirm: None,
                hidden_if: None,
                formats: Vec::new(),
                disabled: None,
                count_from: None,
                row_only: false,
                notice_only: false,
                label: None,
            },
            hidden_if: None,
        }
    }

    pub fn screen(mut self, screen: &str) -> Self {
        self.inner.screen = Some(screen.to_owned());
        self
    }

    pub fn function(mut self, func: &str) -> Self {
        self.inner.function = Some(func.to_owned());
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.inner.icon = Some(icon.to_owned());
        self
    }

    pub fn default(mut self) -> Self {
        self.inner.default = true;
        self
    }

    pub fn params<'a, I>(mut self, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.inner.params = string_map(params);
        self
    }

    pub fn count_from(mut self, func: &str) -> Self {
        self.inner.count_from = Some(func.to_owned());
        self
    }

    pub fn row_only(mut self) -> Self {
        self.inner.row_only = true;
        self
    }

    pub fn notice_only(mut self) -> Self {
        self.inner.notice_only = true;
        self
    }

    pub fn label(mut self, key: &str) -> Self {
        self.inner.label = Some(key.to_owned());
        self
    }

    pub fn confirm(mut self) -> Self {
        self.inner.confirm = Some(Confirm::Simple(true));
        self
    }

    pub fn confirm_with(mut self, details: ConfirmDetails) -> Self {
        self.inner.confirm = Some(Confirm::Detailed(details));
        self
    }

    pub fn hidden_if(mut self, source: &str) -> Self {
        self.hidden_if = Some(source.to_owned());
        self
    }

    pub fn formats<I>(mut self, formats: I) -> Self
    where
        I: IntoIterator<Item = ExportFormat>,
    {
        self.inner.formats = formats.into_iter().collect();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewSpec {
    pub access: Access,
    pub menu: Option<MenuNode>,
}

impl ViewSpec {
    pub fn new(level: Level) -> Self {
        Self {
            access: Access {
                level,
                permission: None,
            },
            menu: None,
        }
    }

    pub fn permission(mut self, key: &str) -> Self {
        self.access.permission = Some(key.to_owned());
        self
    }

    pub fn menu(mut self, node: MenuNode) -> Self {
        self.menu = Some(node);
        self
    }
}

fn string_map<'a, I>(pairs: I) -> Map<String, Value>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Value::String(value.to_owned())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_types::{ActionRole, ConfirmInput};
    use serde_json::json;

    fn known<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
        names.into_iter().map(str::to_owned).collect()
    }

    fn zone_edit() -> UiDef {
        Form::new("dns.zone.edit.title")
            .read("dns.zone.get")
            .page("main", ["name", "kind", "ttl", "account"])
            .page("transfer", ["master_ips", "tsig_key"])
            .show_if("kind == 'slave'")
            .field("name")
            .readonly_if("$mode == 'edit'")
            .field("master_ips")
            .required_if("kind == 'slave'")
            .field("ttl")
            .recompute("dns.zone.recompute")
            .multi(["ttl"])
            .into()
    }

    #[test]
    fn a_report_carries_its_bands_and_charts_in_order() {
        let def: UiDef = Report::new("dns.report.zones.title")
            .band(
                Band::new("accounts")
                    .column(Column::new("accountId", ColumnType::Text).primary())
                    .column(Column::new("zones", ColumnType::Number).total(Total::Sum))
                    .formats([ExportFormat::Csv, ExportFormat::Json]),
            )
            .chart(
                Chart::new("zones", ChartType::Line, "stats.series")
                    .params([("key", "dns.zones"), ("resolution", "day")]),
            )
            .chart(Chart::new("share", ChartType::Pie, "dns.report.share"))
            .into();
        let screen = def.compile(&BTreeSet::new()).expect("compiles");
        assert_eq!(
            serde_json::to_value(&screen).expect("json"),
            json!({
                "title": "dns.report.zones.title",
                "bands": [{
                    "id": "accounts",
                    "columns": [
                        { "key": "accountId", "type": "text", "primary": true },
                        { "key": "zones", "type": "number", "total": "sum" }
                    ],
                    "formats": ["csv", "json"]
                }],
                "charts": [
                    {
                        "id": "zones",
                        "type": "line",
                        "series": "stats.series",
                        "params": { "key": "dns.zones", "resolution": "day" }
                    },
                    { "id": "share", "type": "pie", "series": "dns.report.share" }
                ]
            })
        );
    }

    #[test]
    fn a_list_takes_the_tree_or_the_master_detail_layout() {
        let tree: UiDef = List::new("keel.account.list.title")
            .column(Column::new("parentId", ColumnType::Text))
            .tree("parentId")
            .into();
        assert_eq!(
            serde_json::to_value(tree.compile(&BTreeSet::new()).expect("compiles")).expect("json"),
            json!({
                "title": "keel.account.list.title",
                "columns": [{ "key": "parentId", "type": "text" }],
                "layout": "tree",
                "parent": "parentId"
            })
        );
        let split: UiDef = List::new("dns.zone.list.title")
            .master_detail("dns.record.list", [("zone_id", "$id")])
            .into();
        assert_eq!(
            serde_json::to_value(split.compile(&BTreeSet::new()).expect("compiles")).expect("json"),
            json!({
                "title": "dns.zone.list.title",
                "layout": "master-detail",
                "detail": { "screen": "dns.record.list", "params": { "zone_id": "$id" } }
            })
        );
    }

    #[test]
    fn a_list_opens_its_rows_beside_itself_without_a_layout() {
        let beside: UiDef = List::new("dns.zone.list.title")
            .aside("dns.zone.get", [("id", "$id")])
            .into();
        assert_eq!(
            serde_json::to_value(beside.compile(&BTreeSet::new()).expect("compiles"))
                .expect("json"),
            json!({
                "title": "dns.zone.list.title",
                "detail": { "screen": "dns.zone.get", "params": { "id": "$id" } }
            })
        );
    }

    #[test]
    fn a_list_takes_one_detail() {
        let list = || List::new("t");
        for twice in [
            list().aside("m.r.get", []).master_detail("m.r.list", []),
            list().master_detail("m.r.list", []).aside("m.r.get", []),
        ] {
            let def: UiDef = twice.into();
            assert!(matches!(
                def.compile(&BTreeSet::new()),
                Err(UiError::Misuse(_))
            ));
        }
    }

    #[test]
    fn form_conditions_are_kept_as_sources_until_compiled() {
        let def = zone_edit();
        assert_eq!(
            def.conditions(),
            &[
                ConditionSource {
                    target: ConditionTarget::Page("transfer".into()),
                    source: "kind == 'slave'".into()
                },
                ConditionSource {
                    target: ConditionTarget::Field("name".into(), FieldCondition::ReadonlyIf),
                    source: "$mode == 'edit'".into()
                },
                ConditionSource {
                    target: ConditionTarget::Field("master_ips".into(), FieldCondition::RequiredIf),
                    source: "kind == 'slave'".into()
                },
            ]
        );
        assert!(def.screen().pages[1].show_if.is_none());
        assert_eq!(
            def.field_names(),
            known(["name", "kind", "ttl", "account", "master_ips", "tsig_key"])
        );
    }

    #[test]
    fn a_compiled_form_carries_the_ast_of_every_condition() {
        let def = zone_edit();
        let screen = def
            .compile(&known([
                "id",
                "name",
                "kind",
                "ttl",
                "account",
                "master_ips",
                "tsig_key",
            ]))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&screen).unwrap(),
            json!({
                "title": "dns.zone.edit.title",
                "read": "dns.zone.get",
                "pages": [
                    { "id": "main", "fields": ["name", "kind", "ttl", "account"] },
                    { "id": "transfer", "fields": ["master_ips", "tsig_key"], "show_if": { "eq": ["kind", "slave"] } }
                ],
                "fields": {
                    "master_ips": { "required_if": { "eq": ["kind", "slave"] } },
                    "name": { "readonly_if": { "eq": ["$mode", "edit"] } },
                    "ttl": { "recompute": "dns.zone.recompute" }
                },
                "multi": ["ttl"]
            })
        );
    }

    #[test]
    fn a_condition_naming_an_unknown_field_fails_to_compile() {
        let error = zone_edit()
            .compile(&known(["name", "ttl", "account", "master_ips", "tsig_key"]))
            .unwrap_err();
        match error {
            UiError::UnknownField { field, target, .. } => {
                assert_eq!(field, "kind");
                assert_eq!(target, "page transfer");
            }
            other => panic!("{other}"),
        }
    }

    #[test]
    fn a_condition_that_does_not_parse_fails_to_compile() {
        let def: UiDef = Form::new("t").page("p", ["a"]).show_if("a ==").into();
        assert!(matches!(
            def.compile(&known(["a"])),
            Err(UiError::Condition { .. })
        ));
    }

    #[test]
    fn a_condition_without_a_target_is_a_misuse() {
        let def: UiDef = Form::new("t").readonly_if("a").into();
        assert!(matches!(
            def.compile(&known(["a"])),
            Err(UiError::Misuse(_))
        ));
        let def: UiDef = Form::new("t").show_if("a").into();
        assert!(matches!(
            def.compile(&known(["a"])),
            Err(UiError::Misuse(_))
        ));
        let def: UiDef = Form::new("t").recompute("f").into();
        assert!(matches!(def.compile(&known([])), Err(UiError::Misuse(_))));
        let def: UiDef = Form::new("t").validate("f").into();
        assert!(matches!(def.compile(&known([])), Err(UiError::Misuse(_))));
    }

    #[test]
    fn nested_field_paths_are_checked_by_their_root() {
        let def: UiDef = Form::new("t").page("p", ["a"]).show_if("a.b").into();
        assert!(def.compile(&known(["a"])).is_ok());
        assert!(matches!(
            def.compile(&known([])),
            Err(UiError::UnknownField { field, .. }) if field == "a"
        ));
    }

    #[test]
    fn system_variables_come_from_a_closed_set() {
        let def: UiDef = Form::new("t")
            .page("p", ["a"])
            .show_if(
                "$mode == 'edit' && $principal.level in ['admin'] && $screen.params.zone_id == 'x'",
            )
            .into();
        assert!(def.compile(&known([])).is_ok());
        for source in [
            "$modee == 'edit'",
            "$principal.role == 'x'",
            "$principal",
            "$screen.params",
            "$screen.zone_id == 'x'",
            "$other",
        ] {
            let def: UiDef = Form::new("t").page("p", ["a"]).show_if(source).into();
            let error = def.compile(&known(["a"])).unwrap_err();
            match error {
                UiError::UnknownVariable {
                    variable, target, ..
                } => {
                    assert_eq!(variable, source.split(' ').next().unwrap());
                    assert_eq!(target, "page p");
                }
                other => panic!("{source}: {other}"),
            }
        }
    }

    #[test]
    fn a_list_condition_may_name_a_row_field() {
        let list = |action: &str, fixed: &str, link: &str| -> UiDef {
            List::new("t")
                .column(
                    Column::new("name", ColumnType::Text)
                        .to_if(link, "m.r.list", [("id", "$id")])
                        .plain_if(link),
                )
                .action(
                    Action::new("edit", ActionRole::Edit)
                        .screen("m.e.edit")
                        .hidden_if(action),
                )
                .fixed_if(fixed)
                .into()
        };
        let def = list("received", "received", "received");
        let row = known(["id", "name", "received"]);
        let screen = def.compile_in(&def.column_keys(), &row).unwrap();
        assert!(screen.fixed_if.is_some());
        assert!(screen.actions[0].hidden_if.is_some());
        assert_eq!(screen.columns[0].links.len(), 2);
        for (def, target) in [
            (list("ghost", "received", "received"), "action edit"),
            (list("received", "ghost", "received"), "fixed_if"),
            (list("received", "received", "ghost"), "column name link 0"),
        ] {
            match def.compile_in(&def.column_keys(), &row).unwrap_err() {
                UiError::UnknownField {
                    field, target: at, ..
                } => {
                    assert_eq!(field, "ghost");
                    assert_eq!(at, target);
                }
                other => panic!("{target}: {other}"),
            }
        }
        let form: UiDef = Form::new("t").page("p", ["a"]).show_if("received").into();
        assert!(matches!(
            form.compile_in(&known(["a"]), &row),
            Err(UiError::UnknownField { field, .. }) if field == "received"
        ));
    }

    #[test]
    fn link_alternatives_keep_their_order_and_a_refused_param_names_its_link() {
        let list = |value: &str| -> UiDef {
            List::new("t")
                .column(
                    Column::new("name", ColumnType::Text)
                        .to("m.a.list", [("id", "$id")])
                        .to_if("kind == 'x'", "m.b.list", [("id", value)])
                        .plain_if("kind == 'y'"),
                )
                .column(Column::new("kind", ColumnType::Text))
                .into()
        };
        let def = list("$id");
        let screen = def.compile(&def.column_keys()).unwrap();
        let links = &screen.columns[0].links;
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].screen.as_deref(), Some("m.b.list"));
        assert_eq!(links[0].when, Expr::parse("kind == 'x'").unwrap());
        assert_eq!(links[1].screen, None);
        assert!(links[1].params.is_empty());
        assert_eq!(screen.columns[1].links.len(), 0);
        let def = list("$name");
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::UnknownVariable { target, .. }) if target == "column name link 0 param id"
        ));
    }

    #[test]
    fn a_hue_outside_one_to_ten_fails_registration() {
        let tags = |hues: [(&str, u8); 2]| -> UiDef {
            List::new("t")
                .column(Column::new("type", ColumnType::Tag).hues(hues))
                .into()
        };
        let def = tags([("A", 1), ("other", 10)]);
        let screen = def.compile(&def.column_keys()).unwrap();
        assert_eq!(screen.columns[0].hues.as_ref().unwrap()["other"], 10);
        for hues in [[("A", 0), ("B", 1)], [("A", 1), ("B", 11)]] {
            let def = tags(hues);
            assert!(matches!(
                def.compile(&def.column_keys()),
                Err(UiError::Misuse(message)) if message.contains("outside 1 to 10")
            ));
        }
        let def: UiDef = List::new("t")
            .column(Column::new("type", ColumnType::Text).hues([("A", 1)]))
            .into();
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::Misuse(message)) if message.contains("not a tag column")
        ));
    }

    #[test]
    fn a_message_column_must_hold_text() {
        let def: UiDef = List::new("t")
            .column(Column::new("error", ColumnType::Text).message())
            .column(Column::new("function", ColumnType::Link).message())
            .column(Column::new("name", ColumnType::Text))
            .into();
        let screen = def.compile(&def.column_keys()).unwrap();
        assert!(screen.columns[0].message);
        assert!(screen.columns[1].message);
        assert!(!screen.columns[2].message);
        for kind in [ColumnType::Status, ColumnType::Tag] {
            let def: UiDef = List::new("t")
                .column(Column::new("error", kind).message())
                .into();
            assert!(matches!(
                def.compile(&def.column_keys()),
                Err(UiError::Misuse(message)) if message.contains("not a text or link column")
            ));
        }
    }

    #[test]
    fn a_message_column_takes_its_words_from_the_row_and_no_other_column_does() {
        let list = |column: Column| -> UiDef { List::new("t").column(column).into() };
        let function = || Column::new("function", ColumnType::Link).words_from("title");
        let def = list(function().message());
        let screen = def.compile(&def.column_keys()).expect("admitted");
        assert_eq!(screen.columns[0].words_from.as_deref(), Some("title"));
        let def = list(function());
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::Misuse(message)) if message.contains("is not a message")
        ));
    }

    #[test]
    fn the_row_icon_the_empty_word_and_the_row_only_action_reach_the_screen_and_come_back() {
        let def: UiDef = List::new("t")
            .column(Column::new("name", ColumnType::Text).icon_from("icon"))
            .column(Column::new("seen", ColumnType::Datetime).empty_text("m.r.never"))
            .action(
                Action::new("on", ActionRole::Button)
                    .function("m.r.on")
                    .row_only(),
            )
            .row_actions(["on"])
            .into();
        let screen = def.compile(&def.column_keys()).expect("admitted");
        let wire = serde_json::to_value(&screen).unwrap();
        assert_eq!(
            wire,
            json!({
                "title": "t",
                "columns": [
                    { "key": "name", "type": "text", "icon_from": "icon" },
                    { "key": "seen", "type": "datetime", "empty_text": "m.r.never" }
                ],
                "actions": [{ "id": "on", "role": "button", "function": "m.r.on", "row_only": true }],
                "row_actions": ["on"]
            })
        );
        assert_eq!(serde_json::from_value::<ScreenUi>(wire).unwrap(), screen);
    }

    #[test]
    fn a_row_icon_and_an_empty_word_are_refused_on_a_column_of_another_kind() {
        let refusal = |column: Column| -> String {
            let def: UiDef = List::new("t").column(column).into();
            match def.compile(&def.column_keys()) {
                Err(UiError::Misuse(message)) => message,
                other => panic!("{other:?}"),
            }
        };
        for kind in [ColumnType::Text, ColumnType::Link] {
            let def: UiDef = List::new("t")
                .column(Column::new("name", kind).icon_from("icon"))
                .into();
            assert!(def.compile(&def.column_keys()).is_ok(), "{kind:?}");
        }
        for kind in [ColumnType::Text, ColumnType::Date, ColumnType::Datetime] {
            let def: UiDef = List::new("t")
                .column(Column::new("seen", kind).empty_text("m.r.never"))
                .into();
            assert!(def.compile(&def.column_keys()).is_ok(), "{kind:?}");
        }
        for kind in [ColumnType::Status, ColumnType::Datetime] {
            let message = refusal(Column::new("name", kind).icon_from("icon"));
            assert!(message.contains("not a text or link column"), "{message}");
        }
        for kind in [ColumnType::Link, ColumnType::Number] {
            let message = refusal(Column::new("seen", kind).empty_text("m.r.never"));
            assert!(
                message.contains("not a text, date or datetime column"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_text_or_link_column_nests_rows_by_a_field_and_no_other_kind_does() {
        let list = |kind| -> UiDef {
            List::new("t")
                .column(Column::new("name", kind).nested_from("program"))
                .into()
        };
        for kind in [ColumnType::Text, ColumnType::Link] {
            let def = list(kind);
            let screen = def.compile(&def.column_keys()).expect("admitted");
            assert_eq!(screen.columns[0].nested_from.as_deref(), Some("program"));
        }
        let def = list(ColumnType::Status);
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::Misuse(message)) if message.contains("nests rows but is not a text or link column")
        ));
    }

    #[test]
    fn a_column_stands_beside_or_under_the_name_and_takes_its_word_only_with_a_fitting_type() {
        let state = |kind| Column::new("state", kind).component("m.e");
        let def: UiDef = List::new("t")
            .column(state(ColumnType::Status).beside().text_from("stateText"))
            .column(Column::new("kind", ColumnType::Tag).beside())
            .column(Column::new("value", ColumnType::Text).under())
            .into();
        let screen = def.compile(&def.column_keys()).unwrap();
        assert_eq!(screen.columns[0].component.as_deref(), Some("m.e"));
        assert!(screen.columns[0].beside);
        assert_eq!(screen.columns[0].text_from.as_deref(), Some("stateText"));
        assert!(screen.columns[1].beside);
        assert!(screen.columns[2].under);
        for (column, mistake) in [
            (
                state(ColumnType::Text).beside(),
                "column state stands beside the name but is not a status or tag column",
            ),
            (
                state(ColumnType::Tag).under(),
                "column state stands under the name but is not a text column",
            ),
            (
                state(ColumnType::Text).text_from("stateText"),
                "column state takes its word from the row but is not a status column",
            ),
        ] {
            let def: UiDef = List::new("t").column(column).into();
            let refused = def.compile(&def.column_keys()).unwrap_err().to_string();
            assert!(refused.contains(mistake), "{refused}");
        }
    }

    #[test]
    fn the_scope_of_a_list_is_a_set_of_names_without_an_empty_or_the_reserved_one() {
        let compiled = |names: &[&str]| {
            let def: UiDef = List::new("t").scope(names.iter().copied()).into();
            let built = def.compile(&def.column_keys());
            let given = UiDef::compiled(def.screen().clone()).compile(&BTreeSet::new());
            assert_eq!(built.is_ok(), given.is_ok());
            built
        };
        assert_eq!(
            compiled(&["cluster", "server"]).unwrap().scope,
            ["cluster", "server"]
        );
        for (names, mistake) in [
            (&["cluster", " "][..], "an empty name"),
            (&["cluster", "cluster"][..], "names cluster twice"),
            (&["search"][..], "names search"),
        ] {
            assert!(matches!(
                compiled(names),
                Err(UiError::Misuse(message)) if message.contains(mistake)
            ));
        }
    }

    #[test]
    fn a_relative_column_must_hold_moments() {
        let def: UiDef = List::new("t")
            .column(Column::new("seen", ColumnType::Datetime).relative())
            .into();
        let screen = def.compile(&def.column_keys()).unwrap();
        assert!(screen.columns[0].relative);
        for kind in [ColumnType::Date, ColumnType::Text, ColumnType::Number] {
            let def: UiDef = List::new("t")
                .column(Column::new("seen", kind).relative())
                .into();
            assert!(matches!(
                def.compile(&def.column_keys()),
                Err(UiError::Misuse(message)) if message.contains("not a datetime column")
            ));
        }
    }

    #[test]
    fn a_pinned_column_must_have_a_filter_in_whatever_order_the_two_are_declared() {
        let pinned = || Column::new("place", ColumnType::Text).pinned("m.r.anywhere");
        for column in [
            pinned().filter_remote("m.places"),
            Column::new("place", ColumnType::Text)
                .filter_options(["a"])
                .pinned("m.r.anywhere"),
        ] {
            let def: UiDef = List::new("t").column(column).into();
            let screen = def.compile(&def.column_keys()).unwrap();
            assert_eq!(screen.columns[0].pinned.as_deref(), Some("m.r.anywhere"));
        }
        let def: UiDef = List::new("t").column(pinned()).into();
        for def in [UiDef::compiled(def.screen().clone()), def] {
            assert!(matches!(
                def.compile(&def.column_keys()),
                Err(UiError::Misuse(message)) if message.contains("is pinned but has no filter")
            ));
        }
    }

    #[test]
    fn a_filter_gives_way_only_to_a_name_in_the_scope_of_its_list() {
        let place = || Column::new("place", ColumnType::Text).filter_unless("cluster");
        let list = |column: Column| List::new("t").column(column);
        for column in [
            place().filter_remote("m.places").pinned("m.r.anywhere"),
            place().filter_options(["a"]),
        ] {
            let def: UiDef = list(column).scope(["cluster"]).into();
            let screen = def.compile(&def.column_keys()).unwrap();
            let filter = screen.columns[0].filter.as_ref().unwrap();
            assert_eq!(filter.unless(), Some("cluster"));
        }
        let def: UiDef = list(place().filter_remote("m.places"))
            .scope(["server"])
            .into();
        for def in [UiDef::compiled(def.screen().clone()), def] {
            assert!(matches!(
                def.compile(&def.column_keys()),
                Err(UiError::Misuse(message)) if message.contains("gives way to cluster")
            ));
        }
        let def: UiDef = list(place()).scope(["cluster"]).into();
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::Misuse(message)) if message.contains("but has no filter")
        ));
    }

    #[test]
    fn action_params_take_the_row_id_a_row_field_or_a_screen_param() {
        let list = |value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Text))
                .action(
                    Action::new("records", ActionRole::Child)
                        .screen("m.r.list")
                        .params([("zone", value)]),
                )
                .into()
        };
        let row = known(["id", "name", "siteId"]);
        for value in [
            "$id",
            "$screen.params.zone_id",
            "$siteId",
            "$name",
            "literal",
        ] {
            let def = list(value);
            assert!(def.compile_in(&def.column_keys(), &row).is_ok(), "{value}");
        }
        for value in ["$foo", "$screen.params.", "$scope.x", "$siteid", "$"] {
            let def = list(value);
            match def.compile_in(&def.column_keys(), &row).unwrap_err() {
                UiError::UnknownVariable {
                    variable, target, ..
                } => {
                    assert_eq!(variable, value);
                    assert_eq!(target, "action records param zone");
                }
                other => panic!("{value}: {other}"),
            }
        }
        let def = list("$siteId");
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::UnknownVariable { .. })
        ));
    }

    #[test]
    fn a_screen_param_is_taken_by_a_screen_action_and_by_a_function_action() {
        let list = |action: Action, value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Text))
                .action(action.params([("zone", value)]))
                .into()
        };
        let actions = [
            (
                "open",
                Action::new("open", ActionRole::Child).screen("m.r.list"),
            ),
            (
                "run",
                Action::new("run", ActionRole::Button).function("m.r.run"),
            ),
            (
                "get",
                Action::new("get", ActionRole::Download).function("m.r.get"),
            ),
        ];
        for (id, action) in actions {
            let def = list(action.clone(), "$screen.params.zone_id");
            assert!(def.compile(&def.column_keys()).is_ok(), "{id}");
            for value in [
                "$screen.params.",
                "$screen.params",
                "$screen.params.zone_id?",
                "$scope.x",
                "$mode",
            ] {
                let def = list(action.clone(), value);
                match def.compile(&def.column_keys()) {
                    Err(error @ UiError::UnknownVariable { .. }) => {
                        let text = error.to_string();
                        assert!(text.contains(&format!("action {id} param zone")), "{text}");
                        assert!(text.contains("$screen.params.<name>"), "{text}");
                    }
                    other => panic!("{value}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_button_takes_the_selected_rows_and_names_where_its_number_comes_from() {
        let def: UiDef = List::new("t")
            .column(Column::new("name", ColumnType::Text))
            .action(
                Action::new("take", ActionRole::Button)
                    .screen("m.r.take")
                    .params([("names", "$selected")])
                    .count_from("m.r.count"),
            )
            .into();
        let screen = def.compile(&def.column_keys()).expect("admitted");
        assert_eq!(
            serde_json::to_value(&screen.actions[0]).unwrap(),
            json!({
                "id": "take",
                "role": "button",
                "screen": "m.r.take",
                "params": { "names": "$selected" },
                "count_from": "m.r.count"
            })
        );
    }

    #[test]
    fn a_link_and_an_aside_take_a_row_field_and_a_master_detail_does_not() {
        let to = |value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Link).to("m.r.edit", [("id", value)]))
                .into()
        };
        let to_if = |value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Link).to_if(
                    "name == 'a'",
                    "m.r.edit",
                    [("id", value)],
                ))
                .into()
        };
        let detail = |value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Text))
                .master_detail("m.r.list", [("zone_id", value)])
                .into()
        };
        let aside = |value: &str| -> UiDef {
            List::new("t")
                .column(Column::new("name", ColumnType::Text))
                .aside("m.r.get", [("id", value)])
                .into()
        };
        let row = known(["id", "name", "object", "selected"]);
        let makers: [&dyn Fn(&str) -> UiDef; 4] = [&to, &to_if, &detail, &aside];
        for (make, takes_fields) in makers.into_iter().zip([true, true, false, true]) {
            for (value, admitted) in [
                ("$id", true),
                ("literal", true),
                ("$screen.params.cluster", true),
                ("$screen.params.cluster?", true),
                ("$object", takes_fields),
                ("$ghost", false),
                ("$selected", false),
                ("$screen.params.", false),
                ("$screen.params.?", false),
                ("$screen.params.cluster??", false),
                ("$object?", false),
            ] {
                let def = make(value);
                match def.compile_in(&def.column_keys(), &row) {
                    Ok(_) => assert!(admitted, "{value}"),
                    Err(UiError::UnknownVariable {
                        variable, allowed, ..
                    }) => {
                        assert!(!admitted, "{value}");
                        assert_eq!(variable, value);
                        assert_eq!(allowed.contains("$<row field>"), takes_fields);
                    }
                    Err(other) => panic!("{value}: {other}"),
                }
            }
        }
    }

    #[test]
    fn a_wizard_page_carries_its_validate_function_and_result() {
        let def: UiDef = Form::new("t")
            .page("one", ["a"])
            .validate("m.w.check")
            .page("two", ["b"])
            .result(ScreenResult::Task)
            .into();
        let screen = def.compile(&known(["a", "b"])).unwrap();
        assert_eq!(screen.pages[0].validate.as_deref(), Some("m.w.check"));
        assert_eq!(screen.pages[1].validate, None);
        assert_eq!(screen.result, Some(ScreenResult::Task));
    }

    #[test]
    fn a_page_carries_its_note_and_a_note_without_a_page_is_a_mistake() {
        let def: UiDef = Form::new("t")
            .page("one", ["a"])
            .note("m.w.note")
            .note_command("run it")
            .note_download("m.reader", "m.w.note_download")
            .page("two", ["b"])
            .into();
        let screen = def.compile(&known(["a", "b"])).unwrap();
        assert_eq!(
            screen.pages[0].note,
            Some(PageNote {
                text: "m.w.note".into(),
                command: Some("run it".into()),
                download: Some("m.reader".into()),
                download_label: Some("m.w.note_download".into()),
                tone: None,
                show_if: None,
            })
        );
        assert_eq!(screen.pages[1].note, None);

        let stray: UiDef = Form::new("t")
            .page("one", ["a"])
            .note_command("run it")
            .into();
        assert!(matches!(
            stray.compile(&known(["a"])),
            Err(UiError::Misuse(message)) if message == "note_command(\"run it\") follows no note"
        ));
        let first: UiDef = Form::new("t").note("m.w.note").page("one", ["a"]).into();
        assert!(matches!(
            first.compile(&known(["a"])),
            Err(UiError::Misuse(message)) if message == "note(\"m.w.note\") follows no page"
        ));
    }

    #[test]
    fn a_page_carries_a_hint_beside_its_title_and_a_hint_without_a_page_is_a_mistake() {
        let def: UiDef = Form::new("t")
            .page("one", ["a"])
            .hint("m.w.one.hint")
            .page("two", ["b"])
            .hint_from("limits")
            .page("three", ["c"])
            .into();
        let screen = def.compile(&known(["a", "b", "c"])).unwrap();
        assert_eq!(screen.pages[0].hint.as_deref(), Some("m.w.one.hint"));
        assert_eq!(screen.pages[0].hint_from, None);
        assert_eq!(screen.pages[1].hint, None);
        assert_eq!(screen.pages[1].hint_from.as_deref(), Some("limits"));
        assert_eq!(screen.pages[2].hint, None);
        for stray in [
            Form::new("t").hint("m.w.hint"),
            Form::new("t")
                .page("one", ["a"])
                .field("a")
                .hint("m.w.hint"),
        ] {
            let def: UiDef = stray.into();
            assert!(matches!(
                def.compile(&known(["a"])),
                Err(UiError::Misuse(message)) if message == "hint(\"m.w.hint\") follows no page"
            ));
        }
        let from: UiDef = Form::new("t").hint_from("limits").into();
        assert!(matches!(
            from.compile(&known([])),
            Err(UiError::Misuse(message)) if message == "hint_from(\"limits\") follows no page"
        ));
    }

    #[test]
    fn a_page_takes_notes_from_the_answer_and_notes_without_a_page_are_a_mistake() {
        let def: UiDef = Form::new("t")
            .page("one", ["a"])
            .notes_from("advice")
            .page("two", ["b"])
            .into();
        let screen = def.compile(&known(["a", "b"])).unwrap();
        assert_eq!(screen.pages[0].notes_from.as_deref(), Some("advice"));
        assert_eq!(screen.pages[1].notes_from, None);
        let stray: UiDef = Form::new("t").notes_from("advice").into();
        assert!(matches!(
            stray.compile(&known([])),
            Err(UiError::Misuse(message)) if message == "notes_from(\"advice\") follows no page"
        ));
    }

    #[test]
    fn notes_have_a_tone_a_place_and_a_condition_each() {
        let def: UiDef = Form::new("t")
            .page("one", ["a", "b"])
            .note("m.w.before")
            .note_tone(NoteTone::Warning)
            .note_if("a == 'x'")
            .note_after("m.w.first")
            .note_after("m.w.second")
            .note_command("run it")
            .note_if("b == 'y'")
            .page("two", ["c"])
            .note_after("m.w.plain")
            .into();
        let screen = def.compile(&known(["a", "b", "c"])).unwrap();
        let one = &screen.pages[0];
        let before = one.note.as_ref().unwrap();
        assert_eq!(before.text, "m.w.before");
        assert_eq!(before.tone, Some(NoteTone::Warning));
        assert_eq!(before.show_if, Some(Expr::parse("a == 'x'").unwrap()));
        assert_eq!(one.note_after.len(), 2);
        assert_eq!(one.note_after[0].text, "m.w.first");
        assert_eq!(one.note_after[0].command, None);
        assert_eq!(one.note_after[0].show_if, None);
        assert_eq!(one.note_after[1].text, "m.w.second");
        assert_eq!(one.note_after[1].command.as_deref(), Some("run it"));
        assert_eq!(
            one.note_after[1].show_if,
            Some(Expr::parse("b == 'y'").unwrap())
        );
        let plain = &screen.pages[1].note_after[0];
        assert_eq!((plain.tone, plain.show_if.as_ref()), (None, None));
        assert_eq!(screen.pages[1].note, None);
    }

    #[test]
    fn a_note_condition_over_an_unknown_field_or_without_a_note_fails() {
        let over: UiDef = Form::new("t")
            .page("one", ["a"])
            .note_after("m.w.note")
            .note_if("gone == 'x'")
            .into();
        assert!(matches!(
            over.compile(&known(["a"])),
            Err(UiError::UnknownField { field, target, .. })
                if field == "gone" && target == "page one note_after 0"
        ));
        let before: UiDef = Form::new("t")
            .page("one", ["a"])
            .note("m.w.note")
            .note_if("gone == 'x'")
            .into();
        assert!(matches!(
            before.compile(&known(["a"])),
            Err(UiError::UnknownField { target, .. }) if target == "page one note"
        ));
        for (stray, name) in [
            (
                Form::new("t").page("one", ["a"]).note_if("a == 'x'"),
                "note_if(\"a == 'x'\") follows no note",
            ),
            (
                Form::new("t").page("one", ["a"]).note_tone(NoteTone::Info),
                "note_tone(Info) follows no note",
            ),
            (
                Form::new("t")
                    .page("one", ["a"])
                    .note("m.w.note")
                    .page("two", ["b"])
                    .note_if("a == 'x'"),
                "note_if(\"a == 'x'\") follows no note",
            ),
        ] {
            let def: UiDef = stray.into();
            assert!(matches!(
                def.compile(&known(["a", "b"])),
                Err(UiError::Misuse(message)) if message == name
            ));
        }
        let replaced: UiDef = Form::new("t")
            .page("one", ["a"])
            .note("m.w.old")
            .note_if("gone == 'x'")
            .note("m.w.new")
            .into();
        let screen = replaced.compile(&known(["a"])).unwrap();
        assert_eq!(screen.pages[0].note.as_ref().unwrap().show_if, None);
    }

    #[test]
    fn a_form_names_its_submit_button_by_label_and_icon() {
        let def: UiDef = Form::new("t")
            .page("one", ["a"])
            .submit("m.w.submit")
            .submit_icon("plug")
            .into();
        let screen = def.compile(&known(["a"])).unwrap();
        assert_eq!(screen.submit.as_deref(), Some("m.w.submit"));
        assert_eq!(screen.submit_icon.as_deref(), Some("plug"));
        let bare: UiDef = Form::new("t").page("one", ["a"]).into();
        let screen = bare.compile(&known(["a"])).unwrap();
        assert_eq!((screen.submit, screen.submit_icon), (None, None));
    }

    #[test]
    fn an_action_screen_carries_its_title_and_result_alone() {
        let def: UiDef = ActionScreen::new("note.export.title")
            .result(ScreenResult::Task)
            .into();
        let screen = def.compile(&known([])).unwrap();
        assert_eq!(
            serde_json::to_value(&screen).unwrap(),
            json!({ "title": "note.export.title", "result": "task" })
        );
        let bare: UiDef = ActionScreen::new("note.export.title").into();
        assert_eq!(bare.screen().result, None);
        assert!(bare.field_names().is_empty());
    }

    #[test]
    fn an_action_names_the_screen_after_it_and_a_list_asks_for_no_pages() {
        let action: UiDef = ActionScreen::new("note.export.title")
            .after("note.list")
            .into();
        assert_eq!(
            serde_json::to_value(action.compile(&known([])).unwrap()).unwrap(),
            json!({ "title": "note.export.title", "after": { "function": "note.list" } })
        );
        let list: UiDef = List::new("note.list.title").continuous().into();
        assert_eq!(
            serde_json::to_value(list.compile(&known([])).unwrap()).unwrap(),
            json!({ "title": "note.list.title", "paging": "scroll" })
        );
    }

    #[test]
    fn an_object_screen_carries_its_title_and_actions_whose_conditions_read_the_object() {
        let def: UiDef = ObjectScreen::new("update.check.title")
            .action(
                Action::new("apply", keel_types::ActionRole::Button)
                    .screen("update.apply")
                    .icon("download")
                    .hidden_if("!allowed"),
            )
            .action(
                Action::new("rollback", keel_types::ActionRole::Button).screen("update.rollback"),
            )
            .into();
        let screen = def.compile(&known(["allowed"])).unwrap();
        assert_eq!(screen.title, "update.check.title");
        assert_eq!(screen.actions.len(), 2);
        assert_eq!(screen.actions[0].screen.as_deref(), Some("update.apply"));
        assert!(screen.actions[0].hidden_if.is_some());
        assert_eq!(screen.actions[1].hidden_if, None);
        assert!(screen.columns.is_empty());
        assert!(def.field_names().is_empty());
        assert!(matches!(
            def.compile(&known([])),
            Err(UiError::UnknownField { field, target, .. }) if field == "allowed" && target == "action apply"
        ));
    }

    #[test]
    fn the_list_builder_reproduces_the_zone_list_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../contracts/fixtures/descriptor-dns-zone-list.json"
        ))
        .unwrap();
        let def: UiDef = List::new("dns.zone.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to("dns.zone.edit", [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("records", ColumnType::Number)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(
                Column::new("status", ColumnType::Status)
                    .map([("active", Tone::Success), ("suspended", Tone::Warning)])
                    .filter_options(["active", "suspended"]),
            )
            .column(
                Column::new("dnssec", ColumnType::Toggle)
                    .edit("dns.zone.update")
                    .permission("dns.zone.manage"),
            )
            .column(
                Column::new("account", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen("dns.zone.edit")
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen("dns.zone.edit")
                    .default(),
            )
            .action(
                Action::new("records", ActionRole::Child)
                    .screen("dns.record.list")
                    .params([("zone_id", "$id")]),
            )
            .action(
                Action::new("suspend", ActionRole::Group)
                    .function("dns.zone.suspend")
                    .confirm()
                    .hidden_if("status == 'suspended'"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function("dns.zone.delete")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".into()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("export", ActionRole::Export)
                    .formats([ExportFormat::Csv, ExportFormat::Json]),
            )
            .row_actions(["edit", "records", "suspend", "delete"])
            .empty("dns.zone.empty", Some("create"))
            .invalidate_on(["dns.zone.*"])
            .into();
        let screen = def.compile(&def.column_keys()).unwrap();
        assert_eq!(serde_json::to_value(&screen).unwrap(), fixture["ui"]);
    }

    #[test]
    fn an_action_condition_must_name_a_column() {
        let def: UiDef = List::new("t")
            .column(Column::new("status", ColumnType::Status))
            .action(
                Action::new("suspend", ActionRole::Group)
                    .function("m.e.suspend")
                    .hidden_if("state == 'suspended'"),
            )
            .into();
        assert!(matches!(
            def.compile(&def.column_keys()),
            Err(UiError::UnknownField { .. })
        ));
    }

    #[test]
    fn a_view_spec_starts_from_a_level_and_collects_the_permission_and_menu() {
        let spec = ViewSpec::new(Level::Reseller)
            .permission("hosting.file.manage")
            .menu(MenuNode::new("hosting/files", "hosting.file-manager").icon("folder"));
        assert_eq!(
            spec,
            ViewSpec {
                access: Access {
                    level: Level::Reseller,
                    permission: Some("hosting.file.manage".into()),
                },
                menu: Some(MenuNode::new("hosting/files", "hosting.file-manager").icon("folder")),
            }
        );
        let bare = ViewSpec::new(Level::User);
        assert!(bare.access.permission.is_none());
        assert!(bare.menu.is_none());
    }
}
