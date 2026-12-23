use std::rc::Rc;

use super::normalise::{Name, Planner, Source, Syntax, Token, display, display_name};
use super::{
    DISPLAY_MAX, FILE_MAX, LABEL_MAX, LINE_MAX, NESTING_MAX, RECORDS_MAX, Severity, TOKENS_MAX,
};

const NAME_MAX: usize = 255;
const BLOCKER: Severity = Severity::Blocker;
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    TooLong,
    Tokens,
    Quote,
    Escape,
    Parentheses,
    Nesting,
    Owner,
    Ttl,
    Class,
    Type,
    Syntax,
}

impl Reason {
    const fn as_str(self) -> &'static str {
        match self {
            Reason::TooLong => "too_long",
            Reason::Tokens => "too_many_tokens",
            Reason::Quote => "quote",
            Reason::Escape => "escape",
            Reason::Parentheses => "parentheses",
            Reason::Nesting => "nesting",
            Reason::Owner => "owner",
            Reason::Ttl => "ttl",
            Reason::Class => "class",
            Reason::Type => "type",
            Reason::Syntax => "syntax",
        }
    }
}

struct Pending {
    line: usize,
    blank: bool,
    tokens: Vec<Token>,
    bytes: usize,
    error: Option<Reason>,
    text: Vec<u8>,
}

impl Pending {
    fn fail(&mut self, reason: Reason) {
        if self.error.is_none() {
            self.error = Some(reason);
            self.tokens = Vec::new();
        }
    }

    fn directive(&self) -> bool {
        !self.blank && self.text.first() == Some(&b'$')
    }
}

struct State<'a> {
    planner: &'a mut Planner,
    origin: Rc<Name>,
    default_ttl: Option<u32>,
    last_ttl: Option<u32>,
    last_owner: Option<Name>,
    after_origin: bool,
    count: usize,
}

enum Flow {
    Next,
    Stop,
}

// https://www.rfc-editor.org/rfc/rfc1035#section-5.1
pub(super) fn parse(zone: &Name, file: &[u8], planner: &mut Planner) {
    if file.len() > FILE_MAX {
        planner.problems.push_zone(
            BLOCKER,
            "zone_file_too_large",
            vec![("limit", FILE_MAX.to_string())],
        );
        return;
    }
    let file = file.strip_prefix(BYTE_ORDER_MARK).unwrap_or(file);
    let mut state = State {
        planner,
        origin: Rc::new(zone.clone()),
        default_ttl: None,
        last_ttl: None,
        last_owner: None,
        after_origin: false,
        count: 0,
    };
    let mut pending: Option<Pending> = None;
    let mut depth = 0;
    for (index, raw) in file.split(|byte| *byte == b'\n').enumerate() {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        let entry = pending.get_or_insert_with(|| Pending {
            line: index + 1,
            blank: line
                .first()
                .is_some_and(|byte| *byte == b' ' || *byte == b'\t'),
            tokens: Vec::new(),
            bytes: 0,
            error: None,
            text: line[..line.len().min(DISPLAY_MAX)].to_vec(),
        });
        entry.bytes = entry.bytes.saturating_add(line.len());
        if entry.bytes > LINE_MAX {
            entry.fail(Reason::TooLong);
        }
        let keep = entry.error.is_none();
        let found = scan(
            line,
            Syntax::Master,
            &mut depth,
            keep.then_some(&mut entry.tokens),
        );
        if let Some(reason) = found {
            entry.fail(reason);
        }
        if entry.tokens.len() > TOKENS_MAX {
            entry.fail(Reason::Tokens);
        }
        if depth == 0
            && let Some(done) = pending.take()
            && let Flow::Stop = state.entry(done)
        {
            return;
        }
    }
    if let Some(open) = pending {
        state.line_problem(&open, Reason::Parentheses, BLOCKER);
    }
}

impl State<'_> {
    fn line_problem(&mut self, entry: &Pending, reason: Reason, severity: Severity) {
        self.planner.problems.push(
            severity,
            "master_line_invalid",
            vec![
                ("line", entry.line.to_string()),
                ("reason", reason.as_str().to_owned()),
                ("text", display(&entry.text)),
            ],
        );
    }

    fn directive_problem(&mut self, entry: &Pending) {
        self.planner.problems.push(
            BLOCKER,
            "master_directive_invalid",
            vec![
                ("line", entry.line.to_string()),
                ("text", display(&entry.text)),
            ],
        );
    }

    fn entry(&mut self, entry: Pending) -> Flow {
        if let Some(reason) = entry.error {
            if entry.directive() {
                self.directive_problem(&entry);
                return Flow::Next;
            }
            if !entry.blank {
                self.last_owner = None;
            }
            self.after_origin = false;
            self.line_problem(&entry, reason, Severity::Warning);
            return Flow::Next;
        }
        let Some(first) = entry.tokens.first() else {
            return Flow::Next;
        };
        if !entry.blank && !first.quoted && first.raw.first() == Some(&b'$') {
            self.directive(&entry);
            return Flow::Next;
        }
        let inherited = entry.blank && self.after_origin;
        self.after_origin = false;
        match self.record(&entry) {
            Ok(source) => {
                if self.count >= RECORDS_MAX {
                    self.planner.problems.push_zone(
                        BLOCKER,
                        "zone_too_large",
                        vec![("limit", RECORDS_MAX.to_string())],
                    );
                    return Flow::Stop;
                }
                self.count += 1;
                if inherited {
                    self.planner.problems.push(
                        Severity::Info,
                        "master_owner_after_origin",
                        vec![
                            ("line", entry.line.to_string()),
                            ("name", display_name(&source.owner)),
                        ],
                    );
                }
                self.planner.source(&source);
            }
            Err(reason) => self.line_problem(&entry, reason, Severity::Warning),
        }
        Flow::Next
    }

    fn directive(&mut self, entry: &Pending) {
        let line = ("line", entry.line.to_string());
        let (head, args) = match entry.tokens.split_first() {
            Some((head, args)) => (head.raw.to_ascii_uppercase(), args),
            None => return,
        };
        let applied = match (head.as_slice(), args) {
            (b"$INCLUDE", _) => {
                self.planner
                    .problems
                    .push(BLOCKER, "master_include", vec![line]);
                return;
            }
            (b"$GENERATE", _) => {
                self.planner
                    .problems
                    .push(BLOCKER, "master_generate", vec![line]);
                return;
            }
            (b"$ORIGIN", [origin]) => match name(origin, &self.origin) {
                Some(origin) => {
                    self.origin = Rc::new(origin);
                    self.after_origin = true;
                    true
                }
                None => false,
            },
            (b"$TTL", [value]) if !value.quoted => ttl(&value.raw)
                .map(|value| self.default_ttl = Some(value))
                .is_some(),
            _ => false,
        };
        if !applied {
            self.directive_problem(entry);
        }
    }

    fn record(&mut self, entry: &Pending) -> Result<Source, Reason> {
        let mut tokens = entry.tokens.iter();
        let owner = if entry.blank {
            self.last_owner.clone().ok_or(Reason::Owner)?
        } else {
            let parsed = tokens.next().and_then(|token| name(token, &self.origin));
            self.last_owner.clone_from(&parsed);
            parsed.ok_or(Reason::Owner)?
        };
        let mut explicit = None;
        let mut class = false;
        let kind = loop {
            let token = tokens.next().ok_or(Reason::Type)?;
            if token.quoted {
                return Err(Reason::Type);
            }
            if token.raw.first().is_some_and(u8::is_ascii_digit) {
                if explicit.is_some() {
                    return Err(Reason::Syntax);
                }
                explicit = Some(ttl(&token.raw).ok_or(Reason::Ttl)?);
                continue;
            }
            match class_of(&token.raw) {
                Some(true) if class => return Err(Reason::Syntax),
                Some(true) => {
                    class = true;
                    continue;
                }
                Some(false) => return Err(Reason::Class),
                None => {}
            }
            break mnemonic(&token.raw).ok_or(Reason::Type)?;
        };
        if explicit.is_some() && self.default_ttl.is_none() {
            self.last_ttl = explicit;
        }
        let ttl = explicit.or(self.default_ttl).or(self.last_ttl);
        Ok(Source {
            line: Some(entry.line),
            owner,
            ttl: ttl.map(i64::from),
            kind,
            rdata: tokens.cloned().collect(),
            origin: Rc::clone(&self.origin),
            syntax: Syntax::Master,
            broken: false,
        })
    }
}

fn class_of(raw: &[u8]) -> Option<bool> {
    let upper = raw.to_ascii_uppercase();
    match upper.as_slice() {
        b"IN" => Some(true),
        b"CH" | b"HS" | b"CS" => Some(false),
        other => other
            .strip_prefix(b"CLASS")
            .filter(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
            .map(|_| false),
    }
}

fn mnemonic(raw: &[u8]) -> Option<String> {
    let valid = raw.first().is_some_and(u8::is_ascii_alphabetic)
        && raw
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-');
    valid
        .then(|| String::from_utf8(raw.to_ascii_uppercase()).ok())
        .flatten()
}

pub(super) fn scan(
    line: &[u8],
    syntax: Syntax,
    depth: &mut usize,
    mut tokens: Option<&mut Vec<Token>>,
) -> Option<Reason> {
    let grouping = syntax == Syntax::Master;
    let mut error = None;
    let mut current: Option<Vec<u8>> = None;
    let mut index = 0;
    while let Some(&byte) = line.get(index) {
        index += 1;
        match byte {
            b' ' | b'\t' => flush(&mut current, &mut tokens),
            b';' if grouping => break,
            b'(' if grouping => {
                flush(&mut current, &mut tokens);
                *depth = depth.saturating_add(1);
                if *depth > NESTING_MAX {
                    error.get_or_insert(Reason::Nesting);
                }
            }
            b')' if grouping => {
                flush(&mut current, &mut tokens);
                if *depth == 0 {
                    error.get_or_insert(Reason::Parentheses);
                } else {
                    *depth -= 1;
                }
            }
            b'"' => {
                flush(&mut current, &mut tokens);
                let mut quoted = Vec::new();
                let mut closed = false;
                while let Some(&inner) = line.get(index) {
                    index += 1;
                    match inner {
                        b'"' => {
                            closed = true;
                            break;
                        }
                        b'\\' => {
                            quoted.push(inner);
                            if let Some(&next) = line.get(index) {
                                quoted.push(next);
                                index += 1;
                            }
                        }
                        other => quoted.push(other),
                    }
                }
                if !closed {
                    error.get_or_insert(Reason::Quote);
                } else if let Some(list) = tokens.as_mut() {
                    list.push(Token {
                        raw: quoted,
                        quoted: true,
                    });
                }
            }
            b'\\' => {
                let part = current.get_or_insert_with(Vec::new);
                part.push(byte);
                match line.get(index) {
                    Some(&next) => {
                        part.push(next);
                        index += 1;
                    }
                    None => {
                        error.get_or_insert(Reason::Escape);
                    }
                }
            }
            other => current.get_or_insert_with(Vec::new).push(other),
        }
    }
    flush(&mut current, &mut tokens);
    error
}

fn flush(current: &mut Option<Vec<u8>>, tokens: &mut Option<&mut Vec<Token>>) {
    if let Some(raw) = current.take()
        && let Some(list) = tokens.as_mut()
    {
        list.push(Token { raw, quoted: false });
    }
}

pub(super) fn decode(raw: &[u8]) -> Option<Vec<(u8, bool)>> {
    let mut out = Vec::with_capacity(raw.len());
    let mut index = 0;
    while let Some(&byte) = raw.get(index) {
        index += 1;
        if byte != b'\\' {
            out.push((byte, false));
            continue;
        }
        let next = *raw.get(index)?;
        if next.is_ascii_digit() {
            let digits = raw.get(index..index + 3)?;
            if !digits.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let code = digits
                .iter()
                .fold(0u16, |code, digit| code * 10 + u16::from(digit - b'0'));
            out.push((u8::try_from(code).ok()?, true));
            index += 3;
        } else {
            out.push((next, true));
            index += 1;
        }
    }
    Some(out)
}

pub(super) fn name(token: &Token, origin: &Name) -> Option<Name> {
    written(token, origin).map(|(name, _)| name)
}

pub(super) fn written(token: &Token, origin: &Name) -> Option<(Name, bool)> {
    if token.quoted || token.raw.is_empty() {
        return None;
    }
    if token.raw == b"@" {
        return Some((origin.clone(), false));
    }
    let bytes = decode(&token.raw)?;
    if bytes == [(b'.', false)] {
        return Some((Name::default(), true));
    }
    let mut labels = Vec::new();
    let mut label = Vec::new();
    let mut absolute = false;
    for (position, &(byte, escaped)) in bytes.iter().enumerate() {
        if byte == b'.' && !escaped {
            if label.is_empty() {
                return None;
            }
            labels.push(std::mem::take(&mut label));
            absolute = position + 1 == bytes.len();
        } else {
            label.push(byte);
        }
    }
    if !label.is_empty() {
        labels.push(label);
    }
    if !absolute {
        labels.extend(origin.0.iter().cloned());
    }
    let wire = labels.iter().map(|label| label.len() + 1).sum::<usize>() + 1;
    let fits = wire <= NAME_MAX && labels.iter().all(|label| label.len() <= LABEL_MAX);
    fits.then_some((Name(labels), absolute))
}

pub(super) fn ttl(text: &[u8]) -> Option<u32> {
    if text.is_empty() {
        return None;
    }
    let mut total: u32 = 0;
    let mut number: Option<u32> = None;
    let mut units = false;
    for &byte in text {
        if byte.is_ascii_digit() {
            let digit = u32::from(byte - b'0');
            number = Some(number.unwrap_or(0).checked_mul(10)?.checked_add(digit)?);
            continue;
        }
        let unit = match byte.to_ascii_lowercase() {
            b's' => 1,
            b'm' => 60,
            b'h' => 3_600,
            b'd' => 86_400,
            b'w' => 604_800,
            _ => return None,
        };
        units = true;
        total = total.checked_add(number.take()?.checked_mul(unit)?)?;
    }
    match (number, units) {
        (Some(_), true) => None,
        (Some(seconds), false) => Some(seconds),
        (None, _) => Some(total),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(text: &str) -> Token {
        Token {
            raw: text.as_bytes().to_vec(),
            quoted: false,
        }
    }

    #[test]
    fn a_ttl_is_seconds_or_numbers_each_with_a_unit() {
        assert_eq!(ttl(b"3600"), Some(3_600));
        assert_eq!(ttl(b"1h30m"), Some(5_400));
        assert_eq!(ttl(b"1W2d"), Some(777_600));
        assert_eq!(ttl(b"1h30"), None);
        assert_eq!(ttl(b"h"), None);
        assert_eq!(ttl(b"4294967296"), None);
        assert_eq!(ttl(b""), None);
    }

    #[test]
    fn a_name_is_absolute_relative_or_the_origin_and_keeps_escaped_dots_in_its_label() {
        let origin = Name(vec![b"example".to_vec(), b"org".to_vec()]);
        let www = name(&token("www"), &origin).expect("a relative name");
        assert_eq!(www.0, [&b"www"[..], b"example", b"org"]);
        let net = name(&token("a.example.net."), &origin).expect("an absolute name");
        assert_eq!(net.0, [&b"a"[..], b"example", b"net"]);
        assert_eq!(name(&token("@"), &origin), Some(origin.clone()));
        let dotted = name(&token("a\\.b"), &origin).expect("an escaped dot");
        assert_eq!(dotted.0[0], b"a.b");
        assert_eq!(name(&token("a..b"), &origin), None);
        assert_eq!(name(&token(&"a".repeat(64)), &origin), None);
    }
}
