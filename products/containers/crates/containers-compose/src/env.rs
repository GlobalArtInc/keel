use std::collections::HashMap;

use crate::reader::Variable;
use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::scalar::variable_name;
use crate::substitute::{Layer, substitute};
use crate::tree::forbidden_character;
use crate::value::Value;
use crate::{FILE_LIMIT, TEXT_LIMIT, VALUE_LIMIT, VARIABLE_LIMIT};

pub(crate) struct Entry {
    pub name: String,
    pub value: Value,
}

pub fn read_env(text: &str) -> Result<Vec<Variable>, Vec<Refusal>> {
    let mut refusals = Refusals::default();
    let mut above = Layer::new();
    let mut budget = TEXT_LIMIT;
    let entries = Reading {
        text,
        secret: false,
        outer: &[],
        above: &mut above,
        budget: &mut budget,
        refusals: &mut refusals,
    }
    .entries();
    if !refusals.is_empty() {
        refusals.without_text();
        return Err(refusals.finish());
    }
    Ok(entries
        .into_iter()
        .map(|entry| Variable {
            name: entry.name,
            value: entry.value.expose().to_owned(),
            secret: false,
        })
        .collect())
}

pub(crate) struct Reading<'t, 'r> {
    pub text: &'t str,
    pub secret: bool,
    pub outer: &'r [&'r Layer],
    pub above: &'r mut Layer,
    pub budget: &'r mut usize,
    pub refusals: &'r mut Refusals,
}

struct Raw {
    template: String,
    literal: bool,
    marks: Vec<(usize, Place)>,
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

fn after(at: Place, text: &str) -> Place {
    match text.rsplit_once('\n') {
        Some((before, last)) => Place {
            line: at.line + before.matches('\n').count() + 1,
            column: last.chars().count() + 1,
        },
        None => Place {
            line: at.line,
            column: at.column + text.chars().count(),
        },
    }
}

impl<'t> Reading<'t, '_> {
    pub fn entries(mut self) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut rest = self.text.strip_prefix('\u{feff}').unwrap_or(self.text);
        if self.text.len() > FILE_LIMIT {
            self.refuse(
                Place::START,
                Why::TooLarge,
                "limit",
                &FILE_LIMIT.to_string(),
            );
            return out;
        }
        if let Some(at) = forbidden_character(rest) {
            self.refusals.push(Refusal::new(at, Why::ControlCharacter));
            return out;
        }
        let Some(left) = self.budget.checked_sub(self.text.len()) else {
            self.refuse(
                Place::START,
                Why::TooMuchText,
                "limit",
                &TEXT_LIMIT.to_string(),
            );
            return out;
        };
        *self.budget = left;
        let mut at = Place::START;
        while !rest.is_empty() && !self.refusals.stopped() {
            let line = rest.split_inclusive('\n').next().unwrap_or(rest);
            let body = line.trim_start_matches(is_blank).trim_end();
            if body.is_empty() || body.starts_with('#') {
                at = after(at, line);
                rest = &rest[line.len()..];
                continue;
            }
            let start = line.len() - line.trim_start_matches(is_blank).len();
            at = after(at, &line[..start]);
            rest = &rest[start..];
            let first = at;
            let Some((name, value, taken)) = self.statement(rest, at) else {
                return out;
            };
            at = after(at, &rest[..taken]);
            rest = &rest[taken..];
            let Some(name) = name else { continue };
            if let Some(line) = seen.insert(name.clone(), first.line) {
                self.refusals.push(
                    Refusal::new(first, Why::RepeatedKey)
                        .with("key", &name)
                        .with("first", line.to_string()),
                );
                continue;
            }
            if seen.len() > VARIABLE_LIMIT {
                let limit = VARIABLE_LIMIT.to_string();
                self.refuse(first, Why::TooManyVariables, "limit", &limit);
                return out;
            }
            if let Some(value) = value {
                self.above.insert(name.clone(), value.clone());
                out.push(Entry { name, value });
            }
        }
        out
    }

    fn refuse(&mut self, at: Place, why: Why, name: &'static str, value: &str) {
        self.refusals.push(Refusal::new(at, why).with(name, value));
    }

    fn statement(
        &mut self,
        rest: &'t str,
        at: Place,
    ) -> Option<(Option<String>, Option<Value>, usize)> {
        let line = rest.split('\n').next().unwrap_or(rest);
        let skipped = line
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(is_blank))
            .map_or(0, |rest| {
                line.len() - rest.trim_start_matches(is_blank).len()
            });
        let (name, assigned) = match line[skipped..].split_once('=') {
            Some((name, _)) => (name, Some(skipped + name.len() + 1)),
            None => (&line[skipped..], None),
        };
        let name = name.trim_end_matches(is_blank);
        let name_at = after(at, &line[..skipped]);
        let may_be_a_secret = self.secret && assigned.is_none();
        if may_be_a_secret || !variable_name(name) {
            self.refusals.push(Refusal::new(name_at, Why::BadEnvLine));
            return Some((None, None, line.len()));
        }
        let Some(assigned) = assigned else {
            let value = self.inherited(name, name_at);
            return Some((Some(name.to_owned()), value, line.len()));
        };
        let start = line.len() - line[assigned..].trim_start_matches(is_blank).len();
        let value_at = after(at, &line[..start]);
        let (raw, taken) = match line[start..].chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let (raw, length) = self.quoted(&rest[start + 1..], quote, value_at)?;
                let end = start + 1 + length;
                let tail = rest[end..].split('\n').next().unwrap_or_default();
                let trimmed = tail.trim_start_matches(is_blank);
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    let tail_at = after(at, &rest[..end + tail.len() - trimmed.len()]);
                    self.refusals.push(Refusal::new(tail_at, Why::BadEnvLine));
                }
                (raw, end + tail.len())
            }
            _ => (
                self.bare(&line[assigned..], &line[start..], value_at),
                line.len(),
            ),
        };
        let value = raw.and_then(|raw| self.finished(raw, value_at));
        Some((Some(name.to_owned()), value, taken))
    }

    fn inherited(&mut self, name: &str, at: Place) -> Option<Value> {
        let found = self.outer.iter().find_map(|layer| layer.get(name)).cloned();
        let Some(value) = found else {
            self.refuse(at, Why::UnknownVariable, "name", name);
            return None;
        };
        let Some(left) = self.budget.checked_sub(value.expose().len()) else {
            self.refuse(at, Why::TooMuchText, "limit", &TEXT_LIMIT.to_string());
            return None;
        };
        *self.budget = left;
        Some(self.marked(value.expose().to_owned(), value.is_secret()))
    }

    fn marked(&self, text: String, secret: bool) -> Value {
        if secret || self.secret {
            Value::secret(text)
        } else {
            Value::plain(text)
        }
    }

    fn bare(&mut self, whole: &str, text: &str, at: Place) -> Option<Raw> {
        if text.starts_with('#') && whole.starts_with(is_blank) {
            self.refusals.push(Refusal::new(at, Why::AmbiguousValue));
            return None;
        }
        let text = text.split(" #").next().unwrap_or(text);
        Some(Raw {
            template: text.trim_end().to_owned(),
            literal: false,
            marks: Vec::new(),
        })
    }

    fn quoted(&mut self, text: &str, quote: char, opened: Place) -> Option<(Option<Raw>, usize)> {
        let mut template = String::new();
        let mut marks = Vec::new();
        let mut broken = false;
        let mut at = after(opened, "\"");
        let mut chars = text.char_indices().peekable();
        while let Some((index, c)) = chars.next() {
            let here = at;
            at = if c == '\n' {
                Place {
                    line: at.line + 1,
                    column: 1,
                }
            } else {
                Place {
                    line: at.line,
                    column: at.column + 1,
                }
            };
            if c == quote {
                let raw = Raw {
                    template,
                    literal: quote == '\'',
                    marks,
                };
                return Some(((!broken).then_some(raw), index + 1));
            }
            if c != '\\' {
                if c == '$' {
                    marks.push((template.len(), here));
                }
                template.push(c);
                continue;
            }
            let next = chars.peek().map(|(_, next)| *next);
            let escape = match (quote, next) {
                ('\'', Some('\'')) => Some("'"),
                ('\'', Some('\\')) => Some("\\\\"),
                ('\'', _) => {
                    template.push('\\');
                    continue;
                }
                (_, Some('n')) => Some("\n"),
                (_, Some('r')) => Some("\r"),
                (_, Some('t')) => Some("\t"),
                (_, Some('"')) => Some("\""),
                (_, Some('\\')) => Some("\\"),
                (_, Some('$')) => Some("$$"),
                _ => None,
            };
            let Some(escape) = escape else {
                self.refusals.push(Refusal::new(here, Why::BadEscape));
                broken = true;
                continue;
            };
            chars.next();
            at.column += 1;
            template.push_str(escape);
        }
        self.refusals.push(Refusal::new(opened, Why::UnclosedQuote));
        None
    }

    fn finished(&mut self, raw: Raw, at: Place) -> Option<Value> {
        let (text, secret) = if raw.literal {
            (raw.template, false)
        } else {
            let mut layers = self.outer.to_vec();
            layers.push(self.above);
            match substitute(&raw.template, &layers, self.budget) {
                Ok(resolved) => {
                    let secret = resolved.is_secret();
                    (resolved.text, secret)
                }
                Err(faults) => {
                    for fault in faults {
                        let marked = raw
                            .marks
                            .partition_point(|(offset, _)| *offset <= fault.offset);
                        let place = match marked.checked_sub(1) {
                            Some(index) => raw.marks[index].1,
                            None => after(at, &raw.template[..fault.offset]),
                        };
                        let near = &raw.template[fault.offset..];
                        self.refusals.push(fault.kind.refusal(place, near));
                    }
                    return None;
                }
            }
        };
        if text.contains('\0') {
            self.refusals.push(Refusal::new(at, Why::ControlCharacter));
            return None;
        }
        if text.len() > VALUE_LIMIT {
            self.refuse(at, Why::TooLong, "limit", &VALUE_LIMIT.to_string());
            return None;
        }
        Some(self.marked(text, secret))
    }
}
