use keel_sdk::Id;
use keel_sdk::sea_orm::ColumnTrait;
use keel_sdk::sea_orm::sea_query::{PgFunc, SimpleExpr};

pub(crate) fn among(column: impl ColumnTrait, ids: &[Id]) -> SimpleExpr {
    let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
    column.into_expr().eq(PgFunc::any(ids))
}
