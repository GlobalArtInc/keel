use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::{Expr, Query};
use keel::sdk::sea_orm::{ColumnTrait, Condition, EntityTrait};
use keel::sdk::system::AccountSource;

pub(crate) const EVERYONE: &str = "everyone";
pub(crate) const ACCOUNTS: &str = "accounts";
pub(crate) const ADMINS: &str = "admins";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub enum Audience {
    Everyone,
    Accounts,
    Admins,
}

impl Audience {
    pub const fn as_str(self) -> &'static str {
        match self {
            Audience::Everyone => EVERYONE,
            Audience::Accounts => ACCOUNTS,
            Audience::Admins => ADMINS,
        }
    }
}

pub trait Shown: EntityTrait {
    type Viewer: EntityTrait;

    fn id_column() -> Self::Column;
    fn audience_column() -> Self::Column;
    fn object_column() -> <Self::Viewer as EntityTrait>::Column;
    fn viewer_column() -> <Self::Viewer as EntityTrait>::Column;
}

pub async fn shown_to<E: Shown>(
    accounts: &dyn AccountSource,
    account: &Id,
    db: &Db,
) -> Result<Condition> {
    let chain: Vec<String> = accounts
        .ancestry(*account, db)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let account = account.to_string();
    let named = Query::select()
        .column(E::object_column())
        .from(E::Viewer::default())
        .and_where(E::viewer_column().is_in(chain.iter().cloned()))
        .to_owned();
    Ok(Condition::all()
        .add(Expr::val(account.as_str()).is_in(chain))
        .add(
            Condition::any()
                .add(E::audience_column().eq(EVERYONE))
                .add(
                    Condition::all()
                        .add(E::audience_column().eq(ACCOUNTS))
                        .add(E::id_column().in_subquery(named)),
                )
                .add(
                    Condition::all()
                        .add(E::audience_column().eq(ADMINS))
                        .add(Expr::val(account.as_str()).eq(Id::ROOT_ACCOUNT.to_string())),
                ),
        ))
}
