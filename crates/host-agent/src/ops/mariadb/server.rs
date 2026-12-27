use std::net::IpAddr;
use std::time::Duration;

use super::journal::{DATABASE, END, USER};
use super::{
    BINARY_MODE, CHARSET, CLIENT, SANDBOX, SESSION, command, pinned, rows, unhex, unreadable,
};
use crate::policy::Policy;
use crate::process;
use crate::protocol::Failure;

pub(crate) const CLIENT_ENTRY: &str = CLIENT;
const LOCAL: [&str; 3] = ["--host=localhost", "--protocol=socket", "--user=root"];
const ASK_LIMIT: Duration = Duration::from_secs(20);
const NAME_SHOWN: usize = 64;
const ROLE: &str = "role";
const OPEN: &str = "open";
const CLOSED: &str = "closed";
const HOLDINGS: &str = "SELECT 'keel-row' AS `k`, 'database' AS `t`, HEX(`SCHEMA_NAME`) AS `n`, '' AS `h` FROM `information_schema`.`SCHEMATA` WHERE BINARY `SCHEMA_NAME` NOT IN ('#mysql50#lost+found', 'information_schema', 'keel_agent', 'mysql', 'performance_schema', 'sys') ORDER BY `SCHEMA_NAME` LIMIT 10;
SELECT 'keel-row' AS `k`, IF(`Host` = '', 'role', 'user') AS `t`, HEX(`User`) AS `n`, HEX(`Host`) AS `h` FROM `mysql`.`global_priv` WHERE NOT (`Host` = 'localhost' AND `User` IN ('debian-sys-maint', 'mariadb.sys', 'mysql', 'root')) AND NOT (`Host` = '' AND `User` = 'PUBLIC') AND NOT (`Host` = 'localhost' AND `User` LIKE 'keel.definer.%') ORDER BY `User`, `Host` LIMIT 10;";
const EXPOSURE: &str = "SELECT 'keel-row' AS `k`, IF(@@GLOBAL.skip_networking, 'closed', 'open') AS `t`, COALESCE(HEX(@@GLOBAL.bind_address), '') AS `n`, '' AS `h`;
SELECT 'keel-row' AS `k`, 'user' AS `t`, HEX(`User`) AS `n`, HEX(`Host`) AS `h` FROM `mysql`.`global_priv` WHERE `User` = '' OR (`User` = 'root' AND `Host` <> 'localhost') ORDER BY `User`, `Host` LIMIT 10;";

struct Row {
    kind: String,
    name: String,
    host: String,
}

impl Row {
    fn held(&self) -> Result<String, Failure> {
        match self.kind.as_str() {
            DATABASE => Ok(format!("the database {}", shown(&self.name))),
            ROLE => Ok(format!("the role {}", shown(&self.name))),
            USER if self.name.is_empty() => {
                Ok(format!("the nameless user at {}", shown(&self.host)))
            }
            USER => Ok(format!(
                "the user {}@{}",
                shown(&self.name),
                shown(&self.host)
            )),
            _ => Err(unreadable()),
        }
    }
}

pub(crate) fn reachable(policy: &Policy) -> Result<(), Failure> {
    command(policy, CLIENT).map(drop)
}

pub(crate) fn holdings(policy: &Policy) -> Result<Vec<String>, Failure> {
    ask(policy, HOLDINGS)?.iter().map(Row::held).collect()
}

pub(crate) fn exposure(policy: &Policy) -> Result<Vec<String>, Failure> {
    let mut found = Vec::new();
    let mut told = false;
    for row in ask(policy, EXPOSURE)? {
        match row.kind.as_str() {
            CLOSED => told = true,
            OPEN => {
                told = true;
                if !loopback(&row.name) {
                    found.push(match row.name.as_str() {
                        "" => "it listens on every address".to_owned(),
                        address => format!("it listens on {}", shown(address)),
                    });
                }
            }
            _ => found.push(format!("it has {}", row.held()?)),
        }
    }
    if told { Ok(found) } else { Err(unreadable()) }
}

fn ask(policy: &Policy, selects: &str) -> Result<Vec<Row>, Failure> {
    let (program, base) = command(policy, CLIENT)?;
    let mut args = pinned(base, &[SANDBOX, BINARY_MODE, CHARSET]);
    args.extend(LOCAL.map(str::to_owned));
    let script = format!(
        "{SESSION}\nDELIMITER //\nBEGIN NOT ATOMIC\n{selects}\nSELECT '{END}' AS `k`;\nEND//\nDELIMITER ;\n"
    );
    let limit = policy.timeout(CLIENT).min(ASK_LIMIT);
    let output = process::feed(program, &args, script.as_bytes(), limit)?;
    rows(&output, 3)?
        .iter()
        .map(|fields| {
            Ok(Row {
                kind: fields[0].clone(),
                name: unhex(&fields[1])?,
                host: unhex(&fields[2])?,
            })
        })
        .collect()
}

fn loopback(addresses: &str) -> bool {
    addresses.split(',').all(|address| {
        address
            .trim()
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
    })
}

fn shown(name: &str) -> String {
    let mut shown: String = name
        .chars()
        .take(NAME_SHOWN)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if name.chars().nth(NAME_SHOWN).is_some() {
        shown.push_str("...");
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::mariadb::loader::PREFIX;
    use crate::protocol::ERROR_EXEC_FAILED;
    use crate::stub::write_tool;

    fn answered<T>(
        rows: &[(&str, &str, &str)],
        end: &str,
        read: fn(&Policy) -> Result<T, Failure>,
    ) -> (Result<T, String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let client = dir.path().join("mariadb");
        let calls = dir.path().join("calls");
        let hex = |text: &str| -> String { text.bytes().map(|b| format!("{b:02X}")).collect() };
        let answer: String = rows
            .iter()
            .map(|(kind, name, host)| format!("keel-row\t{kind}\t{}\t{}\n", hex(name), hex(host)))
            .collect();
        std::fs::write(dir.path().join("answer"), format!("k\tt\n{answer}{end}\n")).unwrap();
        write_tool(
            &client,
            &format!(
                "#!/bin/sh\necho \"$*\" > {calls}\ncat >> {calls}\ncat {dir}/answer\n",
                calls = calls.display(),
                dir = dir.path().display()
            ),
        );
        let policy = Policy::parse(&format!(
            "policy:\n  exec_allow: [{{ mariadb: [{}, --batch] }}]\n",
            client.display()
        ))
        .unwrap();
        let read = read(&policy).map_err(|failure| failure.key);
        (read, std::fs::read_to_string(calls).unwrap())
    }

    #[test]
    fn what_a_server_holds_is_named_shortly_and_asked_as_root_over_its_socket() {
        let long = "a".repeat(NAME_SHOWN + 1);
        let (held, asked) = answered(
            &[
                ("database", "shop\n1", ""),
                ("role", "readers", ""),
                ("user", &long, "db.example.test"),
            ],
            "keel-end",
            holdings,
        );
        assert_eq!(
            held.unwrap(),
            [
                "the database shop 1".to_owned(),
                "the role readers".to_owned(),
                format!("the user {}...@db.example.test", "a".repeat(NAME_SHOWN)),
            ]
        );
        assert!(
            asked.starts_with("--batch --sandbox --binary-mode --default-character-set=utf8mb4 --host=localhost --protocol=socket --user=root\n"),
            "{asked}"
        );
        assert!(!asked.contains("Priv"), "{asked}");
        assert!(asked.contains("'#mysql50#lost+found'"), "{asked}");
        let definers = format!("NOT (`Host` = 'localhost' AND `User` LIKE '{PREFIX}%')");
        assert!(asked.contains(&definers), "{asked}");
    }

    #[test]
    fn a_server_is_closed_only_when_it_says_so_itself() {
        let exposed = |rows: &[(&str, &str, &str)]| answered(rows, "keel-end", exposure).0;
        for shut in [
            ("closed", "", ""),
            ("open", "127.0.0.1", ""),
            ("open", "127.0.0.1, ::1", ""),
        ] {
            assert_eq!(exposed(&[shut]), Ok(Vec::new()), "{shut:?}");
        }
        for (address, said) in [
            ("", "it listens on every address"),
            ("127.0.0.1,192.0.2.1", "it listens on 127.0.0.1,192.0.2.1"),
            ("::", "it listens on ::"),
        ] {
            assert_eq!(exposed(&[("open", address, "")]), Ok(vec![said.to_owned()]));
        }
        assert_eq!(
            exposed(&[
                ("open", "127.0.0.1", ""),
                ("user", "", "localhost"),
                ("user", "root", "%"),
            ]),
            Ok(vec![
                "it has the nameless user at localhost".to_owned(),
                "it has the user root@%".to_owned(),
            ])
        );
        assert_eq!(exposed(&[]), Err(ERROR_EXEC_FAILED.to_owned()));
    }

    #[test]
    fn an_answer_without_its_end_or_of_another_kind_is_not_an_empty_server() {
        let unread = Err(ERROR_EXEC_FAILED.to_owned());
        assert_eq!(answered(&[], "", holdings).0, unread);
        let other = [("table", "shop", "")];
        assert_eq!(answered(&other, "keel-end", holdings).0, unread);
    }

    #[test]
    #[ignore = "needs a MariaDB client wrapper in KEEL_TEST_MARIADB"]
    fn a_live_server_answers_both_questions() {
        let bin = std::env::var("KEEL_TEST_MARIADB").unwrap();
        let policy = Policy::parse(&format!(
            "policy:\n  exec_allow: [{{ mariadb: [{bin}/mariadb, --batch] }}]\n"
        ))
        .unwrap();
        holdings(&policy).unwrap();
        exposure(&policy).unwrap();
    }
}
