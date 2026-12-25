use crate::substitute::Resolved;
use crate::value::Value;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WordFault {
    Unclosed,
    Operator(char),
    FromVariable,
}

#[derive(Default)]
struct Word {
    text: String,
    secret: bool,
    started: bool,
}

pub(crate) fn split(resolved: &Resolved) -> Result<Vec<Value>, WordFault> {
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut quote = None;
    let mut escaped = false;
    let mut parts = resolved.inserted.iter().peekable();
    for (at, c) in resolved.text.char_indices() {
        while parts.next_if(|part| part.range.end <= at).is_some() {}
        let part = parts.peek().filter(|part| part.range.contains(&at));
        let special = escaped
            || match quote {
                Some('\'') => c == '\'',
                Some(_) => matches!(c, '"' | '\\'),
                None => {
                    c.is_ascii_whitespace()
                        || matches!(
                            c,
                            '\'' | '"' | '\\' | ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`'
                        )
                }
            };
        if special && part.is_some() {
            return Err(WordFault::FromVariable);
        }
        if !special || escaped {
            word.text.push(match c {
                't' if escaped => '\t',
                'n' if escaped => '\n',
                _ => c,
            });
            word.secret |= part.is_some_and(|part| part.secret);
            word.started = true;
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '\'' | '"' => {
                quote = if quote.is_some() { None } else { Some(c) };
                word.started = true;
            }
            _ if c.is_ascii_whitespace() => finish(&mut word, &mut words),
            _ => return Err(WordFault::Operator(c)),
        }
    }
    if escaped || quote.is_some() {
        return Err(WordFault::Unclosed);
    }
    finish(&mut word, &mut words);
    Ok(words)
}

fn finish(word: &mut Word, words: &mut Vec<Value>) {
    let word = std::mem::take(word);
    if word.started {
        words.push(if word.secret {
            Value::secret(word.text)
        } else {
            Value::plain(word.text)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substitute::{Layer, substitute};

    fn run(text: &str) -> Result<Vec<String>, WordFault> {
        let layer = Layer::from([
            ("WORD".into(), Value::plain("w")),
            ("SPACED".into(), Value::plain("a b")),
            ("QUOTE".into(), Value::secret("it's")),
            ("EMPTY".into(), Value::plain("")),
        ]);
        let mut budget = 4096;
        let Ok(resolved) = substitute(text, &[&layer], &mut budget) else {
            panic!("{text} does not resolve");
        };
        split(&resolved).map(|words| {
            words
                .iter()
                .map(|word| word.expose().to_owned())
                .collect::<Vec<_>>()
        })
    }

    #[test]
    fn a_command_is_split_like_a_shell_does() {
        assert_eq!(
            run(r#"sh -c "a && b" 'c  d' e\ f "" $WORD "$SPACED" $EMPTY "$QUOTE""#).unwrap(),
            ["sh", "-c", "a && b", "c  d", "e f", "", "w", "a b", "it's"]
        );
    }

    #[test]
    fn a_value_never_makes_new_words() {
        assert_eq!(run("app $SPACED"), Err(WordFault::FromVariable));
        assert_eq!(run("app '$QUOTE'"), Err(WordFault::FromVariable));
        assert_eq!(run("a && b"), Err(WordFault::Operator('&')));
        assert_eq!(run("a 'b"), Err(WordFault::Unclosed));
    }
}
