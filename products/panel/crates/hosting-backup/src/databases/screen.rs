use std::collections::BTreeSet;

use keel::prelude::*;
use keel_system::cron::api::Timing;

use super::look::{Found, Seen, seen};
use super::making::known;
use super::rules::{OfServer, ServerRule, viewed};
use super::{SCOPE_SERVER, check::State};
use crate::rules::timed;
use crate::seat::Voice;
use crate::{READ, rule};

const FORM: &str = "hosting.backup.database.rule.form";
pub(super) const OPTIONS: &str = "hosting.backup.database.rule.options";
const SILENT: &str = "hosting.backup.database.rule.note.silent";
const REFUSED: &str = "hosting.backup.database.rule.note.refused";
const BY_HAND: &str = "hosting.backup.database.rule.note.by_hand";
const READ_ONLY: &str = "hosting.backup.database.rule.note.readable";
const BEYOND: &str = "hosting.backup.database.rule.note.beyond";
const HINT_GIB: &str = "hosting.backup.database.rule.hint.gib";
const HINT_MIB: &str = "hosting.backup.database.rule.hint.mib";
const HINT_OWNER: &str = "hosting.backup.database.rule.hint.owner";
const HINT_CLOSED: &str = "hosting.backup.database.rule.hint.closed";
const HINT_UNCHECKED: &str = "hosting.backup.database.rule.hint.unchecked";
const HINT_ABSENT: &str = "hosting.backup.database.rule.hint.absent";
const SEPARATOR: &str = " · ";
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseRuleForm",
    rename_all = "camelCase"
)]
struct Opened {
    #[serde(flatten)]
    rule: ServerRule,
    notes: Vec<Notice>,
}

pub(super) fn form() -> Form {
    timed(
        Form::new("hosting.backup.database.rule.edit.title")
            .read(FORM)
            .page("which", ["enabled", "which", "databases"])
            .hint_from("serverName")
            .notes_from("notes"),
        Timing::FIELDS,
    )
    .field("databases")
    .show_if("which == 'chosen'")
}

pub(crate) fn rule_form() -> FunctionDef {
    function::<OfServer, Opened>(FORM)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OfServer>| async move {
            let server = known(&call, &call.params().server.to_string()).await?;
            let seen = seen(&call, &server.id).await?;
            let notes = notes(&Voice::of(&call).await?, &server.login, &seen);
            let rule = viewed(&call, server).await?;
            Ok(Opened { rule, notes })
        })
}

pub(crate) fn rule_options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let server = call
                .params()
                .scope
                .get(SCOPE_SERVER)
                .and_then(Value::as_str)
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let server = known(&call, server).await?;
            let seen = seen(&call, &server.id).await?;
            let saved = rule::of_server(&server.id)
                .one(call.db())
                .await?
                .map(|saved| saved.chosen())
                .unwrap_or_default();
            Ok(Choices {
                data: choices(&Voice::of(&call).await?, &seen, saved),
                more: false,
                total: None,
            })
        })
}

fn notes(voice: &Voice, login: &str, seen: &Seen) -> Vec<Notice> {
    let warning = |text: String| Notice::new("").tone(NoticeTone::Warning).text(text);
    match seen {
        Seen::Silent(None) => vec![warning(voice.say(SILENT, Value::Null))],
        Seen::Silent(Some((key, params))) => {
            let reason = voice.say(key, params.clone());
            vec![warning(voice.say(REFUSED, json!({ "reason": reason })))]
        }
        Seen::Answered {
            commands, by_hand, ..
        } => {
            let advised =
                [(false, READ_ONLY), (true, BEYOND)]
                    .into_iter()
                    .filter_map(|(beyond, key)| {
                        let sql: Vec<&str> = commands
                            .iter()
                            .filter(|command| command.beyond_reading == beyond)
                            .map(|command| command.sql.as_str())
                            .collect();
                        (!sql.is_empty()).then(|| {
                            warning(voice.say(key, json!({ "login": login })))
                                .command(sql.join("\n"))
                        })
                    });
            let left = (!by_hand.is_empty()).then(|| {
                let params = json!({ "databases": by_hand.join(", "), "login": login });
                warning(voice.say(BY_HAND, params))
            });
            advised.chain(left).collect()
        }
    }
}

fn choices(voice: &Voice, seen: &Seen, saved: Vec<String>) -> Vec<Choice> {
    let Seen::Answered { databases, .. } = seen else {
        return saved
            .into_iter()
            .map(|name| Choice::new(name.clone(), name))
            .collect();
    };
    let listed: BTreeSet<&str> = databases.iter().map(|found| found.name.as_str()).collect();
    let gone = saved
        .into_iter()
        .filter(|name| !listed.contains(name.as_str()))
        .map(|name| Choice::new(name.clone(), name).hint(voice.say(HINT_ABSENT, Value::Null)));
    databases
        .iter()
        .map(|found| Choice::new(found.name.clone(), found.name.clone()).hint(hint(voice, found)))
        .chain(gone)
        .collect()
}

fn hint(voice: &Voice, found: &Found) -> String {
    let size = found.size_bytes.map(|bytes| sized(voice, bytes));
    let owner = found
        .owner
        .as_deref()
        .map(|owner| voice.say(HINT_OWNER, json!({ "owner": owner })));
    let state = match found.state {
        State::Readable => None,
        State::Closed => Some(voice.say(HINT_CLOSED, Value::Null)),
        State::Unchecked => Some(voice.say(HINT_UNCHECKED, Value::Null)),
    };
    let parts: Vec<String> = [size, owner, state].into_iter().flatten().collect();
    parts.join(SEPARATOR)
}

fn sized(voice: &Voice, bytes: u64) -> String {
    if bytes < GIB {
        return voice.say(HINT_MIB, json!({ "size": bytes.div_ceil(MIB) }));
    }
    let tenths = bytes.saturating_mul(10).saturating_add(GIB / 2) / GIB;
    voice.say(
        HINT_GIB,
        json!({ "whole": tenths / 10, "tenth": tenths % 10 }),
    )
}
