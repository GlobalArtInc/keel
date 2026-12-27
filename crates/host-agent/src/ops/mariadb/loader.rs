use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::PathBuf;
use std::time::Duration;

use super::definer::WithoutDefiners;
use super::journal::{Block, UNSUPPORTED, account, together};
use super::{
    BINARY_MODE, CHARSET, CLIENT, HOST, Privileges, REDACTED, SANDBOX, SESSION, client, entry,
    escaped, identifier, literal, pinned, redact, run, unechoed,
};
use crate::ops::Call;
use crate::ops::pgdump::{AS_NOBODY, owned, random};
use crate::process::{self, Input};
use crate::protocol::Failure;

pub(super) const PREFIX: &str = "keel.definer.";
const SECRET_BYTES: usize = 32;
const EVERY_CLASS: &str = "aA1-";
const OPTIONS: [&str; 4] = [
    "--comments",
    "--local-infile=0",
    "--host=localhost",
    "--protocol=socket",
];
const PASSWORD: &str = "MYSQL_PWD";
const SIGN_IN_SECONDS: u32 = 30;
const FUNCTIONS_REFUSED: &str = "@@GLOBAL.log_bin AND NOT @@GLOBAL.log_bin_trust_function_creators";
const FUNCTIONS_ADVICE: &str = "the dump has functions or triggers: with its binary log on, the server needs log_bin_trust_function_creators for them";

struct Script {
    program: PathBuf,
    args: Vec<String>,
    text: String,
    limit: Duration,
}

impl Script {
    fn run(&self) -> io::Result<()> {
        process::feed(&self.program, &self.args, self.text.as_bytes(), self.limit)
            .map(drop)
            .map_err(|failure| io::Error::other(redact(failure, None).detail))
    }
}

struct After<R> {
    script: Option<Script>,
    dump: R,
}

impl<R: Read> Read for After<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if let Some(script) = &self.script {
            script.run()?;
            self.script = None;
        }
        self.dump.read(out)
    }
}

pub(super) fn name(database: &str) -> String {
    format!("{PREFIX}{database}")
}

pub(super) fn definer(database: &str) -> String {
    account(&name(database), HOST)
}

pub(super) fn import(call: &Call<'_>, database: &str, mut dump: File) -> Result<(), Failure> {
    let secret = password()?;
    let functions = functions(&mut dump).map_err(|error| Failure::io("the dump", &error))?;
    let loaded =
        open(call, database, &secret, functions).and_then(|()| load(call, database, &secret, dump));
    if loaded.is_err()
        && let Err(failure) = close(call, database)
    {
        tracing::error!(
            database,
            detail = %failure.detail,
            "the account that loads a dump could not be closed after a failed import; the next import or the removal of the database settles it"
        );
    }
    loaded
}

fn password() -> Result<String, Failure> {
    Ok(format!("{}{EVERY_CLASS}", random::<SECRET_BYTES>()?))
}

fn functions(dump: &mut File) -> io::Result<bool> {
    let mut read = WithoutDefiners::new(&mut *dump);
    io::copy(&mut read, &mut io::sink())?;
    let functions = read.functions();
    dump.rewind()?;
    Ok(functions)
}

fn open(call: &Call<'_>, database: &str, secret: &str, functions: bool) -> Result<(), Failure> {
    let login = definer(database);
    let rights = Privileges {
        read: true,
        write: true,
        change: true,
    };
    let mut block = Block::default();
    if functions {
        block.refuse(FUNCTIONS_REFUSED, UNSUPPORTED, FUNCTIONS_ADVICE);
    }
    block
        .then(format!("KILL USER {login};"))
        .then(format!(
            "CREATE OR REPLACE USER {login} IDENTIFIED BY {};",
            literal(secret)
        ))
        .then(format!(
            "GRANT {} ON {}.* TO {login};",
            rights.granted().join(", "),
            identifier(&escaped(database))
        ));
    run(call, &together(&block), Some(secret)).map(drop)
}

fn lock(call: &Call<'_>, database: &str) -> Result<Script, Failure> {
    let (program, args) = client(call)?;
    let signed_in = format!(
        "EXISTS (SELECT 1 FROM `information_schema`.`PROCESSLIST` WHERE `USER` = {} AND `COMMAND` = 'Sleep')",
        literal(&name(database))
    );
    let mut block = Block::default();
    block
        .then(format!(
            "waiting: FOR attempt IN 1..{} DO\nIF {signed_in} THEN LEAVE waiting; END IF;\nDO SLEEP(0.1);\nEND FOR;",
            SIGN_IN_SECONDS * 10
        ))
        .refuse(
            &format!("NOT {signed_in}"),
            "45000",
            &format!("the account that loads the dump did not sign in within {SIGN_IN_SECONDS} s"),
        )
        .then(format!("ALTER USER {} ACCOUNT LOCK;", definer(database)));
    Ok(Script {
        program: program.to_owned(),
        args,
        text: format!("{SESSION}\n{}\n", together(&block)),
        limit: call.policy.timeout(CLIENT),
    })
}

fn load(call: &Call<'_>, database: &str, secret: &str, dump: File) -> Result<(), Failure> {
    let (program, base) = entry(call, CLIENT)?;
    let mut args = owned(&AS_NOBODY);
    args.extend(owned(&["--no-new-privs", "--"]));
    args.push(program.display().to_string());
    args.extend(pinned(base, &[SANDBOX, BINARY_MODE, CHARSET]));
    args.extend(owned(&OPTIONS));
    args.push(format!("--user={}", name(database)));
    args.push(database.to_owned());
    let input = After {
        script: Some(lock(call, database)?),
        dump: WithoutDefiners::new(dump),
    };
    process::piped(
        &call.policy.tools().setpriv,
        &args,
        &[(PASSWORD, secret)],
        Input::Stream(Box::new(input)),
        None,
        call.policy.timeout(CLIENT),
    )
    .map_err(|failure| {
        let detail = format!("{}: {}", program.display(), failure.detail);
        Failure::new(&failure.key, detail)
    })
    .and_then(|output| process::checked(program, output))
    .map(drop)
    .map_err(|failure| {
        let said = unechoed(&failure.detail).collect::<Vec<_>>().join("\n");
        Failure::new(
            &failure.key,
            format!(
                "the database holds at most a part of the dump: {}",
                said.trim().replace(secret, REDACTED)
            ),
        )
    })
}

fn close(call: &Call<'_>, database: &str) -> Result<(), Failure> {
    let login = definer(database);
    run(
        call,
        &format!("ALTER USER IF EXISTS {login} ACCOUNT LOCK;\nKILL USER {login};"),
        None,
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::super::exec_held;
    use super::super::tests::{policy, with_call};
    use super::*;
    use crate::ops::seal;
    use crate::protocol::{ERROR_EXEC_FAILED, ERROR_UNSUPPORTED};
    use crate::stub::write_tool;

    const SETPRIV: &str = r#"#!/bin/sh
case " $* " in *"$MYSQL_PWD"*) echo 'the password is an argument' >&2; exit 9;; esac
printf '%s\n' "$*" >> ROOT/setpriv.log
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
"#;
    const MARIADB: &str = r#"#!/bin/sh
input=$(cat)
printf '=== %s|%s\n%s\n' "$MYSQL_PWD" "$*" "$input" >> ROOT/calls
[ -e ROOT/fails ] || exit 0
case "$input" in *"$(cat ROOT/fails)"*) sed "s/SECRET/$MYSQL_PWD/" ROOT/says >&2; exit 1;; esac
"#;
    const DUMP: &str = "/*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013 DEFINER=`root`@`localhost` SQL SECURITY DEFINER */\n/*!50001 VIEW `v` AS select 1 */;\n";
    const LOADED: &str = "/*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013  SQL SECURITY DEFINER */\n/*!50001 VIEW `v` AS select 1 */;\n";
    const LOGIN: &str = "'keel.definer.hp_my_shop'@'localhost'";
    const RIGHTS: &str = "SELECT, SHOW VIEW, INSERT, UPDATE, DELETE, LOCK TABLES, CREATE TEMPORARY TABLES, EXECUTE, CREATE, ALTER, DROP, INDEX, REFERENCES, CREATE VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER";
    const AS_ROOT: &str = "|--batch --sandbox --binary-mode --default-character-set=utf8mb4";

    struct Site(tempfile::TempDir);

    impl Site {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().display().to_string();
            fs::create_dir(dir.path().join("dumps")).unwrap();
            for (name, body) in [("setpriv", SETPRIV), ("mariadb", MARIADB)] {
                write_tool(&dir.path().join(name), &body.replace("ROOT", &root));
            }
            Self(dir)
        }

        fn fails(&self, at: &str, says: &str) {
            fs::write(self.0.path().join("fails"), at).unwrap();
            fs::write(self.0.path().join("says"), says).unwrap();
        }

        fn import(&self, text: &str) -> Result<(), Failure> {
            let dump = self.0.path().join("dumps/keel-panel-1.sql");
            fs::write(&dump, text).unwrap();
            seal::record(&dump, &mut File::open(&dump).unwrap()).unwrap();
            let policy = policy(&format!(
                "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{root}/mariadb, --batch] }}]\n  products:\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel- }}\n  tools: {{ setpriv: {root}/setpriv }}\n",
                root = self.0.path().display()
            ));
            let statement = serde_json::from_value(json!({
                "statement": "import",
                "database": "hp_my_shop",
                "source": { "root": "dumps", "name": "keel-panel-1.sql" },
            }))
            .unwrap();
            with_call(&policy, "panel", |call| {
                exec_held(call, statement).map(drop)
            })
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.0.path().join("calls"))
                .unwrap()
                .split("=== ")
                .skip(1)
                .map(str::to_owned)
                .collect()
        }
    }

    fn secret_of(opened: &str) -> &str {
        let (_, rest) = opened.split_once("IDENTIFIED BY '").unwrap();
        rest.split_once('\'').unwrap().0
    }

    fn opened(secret: &str, refusal: &str) -> String {
        format!(
            "{AS_ROOT}\n{SESSION}\nDELIMITER //\nBEGIN NOT ATOMIC\n{refusal}KILL USER {LOGIN};\nCREATE OR REPLACE USER {LOGIN} IDENTIFIED BY '{secret}';\nGRANT {RIGHTS} ON `hp\\_my\\_shop`.* TO {LOGIN};\nEND//\nDELIMITER ;\n"
        )
    }

    fn closed() -> String {
        format!(
            "{AS_ROOT}\n{SESSION}\nALTER USER IF EXISTS {LOGIN} ACCOUNT LOCK;\nKILL USER {LOGIN};\n"
        )
    }

    #[test]
    fn a_dump_is_loaded_by_an_account_with_rights_to_its_database() {
        let site = Site::new();
        site.import(DUMP).unwrap();
        let calls = site.calls();
        let secret = secret_of(&calls[0]);
        assert_eq!(secret.len(), 2 * SECRET_BYTES + EVERY_CLASS.len());
        let signed_in = "EXISTS (SELECT 1 FROM `information_schema`.`PROCESSLIST` WHERE `USER` = 'keel.definer.hp_my_shop' AND `COMMAND` = 'Sleep')";
        assert_eq!(
            calls,
            [
                opened(secret, ""),
                format!(
                    "{AS_ROOT}\n{SESSION}\nDELIMITER //\nBEGIN NOT ATOMIC\nwaiting: FOR attempt IN 1..300 DO\nIF {signed_in} THEN LEAVE waiting; END IF;\nDO SLEEP(0.1);\nEND FOR;\nIF NOT {signed_in} THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'the account that loads the dump did not sign in within 30 s'; END IF;\nALTER USER {LOGIN} ACCOUNT LOCK;\nEND//\nDELIMITER ;\n"
                ),
                format!(
                    "{secret}|--batch --sandbox --binary-mode --default-character-set=utf8mb4 --comments --local-infile=0 --host=localhost --protocol=socket --user=keel.definer.hp_my_shop hp_my_shop\n{LOADED}"
                ),
            ]
        );
        let identity = fs::read_to_string(site.0.path().join("setpriv.log")).unwrap();
        assert!(
            identity
                .starts_with("--reuid=nobody --regid=nogroup --clear-groups --no-new-privs -- /"),
            "{identity}"
        );
        assert_eq!(identity.lines().count(), 1);

        site.import(DUMP).unwrap();
        assert_ne!(secret_of(&site.calls()[3]), secret);
    }

    #[test]
    fn a_dump_waits_until_its_account_is_locked() {
        let site = Site::new();
        site.fails(
            "LEAVE waiting",
            "ERROR 1644 (45000) at line 3: the account did not sign in",
        );
        let failure = site.import(DUMP).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert!(
            failure.detail.ends_with("the account did not sign in"),
            "{}",
            failure.detail
        );
        let calls = site.calls();
        assert!(
            !calls.iter().any(|call| call.contains("VIEW `v`")),
            "{calls:?}"
        );
        assert_eq!(calls.last(), Some(&closed()));
    }

    #[test]
    fn a_failed_import_says_what_it_left_and_neither_the_password_nor_the_statement() {
        let site = Site::new();
        site.fails(
            "VIEW `v`",
            "--------------\nINSERT INTO t VALUES ('a row')\n--------------\n\nERROR 1227 (42000) at line 3: denied SECRET\n",
        );
        let failure = site.import(DUMP).unwrap_err();
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert_eq!(
            failure.detail,
            "the database holds at most a part of the dump: ERROR 1227 (42000) at line 3: denied ***"
        );
        let calls = site.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[3], closed());
    }

    #[test]
    fn a_dump_with_functions_is_refused_whole_where_the_server_would_not_take_them() {
        let site = Site::new();
        site.fails(
            "SQLSTATE 'KA004'",
            &format!("ERROR 1644 (KA004) at line 3: {FUNCTIONS_ADVICE}"),
        );
        let failure = site
            .import("CREATE DEFINER=`a`@`localhost` FUNCTION `f`() RETURNS int(11)\nRETURN 1\n");
        let failure = failure.unwrap_err();
        assert_eq!(
            (failure.key.as_str(), failure.detail.as_str()),
            (ERROR_UNSUPPORTED, FUNCTIONS_ADVICE)
        );
        assert!(FUNCTIONS_ADVICE.len() <= 128);
        let calls = site.calls();
        let refusal = format!(
            "IF @@GLOBAL.log_bin AND NOT @@GLOBAL.log_bin_trust_function_creators THEN SIGNAL SQLSTATE 'KA004' SET MESSAGE_TEXT = '{FUNCTIONS_ADVICE}'; END IF;\n"
        );
        assert_eq!(calls, [opened(secret_of(&calls[0]), &refusal), closed()]);
    }
}
