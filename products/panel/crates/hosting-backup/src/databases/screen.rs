use std::collections::BTreeSet;

use keel::prelude::*;
use keel_system::backup::api::{StorageChoice, StorageState, choices as connected};
use keel_system::cron::api::Timing;

use super::look::{Found, Seen, seen};
use super::making::known;
use super::rules::{OfServer, ServerRule, offered};
use super::vault::Vault;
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
const ROOM: &str = "hosting.backup.database.rule.note.room";
const UNCHECKED: &str = "hosting.backup.database.rule.note.unchecked";
const CLOSED: &str = "hosting.backup.database.rule.note.closed";
const MORE: &str = "hosting.backup.database.rule.note.more";
const UNSEALED: &str = "hosting.backup.database.rule.note.unsealed";
const HINT_GIB: &str = "hosting.backup.database.rule.hint.gib";
const HINT_MIB: &str = "hosting.backup.database.rule.hint.mib";
const HINT_OWNER: &str = "hosting.backup.database.rule.hint.owner";
const HINT_CLOSED: &str = "hosting.backup.database.rule.hint.closed";
const HINT_UNCHECKED: &str = "hosting.backup.database.rule.hint.unchecked";
const HINT_ABSENT: &str = "hosting.backup.database.rule.hint.absent";
const SEPARATOR: &str = " · ";
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const NAMED_AT_MOST: usize = 10;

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
            let storages = connected(call.db()).await?;
            let login = server.login.clone();
            let beside = suggested(&storages).map(|storage| storage.id.clone());
            let rule = offered(&call, server, beside).await?;
            let voice = Voice::of(&call).await?;
            let mut notes = notes(&voice, &login, &seen);
            if let Some(storage) = unsealed(rule.rule.storage.as_deref(), &storages) {
                let text = voice.say(UNSEALED, json!({ "storage": storage.name }));
                notes.push(Notice::new("").tone(NoticeTone::Warning).text(text));
            }
            if let Seen::Answered { databases, .. } = &*seen
                && let Some(free) = free_for_copies(&call).await?
                && let Some((size, tone)) = room_for(databases, rule.rule.keep_local, free)
            {
                let params = json!({ "size": sized(&voice, size), "free": sized(&voice, free) });
                notes.push(Notice::new("").tone(tone).text(voice.say(ROOM, params)));
            }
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
            databases,
            commands,
            by_hand,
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
            let explained: BTreeSet<&str> = commands
                .iter()
                .flat_map(|command| &command.databases)
                .chain(by_hand)
                .map(String::as_str)
                .collect();
            let left_out = [(State::Closed, CLOSED), (State::Unchecked, UNCHECKED)]
                .into_iter()
                .filter_map(|(state, key)| {
                    let names = unexplained(databases, &explained, state);
                    (!names.is_empty()).then(|| {
                        let (shown, rest) = shortened(&names);
                        let listed = if rest == 0 {
                            shown
                        } else {
                            voice.say(MORE, json!({ "databases": shown, "count": rest }))
                        };
                        warning(voice.say(key, json!({ "databases": listed })))
                    })
                });
            advised.chain(left).chain(left_out).collect()
        }
    }
}

fn unexplained<'a>(
    databases: &'a [Found],
    explained: &BTreeSet<&str>,
    state: State,
) -> Vec<&'a str> {
    databases
        .iter()
        .filter(|found| found.state == state && !explained.contains(found.name.as_str()))
        .map(|found| found.name.as_str())
        .collect()
}

fn shortened(names: &[&str]) -> (String, usize) {
    let shown = &names[..names.len().min(NAMED_AT_MOST)];
    (shown.join(", "), names.len() - shown.len())
}

fn suggested(storages: &[StorageChoice]) -> Option<&StorageChoice> {
    storages
        .iter()
        .find(|storage| storage.sealed && storage.state == StorageState::Works)
}

fn unsealed<'a>(saved: Option<&str>, storages: &'a [StorageChoice]) -> Option<&'a StorageChoice> {
    let saved = saved?;
    storages
        .iter()
        .find(|storage| storage.id == saved && !storage.sealed)
}

async fn free_for_copies<P>(call: &Call<P>) -> Result<Option<u64>> {
    match call.require::<Vault>()?.free().await {
        Ok(free) => Ok(Some(free)),
        Err(error) => {
            tracing::warn!(
                error = %error,
                params = ?error.params(),
                "the free space for copies of databases could not be found out, so the form of the rule does not say it"
            );
            Ok(None)
        }
    }
}

fn room_for(databases: &[Found], copies: i32, free: u64) -> Option<(u64, NoticeTone)> {
    let size = databases
        .iter()
        .filter_map(|found| found.size_bytes)
        .reduce(u64::saturating_add)?;
    let copies = u64::try_from(copies).unwrap_or(0).max(1);
    let tone = if size.saturating_mul(copies) > free {
        NoticeTone::Warning
    } else {
        NoticeTone::Info
    };
    Some((size, tone))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, size_bytes: Option<u64>, state: State) -> Found {
        Found {
            name: name.to_owned(),
            size_bytes,
            owner: None,
            state,
        }
    }

    #[test]
    fn the_room_is_a_warning_only_when_the_copies_would_not_fit() {
        let sized = [
            found("shop", Some(20), State::Readable),
            found("wiki", Some(5), State::Readable),
            found("blog", None, State::Unchecked),
        ];
        for (copies, free, tone) in [
            (3, 75, NoticeTone::Info),
            (3, 74, NoticeTone::Warning),
            (1, 25, NoticeTone::Info),
            (0, 24, NoticeTone::Warning),
        ] {
            let told = room_for(&sized, copies, free);
            assert_eq!(told, Some((25, tone)), "{copies} {free}");
        }
        let unsized_ones = [found("shop", None, State::Readable)];
        assert_eq!(room_for(&unsized_ones, 3, 0), None);
        assert_eq!(room_for(&[], 3, 0), None);
    }

    #[test]
    fn a_database_nothing_else_speaks_of_is_named_and_a_long_list_is_cut() {
        let databases = [
            found("advised", None, State::Closed),
            found("open", None, State::Readable),
            found("shut", None, State::Closed),
            found("unseen", None, State::Unchecked),
        ];
        let explained = BTreeSet::from(["advised"]);
        for (state, named) in [(State::Closed, "shut"), (State::Unchecked, "unseen")] {
            assert_eq!(unexplained(&databases, &explained, state), [named]);
        }

        let names: Vec<String> = (0..12).map(|number| format!("db{number}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(shortened(&names[..10]).1, 0);
        let (shown, rest) = shortened(&names);
        assert_eq!(rest, 2);
        assert!(shown.ends_with("db9"), "{shown}");
    }

    fn storage(id: &str, state: StorageState, sealed: bool) -> StorageChoice {
        StorageChoice {
            id: id.to_owned(),
            name: id.to_owned(),
            state,
            sealed,
        }
    }

    #[test]
    fn the_first_storage_that_works_and_has_a_password_is_suggested() {
        let unfit = [
            storage("bare", StorageState::Works, false),
            storage("down", StorageState::Down, true),
            storage("full", StorageState::Full, true),
        ];
        assert_eq!(suggested(&unfit), None);
        let mut storages = unfit.to_vec();
        storages.push(storage("one", StorageState::Works, true));
        storages.push(storage("two", StorageState::Works, true));
        let chosen = suggested(&storages).map(|storage| storage.id.as_str());
        assert_eq!(chosen, Some("one"));
    }

    #[test]
    fn only_the_saved_storage_without_a_password_is_spoken_of() {
        let storages = [
            storage("bare", StorageState::Works, false),
            storage("locked", StorageState::Works, true),
        ];
        let spoken = |saved| unsealed(saved, &storages).map(|storage| storage.id.as_str());
        assert_eq!(spoken(Some("bare")), Some("bare"));
        assert_eq!(spoken(Some("locked")), None);
        assert_eq!(spoken(None), None);
    }
}
