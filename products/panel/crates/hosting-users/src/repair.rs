use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};

use crate::functions::{MANAGE, Pick, ask_host, refusal};
use crate::host::{EXISTS, Effects};
use crate::{FEATURE, user};

pub(crate) const REPAIR: &str = "hosting.user.repair";
const NOT_FAILED: &str = "hosting.user.error.not_failed";
const HELD: &str = "hosting.user.error.held";

pub(crate) fn repair() -> FunctionDef {
    function::<Pick, user::Model>(REPAIR)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .feature(FEATURE)
        .owned::<user::Entity>()
        .handler(|call: Call<Pick>| async move {
            let tx = call.tx()?;
            let row = user::Entity::find_by_id(call.params().id.to_string())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            if row.state != user::STATE_ERROR {
                return Err(KeelError::conflict(NOT_FAILED)
                    .param("name", row.name.as_str())
                    .param("state", row.state.as_str()));
            }
            let check = ask_host(&call, &row.name).await?;
            if let Some(reason) = refusal(&check) {
                tracing::warn!(
                    user = row.name.as_str(),
                    reason,
                    on_host = ?row.on_host,
                    "a retry of a hosting user finds its name taken on the host and adopts nothing"
                );
                return Err(if call.principal().level >= Level::Admin {
                    KeelError::conflict(HELD)
                        .param("name", row.name.as_str())
                        .param("reason", reason)
                } else {
                    KeelError::conflict(EXISTS).param("name", row.name.as_str())
                });
            }
            let now = call.require::<dyn Clock>()?.now();
            let retried = user::ActiveModel {
                id: Set(row.id.clone()),
                state: Set(user::STATE_PENDING.to_owned()),
                error: Set(None),
                on_host: Set(None),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await?;
            let effects = Effects::of(&call)?;
            let id = retried.id.clone();
            call.after_commit(move |ctx| async move { effects.create(&ctx, &id).await });
            Ok(retried)
        })
}
