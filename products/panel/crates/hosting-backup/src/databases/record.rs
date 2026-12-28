use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};

use super::returned::{DONE, Model, WAITING};
use super::row::RUNNING;
use crate::told;

const IN_WORK: &str = "hosting.backup.database.returned.running";
const WAITS: &str = "hosting.backup.database.returned.waiting";
const BACK: &str = "hosting.backup.database.returned.done";
const UNANSWERED: &str = "hosting.backup.database.returned.unanswered";
const HANDOVER: &str = "hosting.backup.database.returned.handover";
const SESSIONS: &str = "hosting.backup.database.returned.sessions";
const LEFT_OUT: &str = "hosting.backup.database.returned.left_out";
const LOGIN_LEFT: &str = "hosting.backup.database.returned.login_left";
const FAILED: &str = "hosting.backup.database.returned.error";
const UNCLEARED: &str = "hosting.backup.database.returned.uncleared";
const WHOLE: &str = "hosting.backup.database.returned.whole";
const REMAINS: &str = "hosting.backup.database.returned.remains";
const SHOWN: Duration = Duration::days(7);

pub(super) fn ending_sessions(database: &str) -> String {
    let database = database.replace('\'', "''");
    format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{database}' AND pid <> pg_backend_pid();"
    )
}

pub(super) fn record(
    say: impl Fn(&str, Value) -> String,
    row: &Model,
    now: DateTime<Utc>,
) -> Option<Notice> {
    let is_recent = row.finished_at.is_some_and(|at| now - at < SHOWN);
    let about = |key: &str| {
        let params = json!({
            "restored": row.restored,
            "server": row.server_name,
            "database": row.database,
            "owner": row.owner,
            "names": row.left_out,
            "login": row.login_left,
            "left": row.remains,
        });
        say(key, params)
    };
    let told = |tone: NoticeTone, said: Vec<String>, command: Option<String>| {
        let notice = Notice::new("").tone(tone).text(said.join(" "));
        match command {
            Some(command) => notice.command(command),
            None => notice,
        }
    };
    match row.state.as_str() {
        RUNNING => Some(told(NoticeTone::Info, vec![about(IN_WORK)], None)),
        WAITING => Some(told(
            NoticeTone::Warning,
            vec![about(WAITS)],
            row.commands.clone(),
        )),
        _ if !is_recent => None,
        DONE => {
            let mut said = Vec::new();
            match &row.commands {
                Some(commands) => {
                    said.push(about(BACK));
                    if row.owner.is_some() && commands.lines().count() > 1 {
                        said.push(about(HANDOVER));
                    }
                }
                None => said.push(about(UNANSWERED)),
            }
            said.push(about(SESSIONS));
            said.extend(row.left_out.is_some().then(|| about(LEFT_OUT)));
            said.extend(row.login_left.is_some().then(|| about(LOGIN_LEFT)));
            let commands = row.commands.clone();
            let commands = commands.unwrap_or_else(|| ending_sessions(&row.restored));
            Some(told(NoticeTone::Info, said, Some(commands)))
        }
        _ if row.whole && !row.cleared => {
            let said = vec![about(WHOLE), about(REMAINS)];
            Some(told(NoticeTone::Warning, said, None))
        }
        _ => {
            let (key, params) = told::read(row.error.as_deref().unwrap_or_default());
            let reason = say(key, params);
            let failed = say(FAILED, json!({ "reason": reason }));
            let mut said = Vec::new();
            if row.cleared {
                said.push(failed);
            } else {
                said.push(format!("{}.", failed.trim_end_matches('.')));
                said.push(about(UNCLEARED));
                said.extend(row.remains.is_some().then(|| about(REMAINS)));
            }
            Some(told(NoticeTone::Warning, said, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STATE_ERROR;

    #[test]
    fn a_whole_database_with_a_login_left_is_not_called_unfinished_whatever_the_server_said() {
        let now = DateTime::UNIX_EPOCH;
        for (whole, cleared, said) in [
            (true, false, format!("{WHOLE} {REMAINS}")),
            (false, false, format!("{FAILED}. {UNCLEARED} {REMAINS}")),
            (false, true, FAILED.to_owned()),
        ] {
            let row = Model {
                id: "return".to_owned(),
                backup_id: "copy".to_owned(),
                server_id: "remote".to_owned(),
                server_name: "Remote".to_owned(),
                database: "shop".to_owned(),
                owner: None,
                restored: "shop_restored_20261226".to_owned(),
                state: STATE_ERROR.to_owned(),
                error: None,
                commands: None,
                left_out: None,
                login_left: None,
                remains: Some("any words".to_owned()),
                whole,
                cleared,
                created_at: now,
                finished_at: Some(now),
            };
            let notice = record(|key, _| key.to_owned(), &row, now).expect("a notice");
            assert_eq!(notice.text, Some(said));
        }
    }
}
