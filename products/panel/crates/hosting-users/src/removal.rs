use keel::prelude::{Db, KeelError, Result, Value, json};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{QueryOrder, Set};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

const WAITING: &str = "hosting.user.removal";
const NOT_LOCKED: &str = "hosting.user.removal_not_locked";
const RESTORED: &str = "hosting.user.removal_restored";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_user_removal")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub uid: Option<i64>,
    pub home: Option<String>,
    pub locked: bool,
    pub confirmed: bool,
    pub error: String,
    pub created_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn waiting(db: &Db) -> Result<Vec<Model>> {
    Ok(Entity::find().order_by_asc(Column::Id).all(db).await?)
}

pub(crate) async fn owe(db: &Db, row: Model) -> Result<()> {
    let again = OnConflict::column(Column::Id)
        .update_columns([
            Column::Uid,
            Column::Home,
            Column::Locked,
            Column::Confirmed,
            Column::Error,
        ])
        .to_owned();
    Entity::insert(ActiveModel {
        id: Set(row.id),
        name: Set(row.name),
        uid: Set(row.uid),
        home: Set(row.home),
        locked: Set(row.locked),
        confirmed: Set(row.confirmed),
        error: Set(row.error),
        created_at: Set(row.created_at),
    })
    .on_conflict(again)
    .exec_without_returning(db)
    .await?;
    Ok(())
}

pub(crate) async fn held_up_by(db: &Db, id: &str, why: &str) -> Result<()> {
    Entity::update_many()
        .col_expr(Column::Error, Expr::value(why))
        .filter(Column::Id.eq(id))
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn over(db: &Db, id: &str) -> Result<()> {
    Entity::delete_by_id(id).exec(db).await?;
    Ok(())
}

pub(crate) fn reason(error: &KeelError) -> String {
    let detail = error.params().get("detail").and_then(Value::as_str);
    detail.unwrap_or(error.key()).to_owned()
}

fn key_of(row: &Model) -> &'static str {
    match (row.confirmed, row.locked) {
        (true, true) => WAITING,
        (true, false) => NOT_LOCKED,
        (false, _) => RESTORED,
    }
}

pub(crate) fn problems() -> ProblemSource {
    ProblemSource::new(WAITING, |db| async move {
        waiting(&db)
            .await?
            .into_iter()
            .map(|row| {
                Raise::new(key_of(&row), &row.id, Severity::Warning)
                    .params(json!({ "name": row.name, "detail": row.error }))
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;

    #[test]
    fn an_account_is_called_locked_only_when_it_is() {
        for (confirmed, locked, key) in [
            (true, true, WAITING),
            (true, false, NOT_LOCKED),
            (false, true, RESTORED),
            (false, false, RESTORED),
        ] {
            let row = Model {
                id: "one".to_owned(),
                name: "hp_alice".to_owned(),
                uid: None,
                home: None,
                locked,
                confirmed,
                error: "host.error.unreachable".to_owned(),
                created_at: DateTime::UNIX_EPOCH,
            };
            assert_eq!(key_of(&row), key, "{confirmed} {locked}");
        }
    }
}
