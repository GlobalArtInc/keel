use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use keel_sdk::KeelError;
use keel_sdk::runtime::property_names;
use keel_types::descriptor::MemberAccess;
use keel_types::{Access, Action, Column, Confirm, Descriptor, Level, Principal, ScreenUi};
use serde_json::{Map, Value};

use super::Shared;
use super::live::Live;
use super::reply::{self, RequestId};
use crate::dispatcher::guards;
use crate::registry::{Function, Registry, View};

const MAX_DEPTH: usize = 16;

pub struct Projection<'a> {
    registry: &'a Registry,
    principal: &'a Principal,
}

impl<'a> Projection<'a> {
    pub fn new(registry: &'a Registry, principal: &'a Principal) -> Self {
        Self {
            registry,
            principal,
        }
    }

    pub fn admit(&self, function: &Function) -> Result<(), KeelError> {
        if function.def().is_internal() {
            return Err(guards::internal_only(function.name()));
        }
        self.admits(&function.descriptor().access)?;
        guards::component(self.registry, function.name(), self.principal)
    }

    pub(crate) fn describe(&self, name: &str) -> Result<&'a Function, KeelError> {
        if let Some(function) = self.registry.function(name) {
            return self.admit(function).map(|()| function);
        }
        let turned_off = self
            .registry
            .view(name)
            .and_then(|view| self.admits_view(view).err())
            .filter(|error| error.key() == guards::COMPONENT_OFF);
        Err(turned_off.unwrap_or_else(|| {
            KeelError::not_found("keel.error.function_not_found").param("function", name)
        }))
    }

    fn admits(&self, access: &Access) -> Result<(), KeelError> {
        guards::level(access, self.principal)?;
        guards::permission(self.registry, access, self.principal)
    }

    pub(crate) fn admits_view(&self, view: &View) -> Result<(), KeelError> {
        self.admits(view.access())?;
        guards::component(self.registry, view.name(), self.principal)
    }

    pub(crate) fn callable(&self, name: &str) -> bool {
        self.registry
            .function(name)
            .is_some_and(|function| self.admit(function).is_ok())
    }

    pub(crate) fn takes(&self, function: &Function, param: &str) -> bool {
        function.scoped_by(param)
            || function
                .descriptor()
                .params
                .get("properties")
                .and_then(|properties| properties.get(param))
                .is_some_and(|property| !self.hides(property))
    }

    pub(super) fn visible(&self) -> Vec<Descriptor> {
        self.registry
            .functions()
            .filter(|function| self.admit(function).is_ok())
            .map(|function| self.project(function))
            .collect()
    }

    pub fn project(&self, function: &Function) -> Descriptor {
        let hidden = |property: &Value| self.hides(property);
        let mut descriptor = function.descriptor().clone();
        if let Some(params) = descriptor.params.as_object_mut() {
            strip_schema(params, &hidden, 0);
            drop_uploads(params, &|name| self.callable(name), 0);
        }
        if let Some(result) = descriptor.result.as_object_mut() {
            strip_schema(result, &hidden, 0);
        }
        let fields = property_names(&descriptor.params);
        if let Some(ui) = &mut descriptor.ui {
            self.columns(&mut ui.columns);
            for band in &mut ui.bands {
                self.columns(&mut band.columns);
            }
            ui.charts.retain(|chart| self.callable(&chart.series));
            cut_layout(ui, |name| self.callable(name));
            if ui
                .after
                .as_ref()
                .is_some_and(|after| !self.callable(&after.function))
            {
                ui.after = None;
            }
            ui.actions.retain(|action| self.offers(action));
            for action in &mut ui.actions {
                if action
                    .count_from
                    .as_deref()
                    .is_some_and(|name| !self.callable(name))
                {
                    action.count_from = None;
                }
                if let Some(Confirm::Detailed(details)) = &mut action.confirm
                    && details
                        .from
                        .as_deref()
                        .is_some_and(|name| !self.callable(name))
                {
                    details.from = None;
                }
            }
            let kept: BTreeSet<&str> = ui.actions.iter().map(|action| action.id.as_str()).collect();
            ui.row_actions.retain(|id| kept.contains(id.as_str()));
            if let Some(empty) = &mut ui.empty
                && empty
                    .action
                    .as_deref()
                    .is_some_and(|action| !kept.contains(action))
            {
                empty.action = None;
            }
            ui.fields.retain(|name, _| fields.contains(name));
            ui.multi.retain(|name| fields.contains(name));
            for page in &mut ui.pages {
                page.fields.retain(|name| fields.contains(name));
            }
        }
        descriptor
    }

    pub(crate) fn offers(&self, action: &Action) -> bool {
        action
            .function
            .as_deref()
            .is_none_or(|function| self.callable(function))
            && action
                .screen
                .as_deref()
                .is_none_or(|screen| self.callable(screen))
    }

    fn columns(&self, columns: &mut Vec<Column>) {
        columns.retain(|column| {
            self.member_visible(column.access.as_ref())
                && column
                    .component
                    .as_deref()
                    .is_none_or(|key| self.shown(key))
        });
        for column in columns {
            if column
                .edit
                .as_ref()
                .is_some_and(|edit| !self.callable(&edit.function))
            {
                column.edit = None;
            }
            for link in &mut column.links {
                if link
                    .screen
                    .as_deref()
                    .is_some_and(|screen| !self.callable(screen))
                {
                    link.screen = None;
                    link.params.clear();
                }
            }
        }
    }

    fn shown(&self, key: &str) -> bool {
        guards::turned_off(self.registry, key, self.principal).is_none()
    }

    fn hides(&self, property: &Value) -> bool {
        above(property, self.principal.level) || self.belongs_off(property)
    }

    fn belongs_off(&self, property: &Value) -> bool {
        property
            .get(keel_types::descriptor::X_KEEL)
            .and_then(|attrs| attrs.get("component"))
            .and_then(Value::as_str)
            .is_some_and(|key| !self.shown(key))
    }

    fn member_visible(&self, access: Option<&MemberAccess>) -> bool {
        let Some(access) = access else {
            return true;
        };
        if access
            .level
            .is_some_and(|required| self.principal.level < required)
        {
            return false;
        }
        match &access.permission {
            Some(permission) => guards::holds(self.registry, permission, self.principal),
            None => true,
        }
    }
}

fn strip_schema(schema: &mut Map<String, Value>, hidden: &dyn Fn(&Value) -> bool, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut removed = Vec::new();
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        removed = properties
            .iter()
            .filter(|(_, property)| hidden(property))
            .map(|(name, _)| name.clone())
            .collect();
        for name in &removed {
            properties.remove(name);
        }
        for property in properties.values_mut() {
            if let Value::Object(nested) = property {
                strip_schema(nested, hidden, depth + 1);
            }
        }
    }
    if !removed.is_empty()
        && let Some(Value::Array(required)) = schema.get_mut("required")
    {
        required.retain(|name| {
            name.as_str()
                .is_none_or(|name| !removed.iter().any(|gone| gone == name))
        });
    }
    for key in ["items", "additionalProperties", "not", "$defs"] {
        match schema.get_mut(key) {
            Some(Value::Object(nested)) if key == "$defs" => {
                for definition in nested.values_mut() {
                    if let Value::Object(definition) = definition {
                        strip_schema(definition, hidden, depth + 1);
                    }
                }
            }
            Some(Value::Object(nested)) => strip_schema(nested, hidden, depth + 1),
            _ => {}
        }
    }
    for key in ["anyOf", "oneOf", "allOf", "prefixItems"] {
        if let Some(Value::Array(branches)) = schema.get_mut(key) {
            for branch in branches {
                if let Value::Object(branch) = branch {
                    strip_schema(branch, hidden, depth + 1);
                }
            }
        }
    }
}

fn drop_uploads(schema: &mut Map<String, Value>, usable: &dyn Fn(&str) -> bool, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Some(Value::Object(attrs)) = schema.get_mut(keel_types::descriptor::X_KEEL)
        && attrs
            .get("upload")
            .and_then(Value::as_str)
            .is_some_and(|name| !usable(name))
    {
        attrs.remove("upload");
    }
    for key in [
        "properties",
        "$defs",
        "items",
        "additionalProperties",
        "not",
        "anyOf",
        "oneOf",
        "allOf",
        "prefixItems",
    ] {
        match schema.get_mut(key) {
            Some(Value::Object(nested)) if matches!(key, "properties" | "$defs") => {
                for member in nested.values_mut() {
                    if let Value::Object(member) = member {
                        drop_uploads(member, usable, depth + 1);
                    }
                }
            }
            Some(Value::Object(nested)) => drop_uploads(nested, usable, depth + 1),
            Some(Value::Array(branches)) => {
                for branch in branches {
                    if let Value::Object(branch) = branch {
                        drop_uploads(branch, usable, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

fn above(property: &Value, level: Level) -> bool {
    property
        .get(keel_types::descriptor::X_KEEL)
        .and_then(|attrs| attrs.get("level"))
        .and_then(Value::as_str)
        .and_then(|required| required.parse::<Level>().ok())
        .is_some_and(|required| level < required)
}

pub(super) async fn list(
    State(state): State<Arc<Shared>>,
    live: Live,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Response {
    let version = match state.meta_version(&live.registry, &principal).await {
        Ok(version) => version,
        Err(error) => return reply::error(error, &request_id),
    };
    if reply::matches_etag(&headers, &version) {
        return reply::not_modified(&version);
    }
    let descriptors = Projection::new(&live.registry, &principal).visible();
    reply::cached(Json(descriptors).into_response(), &version)
}

pub(super) async fn one(
    State(state): State<Arc<Shared>>,
    live: Live,
    Path(name): Path<String>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Response {
    let version = match state.meta_version(&live.registry, &principal).await {
        Ok(version) => version,
        Err(error) => return reply::error(error, &request_id),
    };
    let projection = Projection::new(&live.registry, &principal);
    let function = match projection.describe(&name) {
        Ok(function) => function,
        Err(error) => return reply::error(error, &request_id),
    };
    if reply::matches_etag(&headers, &version) {
        return reply::not_modified(&version);
    }
    let descriptor = projection.project(function);
    reply::cached(Json(descriptor).into_response(), &version)
}

fn cut_layout(ui: &mut ScreenUi, callable: impl Fn(&str) -> bool) {
    let parent_seen = ui
        .parent
        .as_ref()
        .is_none_or(|parent| ui.columns.iter().any(|column| column.key == *parent));
    let detail_callable = ui
        .detail
        .as_ref()
        .is_none_or(|detail| callable(&detail.screen));
    if !parent_seen || !detail_callable {
        ui.layout = None;
        ui.parent = None;
        ui.detail = None;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fields_above_the_level_leave_the_schema_with_their_required_entries() {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "note": { "type": "string", "x-keel": { "level": "admin" } },
                "account": { "type": "string", "x-keel": { "level": "reseller" } },
                "items": { "type": "array", "items": { "$ref": "#/$defs/Item" } },
                "nested": { "anyOf": [ { "$ref": "#/$defs/Item" }, { "type": "null" } ] }
            },
            "required": ["title", "note", "account"],
            "$defs": {
                "Item": {
                    "type": "object",
                    "properties": {
                        "ip": { "type": "string" },
                        "secret_note": { "type": "string", "x-keel": { "level": "admin" } }
                    },
                    "required": ["ip", "secret_note"]
                }
            }
        });
        let mut untouched = schema.clone();
        strip_schema(
            untouched.as_object_mut().unwrap(),
            &|property| above(property, Level::Admin),
            0,
        );
        assert_eq!(untouched, schema);
        let object = schema.as_object_mut().unwrap();
        strip_schema(object, &|property| above(property, Level::Reseller), 0);
        let properties = object["properties"].as_object().unwrap();
        assert!(properties.contains_key("title"));
        assert!(properties.contains_key("account"));
        assert!(!properties.contains_key("note"));
        assert_eq!(object["required"], json!(["title", "account"]));
        let item = &object["$defs"]["Item"];
        assert!(item["properties"].get("secret_note").is_none());
        assert_eq!(item["required"], json!(["ip"]));
    }

    #[test]
    fn an_upload_attribute_leaves_every_nested_schema_whose_function_is_not_usable() {
        let attrs = json!({ "options": "base.pick", "upload": "base.put" });
        let field = json!({ "type": "string", "x-keel": attrs });
        let mut schema = json!({
            "type": "object",
            "properties": {
                "top": field,
                "rows": { "type": "array", "items": { "$ref": "#/$defs/Row" } },
                "maybe": { "anyOf": [ field, { "type": "null" } ] }
            },
            "$defs": { "Row": { "type": "object", "properties": { "pick": field } } }
        });
        let kept = schema.clone();
        drop_uploads(schema.as_object_mut().unwrap(), &|_| true, 0);
        assert_eq!(schema, kept);
        drop_uploads(
            schema.as_object_mut().unwrap(),
            &|name| name != "base.put",
            0,
        );
        let bare = json!({ "options": "base.pick" });
        assert_eq!(schema["properties"]["top"]["x-keel"], bare);
        assert_eq!(schema["properties"]["maybe"]["anyOf"][0]["x-keel"], bare);
        assert_eq!(schema["$defs"]["Row"]["properties"]["pick"]["x-keel"], bare);
        let mut items = json!({ "type": "array", "items": field });
        drop_uploads(items.as_object_mut().unwrap(), &|_| false, 0);
        assert_eq!(items["items"]["x-keel"], bare);
    }

    #[test]
    fn a_layout_leaves_with_the_parent_column_or_the_detail_screen_it_needs() {
        let tree: ScreenUi = serde_json::from_value(json!({
            "title": "t",
            "columns": [{ "key": "id", "type": "text" }, { "key": "parentId", "type": "text" }],
            "layout": "tree",
            "parent": "parentId"
        }))
        .unwrap();
        let mut kept = tree.clone();
        cut_layout(&mut kept, |_| false);
        assert_eq!(kept, tree);
        let mut cut = tree.clone();
        cut.columns.retain(|column| column.key != "parentId");
        cut_layout(&mut cut, |_| true);
        assert_eq!((cut.layout, cut.parent), (None, None));
        let split: ScreenUi = serde_json::from_value(json!({
            "title": "t",
            "layout": "master-detail",
            "detail": { "screen": "dns.record.list", "params": { "zone_id": "$id" } }
        }))
        .unwrap();
        let mut kept = split.clone();
        cut_layout(&mut kept, |name| name == "dns.record.list");
        assert_eq!(kept, split);
        let mut cut = split;
        cut_layout(&mut cut, |_| false);
        assert_eq!((cut.layout, cut.detail), (None, None));
        let beside: ScreenUi = serde_json::from_value(json!({
            "title": "t",
            "detail": { "screen": "dns.zone.get", "params": { "id": "$id" } }
        }))
        .unwrap();
        let mut kept = beside.clone();
        cut_layout(&mut kept, |name| name == "dns.zone.get");
        assert_eq!(kept, beside);
        let mut cut = beside;
        cut_layout(&mut cut, |_| false);
        assert_eq!(cut.detail, None);
    }
}
