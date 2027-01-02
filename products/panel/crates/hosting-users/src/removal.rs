use keel::prelude::{Db, KeelError, Result, Value, json};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{IntoActiveModel, QueryOrder, QuerySelect};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

const WAITING: &str = "hosting.user.removal";
const NOT_LOCKED: &str = "hosting.user.removal_not_locked";
const RESTORED: &str = "hosting.user.removal_restored";
pub(crate) const UNSURE: &str = "hosting.user.removal_unsure";
pub(crate) const UNTRIED: &str = "";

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

pub(crate) async fn find(db: &Db, id: &str) -> Result<Option<Model>> {
    Ok(Entity::find_by_id(id).one(db).await?)
}

pub(crate) async fn keeps_name(db: &Db, name: &str) -> Result<bool> {
    let owed: Option<String> = Entity::find()
        .select_only()
        .column(Column::Id)
        .filter(Column::Name.eq(name))
        .into_tuple()
        .one(db)
        .await?;
    Ok(owed.is_some())
}

pub(crate) async fn owe(db: &Db, row: Model) -> Result<()> {
    Entity::insert(row.into_active_model())
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub(crate) async fn keep(db: &Db, row: &Model) -> Result<()> {
    let mut update = Entity::update_many()
        .col_expr(Column::Locked, Expr::value(row.locked))
        .col_expr(Column::Error, Expr::value(row.error.as_str()))
        .filter(Column::Id.eq(row.id.as_str()));
    if let Some(uid) = row.uid {
        update = update.col_expr(Column::Uid, Expr::value(uid));
    }
    if let Some(home) = &row.home {
        update = update.col_expr(Column::Home, Expr::value(home.as_str()));
    }
    update.exec(db).await?;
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
        (false, _) => RESTORED,
        (true, _) if row.error == UNSURE => UNSURE,
        (true, true) => WAITING,
        (true, false) => NOT_LOCKED,
    }
}

pub(crate) fn problems() -> ProblemSource {
    ProblemSource::new(WAITING, |db| async move {
        waiting(&db)
            .await?
            .into_iter()
            .filter(|row| !row.confirmed || row.error != UNTRIED)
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
    fn an_account_is_called_locked_only_when_it_is_and_unsure_only_when_nobody_restored_it() {
        for (confirmed, locked, error, key) in [
            (true, true, "host.error.unreachable", WAITING),
            (true, false, "host.error.unreachable", NOT_LOCKED),
            (true, false, UNSURE, UNSURE),
            (true, true, UNSURE, UNSURE),
            (false, true, "host.error.unreachable", RESTORED),
            (false, false, UNSURE, RESTORED),
        ] {
            let row = Model {
                id: "one".to_owned(),
                name: "hp_alice".to_owned(),
                uid: None,
                home: None,
                locked,
                confirmed,
                error: error.to_owned(),
                created_at: DateTime::UNIX_EPOCH,
            };
            assert_eq!(key_of(&row), key, "{confirmed} {locked} {error}");
        }
    }
}
