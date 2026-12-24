use proptest::prelude::*;
use proptest::test_runner::Config;

use super::address;
use super::journal::account;
use super::tests::{BARE, policy, with_call};
use super::{
    HOST, NAME_LIMIT, PASSWORD_LIMIT, RESERVED, bare_name_of, escaped, identifier, literal,
    name_of, password_of, valid_name,
};

const CASES: u32 = 2048;
const PREFIX: &str = "hp_";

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

fn lex_literal(sql: &str) -> Option<(String, &str)> {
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

fn tricky() -> impl Strategy<Value = char> {
    prop_oneof![
        4 => any::<char>(),
        3 => proptest::sample::select(vec!['\'', '\\', '"', '`', ';', '%', '_', '\n', '\r', '\0', '\u{1a}', '\u{bf}', '\u{5c}', '\u{a0}', '\u{2028}']),
        1 => proptest::sample::select(vec!['\u{7bf}', '\u{ffbf}', '\u{10ffff}', '\u{303f}']),
    ]
}

fn text(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(tricky(), 0..max).prop_map(|chars| chars.into_iter().collect())
}

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => "hp_[a-z0-9_-]{1,61}",
        1 => text(70).prop_map(|rest| format!("{PREFIX}{rest}")),
        1 => text(70),
    ]
}

fn bare_name() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => "[a-z0-9_-]{1,66}",
        1 => proptest::sample::select(RESERVED.to_vec()).prop_map(str::to_owned),
        1 => proptest::sample::select(RESERVED.to_vec()).prop_map(|name| name.to_ascii_uppercase()),
        1 => "kd_[a-z0-9_-]{1,8}",
        1 => text(70),
    ]
}

fn address() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => (any::<[u8; 4]>()).prop_map(|octets| std::net::Ipv4Addr::from(octets).to_string()),
        1 => (any::<[u16; 8]>()).prop_map(|segments| std::net::Ipv6Addr::from(segments).to_string()),
        1 => (any::<[u8; 4]>(), 0u32..=32).prop_map(|(octets, bits)| {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            let base = std::net::Ipv4Addr::from(u32::from_be_bytes(octets) & mask);
            format!("{base}/{}", std::net::Ipv4Addr::from(mask))
        }),
        2 => "[a-z0-9.%_-]{1,24}",
        1 => text(40),
    ]
}

fn reads_as_one_host(value: &str) -> bool {
    value == "%" || !(value.contains('%') || value.contains('_'))
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn an_accepted_password_reads_back_as_one_literal_that_ends_the_statement(password in text(PASSWORD_LIMIT + 8)) {
        match password_of(&password) {
            Ok(quoted) => {
                let statement = format!("CREATE USER {} IDENTIFIED BY {quoted};", account("hp_alice_app", HOST));
                let tail = statement
                    .strip_prefix("CREATE USER 'hp_alice_app'@'localhost' IDENTIFIED BY ")
                    .unwrap();
                let (value, rest) = lex_literal(tail).unwrap();
                prop_assert_eq!(value, password.clone());
                prop_assert_eq!(rest, ";");
            }
            Err(_) => prop_assert!(
                password.is_empty()
                    || password.len() > PASSWORD_LIMIT
                    || password.chars().any(char::is_control)
            ),
        }
    }

    #[test]
    fn any_value_reads_back_from_its_literal(value in text(128)) {
        let quoted = literal(&value);
        let (read, rest) = lex_literal(&quoted).unwrap();
        prop_assert_eq!(read, value);
        prop_assert_eq!(rest, "");
    }

    #[test]
    fn an_accepted_name_needs_no_quoting_and_its_grant_scope_matches_only_itself(value in name()) {
        if valid_name(&value, PREFIX) {
            prop_assert!(value.starts_with(PREFIX) && value.len() <= 64);
            prop_assert!(value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'));
            prop_assert_eq!(identifier(&value), format!("`{value}`"));
            let scope = identifier(&escaped(name_of(&value, PREFIX).unwrap()));
            let inner = scope.strip_prefix('`').and_then(|rest| rest.strip_suffix('`')).unwrap();
            prop_assert_eq!(inner.replace("\\_", "_"), value.clone());
            prop_assert!(!inner.replace("\\_", "").contains('_'));
            prop_assert_eq!(account(&value, HOST), format!("'{value}'@'localhost'"));
        } else {
            prop_assert!(name_of(&value, PREFIX).is_err());
        }
    }

    #[test]
    fn an_accepted_bare_name_needs_no_quoting_is_no_option_and_no_name_of_the_server(value in bare_name()) {
        let policy = policy(BARE);
        with_call(&policy, "panel", |call| {
            if bare_name_of(call, &value).is_ok() {
                prop_assert!(!value.is_empty() && value.len() <= NAME_LIMIT && !value.starts_with('-'));
                prop_assert!(value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'));
                prop_assert!(!RESERVED.iter().any(|reserved| reserved.eq_ignore_ascii_case(&value)));
                prop_assert!(!value.starts_with("kd_"));
                prop_assert_eq!(identifier(&value), format!("`{value}`"));
                let scope = escaped(&value);
                prop_assert_eq!(scope.replace("\\_", "_"), value.clone());
                prop_assert!(!scope.replace("\\_", "").contains('_'));
            }
            Ok(())
        })?;
    }

    #[test]
    fn an_accepted_address_reads_back_as_one_literal_that_names_no_pattern_but_any(value in address()) {
        if address::valid(&value) {
            prop_assert!(reads_as_one_host(&value), "{value}");
            prop_assert!(value.len() <= 253);
            let quoted = account("alice", &value);
            let tail = quoted.strip_prefix("'alice'@").unwrap();
            prop_assert_eq!(tail, format!("'{value}'"));
            let (read, rest) = lex_literal(tail).unwrap();
            prop_assert_eq!(read, value.clone());
            prop_assert_eq!(rest, "");
        } else {
            prop_assert!(address::addresses(std::slice::from_ref(&value)).is_err());
        }
    }
}
