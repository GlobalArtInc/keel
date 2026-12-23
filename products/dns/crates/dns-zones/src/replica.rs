use std::collections::{BTreeSet, HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, Set, Statement,
};
use keel::sdk::system::Texts;
use keel::types::Check;

use crate::bind::BindProvider;
use crate::primary;
use crate::secondary::FEATURE;

pub(crate) const LIST: &str = "dns.replica.list";
const GET: &str = "dns.replica.get";
const CREATE: &str = "dns.replica.create";
const DELETE: &str = "dns.replica.delete";
const PRIMARIES: &str = "dns.primary.options";
pub(crate) const SUBJECT: &str = "dns.replica";
pub(crate) const CREATED: &str = "dns.replica.created";
pub(crate) const UPDATED: &str = "dns.replica.updated";
pub(crate) const DELETED: &str = "dns.replica.deleted";
pub(crate) const PENDING: &str = "pending";
pub(crate) const ACTIVE: &str = "active";
pub(crate) const HELD: &str = "held";
pub(crate) const ERROR: &str = "error";
pub(crate) const ERROR_TAKEN: &str = "dns.replica.error.taken";
pub(crate) const ERROR_INSIDE: &str = "dns.replica.error.inside";
pub(crate) const ERROR_REFUSED: &str = "dns.replica.error.refused";
const ERROR_LINKED: &str = "dns.replica.error.linked";
const ERROR_EXISTS: &str = "dns.replica.error.exists";
const ERROR_NAME: &str = "dns.replica.error.name";
const FILE_PREFIX: &str = "keel-dns-";
const FILE_SUFFIX: &str = ".db";
const LOCK_NAMES: &str = "SELECT count(pg_advisory_xact_lock(k))::bigint AS locked FROM \
     (SELECT DISTINCT hashtextextended('dns_zone:name:' || (hashtextextended(n, 0) & 1023), 0) AS k \
     FROM unnest($1::text[]) AS n ORDER BY k) AS keys";
const ZONES_NAMED: &str = "SELECT name FROM dns_zone WHERE name = ANY($1)";
const SERVED_ELSEWHERE: &str = "SELECT name FROM dns_replica \
     WHERE name = ANY($1) AND primary_id <> $2 AND state <> 'held'";
const WAITING_ELSEWHERE: &str = "SELECT name, created_at, id FROM dns_replica \
     WHERE name = ANY($1) AND primary_id <> $2 AND state = 'held'";
const SERVED_NAMED: &str = "SELECT 1 FROM dns_replica WHERE name = $1 AND state <> 'held' LIMIT 1";

pub(crate) mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_replica")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub primary_id: String,
        pub name: String,
        pub serial: Option<i64>,
        pub loaded: Option<i64>,
        pub behind_since: Option<DateTimeUtc>,
        pub state: String,
        pub error: Option<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Free,
    Taken,
    Inside,
}

impl Verdict {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Free => PENDING,
            Self::Taken | Self::Inside => HELD,
        }
    }

    pub(crate) fn error(self) -> Option<String> {
        match self {
            Self::Free => None,
            Self::Taken => Some(ERROR_TAKEN.to_owned()),
            Self::Inside => Some(ERROR_INSIDE.to_owned()),
        }
    }
}

pub(crate) struct Claim<'a> {
    pub(crate) name: &'a str,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) id: &'a str,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Replica",
    rename_all = "camelCase"
)]
pub(crate) struct Replica {
    id: String,
    primary: String,
    label: Option<String>,
    name: String,
    serial: Option<i64>,
    loaded: Option<i64>,
    state: String,
    error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ReplicaCreate {
    #[schemars(extend("x-keel" = json!({ "options": PRIMARIES }), "x-ui" = json!({ "control": "select" })))]
    primary: Id,
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    name: String,
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Replica;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Replica>> {
        let page = fetch_page(row::Entity::find(), call, spec).await?;
        let labels = primary::labels(call.db()).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| shown(row, &labels, texts.as_ref(), lang))
                .collect(),
            total: page.total,
            totals: page.totals,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Replica>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(List::new("dns.replica.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("label", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (PENDING, Tone::Neutral),
                        (ACTIVE, Tone::Success),
                        (HELD, Tone::Warning),
                        (ERROR, Tone::Danger),
                    ])
                    .filter_options([PENDING, ACTIVE, HELD, ERROR]),
            )
            .column(Column::new("serial", ColumnType::Number))
            .column(Column::new("loaded", ColumnType::Number))
            .column(Column::new("error", ColumnType::Text))
            .column(Column::new("updatedAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                    }),
            )
            .row_actions(["delete"])
            .empty("dns.replica.empty", Some("create"))
            .invalidate_on(["dns.replica.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Replica>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = row::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let labels = primary::labels(call.db()).await?;
            let texts = call.require::<dyn Texts>()?;
            Ok(shown(row, &labels, texts.as_ref(), &call.principal().lang))
        })
}

pub(crate) fn create(bind: Arc<BindProvider>) -> FunctionDef {
    function::<ReplicaCreate, Replica>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.replica.create.title").page("main", ["primary", "name"]))
        .handler(move |call: Call<ReplicaCreate>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let source = primary::locked(tx, &params.primary.to_string())
                    .await?
                    .ok_or_else(|| {
                        KeelError::validation("keel.error.not_found")
                            .field("primary")
                            .param("primary", params.primary.to_string())
                    })?;
                if source.peer_id.is_some() {
                    return Err(KeelError::conflict(ERROR_LINKED).param("primary", source.id));
                }
                let name = params.name.to_ascii_lowercase();
                if !is_name(&name) {
                    return Err(KeelError::validation(ERROR_NAME)
                        .field("name")
                        .param("name", name));
                }
                lock_names(tx, std::slice::from_ref(&name)).await?;
                let mine = row::Entity::find()
                    .filter(row::Column::PrimaryId.eq(source.id.as_str()))
                    .filter(row::Column::Name.eq(name.as_str()))
                    .one(tx)
                    .await?;
                if mine.is_some() {
                    return Err(KeelError::conflict(ERROR_EXISTS)
                        .field("name")
                        .param("name", name));
                }
                let now = call.require::<dyn Clock>()?.now();
                let id = Id::generate().to_string();
                let claim = Claim {
                    name: &name,
                    created_at: now,
                    id: &id,
                };
                let verdict = judge(tx, &source.id, &[claim]).await?[0];
                if verdict != Verdict::Free {
                    let key = verdict.error().unwrap_or_default();
                    return Err(KeelError::conflict(key).field("name").param("name", name));
                }
                let row = row::ActiveModel {
                    id: Set(id),
                    primary_id: Set(source.id.clone()),
                    name: Set(name),
                    serial: Set(None),
                    loaded: Set(None),
                    behind_since: Set(None),
                    state: Set(PENDING.to_owned()),
                    error: Set(None),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(tx)
                .await?;
                announce(&call, CREATED, &row)?;
                call.after_commit(move |ctx| async move {
                    bind.settle_replicas_after(&ctx, now, &[]).await
                });
                let labels = HashMap::from([(source.id, source.label)]);
                let texts = call.require::<dyn Texts>()?;
                Ok(shown(row, &labels, texts.as_ref(), &call.principal().lang))
            }
        })
}

pub(crate) fn delete(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("ids")
        .unowned()
        .handler(move |call: Call<Batch>| {
            let bind = Arc::clone(&bind);
            async move {
                let tx = call.tx()?;
                let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
                let rows = row::Entity::find()
                    .filter(row::Column::Id.is_in(ids.clone()))
                    .order_by_asc(row::Column::Name)
                    .all(tx)
                    .await?;
                let owners: Vec<String> = rows.iter().map(|row| row.primary_id.clone()).collect();
                let linked = primary::linked_among(tx, &owners).await?;
                if let Some(row) = rows.iter().find(|row| linked.contains(&row.primary_id)) {
                    return Err(KeelError::conflict(ERROR_LINKED)
                        .param("primary", row.primary_id.as_str())
                        .param("name", row.name.as_str()));
                }
                let deleted = row::Entity::delete_many()
                    .filter(row::Column::Id.is_in(ids))
                    .exec(tx)
                    .await?
                    .rows_affected;
                for row in &rows {
                    announce(&call, DELETED, row)?;
                }
                if deleted > 0 {
                    let now = call.require::<dyn Clock>()?.now();
                    call.after_commit(move |ctx| async move {
                        bind.settle_replicas_after(&ctx, now, &[]).await
                    });
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) async fn lock_names<C: ConnectionTrait>(tx: &C, names: &[String]) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let mut locked: BTreeSet<String> = names.iter().cloned().collect();
    for name in names {
        locked.extend(parents(name));
    }
    let locked: Vec<String> = locked.into_iter().collect();
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        LOCK_NAMES,
        [locked.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn judge<C: ConnectionTrait>(
    db: &C,
    primary: &str,
    claims: &[Claim<'_>],
) -> Result<Vec<Verdict>> {
    if claims.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = claims.iter().map(|claim| claim.name.to_owned()).collect();
    let mut asked: BTreeSet<String> = names.iter().cloned().collect();
    for name in &names {
        asked.extend(parents(name));
    }
    let asked: Vec<String> = asked.into_iter().collect();
    let zones = column(db, ZONES_NAMED, vec![asked.clone().into()]).await?;
    let served = column(
        db,
        SERVED_ELSEWHERE,
        vec![asked.into(), primary.to_owned().into()],
    )
    .await?;
    let mut waiting: HashMap<String, Vec<(DateTime<Utc>, String)>> = HashMap::new();
    for found in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            WAITING_ELSEWHERE,
            [names.into(), primary.to_owned().into()],
        ))
        .await?
    {
        let name: String = found.try_get("", "name")?;
        let created_at: DateTime<Utc> = found.try_get("", "created_at")?;
        let id: String = found.try_get("", "id")?;
        waiting.entry(name).or_default().push((created_at, id));
    }
    Ok(claims
        .iter()
        .map(|claim| {
            let earlier = waiting.get(claim.name).is_some_and(|others| {
                others
                    .iter()
                    .any(|(at, id)| (*at, id.as_str()) < (claim.created_at, claim.id))
            });
            if zones.contains(claim.name) || served.contains(claim.name) || earlier {
                Verdict::Taken
            } else if parents(claim.name)
                .iter()
                .any(|parent| zones.contains(parent) || served.contains(parent))
            {
                Verdict::Inside
            } else {
                Verdict::Free
            }
        })
        .collect())
}

pub(crate) async fn serves<C: ConnectionTrait>(db: &C, name: &str) -> Result<bool> {
    Ok(db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            SERVED_NAMED,
            [name.into()],
        ))
        .await?
        .is_some())
}

pub(crate) fn announce<P>(call: &Call<P>, kind: &str, row: &row::Model) -> Result<()> {
    let id: Id = row.id.parse().map_err(|_| stored(&row.id))?;
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id,
            account_id: None,
        },
        &json!({
            "id": row.id,
            "primary": row.primary_id,
            "name": row.name,
            "state": row.state,
            "serial": row.serial,
        }),
    )
}

pub(crate) fn file_of(id: &str) -> String {
    format!("{FILE_PREFIX}{}{FILE_SUFFIX}", id.to_ascii_lowercase())
}

pub(crate) fn is_name(name: &str) -> bool {
    Check::Domain.matches(name)
        && !name.ends_with('.')
        && !name.bytes().any(|byte| byte.is_ascii_uppercase())
}

pub(crate) fn parents(name: &str) -> Vec<String> {
    name.match_indices('.')
        .map(|(at, _)| name[at + 1..].to_owned())
        .collect()
}

pub(crate) fn stored(id: &str) -> KeelError {
    KeelError::internal("dns.replica.error.stored").param("id", id)
}

async fn column<C: ConnectionTrait>(
    db: &C,
    sql: &str,
    values: Vec<keel::sdk::sea_orm::Value>,
) -> Result<HashSet<String>> {
    let mut found = HashSet::new();
    for row in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?
    {
        found.insert(row.try_get::<String>("", "name")?);
    }
    Ok(found)
}

fn shown(
    row: row::Model,
    labels: &HashMap<String, String>,
    texts: &dyn Texts,
    lang: &str,
) -> Replica {
    Replica {
        label: labels.get(&row.primary_id).cloned(),
        id: row.id,
        primary: row.primary_id,
        name: row.name,
        serial: row.serial,
        loaded: row.loaded,
        state: row.state,
        error: row
            .error
            .map(|error| primary::error_text(texts, lang, error, json!({}))),
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replica_name_is_a_lower_case_domain_and_its_file_is_named_after_its_id() {
        assert!(is_name("a.example.org"));
        for refused in [
            "A.example.org",
            "a.example.org.",
            "a..org",
            "a org",
            "a\"b.org",
            "",
        ] {
            assert!(!is_name(refused), "{refused:?}");
        }
        assert_eq!(parents("x.a.org"), ["a.org", "org"]);
        assert_eq!(
            file_of("01J9Q3W6B1R8N5X2K4T7M0V9Z3"),
            "keel-dns-01j9q3w6b1r8n5x2k4t7m0v9z3.db"
        );
    }
}
