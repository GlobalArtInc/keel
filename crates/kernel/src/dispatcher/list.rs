use keel_sdk::runtime::ListSpec;
use keel_sdk::ui::SELECTED_TOKEN;
use keel_sdk::{FunctionDef, KeelError};
use keel_types::{Kind, ListQuery, ScreenUi, Total};
use serde_json::{Map, Number, Value};

pub fn admitted(
    def: &FunctionDef,
    visible: impl Fn(&str) -> bool,
    params: &Value,
) -> Result<Option<ListSpec>, KeelError> {
    if let Some(spec) = def.list_spec() {
        return Ok(Some(seen(spec, visible)));
    }
    if def.kind() == Kind::List {
        let declared = ListSpec {
            default_sort: None,
            ..ListSpec::new(def.ui(), def.limits())
        };
        let seen = seen(&declared, visible);
        if seen != declared {
            let query: ListQuery = serde_json::from_value(params.clone())
                .map_err(|error| KeelError::validation("keel.error.validation").source(error))?;
            seen.check(query)?;
        }
    }
    Ok(None)
}

fn seen(spec: &ListSpec, visible: impl Fn(&str) -> bool) -> ListSpec {
    let mut seen = spec.clone();
    seen.search.retain(|key| visible(key));
    seen.sortable.retain(|key| visible(key));
    seen.filterable.retain(|key| visible(key));
    seen.totals.retain(|(key, _)| visible(key));
    seen.default_sort.take_if(|sort| !visible(&sort.key));
    seen
}

pub fn totals(spec: &ListSpec, visible: impl Fn(&str) -> bool, page: &mut Value) {
    if spec.totals.is_empty() {
        return;
    }
    let Some(rows) = page.get("data").and_then(Value::as_array) else {
        return;
    };
    let mut totals = Map::new();
    for (key, total) in &spec.totals {
        if !visible(key) {
            continue;
        }
        let value = match total {
            Total::Count => Value::from(
                rows.iter()
                    .filter(|row| row.get(key).is_some_and(|value| !value.is_null()))
                    .count(),
            ),
            _ => {
                let values: Vec<&Number> = rows
                    .iter()
                    .filter_map(|row| row.get(key).and_then(Value::as_number))
                    .collect();
                aggregate(*total, &values)
            }
        };
        totals.insert(key.clone(), value);
    }
    page["totals"] = Value::Object(totals);
}

pub fn notice(page: &mut Value, callable: impl Fn(&str) -> bool, runs: impl Fn(&str) -> bool) {
    let Some(notice) = page.get_mut("notice").and_then(Value::as_object_mut) else {
        return;
    };
    let opens = notice.get("open").is_some_and(|open| {
        open.get("screen")
            .and_then(Value::as_str)
            .is_some_and(callable)
            && open
                .get("action")
                .is_none_or(|action| action.as_str().is_some_and(runs))
    });
    if !opens {
        notice.remove("open");
    }
}

pub fn without_rows<'a>(ui: Option<&'a ScreenUi>, name: &str) -> Option<&'a keel_types::Action> {
    let ui = ui?;
    let action = ui.actions.iter().find(|action| action.id == name)?;
    let by_rows = ui.row_actions.contains(&action.id)
        || matches!(
            action.role,
            keel_types::ActionRole::Delete | keel_types::ActionRole::Group
        )
        || action
            .params
            .values()
            .any(|value| value.as_str() == Some(SELECTED_TOKEN));
    (!by_rows).then_some(action)
}

fn aggregate(total: Total, values: &[&Number]) -> Value {
    let integers: Option<Vec<i64>> = values.iter().map(|number| number.as_i64()).collect();
    let floats: Vec<f64> = values.iter().filter_map(|number| number.as_f64()).collect();
    match total {
        Total::Count => Value::from(values.len()),
        Total::Sum => match integers {
            Some(integers) => Value::from(integers.iter().sum::<i64>()),
            None => Value::from(floats.iter().sum::<f64>()),
        },
        Total::Avg => {
            if floats.is_empty() {
                Value::Null
            } else {
                Value::from(floats.iter().sum::<f64>() / floats.len() as f64)
            }
        }
        Total::Min => match integers {
            Some(integers) => integers
                .iter()
                .min()
                .map_or(Value::Null, |min| Value::from(*min)),
            None => floats
                .iter()
                .copied()
                .reduce(f64::min)
                .map_or(Value::Null, Value::from),
        },
        Total::Max => match integers {
            Some(integers) => integers
                .iter()
                .max()
                .map_or(Value::Null, |max| Value::from(*max)),
            None => floats
                .iter()
                .copied()
                .reduce(f64::max)
                .map_or(Value::Null, Value::from),
        },
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::prelude::*;
    use keel_types::ColumnType;

    use super::*;

    fn spec(totals: &[(&str, Total)]) -> ListSpec {
        ListSpec {
            totals: totals
                .iter()
                .map(|(key, total)| ((*key).to_owned(), *total))
                .collect(),
            ..ListSpec::default()
        }
    }

    #[test]
    fn a_list_that_reads_its_own_query_is_refused_a_hidden_column_before_it_runs() {
        let def = function::<ListQuery, Page<Value>>("t.item.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("t.item.list.title")
                .column(Column::new("title", ColumnType::Text))
                .column(Column::new("note", ColumnType::Text).level(Level::Admin)))
            .handler(|_: Call<ListQuery>| async { unreachable!() });
        let by = |key: &str| json!({ "filters": [{ "key": key, "value": "x" }] });
        for key in ["note", "nothing"] {
            let refused = admitted(&def, |key| key != "note", &by(key)).unwrap_err();
            assert_eq!(refused.key(), "keel.error.list.not_filterable");
            assert_eq!(refused.field_path(), Some("filters[0].key"));
            assert!(admitted(&def, |_| true, &by(key)).unwrap().is_none());
        }
        assert!(
            admitted(&def, |key| key != "note", &by("title"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_notice_keeps_its_link_only_for_a_screen_the_caller_may_open() {
        let cut = |open: Value| {
            let mut page = json!({ "data": [], "notice": { "title": "t", "open": open } });
            notice(
                &mut page,
                |screen| screen == "t.item.edit",
                |action| action == "back",
            );
            page["notice"].clone()
        };
        let kept = json!({ "label": "l", "screen": "t.item.edit" });
        assert_eq!(cut(kept.clone()), json!({ "title": "t", "open": kept }));
        let runs = json!({ "label": "l", "screen": "t.item.edit", "action": "back" });
        assert_eq!(cut(runs.clone()), json!({ "title": "t", "open": runs }));
        for open in [
            json!({ "label": "l", "screen": "t.item.purge" }),
            json!({ "label": "l", "screen": 7 }),
            json!({ "label": "l" }),
            json!({ "label": "l", "screen": "t.item.edit", "action": "purge" }),
            Value::Null,
        ] {
            assert_eq!(cut(open), json!({ "title": "t" }));
        }
        let mut bare = json!({ "data": [] });
        notice(&mut bare, |_| false, |_| false);
        assert_eq!(bare, json!({ "data": [] }));
    }

    #[test]
    fn a_notice_runs_only_an_action_that_needs_no_rows() {
        let button = |id: &str, role| Action::new(id, role).function("t.item.run");
        let def = function::<ListQuery, Page<Value>>("t.item.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("t.item.list.title")
                .column(Column::new("title", ColumnType::Text))
                .action(button("back", ActionRole::Button))
                .action(button("each", ActionRole::Button))
                .action(button("drop", ActionRole::Delete))
                .action(button("stop", ActionRole::Group))
                .action(button("take", ActionRole::Button).params([("ids", "$selected")]))
                .row_actions(["each"]))
            .handler(|_: Call<ListQuery>| async { unreachable!() });
        let ui = def.descriptor().unwrap().ui;
        let runs = |name| without_rows(ui.as_ref(), name).is_some();
        assert!(runs("back"));
        for name in ["each", "drop", "stop", "take", "purge"] {
            assert!(!runs(name), "{name}");
        }
    }

    #[test]
    fn totals_are_computed_over_the_rows_of_the_page_for_every_declared_column() {
        let mut page = json!({
            "data": [ { "pages": 10, "rating": 1.5, "title": "a" }, { "pages": 5, "rating": 2.5, "title": "b" }, { "pages": 1, "title": "c" } ],
            "total": 3, "totals": null
        });
        totals(
            &spec(&[
                ("pages", Total::Sum),
                ("rating", Total::Avg),
                ("title", Total::Count),
            ]),
            |_| true,
            &mut page,
        );
        assert_eq!(
            page["totals"],
            json!({ "pages": 16, "rating": 2.0, "title": 3 })
        );
        let mut page = json!({ "data": [ { "pages": 1.5 }, { "pages": 2 } ], "total": 2 });
        totals(&spec(&[("pages", Total::Min)]), |_| true, &mut page);
        assert_eq!(page["totals"]["pages"], json!(1.5));
        let mut page = json!({ "data": [ { "pages": 4 }, { "pages": 2 } ], "total": 2 });
        totals(&spec(&[("pages", Total::Max)]), |_| true, &mut page);
        assert_eq!(page["totals"]["pages"], json!(4));
    }

    #[test]
    fn a_column_the_caller_cannot_see_has_no_total_even_on_an_empty_page() {
        let mut page = json!({ "data": [ { "title": "a" } ], "total": 1, "totals": null });
        totals(
            &spec(&[("pages", Total::Sum)]),
            |key| key != "pages",
            &mut page,
        );
        assert_eq!(page["totals"], json!({}));
        let mut page = json!({ "data": [], "total": 0, "totals": null });
        totals(
            &spec(&[("pages", Total::Sum), ("rating", Total::Avg)]),
            |key| key != "rating",
            &mut page,
        );
        assert_eq!(page["totals"], json!({ "pages": 0 }));
        let mut page = json!({ "data": [], "total": 0, "totals": null });
        totals(
            &spec(&[("pages", Total::Sum), ("rating", Total::Avg)]),
            |_| true,
            &mut page,
        );
        assert_eq!(page["totals"], json!({ "pages": 0, "rating": null }));
        let mut page = json!({ "data": [ { "pages": 1 } ], "total": 1, "totals": null });
        totals(&spec(&[]), |_| true, &mut page);
        assert_eq!(page["totals"], Value::Null);
    }
}
