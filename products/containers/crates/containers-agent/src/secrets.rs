use std::cmp::Reverse;
use std::fmt;

use keel_containers_rules::spec::Spec;
use serde_json::Value;

const HIDDEN: &str = "***";
const LEAST_PIECE: usize = 4;

#[derive(Clone, Default)]
pub struct Secrets(Vec<String>);

impl Secrets {
    pub fn of(spec: &Spec) -> Self {
        spec.variables
            .iter()
            .filter(|variable| variable.secret)
            .fold(Self::default(), |secrets, variable| {
                secrets.and(variable.value.as_str())
            })
    }

    pub fn and(mut self, secret: &str) -> Self {
        let quoted = Value::from(secret).to_string();
        let on_one_line: String = secret
            .chars()
            .map(|one| if one.is_control() { ' ' } else { one })
            .collect();
        let whole = [
            secret.trim(),
            &quoted[1..quoted.len() - 1],
            on_one_line.trim(),
        ];
        let lines = secret
            .lines()
            .map(str::trim)
            .filter(|line| line.len() >= LEAST_PIECE);
        for form in whole.into_iter().chain(lines) {
            if !form.is_empty() && !self.0.iter().any(|known| known == form) {
                self.0.push(form.to_owned());
            }
        }
        self.0.sort_by_key(|secret| Reverse(secret.len()));
        self
    }

    pub fn hide(&self, text: &str) -> String {
        let shown = self.0.iter().fold(text.to_owned(), |shown, secret| {
            shown.replace(secret, HIDDEN)
        });
        let cut = self
            .0
            .iter()
            .filter_map(|secret| cut_off(&shown, secret))
            .max();
        match cut {
            Some(length) => format!("{}{HIDDEN}", &shown[..shown.len() - length]),
            None => shown,
        }
    }
}

fn cut_off(text: &str, secret: &str) -> Option<usize> {
    secret
        .char_indices()
        .map(|(length, _)| length)
        .filter(|length| (LEAST_PIECE..=text.len()).contains(length))
        .filter(|length| text.ends_with(&secret[..*length]))
        .max()
}

impl fmt::Debug for Secrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Secrets({})", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_hidden_whole_quoted_line_by_line_and_cut_off() {
        let secrets = Secrets::default()
            .and("pass \"word\"\nsecond line")
            .and("xy");
        for (text, shown) in [
            ("bad pass \"word\"\nsecond line!", "bad ***!"),
            (r#"bad pass \"word\"\nsecond line!"#, "bad ***!"),
            ("bad pass \"word\" second line!", "bad ***!"),
            ("bad second line", "bad ***"),
            ("xy=pass \"wo", "***=***"),
            ("nothing here", "nothing here"),
        ] {
            assert_eq!(secrets.hide(text), shown);
        }
        assert_eq!(Secrets::default().and("").hide("text"), "text");
    }
}
