use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::AccountSource;
use keel::types::ErrorCode;

use crate::api::{ZoneHandover, ZoneTemplates};
use crate::functions::{
    MANAGE, announce, locked, not_found, parents, refuse_enclosed, refuse_outside,
};
use crate::hooks::kept;
use crate::provider::DnsProvider;
use crate::switch::{self, Switched};
use crate::{LIMIT, zone};

pub(crate) const MOVE: &str = "dns.zone.move";
const MOVED: &str = "dns.zone.moved";
const CHANGED: &str = "dns.zone.error.changed";
const ACCOUNT: &str = "account";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ZoneMove {
    #[schemars(length(min = 1, max = 500), extend("x-keel" = json!({ "options": "dns.zone.options" }), "x-ui" = json!({ "control": "select" })))]
    ids: Vec<Id>,
    #[schemars(extend("x-keel" = json!({ "options": "keel.account.options" })))]
    account: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ZonesMoved")]
struct Moved {
    moved: u64,
}

pub(crate) fn hand_over() -> FunctionDef {
    function::<ZoneMove, Moved>(MOVE)
        .kind(Kind::Form)
        .access(Level::Reseller, MANAGE)
        .unowned()
        .ui(Form::new("dns.zone.move.title")
            .submit("dns.zone.move.submit")
            .submit_icon("move")
            .page("main", ["ids", ACCOUNT]))
        .handler(|call: Call<ZoneMove>| async move { moved(&call).await })
}

async fn moved(call: &Call<ZoneMove>) -> Result<Moved> {
    let tx = call.tx()?;
    let target = call.resolve_account(Some(call.params().account)).await?;
    let account = target.to_string();
    let rows: Vec<zone::Model> = taken(call, tx, &account)
        .await?
        .into_iter()
        .filter(|row| row.account_id != account)
        .collect();
    if rows.is_empty() {
        return Ok(Moved { moved: 0 });
    }
    let count = rows.len() as u64;
    let after = kept(tx, &account).await? + count;
    call.check_limit(LIMIT, after - 1)
        .await
        .map_err(on_account)?;
    let names: BTreeSet<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    for name in &names {
        let enclosing = parents(name)
            .into_iter()
            .filter(|parent| !names.contains(parent.as_str()))
            .collect();
        refuse_enclosed(call, tx, name, enclosing, target)
            .await
            .map_err(on_account)?;
    }
    let accounts = call.require::<dyn AccountSource>()?;
    let off = switch::off(tx, accounts.as_ref(), tx, target).await?;
    let ids: Vec<Id> = rows.iter().map(id_of).collect::<Result<_>>()?;
    let keys: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let switched: Vec<String> = rows
        .iter()
        .filter(|row| row.suspended != off)
        .map(|row| row.id.clone())
        .collect();
    let now = call.require::<dyn Clock>()?.now();
    zone::Entity::update_many()
        .col_expr(zone::Column::AccountId, Expr::value(account.as_str()))
        .col_expr(zone::Column::Suspended, Expr::value(off))
        .col_expr(zone::Column::UpdatedAt, Expr::value(now))
        .filter(zone::Column::Id.is_in(keys.iter().cloned()))
        .exec(tx)
        .await?;
    if !off && !switched.is_empty() {
        zone::Entity::update_many()
            .col_expr(zone::Column::State, Expr::value(zone::STATE_PENDING))
            .filter(zone::Column::Id.is_in(switched.iter().cloned()))
            .exec(tx)
            .await?;
    }
    let unseen = unseen(call, &rows, target).await?;
    if !unseen.is_empty() {
        zone::Entity::update_many()
            .col_expr(zone::Column::Template, Expr::value(None::<String>))
            .filter(zone::Column::Id.is_in(keys))
            .filter(zone::Column::Template.is_in(unseen))
            .exec(tx)
            .await?;
    }
    call.require::<dyn ZoneHandover>()?
        .hand_over(tx, &ids, &target)
        .await?;
    for mut row in rows {
        announce(call, MOVED, &row)?;
        row.account_id.clone_from(&account);
        announce(call, MOVED, &row)?;
    }
    let switched = Switched::new(off, switched);
    let dns = call.require::<dyn DnsProvider>()?;
    call.after_commit(move |ctx| async move { switched.publish(dns.as_ref(), &ctx).await });
    Ok(Moved { moved: count })
}

async fn taken(call: &Call<ZoneMove>, tx: &Db, account: &str) -> Result<Vec<zone::Model>> {
    let ids: BTreeSet<String> = call.params().ids.iter().map(ToString::to_string).collect();
    let before = owners(tx, &ids).await?;
    if before.len() != ids.len() {
        return Err(not_found());
    }
    refuse_outside(call, tx, before.values().map(String::as_str)).await?;
    let mut accounts: BTreeSet<&str> = before.values().map(String::as_str).collect();
    accounts.insert(account);
    for account in accounts {
        switch::serialise(tx, account).await?;
    }
    let rows = locked(tx, &ids).await?;
    let unchanged = rows.len() == before.len()
        && rows
            .iter()
            .all(|row| before.get(&row.id) == Some(&row.account_id));
    if !unchanged {
        return Err(KeelError::conflict(CHANGED));
    }
    refuse_outside(call, tx, rows.iter().map(|row| row.account_id.as_str())).await?;
    Ok(rows)
}

async fn owners<C: ConnectionTrait>(
    db: &C,
    ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>> {
    let found: Vec<(String, String)> = zone::Entity::find()
        .select_only()
        .column(zone::Column::Id)
        .column(zone::Column::AccountId)
        .filter(zone::Column::Id.is_in(ids.iter().cloned()))
        .into_tuple()
        .all(db)
        .await?;
    Ok(found.into_iter().collect())
}

async fn unseen(call: &Call<ZoneMove>, rows: &[zone::Model], account: Id) -> Result<Vec<String>> {
    let templates: BTreeSet<&str> = rows
        .iter()
        .filter_map(|row| row.template.as_deref())
        .collect();
    if templates.is_empty() {
        return Ok(Vec::new());
    }
    let source = call.require::<dyn ZoneTemplates>()?;
    let scope = AccountScope::Own(account);
    let mut unseen = Vec::new();
    for template in templates {
        let seen = match template.parse::<Id>() {
            Ok(id) => source.exists(call.tx()?, &scope, &id).await?,
            Err(_) => false,
        };
        if !seen {
            unseen.push(template.to_owned());
        }
    }
    Ok(unseen)
}

fn id_of(row: &zone::Model) -> Result<Id> {
    row.id
        .parse()
        .map_err(|_| KeelError::internal("dns.zone.error.id").param("id", row.id.as_str()))
}

fn on_account(error: KeelError) -> KeelError {
    match error.code() {
        ErrorCode::LimitExceeded | ErrorCode::Validation => error.field(ACCOUNT),
        _ => error,
    }
}
