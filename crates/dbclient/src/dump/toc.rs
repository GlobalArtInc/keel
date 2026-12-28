use keel_sdk::{KeelError, Result};

use crate::error::{self, RESTORE_FAILED};

const NAMED: usize = 20;
const PUBLIC_SCHEMA_CLOSED: u32 = 15;
const EXTENSION: &str = "EXTENSION - ";
const EVENT_TRIGGER: &str = "EVENT TRIGGER - ";
const SCHEMA: &str = "SCHEMA - ";
const NOT_RESTORED: [&str; 3] = [
    EVENT_TRIGGER,
    "COMMENT - EVENT TRIGGER ",
    "COMMENT - EXTENSION ",
];
const PUBLIC_COMMENT: &str = "COMMENT - SCHEMA public ";
const CREATE: [&str; 2] = ["CREATE EXTENSION", "CREATE SCHEMA"];
const CREATES_EXTENSION: &str = "CREATE EXTENSION IF NOT EXISTS ";
const WITH_SCHEMA: &str = " WITH SCHEMA ";
const CREATES_SCHEMA: &str = "CREATE SCHEMA ";
const MADE_BY_INITDB: &str = "-- *not* creating schema, since initdb creates it";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Extension {
    pub(crate) name: String,
    pub(crate) schema: String,
}

struct Entry {
    number: String,
    what: String,
}

impl Entry {
    fn is_extension(&self) -> bool {
        self.what.starts_with(EXTENSION)
    }

    fn is_named(&self) -> bool {
        self.is_extension() || self.what.starts_with(SCHEMA)
    }
}

enum Made {
    Extension(Extension),
    Schema(Option<String>),
}

pub(super) struct Toc {
    entries: Vec<Entry>,
    schemas: Vec<(usize, Option<String>)>,
}

impl Toc {
    pub(super) fn parse(listed: &[u8]) -> Result<Self> {
        let entries = String::from_utf8_lossy(listed)
            .split('\n')
            .filter(|line| !line.is_empty() && !line.starts_with(';'))
            .map(|line| {
                entry(line)
                    .ok_or_else(|| refused("the list of the copy holds a line that is no entry"))
            })
            .collect::<Result<Vec<Entry>>>()?;
        Ok(Self {
            entries,
            schemas: Vec::new(),
        })
    }

    pub(super) fn named(&self) -> Option<String> {
        let list: String = self.places().map(|at| line(&self.entries[at])).collect();
        (!list.is_empty()).then_some(list)
    }

    fn places(&self) -> impl Iterator<Item = usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_named())
            .map(|(at, _)| at)
    }

    pub(super) fn learn(&mut self, script: &str) -> Result<Vec<Extension>> {
        let made = script
            .split('\n')
            .filter(|line| {
                *line == MADE_BY_INITDB || CREATE.iter().any(|words| line.contains(words))
            })
            .map(|line| {
                made(line).ok_or_else(|| {
                    refused("the copy creates an extension or a schema in an unknown way")
                })
            })
            .collect::<Result<Vec<Made>>>()?;
        let places: Vec<usize> = self.places().collect();
        if made.len() != places.len() {
            return Err(refused(format!(
                "the copy lists {} extensions and schemas and creates {}",
                places.len(),
                made.len()
            )));
        }
        let mut extensions = Vec::new();
        for (at, made) in places.into_iter().zip(made) {
            let is_extension = self.entries[at].is_extension();
            match made {
                Made::Extension(extension) if is_extension => extensions.push(extension),
                Made::Schema(name) if !is_extension => self.schemas.push((at, name)),
                _ => {
                    return Err(refused(
                        "the copy creates its extensions and schemas in another order than it lists them",
                    ));
                }
            }
        }
        Ok(extensions)
    }

    pub(super) fn left_out(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| entry.what.strip_prefix(EVENT_TRIGGER))
            .take(NAMED)
            .map(|trigger| error::clip(trigger.rsplit_once(' ').map_or(trigger, |(name, _)| name)))
            .collect()
    }

    pub(super) fn chosen(&self, major: u32, present: &[String]) -> String {
        let is_there = |at: usize| {
            self.schemas.iter().any(|(place, name)| {
                *place == at && name.as_ref().is_none_or(|name| present.contains(name))
            })
        };
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, entry)| {
                !is_there(*at)
                    && !NOT_RESTORED.iter().any(|what| entry.what.starts_with(what))
                    && (major >= PUBLIC_SCHEMA_CLOSED || !entry.what.starts_with(PUBLIC_COMMENT))
            })
            .map(|(_, entry)| line(entry))
            .collect()
    }
}

fn entry(line: &str) -> Option<Entry> {
    let (number, rest) = line.split_once("; ")?;
    let mut parts = rest.splitn(3, ' ');
    let (table, object, what) = (parts.next()?, parts.next()?, parts.next()?);
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    [number, table, object]
        .into_iter()
        .all(is_number)
        .then(|| Entry {
            number: number.to_owned(),
            what: what.to_owned(),
        })
}

fn line(entry: &Entry) -> String {
    format!("{};\n", entry.number)
}

fn made(line: &str) -> Option<Made> {
    if line == MADE_BY_INITDB {
        return Some(Made::Schema(None));
    }
    if let Some(name) = line.strip_prefix(CREATES_SCHEMA) {
        let name = identifier(name.strip_suffix(';')?)?;
        return Some(Made::Schema(Some(name)));
    }
    let (name, schema) = line
        .strip_prefix(CREATES_EXTENSION)?
        .strip_suffix(';')?
        .split_once(WITH_SCHEMA)?;
    Some(Made::Extension(Extension {
        name: plain(name)?,
        schema: plain(schema)?,
    }))
}

fn identifier(name: &str) -> Option<String> {
    let Some(quoted) = name
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return plain(name);
    };
    let is_whole = !quoted.is_empty() && !quoted.replace("\"\"", "").contains('"');
    is_whole.then(|| quoted.replace("\"\"", "\""))
}

fn plain(name: &str) -> Option<String> {
    let quoted = name
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    let inner = quoted.unwrap_or(name);
    let fits = |byte: u8| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || byte == b'_'
            || (quoted.is_some() && (byte.is_ascii_uppercase() || byte == b' ' || byte == b'-'))
    };
    (!inner.is_empty() && inner.bytes().all(fits)).then(|| inner.to_owned())
}

fn refused(detail: impl Into<String>) -> KeelError {
    error::failure(RESTORE_FAILED, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = "\
;
; Archive created at 2026-12-28 10:00:00 UTC
;
5; 2615 16385 SCHEMA - ext bob
6; 2615 16386 SCHEMA - ext data bob
4210; 0 0 COMMENT - SCHEMA public postgres
2; 3079 16390 EXTENSION - pg_trgm\x20
4211; 0 0 COMMENT - EXTENSION pg_trgm\x20
4212; 0 0 COMMENT public TABLE EXTENSION x bob
4213; 0 0 COMMENT - SCHEMA \"public data\" bob
3500; 3466 16500 EVENT TRIGGER - watch the doors postgres
4214; 0 0 COMMENT - EVENT TRIGGER watch the doors postgres
214; 1259 16400 TABLE public EVENT TRIGGER bob
4200; 0 16400 TABLE DATA public EVENT TRIGGER bob
";

    const SCRIPT: &str = "SET lock_timeout = 0;\n\
        CREATE SCHEMA ext;\n\n\nCREATE SCHEMA \"ext data\";\n\
        CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;\n";

    fn chosen(listed: &str, script: &str, major: u32, present: &[&str]) -> String {
        let present: Vec<String> = present.iter().map(|name| (*name).to_owned()).collect();
        let mut toc = Toc::parse(listed.as_bytes()).unwrap();
        toc.learn(script).unwrap();
        toc.chosen(major, &present)
    }

    #[test]
    fn only_what_the_owner_cannot_create_is_left_out_of_the_list() {
        let open = chosen(LISTED, SCRIPT, 14, &["public", "ext", "pg_catalog"]);
        assert_eq!(open, "6;\n2;\n4212;\n4213;\n214;\n4200;\n");
        let closed = chosen(LISTED, SCRIPT, 15, &["public"]);
        assert_eq!(closed, "5;\n6;\n4210;\n2;\n4212;\n4213;\n214;\n4200;\n");
        let toc = Toc::parse(LISTED.as_bytes()).unwrap();
        assert_eq!(toc.left_out(), ["watch the doors"]);
        assert_eq!(toc.named().unwrap(), "5;\n6;\n2;\n");
        assert_eq!(Toc::parse(b"3; 0 0 TABLE a b c").unwrap().named(), None);
    }

    #[test]
    fn a_schema_is_known_by_the_name_it_is_created_with() {
        let listed = "4; 2615 1 SCHEMA - public postgres\n5; 2615 2 SCHEMA - public data bob\n\
            6; 2615 3 SCHEMA - ext data bob\n7; 2615 4 SCHEMA - say \"hi\" now bob\n";
        let script = "-- *not* creating schema, since initdb creates it\n\
            CREATE SCHEMA \"public data\";\nCREATE SCHEMA \"ext data\";\n\
            CREATE SCHEMA \"say \"\"hi\"\" now\";\n";
        let empty = chosen(listed, script, 17, &["public", "ext"]);
        assert_eq!(empty, "5;\n6;\n7;\n");
        let filled = chosen(
            listed,
            script,
            17,
            &["public", "ext data", "say \"hi\" now"],
        );
        assert_eq!(filled, "5;\n");
    }

    #[test]
    fn a_list_and_a_script_that_do_not_agree_are_refused() {
        for line in [
            "x; 1 2 TABLE a b c",
            "1 2 TABLE a b c",
            "1; 2 TABLE a b c",
            "1;",
        ] {
            assert!(Toc::parse(line.as_bytes()).is_err(), "{line}");
        }
        let listed = "1; 2615 1 SCHEMA - a bob\n2; 3079 2 EXTENSION - x \n";
        let extension = "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA a;\n";
        for script in [
            extension.to_owned(),
            format!("{extension}CREATE SCHEMA a;\n"),
            format!("CREATE SCHEMA a;\nCREATE SCHEMA b;\n{extension}"),
            format!("CREATE SCHEMA \"a\n{extension}\";\n"),
            format!("CREATE SCHEMA \"a\"b\";\n{extension}"),
            format!("CREATE SCHEMA A;\n{extension}"),
        ] {
            let mut toc = Toc::parse(listed.as_bytes()).unwrap();
            let refused = toc.learn(&script).unwrap_err();
            assert_eq!(refused.key(), RESTORE_FAILED, "{script}");
        }
    }

    #[test]
    fn an_extension_is_read_only_from_the_line_pg_restore_writes() {
        let learn = |script: &str| {
            let listed = "1; 3079 1 EXTENSION - x ";
            Toc::parse(listed.as_bytes()).unwrap().learn(script)
        };
        let known = "CREATE EXTENSION IF NOT EXISTS \"uuid-ossp\" WITH SCHEMA \"My ext\";\n";
        assert_eq!(
            learn(known).unwrap(),
            [Extension {
                name: "uuid-ossp".to_owned(),
                schema: "My ext".to_owned(),
            }]
        );
        for line in [
            "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA \"a\"\"b\";",
            "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA \"a\tb\";",
            "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA \"a\r\";",
            "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA My;",
            "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA a; \\! id",
            "CREATE EXTENSION x WITH SCHEMA a;",
        ] {
            assert_eq!(learn(line).unwrap_err().key(), RESTORE_FAILED, "{line}");
        }
    }
}
