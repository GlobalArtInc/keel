use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ActiveModelTrait, EntityTrait, QuerySelect, Set};
use keel_sdk::system::SecretCipher;
use keel_storage::{Fault, Invalid, Place, Step};

use super::entity::{ActiveModel, Entity, Model};
use super::given::{address_of, place_of, reached, word_of};
use super::probe::probe;
use super::reason::{Reason, unfit};
use super::{
    CHECK, CHECKED, DOWN, ERROR_SEALED, EVENT_TESTED, FULL, ID_MAX, MANAGE, WORKS, Words,
    continuation, found, missing, record, unsealed,
};

const SCOPE: &str = "storage";
const OK: &str = "ok";
const FAILED: &str = "failed";
const SKIPPED: &str = "skipped";
const LEFT: &str = "backup.storage.check.left";
const LINES: [Line; 7] = [
    Line::Address,
    Line::Key,
    Line::List,
    Line::Write,
    Line::Read,
    Line::Parts,
    Line::Delete,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Line {
    Address,
    Key,
    List,
    Write,
    Read,
    Parts,
    Delete,
}

impl Line {
    fn name(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Key => "key",
            Self::List => "list",
            Self::Write => "write",
            Self::Read => "read",
            Self::Parts => "parts",
            Self::Delete => "delete",
        }
    }

    fn of(step: Step, fault: &Fault) -> Self {
        match (step, fault) {
            (Step::Address | Step::Tls, _) => Self::Address,
            (Step::List, Fault::AccessKey | Fault::SecretKey | Fault::Clock { .. }) => Self::Key,
            (Step::List, _) => Self::List,
            (Step::Write, _) => Self::Write,
            (Step::Read, _) => Self::Read,
            (Step::Parts, _) => Self::Parts,
            (Step::Delete, _) => Self::Delete,
        }
    }

    fn result(self, failed: Option<&(Step, Fault)>) -> &'static str {
        let Some((step, fault)) = failed else {
            return OK;
        };
        let at = Self::of(*step, fault);
        let is_key_known = at != Self::List || matches!(fault, Fault::Denied | Fault::Bucket);
        if self == at {
            FAILED
        } else if self > at || (self == Self::Key && !is_key_known) {
            SKIPPED
        } else {
            OK
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageStep",
    rename_all = "camelCase"
)]
struct Told {
    id: &'static str,
    step: String,
    result: &'static str,
    detail: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupStorageChecked",
    rename_all = "camelCase"
)]
struct Outcome {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    seen: DateTime<Utc>,
    state: String,
    region: String,
    style: String,
    error: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupStorageRecorded")]
struct Recorded {
    recorded: bool,
}

struct Checking;

#[async_trait]
impl ListSource for Checking {
    type Row = Told;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Told>> {
        let principal = continuation(call.principal(), CHECK)?;
        let id = call
            .params()
            .scope
            .get(SCOPE)
            .and_then(Value::as_str)
            .ok_or_else(missing)?;
        let row = found(call.db(), id).await?;
        let secret = unsealed(
            call.require::<dyn SecretCipher>()?.as_ref(),
            &row.secret_sealed,
        )?;
        let place = place_of(&row).map_err(|_| KeelError::unavailable(ERROR_SEALED))?;
        let reached = reached(
            place,
            &row.access_key,
            secret.expose(),
            row.storage_class.as_deref(),
        )
        .map_err(|invalid| match invalid {
            Invalid::Trust => unfit(invalid),
            _ => KeelError::unavailable(ERROR_SEALED),
        })?;
        let checked = probe(call, &reached).await;
        let now = call.require::<dyn Clock>()?.now();
        let place = &reached.place;
        let reason = |(step, fault): &(Step, Fault)| Reason::of(*step, fault, place, now);
        let failed = checked.failed.as_ref();
        let outcome = Outcome {
            state: state_after(failed).to_owned(),
            region: checked.region.clone(),
            style: word_of(checked.style).to_owned(),
            error: failed.map(|failed| reason(failed).stored()),
            seen: row.updated_at,
            id: row.id,
        };
        record(call, principal, CHECKED, json!(outcome)).await?;
        let words = Words::of(call)?;
        let data: Vec<Told> = LINES
            .into_iter()
            .map(|line| {
                let result = line.result(failed);
                Told {
                    id: line.name(),
                    step: words.say(&format!("backup.storage.step.{}", line.name()), Value::Null),
                    result,
                    detail: match (result, failed) {
                        (FAILED, Some(failed)) => Some(reason(failed).said(&words)),
                        (OK, _) => Some(done(&words, line, place, &checked.region)),
                        _ => None,
                    },
                }
            })
            .collect();
        let total = data.len() as u64;
        let page = Page::new(data, total)
            .heading(words.say("backup.storage.check.heading", json!({ "name": row.name })));
        Ok(if checked.left {
            page.notes([words.say(LEFT, json!({ "place": within(place, "check") }))])
        } else {
            page
        })
    }
}

fn state_after(failed: Option<&(Step, Fault)>) -> &'static str {
    match failed {
        None | Some((Step::Delete, _)) => WORKS,
        Some((_, Fault::NoRoom)) => FULL,
        Some(_) => DOWN,
    }
}

fn done(words: &Words, line: Line, place: &Place, region: &str) -> String {
    match line {
        Line::Address => address_of(place.endpoint()).to_owned(),
        Line::Key => words.say("backup.storage.done.key", json!({ "region": region })),
        Line::List => within(place, ""),
        _ => words.say(&format!("backup.storage.done.{}", line.name()), Value::Null),
    }
}

fn within(place: &Place, folder: &str) -> String {
    [place.bucket(), place.prefix(), folder]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

pub(super) fn check() -> FunctionDef {
    function::<ListQuery, Page<Told>>(CHECK)
        .kind(Kind::List)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(List::new("backup.storage.check.title")
            .scope([SCOPE])
            .column(Column::new("step", ColumnType::Text).primary())
            .column(Column::new("result", ColumnType::Status).map([
                (OK, Tone::Success),
                (FAILED, Tone::Danger),
                (SKIPPED, Tone::Neutral),
            ]))
            .column(Column::new("detail", ColumnType::Text))
            .action(Action::new("refresh", ActionRole::Refresh).icon("refresh-cw"))
            .empty("backup.storage.check.empty", None))
        .source(Checking)
}

pub(super) fn checked() -> FunctionDef {
    function::<Outcome, Recorded>(CHECKED)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Outcome>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let current: Option<Model> = Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?;
            let Some(current) = current.filter(|row| row.updated_at == params.seen) else {
                return Ok(Recorded { recorded: false });
            };
            let mut row: ActiveModel = current.into();
            row.state = Set(params.state.clone());
            row.error = Set(params.error.clone());
            row.checked_at = Set(call.require::<dyn Clock>()?.now());
            if params.state == WORKS {
                row.region = Set(params.region.clone());
                row.style = Set(Some(params.style.clone()));
            }
            row.update(tx).await?;
            call.emit(EVENT_TESTED, &json!({ "id": params.id }))?;
            Ok(Recorded { recorded: true })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_passed_what_failed_and_what_was_not_reached_are_told_apart() {
        let told = |failed: Option<(Step, Fault)>| {
            LINES
                .map(|line| line.result(failed.as_ref()).chars().next().expect("a word"))
                .iter()
                .collect::<String>()
        };
        let cases = [
            (None, "ooooooo"),
            (Some((Step::Address, Fault::Unknown)), "fssssss"),
            (Some((Step::Tls, Fault::Certificate)), "fssssss"),
            (Some((Step::List, Fault::AccessKey)), "ofsssss"),
            (Some((Step::List, Fault::Denied)), "oofssss"),
            (Some((Step::List, Fault::NotStorage)), "osfssss"),
            (Some((Step::Write, Fault::NoRoom)), "ooofsss"),
            (Some((Step::Parts, Fault::Denied)), "ooooofs"),
            (Some((Step::Delete, Fault::Denied)), "oooooof"),
        ];
        for (failed, expected) in cases {
            assert_eq!(told(failed.clone()), expected, "{failed:?}");
        }
    }
}
