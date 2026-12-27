use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use super::definer::WithoutDefiners;
use super::{
    CLIENT, CLIENT_FLAGS, HOST, REDACTED, SESSION, client, entry, escaped, feed, grant_scope,
    identifier, literal, pinned, run,
};
use crate::ops::Call;
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};

const PREFIX: &str = "keel.definer.";
const RANDOM: &str = "/dev/urandom";
const SECRET_BYTES: usize = 32;
const EVERY_CLASS: &str = "aA1-";
const AS_NOBODY: [&str; 5] = [
    "--reuid=nobody",
    "--regid=nogroup",
    "--clear-groups",
    "--no-new-privs",
    "--",
];
const OPTIONS: [&str; 4] = [
    "--comments",
    "--local-infile=0",
    "--host=localhost",
    "--protocol=socket",
];
const PASSWORD: &str = "MYSQL_PWD";
const MODE: &str = "SET SESSION sql_mode = 'STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION';";
const RIGHTS: &str = "SELECT, SHOW VIEW, INSERT, UPDATE, DELETE, LOCK TABLES, CREATE TEMPORARY TABLES, EXECUTE, CREATE, ALTER, DROP, INDEX, REFERENCES, CREATE VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER";
const ECHO: &str = "--------------";
const ERROR_LINE: &str = "ERROR ";
const SIGN_IN_SECONDS: u32 = 30;
const REFUSED: &str = "KA004";
const FUNCTIONS_REFUSED: &str = "@@GLOBAL.log_bin AND NOT @@GLOBAL.log_bin_trust_function_creators";
const FUNCTIONS_ADVICE: &str = "the dump has functions or triggers: with its binary log on, the server needs log_bin_trust_function_creators for them";
const LINKED: &str = " has a foreign key to another database";
const ROW: &str = "keel-row";
const END: &str = "keel-end";
const NAMES_SHOWN: u32 = 20;
const NAME_SHOWN: usize = 64;

type Gate = Arc<OnceLock<Result<(), Failure>>>;

struct Script {
    program: PathBuf,
    args: Vec<String>,
    text: String,
    limit: Duration,
}

impl Script {
    fn run(&self) -> Result<(), Failure> {
        process::feed(&self.program, &self.args, self.text.as_bytes(), self.limit)
            .map(drop)
            .map_err(refused)
    }
}

struct After<R> {
    script: Script,
    gate: Gate,
    dump: R,
}

impl<R: Read> Read for After<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if let Err(failure) = self.gate.get_or_init(|| self.script.run()) {
            return Err(io::Error::other(failure.detail.clone()));
        }
        self.dump.read(out)
    }
}

fn name(database: &str) -> String {
    format!("{PREFIX}{database}")
}

pub(super) fn definer(database: &str) -> String {
    format!("{}@{}", literal(&name(database)), literal(HOST))
}

pub(super) fn import(
    call: &Call<'_>,
    database: &str,
    mut dump: File,
) -> Result<Vec<String>, Failure> {
    let secret = password()?;
    let functions = functions(&mut dump).map_err(|error| Failure::io("the dump", &error))?;
    let loaded = open(call, database, &secret, functions)
        .map_err(|failure| unchanged(&failure))
        .and_then(|()| load(call, database, &secret, dump));
    if loaded.is_err()
        && let Err(failure) = close(call, database)
    {
        tracing::error!(
            database,
            detail = %failure.detail,
            "the account that loads a dump could not be closed after a failed import; the next import or the removal of the database settles it"
        );
    }
    loaded?;
    Ok(settle(call, database).unwrap_or_else(|failure| {
        tracing::warn!(
            database,
            detail = %failure.detail,
            "a dump is loaded, but its routines may stay hidden from the logins that change them, and which of them use another database is not known"
        );
        Vec::new()
    }))
}

fn unchanged(failure: &Failure) -> Failure {
    Failure::new(
        &failure.key,
        format!("the database is unchanged: {}", failure.detail),
    )
}

fn password() -> Result<String, Failure> {
    let mut random = [0_u8; SECRET_BYTES];
    File::open(RANDOM)
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|error| Failure::io(RANDOM, &error))?;
    let mut secret = String::with_capacity(2 * SECRET_BYTES + EVERY_CLASS.len());
    for byte in random {
        let _ = write!(secret, "{byte:02x}");
    }
    secret.push_str(EVERY_CLASS);
    Ok(secret)
}

fn functions(dump: &mut File) -> io::Result<bool> {
    let mut read = WithoutDefiners::new(&mut *dump);
    io::copy(&mut read, &mut io::sink())?;
    let functions = read.functions();
    dump.rewind()?;
    Ok(functions)
}

fn refuse(condition: &str, state: &str, message: &str) -> String {
    format!(
        "IF {condition} THEN SIGNAL SQLSTATE '{state}' SET MESSAGE_TEXT = {}; END IF;",
        literal(message)
    )
}

fn together(statements: &[String]) -> String {
    format!(
        "{MODE}\nDELIMITER //\nBEGIN NOT ATOMIC\n{}\nEND//\nDELIMITER ;",
        statements.join("\n")
    )
}

fn open(call: &Call<'_>, database: &str, secret: &str, functions: bool) -> Result<(), Failure> {
    let login = definer(database);
    let scope = grant_scope(database, call.user_prefix()?)?;
    let mut statements =
        vec!["DECLARE v_linked VARCHAR(128) CHARACTER SET utf8mb4 DEFAULT NULL;".to_owned()];
    if functions {
        statements.push(refuse(FUNCTIONS_REFUSED, REFUSED, FUNCTIONS_ADVICE));
    }
    statements.extend([
        format!(
            "SET v_linked = (SELECT CONCAT('the table ', `TABLE_NAME`, '{LINKED}') FROM `information_schema`.`REFERENTIAL_CONSTRAINTS` WHERE {} AND BINARY `UNIQUE_CONSTRAINT_SCHEMA` <> BINARY `CONSTRAINT_SCHEMA` ORDER BY `TABLE_NAME` LIMIT 1);",
            within("CONSTRAINT_SCHEMA", database)
        ),
        format!(
            "IF v_linked IS NOT NULL THEN SIGNAL SQLSTATE '{REFUSED}' SET MESSAGE_TEXT = v_linked; END IF;"
        ),
        format!("KILL USER {login};"),
        format!(
            "CREATE OR REPLACE USER {login} IDENTIFIED BY {};",
            literal(secret)
        ),
        format!("GRANT {RIGHTS} ON {scope}.* TO {login};"),
    ]);
    run(call, &together(&statements), Some(secret))
        .map(drop)
        .map_err(refused)
}

fn refused(failure: Failure) -> Failure {
    let detail = unechoed(&failure.detail);
    let marker = format!("({REFUSED}) at line ");
    let message = detail
        .lines()
        .filter(|line| line.starts_with(ERROR_LINE))
        .find_map(|line| line.split_once(&marker))
        .and_then(|(_, rest)| rest.split_once(": "))
        .map(|(_, message)| message.to_owned());
    Failure::new(&failure.key, message.unwrap_or(detail))
}

fn within(column: &str, database: &str) -> String {
    let name = literal(database);
    format!("`{column}` = {name} AND BINARY `{column}` = {name}")
}

fn lock(call: &Call<'_>, database: &str) -> Result<Script, Failure> {
    let (program, args) = client(call)?;
    let signed_in = format!(
        "EXISTS (SELECT 1 FROM `information_schema`.`PROCESSLIST` WHERE `USER` = {} AND `COMMAND` = 'Sleep')",
        literal(&name(database))
    );
    let block = together(&[
        format!(
            "waiting: FOR attempt IN 1..{} DO\nIF {signed_in} THEN LEAVE waiting; END IF;\nDO SLEEP(0.1);\nEND FOR;",
            SIGN_IN_SECONDS * 10
        ),
        refuse(
            &format!("NOT {signed_in}"),
            REFUSED,
            &format!(
                "no sign-in within {SIGN_IN_SECONDS} s: check password in the option files of the client and init_connect on the server"
            ),
        ),
        format!("ALTER USER {} ACCOUNT LOCK;", definer(database)),
    ]);
    Ok(Script {
        program: program.to_owned(),
        args,
        text: format!("{SESSION}\n{block}\n"),
        limit: call.policy.timeout(CLIENT),
    })
}

fn load(call: &Call<'_>, database: &str, secret: &str, dump: File) -> Result<(), Failure> {
    let (program, base) = entry(call, CLIENT)?;
    let mut args = Vec::from(AS_NOBODY.map(str::to_owned));
    args.push(program.display().to_string());
    args.extend(pinned(base, &CLIENT_FLAGS));
    args.extend(OPTIONS.map(str::to_owned));
    args.push(format!("--user={}", name(database)));
    args.push(database.to_owned());
    let gate = Gate::default();
    let input = After {
        script: lock(call, database)?,
        gate: Arc::clone(&gate),
        dump: WithoutDefiners::new(dump),
    };
    process::streamed(
        call.policy.setpriv(),
        &args,
        &[(PASSWORD, secret)],
        Box::new(input),
        call.policy.timeout(CLIENT),
    )
    .map_err(|failure| {
        let detail = format!("{}: {}", program.display(), failure.detail);
        Failure::new(&failure.key, detail)
    })
    .and_then(|output| process::checked(program, output))
    .map(drop)
    .map_err(|failure| {
        let said = unechoed(&failure.detail).trim().replace(secret, REDACTED);
        match gate.get() {
            Some(Ok(())) => Failure::new(
                &failure.key,
                format!("the database holds at most a part of the dump: {said}"),
            ),
            Some(Err(refused)) => unchanged(refused),
            None => unchanged(&Failure::new(&failure.key, said)),
        }
    })
}

fn settle(call: &Call<'_>, database: &str) -> Result<Vec<String>, Failure> {
    let script = format!(
        "{}\n{}\nSELECT '{END}' AS `k`;",
        together(&[readers(database)]),
        uses_another(database)
    );
    let output = feed(call, &script, None)?;
    named(&process::stdout(&output)).ok_or_else(|| {
        Failure::new(
            ERROR_EXEC_FAILED,
            "the client answered in a form the agent does not read: the policy entry mariadb must print tab-separated rows, as --batch does",
        )
    })
}

fn named(answer: &str) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for line in answer.lines() {
        let mut fields = line.split('\t');
        match (fields.next(), fields.next(), fields.next()) {
            (Some(ROW), Some(kind), Some(name)) => {
                names.push(format!("{kind} {}", shown(&unhex(name)?)));
            }
            (Some(END), None, None) => return Some(names),
            _ => {}
        }
    }
    None
}

fn unhex(value: &str) -> Option<String> {
    let bytes = (0..value.len())
        .step_by(2)
        .map(|at| {
            value
                .get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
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

fn readers(database: &str) -> String {
    let scope = escaped(database);
    format!(
        "IF EXISTS (SELECT 1 FROM `information_schema`.`COLUMNS` WHERE `TABLE_SCHEMA` = 'mysql' AND `TABLE_NAME` = 'db' AND `COLUMN_NAME` = 'Show_create_routine_priv') AND EXISTS (SELECT 1 FROM `information_schema`.`ROUTINES` WHERE {}) THEN\nFOR r IN (SELECT x.`User` AS `u`, x.`Host` AS `h` FROM `mysql`.`db` x JOIN `mysql`.`global_priv` g ON g.`User` = x.`User` AND g.`Host` = x.`Host` WHERE x.`Db` = {} AND x.`Alter_routine_priv` = 'Y' AND x.`Host` <> '' AND x.`User` NOT LIKE '{PREFIX}%') DO\nEXECUTE IMMEDIATE CONCAT({}, QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEND FOR;\nEND IF;",
        within("ROUTINE_SCHEMA", database),
        literal(&scope),
        literal(&format!(
            "GRANT SHOW CREATE ROUTINE ON {}.* TO ",
            identifier(&scope)
        )),
    )
}

fn uses_another(database: &str) -> String {
    let objects = [
        (
            "ROUTINES",
            "LOWER(`ROUTINE_TYPE`)",
            "ROUTINE_NAME",
            "ROUTINE_DEFINITION",
            "ROUTINE_SCHEMA",
        ),
        (
            "TRIGGERS",
            "'trigger'",
            "TRIGGER_NAME",
            "ACTION_STATEMENT",
            "EVENT_OBJECT_SCHEMA",
        ),
        (
            "EVENTS",
            "'event'",
            "EVENT_NAME",
            "EVENT_DEFINITION",
            "EVENT_SCHEMA",
        ),
    ]
    .map(|(table, kind, name, body, schema)| {
        format!(
            "SELECT {kind} AS `t`, `{name}` AS `n`, `{body}` AS `b` FROM `information_schema`.`{table}` WHERE {}",
            within(schema, database)
        )
    })
    .join(" UNION ALL ");
    let neighbours = format!(
        "SELECT DISTINCT REPLACE(REPLACE(y.`Db`, {}, '_'), {}, '%') AS `d` FROM `mysql`.`db` x JOIN `mysql`.`db` y ON y.`User` = x.`User` AND y.`Host` = x.`Host` WHERE x.`Db` = {} AND y.`Db` <> x.`Db` AND y.`Db` NOT REGEXP {}",
        literal(r"\_"),
        literal(r"\%"),
        literal(&escaped(database)),
        literal(r"(^|[^\\])[_%]"),
    );
    let word = format!(
        "CONCAT({}, s.`d`, {}, s.`d`, {})",
        literal(r"(?<![\w$.`])(`\Q"),
        literal(r"\E`|\Q"),
        literal(r"\E)\.")
    );
    format!(
        "SELECT '{ROW}' AS `k`, o.`t` AS `t`, HEX(o.`n`) AS `n` FROM ({objects}) o WHERE EXISTS (SELECT 1 FROM ({neighbours}) s WHERE s.`d` <> '' AND LOCATE({}, s.`d`) = 0 AND CONVERT(o.`b` USING utf8mb4) COLLATE utf8mb4_bin REGEXP CONVERT({word} USING utf8mb4) COLLATE utf8mb4_bin) ORDER BY 2, 3 LIMIT {NAMES_SHOWN};",
        literal(r"\")
    )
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

fn unechoed(detail: &str) -> String {
    let lines = detail.lines().collect::<Vec<_>>();
    let from = lines
        .iter()
        .position(|line| *line == ECHO)
        .unwrap_or(lines.len());
    let to = lines
        .iter()
        .rposition(|line| line.starts_with(ERROR_LINE))
        .filter(|to| *to > from)
        .unwrap_or(lines.len());
    [&lines[..from], &lines[to..]].concat().join("\n")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use serde_json::{Value, json};

    use super::super::exec;
    use super::*;
    use crate::ops::seal;
    use crate::policy::Policy;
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
if [ -e ROOT/fails ]; then
  case "$input" in *"$(cat ROOT/fails)"*) sed "s/SECRET/$MYSQL_PWD/" ROOT/says >&2; exit 1;; esac
fi
if [ -e ROOT/answers ]; then
  case "$input" in *EVENT_DEFINITION*) cat ROOT/answers;; esac
fi
"#;
    const DUMP: &str = "/*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013 DEFINER=`root`@`localhost` SQL SECURITY DEFINER */\n/*!50001 VIEW `v` AS select 1 */;\n";
    const LOADED: &str = "/*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013  SQL SECURITY DEFINER */\n/*!50001 VIEW `v` AS select 1 */;\n";
    const LOGIN: &str = "'keel.definer.hp_my_shop'@'localhost'";
    const SIGNALLED: usize = 128;
    const SIGN_IN: &str = "no sign-in within 30 s: check password in the option files of the client and init_connect on the server";
    const AS_ROOT: &str =
        "|--batch --sandbox --binary-mode --skip-force --default-character-set=utf8mb4";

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

        fn run(&self, statement: Value) -> Result<Value, Failure> {
            let policy = Policy::parse(&format!(
                "policy:\n  file_roots: {{ dumps: {root}/dumps }}\n  exec_allow: [{{ mariadb: [{root}/mariadb, --batch] }}]\n  products:\n    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel- }}\n",
                root = self.0.path().display()
            ))
            .unwrap()
            .with_setpriv(self.0.path().join("setpriv"));
            let compiled = BTreeMap::new();
            let call = Call {
                policy: &policy,
                admitted: 0,
                templates: Path::new("/nonexistent"),
                compiled: &compiled,
                product: policy.product("panel").unwrap(),
                product_id: "panel",
            };
            exec(&call, serde_json::from_value(statement).unwrap())
        }

        fn import(&self, text: &str) -> Result<Value, Failure> {
            let dump = self.0.path().join("dumps/keel-panel-1.sql");
            fs::write(&dump, text).unwrap();
            seal::record(&dump, &mut File::open(&dump).unwrap()).unwrap();
            self.run(json!({
                "statement": "import",
                "database": "hp_my_shop",
                "source": { "root": "dumps", "name": "keel-panel-1.sql" },
            }))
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
            "{AS_ROOT}\n{SESSION}\n{MODE}\nDELIMITER //\nBEGIN NOT ATOMIC\nDECLARE v_linked VARCHAR(128) CHARACTER SET utf8mb4 DEFAULT NULL;\n{refusal}SET v_linked = (SELECT CONCAT('the table ', `TABLE_NAME`, ' has a foreign key to another database') FROM `information_schema`.`REFERENTIAL_CONSTRAINTS` WHERE `CONSTRAINT_SCHEMA` = 'hp_my_shop' AND BINARY `CONSTRAINT_SCHEMA` = 'hp_my_shop' AND BINARY `UNIQUE_CONSTRAINT_SCHEMA` <> BINARY `CONSTRAINT_SCHEMA` ORDER BY `TABLE_NAME` LIMIT 1);\nIF v_linked IS NOT NULL THEN SIGNAL SQLSTATE 'KA004' SET MESSAGE_TEXT = v_linked; END IF;\nKILL USER {LOGIN};\nCREATE OR REPLACE USER {LOGIN} IDENTIFIED BY '{secret}';\nGRANT {RIGHTS} ON `hp\\_my\\_shop`.* TO {LOGIN};\nEND//\nDELIMITER ;\n"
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
            calls[..3],
            [
                opened(secret, ""),
                format!(
                    "{AS_ROOT}\n{SESSION}\n{MODE}\nDELIMITER //\nBEGIN NOT ATOMIC\nwaiting: FOR attempt IN 1..300 DO\nIF {signed_in} THEN LEAVE waiting; END IF;\nDO SLEEP(0.1);\nEND FOR;\nIF NOT {signed_in} THEN SIGNAL SQLSTATE 'KA004' SET MESSAGE_TEXT = '{SIGN_IN}'; END IF;\nALTER USER {LOGIN} ACCOUNT LOCK;\nEND//\nDELIMITER ;\n"
                ),
                format!(
                    "{secret}|--batch --sandbox --binary-mode --skip-force --default-character-set=utf8mb4 --comments --local-infile=0 --host=localhost --protocol=socket --user=keel.definer.hp_my_shop hp_my_shop\n{LOADED}"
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
        assert!(SIGN_IN.len() <= SIGNALLED);

        site.import(DUMP).unwrap();
        assert_ne!(secret_of(&site.calls()[4]), secret);
    }

    #[test]
    fn a_loaded_dump_shows_its_routines_to_every_login_that_may_change_them() {
        let site = Site::new();
        assert_eq!(site.import(DUMP).unwrap(), json!({}));
        let calls = site.calls();
        assert_eq!(calls.len(), 4);
        assert!(calls[3].starts_with(AS_ROOT), "{}", calls[3]);
        for part in [
            "`COLUMN_NAME` = 'Show_create_routine_priv')",
            "`information_schema`.`ROUTINES` WHERE `ROUTINE_SCHEMA` = 'hp_my_shop'",
            "WHERE x.`Db` = 'hp\\\\_my\\\\_shop' AND x.`Alter_routine_priv` = 'Y' AND x.`Host` <> '' AND x.`User` NOT LIKE 'keel.definer.%') DO\nEXECUTE IMMEDIATE CONCAT('GRANT SHOW CREATE ROUTINE ON `hp\\\\_my\\\\_shop`.* TO ', QUOTE(r.`u`), '@', QUOTE(r.`h`));\nEND FOR;",
        ] {
            assert!(calls[3].contains(part), "{part} in {}", calls[3]);
        }
    }

    #[test]
    fn what_uses_another_database_is_named_and_a_question_that_fails_fails_no_import() {
        let site = Site::new();
        let answers = site.0.path().join("answers");
        fs::write(
            &answers,
            "keel-row\tprocedure\t6F6E650A74776F\nkeel-row\ttrigger\t74\nkeel-end\n",
        )
        .unwrap();
        assert_eq!(
            site.import(DUMP).unwrap(),
            json!({ "usesAnotherDatabase": ["procedure one two", "trigger t"] })
        );
        fs::write(&answers, "keel-row\tprocedure\t70\n").unwrap();
        assert_eq!(site.import(DUMP).unwrap(), json!({}));
        site.fails("EVENT_DEFINITION", "ERROR 1044 (42000) at line 5: denied");
        assert_eq!(site.import(DUMP).unwrap(), json!({}));
        assert!(!site.calls().contains(&closed()));
    }

    #[test]
    fn a_dump_waits_until_its_account_is_locked() {
        let site = Site::new();
        site.fails(
            "LEAVE waiting",
            &format!("ERROR 1644 (KA004) at line 3: {SIGN_IN}"),
        );
        let failure = site.import(DUMP).unwrap_err();
        assert_eq!(
            (failure.key.as_str(), failure.detail),
            (
                ERROR_EXEC_FAILED,
                format!("the database is unchanged: {SIGN_IN}")
            )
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
    fn a_dump_the_server_would_not_take_whole_is_refused_before_anything_changes() {
        const FUNCTION: &str =
            "CREATE DEFINER=`a`@`localhost` FUNCTION `f`() RETURNS int(11)\nRETURN 1\n";
        let refusal = format!(
            "IF @@GLOBAL.log_bin AND NOT @@GLOBAL.log_bin_trust_function_creators THEN SIGNAL SQLSTATE 'KA004' SET MESSAGE_TEXT = '{FUNCTIONS_ADVICE}'; END IF;\n"
        );
        let linked = |table: &str| format!("the table {table}{LINKED}");
        for (dump, refusal, advice) in [
            (FUNCTION, refusal.as_str(), FUNCTIONS_ADVICE.to_owned()),
            (DUMP, "", linked("orders")),
        ] {
            let site = Site::new();
            site.fails(
                "SQLSTATE 'KA004'",
                &format!("ERROR 1644 (KA004) at line 3: {advice}"),
            );
            let failure = site.import(dump).unwrap_err();
            assert_eq!(
                (failure.key.as_str(), failure.detail),
                (
                    ERROR_EXEC_FAILED,
                    format!("the database is unchanged: {advice}")
                )
            );
            let calls = site.calls();
            assert_eq!(calls, [opened(secret_of(&calls[0]), refusal), closed()]);
        }
        assert!(FUNCTIONS_ADVICE.len() <= SIGNALLED);
        assert!(linked(&"t".repeat(64)).len() <= SIGNALLED);
    }

    #[test]
    fn the_statement_the_client_echoes_is_left_out_and_the_whole_error_stays() {
        let line = ECHO;
        for (printed, told) in [
            (
                format!(
                    "{line}\nCREATE PROCEDURE p()\n{line}\nSELECT 1\n{line}\n\nERROR 1044 (42000) at line 3: denied"
                ),
                "ERROR 1044 (42000) at line 3: denied".to_owned(),
            ),
            (
                format!(
                    "{line}\nINSERT INTO t VALUES (1)\n{line}\n\nERROR 1062 (23000) at line 3: Duplicate entry 'a\n{line}\nb' for key 'k'"
                ),
                format!("ERROR 1062 (23000) at line 3: Duplicate entry 'a\n{line}\nb' for key 'k'"),
            ),
            (
                format!("a warning\n{line}\nSELECT 'a row'\n{line}\n"),
                "a warning".to_owned(),
            ),
            (
                "ERROR 2002 (HY000): no server".to_owned(),
                "ERROR 2002 (HY000): no server".to_owned(),
            ),
        ] {
            assert_eq!(unechoed(&printed), told, "{printed}");
        }
    }

    #[test]
    fn a_database_goes_with_the_account_that_loaded_its_dumps() {
        let site = Site::new();
        site.run(json!({ "statement": "database.drop", "database": "hp_my_shop" }))
            .unwrap();
        assert_eq!(
            site.calls(),
            [format!(
                "{AS_ROOT}\n{SESSION}\nDROP DATABASE IF EXISTS `hp_my_shop`;\nDROP USER IF EXISTS {LOGIN};\n"
            )]
        );
    }
}
