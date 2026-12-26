use std::str::FromStr;

use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Condition, Expr, SimpleExpr};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Select};
use keel::sdk::system::Texts;

const STATUS: &str = "status";

pub(crate) fn folded(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

pub(crate) fn word(
    texts: &dyn Texts,
    lang: &str,
    entity: &str,
    column: &str,
    state: &str,
) -> String {
    let key = format!("{entity}.{column}.{state}");
    texts
        .text(lang, &key, &json!({}))
        .unwrap_or_else(|| state.to_owned())
}

pub fn searched<E: EntityTrait>(
    select: Select<E>,
    call: &Call<ListQuery>,
    spec: &ListSpec,
    entity: &str,
    states: &[&str],
    shown: Option<SimpleExpr>,
) -> Result<(Select<E>, ListSpec)> {
    let rest = ListSpec {
        search: Vec::new(),
        ..spec.clone()
    };
    let needle = call.params().search.trim();
    if needle.is_empty() || spec.search.is_empty() {
        return Ok((select, rest));
    }
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let pattern = format!("%{}%", escape_like(needle));
    let needle = folded(needle);
    let mut shown = shown.map(|shown| shown.like(format!("%{}%", escape_like(&needle))));
    let mut any = Condition::any();
    for key in &spec.search {
        let column = E::Column::from_str(key).map_err(|_| {
            KeelError::validation("keel.error.list.unknown_field")
                .field("search")
                .param("field", key.as_str())
        })?;
        any = any.add(Expr::col(column.as_column_ref()).ilike(pattern.as_str()));
        if key == STATUS {
            let said = states.iter().copied().filter(|state| {
                folded(&word(texts.as_ref(), lang, entity, STATUS, state)).contains(&needle)
            });
            any = any.add(column.is_in(said)).add_option(shown.take());
        }
    }
    Ok((select.filter(any), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_that_people_type_for_one_another_are_one() {
        assert_eq!(folded("РАЗВЁРНУТ"), folded("Развернут"));
        assert_ne!(folded("Готов"), folded("Готово"));
    }
}
