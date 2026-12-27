use std::collections::HashMap;
use std::ops::Range;

use crate::TEXT_LIMIT;
use crate::refusal::{Place, Refusal, Why};
use crate::value::Value;

const NESTING_LIMIT: usize = 16;
const FAULT_LIMIT: usize = 64;

pub(crate) type Layer = HashMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inserted {
    pub range: Range<usize>,
    pub secret: bool,
}

#[derive(Default)]
pub(crate) struct Resolved {
    pub text: String,
    pub inserted: Vec<Inserted>,
}

impl Resolved {
    pub fn is_secret(&self) -> bool {
        self.secret_in(0..self.text.len())
    }

    pub fn secret_in(&self, range: Range<usize>) -> bool {
        self.inserted
            .iter()
            .any(|part| part.secret && part.range.start < range.end && range.start < part.range.end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FaultKind {
    Syntax,
    Unknown { name: String },
    Required { name: String, message: String },
    TooMuch,
}

impl FaultKind {
    pub fn refusal(self, at: Place, near: &str) -> Refusal {
        match self {
            Self::Syntax => Refusal::new(at, Why::BadSubstitution)
                .with("near", near.chars().take(24).collect::<String>()),
            Self::Unknown { name } => Refusal::new(at, Why::UnknownVariable).with("name", name),
            Self::Required { name, message } => Refusal::new(at, Why::RequiredVariable)
                .with("name", name)
                .with("message", message),
            Self::TooMuch => {
                Refusal::new(at, Why::TooMuchText).with("limit", TEXT_LIMIT.to_string())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fault {
    pub offset: usize,
    pub kind: FaultKind,
}

struct Run<'a, 'b> {
    text: &'a str,
    position: usize,
    layers: &'b [&'b Layer],
    budget: &'b mut usize,
    out: Resolved,
    faults: Vec<Fault>,
}

struct Stop;

pub(crate) fn substitute(
    text: &str,
    layers: &[&Layer],
    budget: &mut usize,
) -> Result<Resolved, Vec<Fault>> {
    let mut run = Run {
        text,
        position: 0,
        layers,
        budget,
        out: Resolved::default(),
        faults: Vec::new(),
    };
    if run.until_end(true, 0).is_err() || !run.faults.is_empty() {
        return Err(run.faults);
    }
    Ok(run.out)
}

fn name_length(text: &str) -> usize {
    if !text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return 0;
    }
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len())
}

impl<'a, 'b> Run<'a, 'b> {
    fn found(&self, name: &str) -> Option<(&'b str, bool)> {
        let value = self.layers.iter().find_map(|layer| layer.get(name))?;
        Some((value.expose(), value.is_secret()))
    }

    fn rest(&self) -> &'a str {
        &self.text[self.position..]
    }

    fn eat(&mut self, prefix: &str) -> bool {
        let found = self.rest().starts_with(prefix);
        if found {
            self.position += prefix.len();
        }
        found
    }

    fn fault(&mut self, offset: usize, kind: FaultKind) -> Result<(), Stop> {
        let fatal = matches!(kind, FaultKind::Syntax | FaultKind::TooMuch);
        self.faults.push(Fault { offset, kind });
        if fatal || self.faults.len() == FAULT_LIMIT {
            return Err(Stop);
        }
        Ok(())
    }

    fn push(&mut self, text: &str) -> Result<(), Stop> {
        let Some(left) = self.budget.checked_sub(text.len()) else {
            return self.fault(self.position, FaultKind::TooMuch);
        };
        *self.budget = left;
        self.out.text.push_str(text);
        Ok(())
    }

    fn insert(&mut self, (text, secret): (&str, bool)) -> Result<(), Stop> {
        let start = self.out.text.len();
        self.push(text)?;
        if !text.is_empty() {
            self.out.inserted.push(Inserted {
                range: start..self.out.text.len(),
                secret,
            });
        }
        Ok(())
    }

    fn until_end(&mut self, live: bool, nesting: usize) -> Result<(), Stop> {
        let opened = self.position;
        if nesting > NESTING_LIMIT {
            return self.fault(opened, FaultKind::Syntax);
        }
        let mut braces = 0usize;
        loop {
            let special = self
                .rest()
                .find(|c| c == '$' || (nesting > 0 && (c == '{' || c == '}')))
                .unwrap_or(self.rest().len());
            let literal = &self.rest()[..special];
            if live {
                self.push(literal)?;
            }
            self.position += special;
            let Some(c) = self.rest().chars().next() else {
                if nesting > 0 {
                    return self.fault(opened, FaultKind::Syntax);
                }
                return Ok(());
            };
            if c == '$' {
                self.variable(live, nesting)?;
                continue;
            }
            if c == '}' && braces == 0 {
                return Ok(());
            }
            if c == '{' {
                braces += 1;
            } else {
                braces -= 1;
            }
            if live {
                self.push(&self.text[self.position..=self.position])?;
            }
            self.position += 1;
        }
    }

    fn variable(&mut self, live: bool, nesting: usize) -> Result<(), Stop> {
        let offset = self.position;
        self.position += 1;
        if self.eat("$") {
            if live {
                self.push("$")?;
            }
            return Ok(());
        }
        let braced = self.eat("{");
        let length = name_length(self.rest());
        if length == 0 && braced {
            return self.fault(offset, FaultKind::Syntax);
        }
        if length == 0 {
            if live {
                self.push("$")?;
            }
            return Ok(());
        }
        let name = &self.rest()[..length];
        self.position += length;
        let found = self.found(name);
        if !braced || self.eat("}") {
            return match found {
                _ if !live => Ok(()),
                Some(found) => self.insert(found),
                None => self.fault(
                    offset,
                    FaultKind::Unknown {
                        name: name.to_owned(),
                    },
                ),
            };
        }
        let filled = if self.eat(":") {
            found.filter(|(text, _)| !text.is_empty())
        } else {
            found
        };
        let default = self.eat("-");
        let required = !default && self.eat("?");
        if !default && !required && !self.eat("+") {
            return self.fault(offset, FaultKind::Syntax);
        }
        let start = self.position;
        let inner = if default {
            filled.is_none()
        } else {
            !required && filled.is_some()
        };
        self.until_end(live && inner, nesting + 1)?;
        let raw = &self.text[start..self.position];
        self.position += 1;
        match filled {
            _ if !live => Ok(()),
            Some(found) if default || required => self.insert(found),
            None if required => self.fault(
                offset,
                FaultKind::Required {
                    name: name.to_owned(),
                    message: raw.to_owned(),
                },
            ),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Result<String, Vec<FaultKind>> {
        let layer = Layer::from([
            ("A".into(), Value::plain("one")),
            ("EMPTY".into(), Value::plain("")),
            ("KEY".into(), Value::secret("hunter2")),
        ]);
        let mut budget = 4096;
        substitute(text, &[&layer], &mut budget)
            .map(|resolved| resolved.text)
            .map_err(|faults| faults.into_iter().map(|fault| fault.kind).collect())
    }

    #[test]
    fn every_form_follows_compose() {
        for (text, expected) in [
            ("$A-$$A", "one-$A"),
            ("x${A}y", "xoney"),
            ("${NO:-x}|${EMPTY:-x}|${A:-x}", "x|x|one"),
            ("${NO-x}|${EMPTY-x}|${A-x}", "x||one"),
            ("${A:?m}|${EMPTY?m}", "one|"),
            ("${NO:+x}|${EMPTY:+x}|${A:+x}", "||x"),
            ("${NO+x}|${EMPTY+x}|${A+x}", "|x|x"),
            ("${NO:-${ALSO:-$A}}", "one"),
            ("${NO:-{\"a\": {}}}", "{\"a\": {}}"),
            ("${A:-$NO}", "one"),
            ("^a$|5$ $1 $", "^a$|5$ $1 $"),
            ("${NO:-$}", "$"),
            ("$A_", ""),
        ] {
            if expected.is_empty() {
                assert_eq!(
                    run(text),
                    Err(vec![FaultKind::Unknown { name: "A_".into() }])
                );
            } else {
                assert_eq!(run(text).as_deref(), Ok(expected), "{text}");
            }
        }
    }

    #[test]
    fn broken_forms_are_faults() {
        for text in [
            "${", "${}", "${ A}", "${A", "${A:}", "${A:-x", "${A!x}", "${A:-${}",
        ] {
            assert_eq!(run(text), Err(vec![FaultKind::Syntax]), "{text}");
        }
        assert_eq!(
            run(&format!("{}x{}", "${NO:-".repeat(40), "}".repeat(40))),
            Err(vec![FaultKind::Syntax])
        );
        assert_eq!(
            run("${EMPTY:?set it}${NO}"),
            Err(vec![
                FaultKind::Required {
                    name: "EMPTY".into(),
                    message: "set it".into()
                },
                FaultKind::Unknown { name: "NO".into() }
            ])
        );
        assert_eq!(run(&"$KEY".repeat(1000)), Err(vec![FaultKind::TooMuch]));
    }
}
