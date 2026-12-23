use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use minijinja::{Environment, UndefinedBehavior};
use proptest::prelude::*;
use proptest::test_runner::Config;

use crate::bind::{PRIMARY_TEMPLATE, PRIMARY_TEXT, primary_vars};
use crate::config::DnsConfig;
use crate::primary::{self, ApplyKey, ApplyZone, Source, SourceKey, SourceZone};
use crate::replica;
use crate::sync::accept;
use crate::tsig::{Algorithm, MANUAL, TsigSecret};

const CASES: u32 = 512;
const PIECES: [&str; 14] = [
    "\"", ";", "{", "}", "\n", " ", "#", "//", "/*", "\\", "a.org", "keel-", "*", "..",
];

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Quoted(String),
    Open,
    Close,
    End,
}

#[derive(Clone, Debug, PartialEq)]
struct Statement {
    words: Vec<Token>,
    block: Option<Vec<Statement>>,
}

fn config() -> Config {
    let from_environment = Config::default();
    Config {
        cases: from_environment.cases.max(CASES),
        failure_persistence: None,
        ..from_environment
    }
}

fn tokens(text: &str) -> std::result::Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\n' => {}
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            ';' => tokens.push(Token::End),
            '"' => {
                let mut quoted = String::new();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\' | '\n') | None => {
                            return Err(format!("a broken string in {text}"));
                        }
                        Some(c) => quoted.push(c),
                    }
                }
                tokens.push(Token::Quoted(quoted));
            }
            '#' | '/' => return Err(format!("a comment in {text}")),
            c => {
                let mut word = c.to_string();
                while let Some(&next) = chars.peek() {
                    if matches!(next, ' ' | '\n' | '{' | '}' | ';' | '"' | '#' | '/') {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                tokens.push(Token::Word(word));
            }
        }
    }
    Ok(tokens)
}

fn statements(tokens: &[Token], at: &mut usize) -> std::result::Result<Vec<Statement>, String> {
    let mut found = Vec::new();
    while *at < tokens.len() && tokens[*at] != Token::Close {
        let mut words = Vec::new();
        let mut block = None;
        loop {
            match tokens.get(*at) {
                Some(Token::End) => {
                    *at += 1;
                    break;
                }
                Some(Token::Open) if block.is_none() => {
                    *at += 1;
                    block = Some(statements(tokens, at)?);
                    if tokens.get(*at) != Some(&Token::Close) {
                        return Err("an unclosed block".to_owned());
                    }
                    *at += 1;
                }
                Some(Token::Word(_) | Token::Quoted(_)) if block.is_none() => {
                    words.push(tokens[*at].clone());
                    *at += 1;
                }
                other => return Err(format!("unexpected {other:?}")),
            }
        }
        found.push(Statement { words, block });
    }
    Ok(found)
}

fn word(text: &str) -> Token {
    Token::Word(text.to_owned())
}

fn quoted(text: &str) -> Token {
    Token::Quoted(text.to_owned())
}

fn plain(words: Vec<Token>) -> Statement {
    Statement { words, block: None }
}

fn block(words: Vec<Token>, inner: Vec<Statement>) -> Statement {
    Statement {
        words,
        block: Some(inner),
    }
}

fn expected(config: &DnsConfig, source: &Source) -> Vec<Statement> {
    let mut expected = Vec::new();
    if let Some(key) = &source.key {
        expected.push(block(
            vec![word("key"), quoted(&key.name)],
            vec![
                plain(vec![word("algorithm"), word(key.algorithm.as_str())]),
                plain(vec![word("secret"), quoted(&key.secret.text())]),
            ],
        ));
    }
    for zone in &source.zones {
        let primaries = source
            .addresses
            .iter()
            .map(|address| {
                let mut words = vec![word(&address.to_string())];
                if let Some(key) = &source.key {
                    words.extend([word("key"), quoted(&key.name)]);
                }
                plain(words)
            })
            .collect();
        let mut inner = vec![
            plain(vec![word("type"), word("secondary")]),
            plain(vec![
                word("file"),
                quoted(&config.replica_path(&replica::file_of(&zone.id))),
            ]),
            block(vec![word("primaries")], primaries),
        ];
        if let Some(key) = &source.key {
            inner.push(block(
                vec![word("allow-notify")],
                vec![plain(vec![word("key"), quoted(&key.name)])],
            ));
        }
        inner.push(block(
            vec![word("allow-transfer")],
            vec![plain(vec![word("none")])],
        ));
        inner.push(plain(vec![word("notify"), word("no")]));
        expected.push(block(vec![word("zone"), quoted(&zone.name)], inner));
    }
    expected
}

fn rendered(config: &DnsConfig, source: &Source) -> String {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_keep_trailing_newline(true);
    env.add_template(PRIMARY_TEMPLATE, PRIMARY_TEXT)
        .expect("the template compiles");
    env.get_template(PRIMARY_TEMPLATE)
        .expect("the template")
        .render(primary_vars(config, source))
        .expect("the template renders")
}

fn noise() -> impl Strategy<Value = String> {
    prop::collection::vec(proptest::sample::select(PIECES.to_vec()), 1..4)
        .prop_map(|pieces| pieces.concat())
}

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        8 => "[a-z0-9]([a-z0-9-]{0,8}[a-z0-9])?(\\.[a-z0-9]([a-z0-9-]{0,8}[a-z0-9])?){1,3}\\.[a-z]{2,4}",
        1 => "[ -~]{0,24}",
        1 => noise().prop_map(|piece| format!("a{piece}.org")),
    ]
}

fn address() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => any::<Ipv4Addr>().prop_map(|address| address.to_string()),
        3 => any::<Ipv6Addr>().prop_map(|address| address.to_string()),
        1 => "[0-9a-f:. \";{}]{0,24}",
        1 => noise(),
    ]
}

fn secret() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => prop::collection::vec(any::<u8>(), 32).prop_map(|bytes| STANDARD.encode(bytes)),
        2 => prop::collection::vec(any::<u8>(), 0..80).prop_map(|bytes| STANDARD.encode(bytes)),
        1 => "[ -~]{0,60}",
        1 => noise(),
    ]
}

fn key_name() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => "keel-[0-9a-z]{26}",
        1 => "keel-[0-9a-zA-Z\";{} ]{26}",
        1 => "[ -~]{0,30}",
        1 => name(),
    ]
}

fn hand_name() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => name(),
        3 => "[a-z0-9_-]{1,12}(\\.[a-z0-9_-]{1,12}){0,2}",
        2 => "[ -~]{1,16}",
        1 => "[a-z]{64}",
    ]
}

fn manual(name: &str, algorithm: &str, secret: &str) -> Option<SourceKey> {
    let name = name.to_ascii_lowercase();
    Some(SourceKey {
        algorithm: Algorithm::parse(algorithm)?,
        secret: TsigSecret::decode(secret, &MANUAL)?,
        name: primary::is_key_name(&name).then_some(name)?,
    })
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_replica_file_renders_one_statement_per_accepted_zone_and_nothing_else(
        names in prop::collection::vec(name(), 0..12),
        serials in prop::collection::vec(prop::option::of(any::<i64>()), 12),
        addresses in prop::collection::vec(address(), 0..4),
        linked in key_name(),
        secret in secret(),
        hand in prop_oneof![Just(None), (hand_name(), prop_oneof![Just("hmac-sha256".to_owned()), Just("hmac-sha512".to_owned()), "[ -~]{0,12}"], secret()).prop_map(Some)],
        via_link in any::<bool>(),
    ) {
        let config = DnsConfig::default();
        let zones: Vec<ApplyZone> = names
            .iter()
            .zip(&serials)
            .map(|(name, serial)| ApplyZone { name: name.clone(), serial: *serial })
            .collect();
        let pulled = ApplyKey { name: linked, algorithm: "hmac-sha256".to_owned(), secret };
        let digest = "0".repeat(64);
        let Ok(answer) = accept(Some(&digest), Some(&pulled), Some(&zones), None) else {
            return Ok(());
        };
        let Ok(addresses) = primary::addresses(&addresses) else {
            return Ok(());
        };
        let Some(full) = answer.full else {
            return Err(TestCaseError::fail("a whole answer came back without its zones"));
        };
        let key = if via_link {
            Some(SourceKey {
                name: full.key.as_str().to_owned(),
                algorithm: Algorithm::HmacSha256,
                secret: full.secret,
            })
        } else {
            match hand {
                Some((name, algorithm, secret)) => match manual(&name, &algorithm, &secret) {
                    Some(key) => Some(key),
                    None => return Ok(()),
                },
                None => None,
            }
        };
        let source = Source {
            id: Id::generate().to_string(),
            served: false,
            key,
            addresses: addresses
                .iter()
                .map(|text| text.parse::<IpAddr>().expect("an accepted address"))
                .collect(),
            zones: full
                .zones
                .iter()
                .map(|(name, _)| SourceZone { id: Id::generate().to_string(), name: name.clone() })
                .collect(),
        };
        let text = rendered(&config, &source);
        let tokens = tokens(&text).map_err(TestCaseError::fail)?;
        let mut at = 0;
        let found = statements(&tokens, &mut at).map_err(TestCaseError::fail)?;
        prop_assert_eq!(at, tokens.len(), "{}", text);
        prop_assert_eq!(found, expected(&config, &source), "{}", text);
    }
}
