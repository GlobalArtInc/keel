use std::borrow::Borrow;
use std::rc::Rc;

use super::master::{scan, written};
use super::normalise::{Name, Planner, Source, Syntax, Token, display};
use super::{CONTENT_MAX, DISPLAY_MAX, RECORDS_MAX, Severity, TOKENS_MAX};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PdnsRow {
    pub name: String,
    pub kind: String,
    pub content: String,
    pub ttl: Option<i64>,
    pub prio: Option<i64>,
    pub disabled: bool,
}

pub(super) fn sources<R: Borrow<PdnsRow>>(
    rows: impl IntoIterator<Item = R>,
    planner: &mut Planner,
) {
    let root = Rc::new(Name::default());
    let mut count = 0;
    for row in rows {
        let row = row.borrow();
        let kind = row.kind.trim().to_ascii_uppercase();
        if kind.is_empty() {
            continue;
        }
        if count >= RECORDS_MAX {
            planner.problems.push_zone(
                Severity::Blocker,
                "zone_too_large",
                vec![("limit", RECORDS_MAX.to_string())],
            );
            break;
        }
        let shown = display(row.name.as_bytes());
        if row.disabled {
            planner.problems.push(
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
            raw: row
                .name
                .strip_suffix('.')
                .unwrap_or(&row.name)
                .as_bytes()
                .to_vec(),
            quoted: false,
        };
        let Some((owner, false)) = written(&owner, &root) else {
            planner.problems.push(
                Severity::Warning,
                "record_name_invalid",
                vec![("name", shown), ("type", display(kind.as_bytes()))],
            );
            continue;
        };
        let (rdata, broken) = content(&kind, row);
        count += 1;
        planner.source(&Source {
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
}

fn content(kind: &str, row: &PdnsRow) -> (Vec<Token>, bool) {
    let text = row.content.trim_matches(' ');
    if text.len() > CONTENT_MAX {
        let shown = &text.as_bytes()[..DISPLAY_MAX.min(text.len())];
        return (vec![literal(shown)], true);
    }
    if kind == "TXT" && !text.starts_with('"') {
        return (vec![literal(text.as_bytes())], false);
    }
    let mut tokens = Vec::new();
    let mut depth = 0;
    let refused = scan(
        text.as_bytes(),
        Syntax::Content,
        &mut depth,
        Some(&mut tokens),
    )
    .is_some();
    if refused || tokens.len() > TOKENS_MAX {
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
