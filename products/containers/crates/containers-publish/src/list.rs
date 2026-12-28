use std::collections::{BTreeMap, BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::{Caller, PermissionCatalogue};
use keel_containers_core::api::{HostPort, Subject, subject, subjects_in};
use keel_containers_servers::api::Server;

use crate::api::{
    Asking, Certificate, Condition, Deed, Look, Place, SITE_PENDING, SITE_SUSPENDED, SITE_TROUBLE,
    Websites,
};
use crate::asker::Asker;
use crate::change::{CREATE, DELETE, EDIT, NOT_FOUND, server_of};
use crate::entity::{ACTIVE, ERROR, WAITING, publication};
use crate::keeper::confirmed_gone;
use crate::{MANAGE, READ, port};

const LIST: &str = "containers.publication.list";
const SCOPE_CONTAINER: &str = "container";
const SCOPE_SERVER: &str = "server";
const SCOPE_PROJECT: &str = "project";
const NOTE_CHANGED: &str = "containers.publication.note.changed";
const NOTE_NAME_TAKEN: &str = "containers.publication.note.name_taken";
const NOTE_PORT_GONE: &str = "containers.publication.note.port_gone";
const NOTE_PORT_MOVED: &str = "containers.publication.note.port_moved";
const NOTE_PORT_MOVED_OFF: &str = "containers.publication.note.port_moved_off";
const NOTE_PORT_APART: &str = "containers.publication.note.port_apart";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPublicationRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    container: String,
    container_name: String,
    port: String,
    address: Option<String>,
    for_websites: bool,
    publication: Option<String>,
    domain: Option<String>,
    url: Option<String>,
    state: Option<String>,
    note: Option<String>,
    certificate: Option<Certificate>,
    certificate_until: Option<DateTime<Utc>>,
    can_publish: bool,
    can_edit: bool,
    can_unpublish: bool,
}

struct Ways {
    server: Server,
    fit: BTreeMap<u16, String>,
    is_here: bool,
    is_on: bool,
}

struct Rights {
    open: BTreeSet<u16>,
    can_edit: bool,
    can_unpublish: bool,
}

struct Publications;

#[async_trait]
impl ListSource for Publications {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Listed>> {
        let query = call.params();
        if let Some(filter) = query.filters.first() {
            return Err(KeelError::validation("keel.error.list.not_filterable")
                .field("filters[0].key")
                .param("field", filter.key.as_str()));
        }
        let websites = call.require::<dyn Websites>()?;
        let asker = Asker::of(call)?;
        let named = |name: &str| query.scope.get(name).and_then(Value::as_str);
        let listed = if let Some(id) = named(SCOPE_CONTAINER) {
            let found = subject(call, id).await?;
            rows_of(call, &found, websites.as_ref(), &asker).await?
        } else {
            let (Some(server), Some(project)) = (named(SCOPE_SERVER), named(SCOPE_PROJECT)) else {
                return Err(KeelError::not_found(NOT_FOUND));
            };
            let mut listed = Vec::new();
            for found in subjects_in(call, server, project).await? {
                listed.extend(rows_of(call, &found, websites.as_ref(), &asker).await?);
            }
            listed
        };
        let total = listed.len() as u64;
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        Ok(Page::new(
            listed.into_iter().skip(start).take(size).collect(),
            total,
        ))
    }
}

async fn rows_of(
    call: &Call<ListQuery>,
    found: &Subject,
    websites: &dyn Websites,
    asker: &Asker<'_, ListQuery>,
) -> Result<Vec<Listed>> {
    let rows = publication::Entity::find()
        .filter(publication::Column::ServerId.eq(found.server.as_str()))
        .filter(publication::Column::Container.eq(found.name.as_str()))
        .all(call.db())
        .await?;
    let gone = confirmed_gone(websites, asker, &rows).await?;
    let (leaving, rows): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(publication::Model::is_leaving);
    let places: Vec<Place> = rows
        .iter()
        .map(|row| Place {
            site: row.site_id.clone(),
            domain: row.domain.clone(),
        })
        .collect();
    let mut looks = websites.look(asker, &places).await?;
    let server = server_of(call, &found.server).await?;
    let caller = call.require::<dyn Caller>()?;
    let ways = Ways {
        fit: port::fit(websites, caller.as_ref(), &server, found).await?,
        server,
        is_here: websites.is_here(),
        is_on: websites.is_on(asker.components()),
    };
    let mut open: BTreeSet<u16> = if !found.is_busy && websites.may(asker, Deed::Publish) {
        ways.fit.keys().copied().collect()
    } else {
        BTreeSet::new()
    };
    for row in leaving.iter().filter(|row| !gone.contains(&row.site_id)) {
        open.remove(&port::number(row.port));
    }
    let can_edit =
        !open.is_empty() && asker.may_call(EDIT, MANAGE) && websites.may(asker, Deed::Retarget);
    if !asker.may_call(CREATE, MANAGE) {
        open.clear();
    }
    let rights = Rights {
        open,
        can_edit,
        can_unpublish: asker.may_call(DELETE, MANAGE) && websites.may(asker, Deed::Unpublish),
    };
    Ok(listed(
        found,
        rows,
        &mut looks,
        &ways,
        &rights,
        &|key, params| asker.say(key, params),
    ))
}

fn listed(
    found: &Subject,
    rows: Vec<publication::Model>,
    looks: &mut HashMap<String, Look>,
    ways: &Ways,
    rights: &Rights,
    say: &(dyn Fn(&str, Value) -> String + Send + Sync),
) -> Vec<Listed> {
    let ports = port::tcp(&found.ports, &ways.server);
    let mut published: BTreeMap<u16, publication::Model> = rows
        .into_iter()
        .map(|row| (port::number(row.port), row))
        .collect();
    let mut listed = Vec::new();
    for (port, target) in &ports {
        listed.push(match published.remove(port) {
            Some(row) => {
                let look = looks.remove(&row.site_id);
                let waits = waits(found, &row, Some(target.is_ok()), ways, say);
                shown(found, row, look, waits, rights, ways, say)
            }
            None => Listed {
                can_publish: rights.open.contains(port),
                ..bare(found, *port, next(found, *port, ways), &ways.server)
            },
        });
    }
    for row in published.into_values() {
        let look = looks.remove(&row.site_id);
        let waits = waits(found, &row, None, ways, say);
        listed.push(shown(found, row, look, waits, rights, ways, say));
    }
    listed
}

fn next<'a>(found: &'a Subject, port: u16, ways: &Ways) -> Option<&'a HostPort> {
    let fit = ways.fit.get(&port);
    fit.and_then(|target| port::led(&found.ports, port, target))
        .or_else(|| port::place(&found.ports, port, &ways.server))
}

fn bare(found: &Subject, port: u16, place: Option<&HostPort>, server: &Server) -> Listed {
    let shown = port::shown(port);
    Listed {
        id: format!("{}:{shown}", found.id),
        container: found.id.clone(),
        container_name: found.name.clone(),
        port: shown,
        address: place.map(port::address),
        for_websites: place.is_some_and(|place| place.website_on(server).is_ok()),
        publication: None,
        domain: None,
        url: None,
        state: None,
        note: None,
        certificate: None,
        certificate_until: None,
        can_publish: false,
        can_edit: false,
        can_unpublish: false,
    }
}

fn waits(
    found: &Subject,
    row: &publication::Model,
    is_fit: Option<bool>,
    ways: &Ways,
    say: &(dyn Fn(&str, Value) -> String + Send + Sync),
) -> Option<String> {
    let inside = port::number(row.port);
    let port = port::shown(inside);
    let on_server = row.target.rsplit(':').next();
    if !found.is_own {
        let key = if found.is_changed {
            NOTE_CHANGED
        } else {
            NOTE_NAME_TAKEN
        };
        return Some(say(key, json!({ "name": found.name, "port": on_server })));
    }
    match is_fit {
        None => Some(say(NOTE_PORT_GONE, json!({ "port": port }))),
        Some(_) if port::leads(&found.ports, inside, &row.target) => None,
        Some(is_fit) if !is_fit || (ways.is_here && !ways.fit.contains_key(&inside)) => {
            let params = json!({ "port": port, "former": on_server });
            Some(say(NOTE_PORT_APART, params))
        }
        Some(_) => {
            let key = if ways.is_on {
                NOTE_PORT_MOVED
            } else {
                NOTE_PORT_MOVED_OFF
            };
            Some(say(key, json!({ "port": port })))
        }
    }
}

fn shown(
    found: &Subject,
    row: publication::Model,
    look: Option<Look>,
    waits: Option<String>,
    rights: &Rights,
    ways: &Ways,
    say: &(dyn Fn(&str, Value) -> String + Send + Sync),
) -> Listed {
    let port = port::number(row.port);
    let place = port::led(&found.ports, port, &row.target).or_else(|| next(found, port, ways));
    let condition = look.as_ref().map(|look| look.condition);
    let (state, note) = match (waits, condition) {
        (Some(note), _) => (WAITING, Some(note)),
        (None, None) => (row.state.as_str(), None),
        (None, Some(Condition::Serving)) => (ACTIVE, None),
        (None, Some(Condition::Pending)) => (ACTIVE, Some(say(SITE_PENDING, json!({})))),
        (None, Some(Condition::Suspended)) => (WAITING, Some(say(SITE_SUSPENDED, json!({})))),
        (None, Some(Condition::Failed)) => (ERROR, Some(say(SITE_TROUBLE, json!({})))),
    };
    let state = Some(state.to_owned());
    let listed = Listed {
        publication: Some(row.id),
        domain: Some(row.domain),
        state,
        note,
        can_edit: rights.can_edit,
        can_unpublish: rights.can_unpublish,
        ..bare(found, port, place, &ways.server)
    };
    match look {
        Some(look) => Listed {
            url: Some(look.url),
            certificate: Some(look.certificate),
            certificate_until: look.certificate_until,
            note: listed.note.or(look.certificate_reason),
            ..listed
        },
        None => listed,
    }
}

pub(crate) fn may_list(principal: &Principal, permissions: &dyn PermissionCatalogue) -> bool {
    principal.scope.admits(LIST) && permissions.holds(principal, READ)
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.publication.list.title")
            .scope([SCOPE_CONTAINER, SCOPE_SERVER, SCOPE_PROJECT])
            .column(Column::new("port", ColumnType::Text).primary())
            .column(
                Column::new("domain", ColumnType::Text)
                    .empty_text("containers.publication.not_published"),
            )
            .column(Column::new("state", ColumnType::Status).map([
                (ACTIVE, Tone::Success),
                (WAITING, Tone::Warning),
                (ERROR, Tone::Danger),
            ]))
            .column(Column::new("note", ColumnType::Text).message())
            .column(Column::new("certificate", ColumnType::Status).map([
                ("none", Tone::Neutral),
                ("pending", Tone::Info),
                ("issued", Tone::Success),
                ("failed", Tone::Warning),
            ]))
            .column(Column::new("certificateUntil", ColumnType::Datetime))
            .action(
                Action::new("publish", ActionRole::Button)
                    .screen(CREATE)
                    .params([("container", "$container"), ("port", "$port")])
                    .icon("globe")
                    .hidden_if("!canPublish"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([("id", "$publication")])
                    .icon("pencil")
                    .hidden_if("!canEdit"),
            )
            .action(
                Action::new("unpublish", ActionRole::Button)
                    .function(DELETE)
                    .params([("id", "$publication")])
                    .icon("unlink")
                    .hidden_if("!canUnpublish")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("domain".to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["publish", "edit", "unpublish"])
            .empty("containers.publication.empty", None)
            .invalidate_on([
                "containers.publication.*",
                "containers.container.*",
                "hosting.site.*",
                "hosting.certificate.*",
            ]))
        .source(Publications)
}
