use proptest::prelude::*;
use proptest::test_runner::Config;

use super::{
    ClientHost, MARIADB_DATABASE, mariadb_account, mariadb_identifier, mariadb_literal,
    mariadb_scope, postgres_identifier, postgres_literal, valid,
};

const CASES: u32 = 2048;

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn unescaped(escaped: char) -> char {
    match escaped {
        '0' => '\0',
        'b' => '\u{8}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'Z' => '\u{1a}',
        other => other,
    }
}

fn lex_mariadb_literal(sql: &str) -> Option<(String, &str)> {
    let rest = sql.strip_prefix('\'')?;
    let mut value = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => value.push(unescaped(chars.next()?.1)),
            '\'' if chars.peek().is_some_and(|(_, next)| *next == '\'') => {
                chars.next();
                value.push('\'');
            }
            '\'' => return Some((value, &rest[at + 1..])),
            other => value.push(other),
        }
    }
    None
}

fn lex_doubled(sql: &str, quote: char) -> Option<(String, &str)> {
    let rest = sql.strip_prefix(quote)?;
    let mut value = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
                value.push(quote);
            } else {
                return Some((value, &rest[at + c.len_utf8()..]));
            }
        } else {
            value.push(c);
        }
    }
    None
}

fn tricky() -> impl Strategy<Value = char> {
    prop_oneof![
        4 => any::<char>(),
        3 => proptest::sample::select(vec!['\'', '\\', '"', '`', ';', '%', '_', '@', '/', '.', ':', '-', '\n', '\r', '\0', '\u{1a}', '\u{bf}', '\u{5c}', '\u{a0}', '\u{2028}']),
        1 => proptest::sample::select(vec!['\u{7bf}', '\u{ffbf}', '\u{10ffff}', '\u{303f}']),
    ]
}

fn text(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(tricky(), 0..max).prop_map(|chars| chars.into_iter().collect())
}

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => "[a-z0-9_-]{1,64}",
        1 => text(70),
    ]
}

fn host() -> impl Strategy<Value = String> {
    prop_oneof![
        1 => "[0-9]{1,3}\\.[0-9]{1,3}\\.[0-9]{1,3}\\.[0-9]{1,3}(/[0-9]{1,2})?",
        1 => "[a-zA-Z0-9.%_-]{1,20}",
        1 => text(24),
    ]
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn any_value_reads_back_from_its_postgresql_literal_and_identifier(value in text(128)) {
        let quoted = postgres_literal(&value);
        let (read, rest) = lex_doubled(&quoted, '\'').unwrap();
        prop_assert_eq!(&read, &value);
        prop_assert_eq!(rest, "");
        let quoted = postgres_identifier(&value);
        let (read, rest) = lex_doubled(&quoted, '"').unwrap();
        prop_assert_eq!(&read, &value);
        prop_assert_eq!(rest, "");
    }

    #[test]
    fn any_value_reads_back_from_its_mariadb_literal_and_identifier(value in text(128)) {
        let quoted = mariadb_literal(&value);
        let (read, rest) = lex_mariadb_literal(&quoted).unwrap();
        prop_assert_eq!(&read, &value);
        prop_assert_eq!(rest, "");
        let quoted = mariadb_identifier(&value);
        let (read, rest) = lex_doubled(&quoted, '`').unwrap();
        prop_assert_eq!(&read, &value);
        prop_assert_eq!(rest, "");
    }

    #[test]
    fn an_accepted_name_needs_no_quoting_and_its_grant_scope_matches_only_itself(value in name()) {
        if valid(&value, MARIADB_DATABASE) {
            prop_assert!(value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'));
            prop_assert_eq!(postgres_identifier(&value), format!("\"{value}\""));
            prop_assert_eq!(mariadb_identifier(&value), format!("`{value}`"));
            let scope = mariadb_scope(&value);
            let inner = scope.strip_prefix('`').and_then(|rest| rest.strip_suffix("`.*")).unwrap();
            prop_assert_eq!(inner.replace("\\_", "_"), value.clone());
            prop_assert!(!inner.replace("\\_", "").contains('_'));
            prop_assert!(!inner.contains('%'));
        } else {
            prop_assert!(value.is_empty() || value.len() > MARIADB_DATABASE || value.bytes().any(|b| !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')));
        }
    }

    #[test]
    fn an_accepted_client_address_is_one_literal_without_wildcards_unless_it_is_any(value in host()) {
        if let Ok(parsed) = ClientHost::parse(&value) {
            let canonical = parsed.as_str();
            prop_assert!(canonical.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"./:%-".contains(&b)));
            prop_assert!(!canonical.contains('_'));
            prop_assert!(canonical == "%" || !canonical.contains('%'));
            let sql = mariadb_account("shop", canonical);
            let (login, rest) = lex_mariadb_literal(&sql).unwrap();
            prop_assert_eq!(login, "shop");
            let (read, rest) = lex_mariadb_literal(rest.strip_prefix('@').unwrap()).unwrap();
            prop_assert_eq!(read, canonical);
            prop_assert_eq!(rest, "");
        }
    }
}
