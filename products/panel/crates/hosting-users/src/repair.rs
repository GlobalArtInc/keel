use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, NotSet, QuerySelect, Set};
use keel::sdk::system::AccountSource;
use keel::types::AccountState;
use keel_host::api::{AccountState as Held, UserCheck};

use crate::asked::{self, Asked};
use crate::functions::{MANAGE, Pick, ask_account, ask_host, refusal};
use crate::host::{EXISTS, Effects};
use crate::making::Making;
use crate::user;

pub(crate) const REPAIR: &str = "hosting.user.repair";
const NOT_FAILED: &str = "hosting.user.error.not_failed";
const HELD: &str = "hosting.user.error.held";
const MOVED: &str = "hosting.user.error.moved";
const FOREIGN: &str = "hosting.user.error.foreign";
const OUT_OF_SERVICE: &str = "hosting.user.error.out_of_service";
const UNCHECKED: &str = "hosting.user.error.unchecked";

pub(crate) fn repair(asked: Arc<Asked>) -> FunctionDef {
    function::<Pick, user::Model>(REPAIR)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<user::Entity>()
        .handler(move |call: Call<Pick>| {
            let asked = Arc::clone(&asked);
            async move { retry(&call, &asked).await }
        })
}

pub(crate) async fn check(call: Call<Value>, asked: Arc<Asked>) -> Result<Before> {
    let Some(id) = call.params()["id"].as_str() else {
        return Ok(Before::Proceed);
    };
    let Some(row) = call
        .account_scope()
        .apply(user::Entity::find_by_id(id))
        .one(call.db())
        .await?
    else {
        return Ok(Before::Proceed);
    };
    if !user::waits_for_retry(&row, call.require::<dyn Clock>()?.now()) {
        return Ok(Before::Proceed);
    }
    let making = call.require::<Making>()?;
    if making.made(&row.id).is_some() || (row.state == user::STATE_PENDING && making.taken(&row.id))
    {
        asked.note(&call, &asked::row(&row.id));
        return Ok(Before::Proceed);
    }
    let check = ask_host(&call, &row.name).await?;
    if let Some(home) = row.home.as_deref()
        && let Some(standing @ (Held::Ours | Held::Foreign)) = check.account
    {
        own(&call, &row.name, home, standing).await?;
        asked.note(&call, &asked::row(&row.id));
        return Ok(Before::Proceed);
    }
    if let Some(reason) = refusal(&check) {
        tracing::warn!(
            user = row.name.as_str(),
            reason,
            on_host = ?row.on_host,
            "a retry of a hosting user finds its name taken on the host and adopts nothing"
        );
        return Err(held(&call, &check, &row.name, reason));
    }
    asked.note(&call, &asked::absent(&row.id));
    asked.note(&call, &asked::row(&row.id));
    Ok(Before::Proceed)
}

async fn own<P>(call: &Call<P>, name: &str, home: &str, standing: Held) -> Result<()> {
    let found = if standing == Held::Ours {
        Some(ask_account(call, name).await?)
    } else {
        None
    };
    if found.as_ref().is_some_and(|found| found.home == home) {
        return Ok(());
    }
    tracing::warn!(
        user = name,
        home,
        found = found.as_ref().map(|found| found.home.as_str()),
        "a retry of a hosting user finds an account or a group of its name that is not as the panel recorded it; nothing is changed"
    );
    if call.principal().level < Level::Admin {
        return Err(KeelError::conflict(EXISTS).param("name", name));
    }
    let error = match found {
        Some(found) => KeelError::conflict(MOVED).param("found", found.home),
        None => KeelError::conflict(FOREIGN),
    };
    Err(error.param("name", name).param("home", home))
}

async fn retry(call: &Call<Pick>, asked: &Asked) -> Result<user::Model> {
    let tx = call.tx()?;
    let row = user::Entity::find_by_id(call.params().id.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    let now = call.require::<dyn Clock>()?.now();
    if !user::waits_for_retry(&row, now) {
        return Err(KeelError::conflict(NOT_FAILED)
            .param("name", row.name.as_str())
            .param("state", row.state.as_str()));
    }
    let account: Id = row.account_id.parse().map_err(|_| {
        KeelError::internal("hosting.user.error.account").param("account", row.account_id.as_str())
    })?;
    if !in_service(call, account, tx).await? {
        return Err(KeelError::conflict(OUT_OF_SERVICE).param("name", row.name.as_str()));
    }
    if !asked.take(call, &asked::row(&row.id)) {
        return Err(KeelError::conflict(UNCHECKED).param("name", row.name.as_str()));
    }
    let home = if asked.take(call, &asked::absent(&row.id)) {
        Set(None)
    } else {
        NotSet
    };
    let retried = user::ActiveModel {
        id: Set(row.id.clone()),
        home,
        state: Set(user::STATE_PENDING.to_owned()),
        error: Set(None),
        on_host: Set(None),
        confirmed: Set(false),
        updated_at: Set(now),
        ..Default::default()
    }
    .update(tx)
    .await?;
    let effects = Effects::of(call)?;
    let id = retried.id.clone();
    call.after_commit(move |ctx| async move { effects.create(&ctx, &id).await });
    Ok(retried)
}

async fn in_service<P>(call: &Call<P>, account: Id, tx: &Db) -> Result<bool> {
    let accounts = call.require::<dyn AccountSource>()?;
    let own = accounts.held_by_id(account, tx).await?;
    if own.is_none_or(|found| found.state != AccountState::Active) {
        return Ok(false);
    }
    for above in accounts.ancestry(account, tx).await? {
        if above == account {
            continue;
        }
        let standing = accounts.by_id(above, tx).await?;
        if standing.is_none_or(|found| found.state != AccountState::Active) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn held<P>(call: &Call<P>, check: &UserCheck, name: &str, reason: &'static str) -> KeelError {
    if call.principal().level < Level::Admin {
        return KeelError::conflict(EXISTS).param("name", name);
    }
    if check.account == Some(Held::Ours) {
        return KeelError::conflict(HELD).param("name", name);
    }
    let mut error = KeelError::conflict(reason).param("name", name);
    if let Some(home) = check.homes.iter().find(|home| !home.free) {
        error = error.param("path", home.path.as_str());
    }
    error
}
