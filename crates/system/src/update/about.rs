use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::OnConflict;
use keel_sdk::sea_orm::{EntityTrait, Set};
use keel_sdk::serde_json;
use keel_sdk::system::Texts;
use keel_sdk::types::{ActionRole, Platform};
use semver::Version;

use super::channel::Channel;
use super::entity::check;
use super::status::{Nothing, Status};
use super::{APPLY, CHANNEL_KEY, CHECK, MENU_ICON};

pub const ABOUT: &str = "update.about";
pub const NOTES: &str = "update.notes";
pub const BADGE: &str = "update.badge";
const LAST: &str = "last";
const BADGE_TEXT: &str = "update.badge.text";
const MAX_LINES: usize = 12;
const MAX_LINE_CHARS: usize = 400;
const TONE_AVAILABLE: &str = "warning";
const TONE_BLOCKED: &str = "danger";
const TONE_CURRENT: &str = "success";
const TONE_AHEAD: &str = "neutral";

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub(super) struct About {
    version: String,
    channel: Channel,
    #[schemars(extend("x-ui" = json!({ "badge": "tone" })))]
    latest: Option<String>,
    tone: String,
    last_check: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub(super) struct Notes {
    notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub(super) struct Badge {
    text: String,
}

pub(super) async fn remember(db: &Db, status: &Status, at: DateTime<Utc>) -> Result<()> {
    let value = serde_json::to_value(status)?;
    check::Entity::insert(check::ActiveModel {
        id: Set(LAST.to_owned()),
        status: Set(value),
        checked_at: Set(at),
    })
    .on_conflict(
        OnConflict::column(check::Column::Id)
            .update_columns([check::Column::Status, check::Column::CheckedAt])
            .to_owned(),
    )
    .exec(db)
    .await?;
    Ok(())
}

struct Stored {
    status: Status,
    at: DateTime<Utc>,
}

async fn stored(db: &Db, channel: Channel) -> Result<Option<Stored>> {
    let Some(row) = check::Entity::find_by_id(LAST).one(db).await? else {
        return Ok(None);
    };
    let Ok(status) = serde_json::from_value::<Status>(row.status) else {
        return Ok(None);
    };
    Ok((status.channel == channel).then_some(Stored {
        status,
        at: row.checked_at,
    }))
}

fn running_of<P: Send + Sync>(call: &Call<P>) -> Result<Version> {
    let platform = call.require::<Platform>()?;
    Version::parse(&platform.version).map_err(|error| {
        KeelError::internal(super::status::ERROR_VERSION)
            .param("version", platform.version.as_str())
            .source(error)
    })
}

fn tone_of(status: &Status) -> &'static str {
    if status.up_to_date {
        TONE_CURRENT
    } else if status.is_ahead() {
        TONE_AHEAD
    } else if status.allowed {
        TONE_AVAILABLE
    } else {
        TONE_BLOCKED
    }
}

fn about_of(running: &Version, channel: Channel, found: Option<&Stored>) -> About {
    let current = found.filter(|found| found.status.running == running.to_string());
    About {
        version: running.to_string(),
        channel,
        latest: current.map(|found| found.status.available.clone()),
        tone: current
            .map(|found| tone_of(&found.status).to_owned())
            .unwrap_or_default(),
        last_check: found.map(|found| found.at),
    }
}

pub(super) fn notes_of(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let line = line.trim();
            ["- ", "* ", "\u{2022} "]
                .iter()
                .find_map(|marker| line.strip_prefix(marker))
                .unwrap_or(line)
                .trim()
        })
        .filter(|line| {
            !line.is_empty()
                && line.chars().count() <= MAX_LINE_CHARS
                && !line.chars().any(char::is_control)
        })
        .take(MAX_LINES)
        .map(str::to_owned)
        .collect()
}

pub(super) fn about() -> FunctionDef {
    function::<Nothing, About>(ABOUT)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("update.about.title")
            .action(
                Action::new("apply", ActionRole::New)
                    .screen(APPLY)
                    .icon(MENU_ICON)
                    .hidden_if("!(tone in ['warning'])"),
            )
            .action(
                Action::new("check", ActionRole::Button)
                    .function(CHECK)
                    .icon("refresh-cw"),
            ))
        .handler(|call: Call<Nothing>| async move {
            let running = running_of(&call)?;
            let channel: Channel = call.setting(CHANNEL_KEY).await?;
            let found = stored(call.db(), channel).await?;
            Ok(about_of(&running, channel, found.as_ref()))
        })
}

pub(super) fn notes() -> FunctionDef {
    function::<Nothing, Notes>(NOTES)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("update.notes.title"))
        .handler(|call: Call<Nothing>| async move {
            let channel: Channel = call.setting(CHANNEL_KEY).await?;
            let found = stored(call.db(), channel).await?;
            Ok(Notes {
                notes: found
                    .map(|found| notes_of(&found.status.notes))
                    .unwrap_or_default(),
            })
        })
}

pub(super) fn badge() -> FunctionDef {
    function::<Nothing, Badge>(BADGE)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let running = running_of(&call)?;
            let channel: Channel = call.setting(CHANNEL_KEY).await?;
            let found = stored(call.db(), channel).await?;
            let available = found
                .filter(|found| {
                    found.status.running == running.to_string() && found.status.offers_newer()
                })
                .map(|found| found.status.available);
            let text = match available {
                Some(version) => {
                    let lang = call.principal().lang.as_str();
                    call.require::<dyn Texts>()?
                        .text(lang, BADGE_TEXT, &json!({ "version": version }))
                        .unwrap_or(version)
                }
                None => String::new(),
            };
            Ok(Badge { text })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_an_answer_about_the_running_version_the_latest_one_is_null() {
        let running = Version::new(1, 2, 3);
        let empty = about_of(&running, Channel::Stable, None);
        assert_eq!(empty.latest, None);
        let found = |running: &str| Stored {
            status: Status {
                running: running.to_owned(),
                running_contract: None,
                channel: Channel::Stable,
                channel_url: String::new(),
                available: "1.3.0".to_owned(),
                notes: String::new(),
                min_upgrade_from: String::new(),
                contract: 1,
                up_to_date: false,
                allowed: true,
                blocked_by: None,
                previous: None,
                last_failure: None,
                last_failure_at: None,
                last_failure_tone: None,
            },
            at: DateTime::<Utc>::UNIX_EPOCH,
        };
        let other = about_of(&running, Channel::Stable, Some(&found("1.2.2")));
        assert_eq!(other.latest, None);
        assert!(other.last_check.is_some());
        let current = about_of(&running, Channel::Stable, Some(&found("1.2.3")));
        assert_eq!(current.latest.as_deref(), Some("1.3.0"));
    }

    #[test]
    fn notes_keep_plain_lines_drop_everything_else_and_stop_at_the_cap() {
        let text = "Intro line\n\n- First change\n* Second change\n\u{2022} Third\n  indented  \nbell \u{7} here\n";
        assert_eq!(
            notes_of(text),
            [
                "Intro line",
                "First change",
                "Second change",
                "Third",
                "indented"
            ]
        );
        let long = "x".repeat(MAX_LINE_CHARS + 1);
        assert_eq!(notes_of(&format!("{long}\nkept")), ["kept"]);
        let many: String = (0..30).map(|n| format!("line {n}\n")).collect();
        assert_eq!(notes_of(&many).len(), MAX_LINES);
        assert_eq!(
            notes_of("<b>bold</b> [link](http://x)"),
            ["<b>bold</b> [link](http://x)"]
        );
        assert!(notes_of("").is_empty());
        assert!(notes_of("  \n\t\n").is_empty());
    }
}
