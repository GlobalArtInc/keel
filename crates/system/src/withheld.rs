use std::collections::BTreeMap;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::ColumnTrait;
use keel_sdk::sea_orm::sea_query::{PgFunc, SimpleExpr};

pub(crate) type Ladder = fn(i32, DateTime<Utc>) -> Option<DateTime<Utc>>;

#[derive(Default)]
pub(crate) struct Withheld {
    rows: BTreeMap<String, Pause>,
}

#[derive(Default)]
struct Pause {
    rung: i32,
    until: Option<DateTime<Utc>>,
}

impl Withheld {
    pub(crate) fn excluded(&self, id: impl ColumnTrait, now: DateTime<Utc>) -> SimpleExpr {
        id.into_expr().ne(PgFunc::all(self.ids(now)))
    }

    pub(crate) fn ids(&self, now: DateTime<Utc>) -> Vec<String> {
        self.rows
            .iter()
            .filter(|(_, pause)| pause.until.is_some_and(|until| until > now))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn hold(&mut self, id: String, now: DateTime<Utc>, next: Ladder) {
        let pause = self.rows.entry(id).or_default();
        let higher = pause.rung + 1;
        pause.until = next(higher, now)
            .inspect(|_| pause.rung = higher)
            .or_else(|| next(pause.rung, now));
    }

    pub(crate) fn release(&mut self, id: &str) {
        self.rows.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::chrono::Duration;

    use super::*;

    #[test]
    fn a_row_waits_along_the_ladder_and_repeats_its_last_rung_from_then_on() {
        let ladder: Ladder = |attempt, now| match attempt {
            1 => Some(now + Duration::minutes(5)),
            2 => Some(now + Duration::hours(12)),
            _ => None,
        };
        let start: DateTime<Utc> = "2026-12-24T10:00:00Z".parse().expect("an instant");
        let mut withheld = Withheld::default();
        assert!(withheld.ids(start).is_empty());
        let mut now = start;
        for pause in [
            Duration::minutes(5),
            Duration::hours(12),
            Duration::hours(12),
            Duration::hours(12),
        ] {
            withheld.hold("a".to_owned(), now, ladder);
            assert_eq!(withheld.ids(now + pause - Duration::seconds(1)), ["a"]);
            now += pause;
            assert!(withheld.ids(now).is_empty());
        }
        withheld.hold("a".to_owned(), now, ladder);
        withheld.release("a");
        assert!(withheld.ids(now).is_empty());
    }
}
