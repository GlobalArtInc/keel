use std::rc::Rc;

use super::master::{name, scan};
use super::normalise::{Name, Problems, Source, Syntax, Token, display};
use super::{RECORDS_MAX, Severity};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PdnsRow {
    pub name: String,
    pub kind: String,
    pub content: String,
    pub ttl: Option<i64>,
    pub prio: Option<i64>,
    pub disabled: bool,
}

pub(super) fn sources(rows: &[PdnsRow], problems: &mut Problems) -> Vec<Source> {
    let root = Rc::new(Name::default());
    let mut sources = Vec::new();
    for row in rows {
        let kind = row.kind.trim().to_ascii_uppercase();
        if kind.is_empty() {
            continue;
        }
        if sources.len() >= RECORDS_MAX {
            problems.push(
                Severity::Blocker,
                "zone_too_large",
                vec![("limit", RECORDS_MAX.to_string())],
            );
            break;
        }
        let shown = display(row.name.as_bytes());
        if row.disabled {
            problems.push(
                Severity::Info,
                "record_disabled",
                vec![
                    ("name", shown),
                    ("type", display(kind.as_bytes())),
                    ("value", display(row.content.as_bytes())),
                ],
            );
            continue;
        }
        let owner = Token {
            raw: row.name.trim_end_matches('.').as_bytes().to_vec(),
            quoted: false,
        };
        let Some(owner) = name(&owner, &root) else {
            problems.push(
                Severity::Warning,
                "record_name_invalid",
                vec![("name", shown), ("type", display(kind.as_bytes()))],
            );
            continue;
        };
        let (rdata, broken) = content(&kind, row);
        sources.push(Source {
            line: None,
            owner,
            ttl: row.ttl,
            kind,
            rdata,
            origin: Rc::clone(&root),
            syntax: Syntax::Content,
            broken,
        });
    }
    sources
}

fn content(kind: &str, row: &PdnsRow) -> (Vec<Token>, bool) {
    let text = row.content.trim_matches(' ');
    if kind == "TXT" && !text.starts_with('"') {
        return (vec![literal(text.as_bytes())], false);
    }
    let mut tokens = Vec::new();
    let mut depth = 0;
    if scan(
        text.as_bytes(),
        Syntax::Content,
        &mut depth,
        Some(&mut tokens),
    )
    .is_some()
    {
        return (vec![literal(text.as_bytes())], true);
    }
    let short = match kind {
        "MX" => tokens.len() == 1,
        "SRV" => tokens.len() == 3,
        _ => false,
    };
    if short && let Some(prio) = row.prio {
        tokens.insert(
            0,
            Token {
                raw: prio.to_string().into_bytes(),
                quoted: false,
            },
        );
    }
    (tokens, false)
}

fn literal(bytes: &[u8]) -> Token {
    let mut raw = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        if byte == b'\\' || byte == b'"' {
            raw.push(b'\\');
        }
        raw.push(byte);
    }
    Token { raw, quoted: true }
}
