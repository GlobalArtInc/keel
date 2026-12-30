use croner::Cron;
use croner::parser::{CronParser, Seconds, Year};
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::chrono_tz::Tz;

pub(crate) const LINE_MAX: usize = 256;
const COUNT_MAX: u32 = 1000;
const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const FIELDS: [Field; 5] = [
    Field::numbers("minute", 0, 59),
    Field::numbers("hour", 0, 23),
    Field::numbers("day of the month", 1, 31),
    Field {
        name: "month",
        least: 1,
        most: 12,
        words: &MONTHS,
    },
    Field {
        name: "day of the week",
        least: 0,
        most: 7,
        words: &DAYS,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unfit {
    #[error("the schedule is not five fields with spaces between, of at most 256 bytes")]
    Fields,
    #[error("the {0} of the schedule is not made of its numbers or names with * , - and /")]
    Field(&'static str),
    #[error(
        "the day of the month and the day of the week are both limited and one of them starts with *, which cron reads in more than one way: name its days instead"
    )]
    Days,
    #[error("the time zone is not a name such as Europe/Budapest")]
    Timezone,
    #[error("the schedule names a day that never comes")]
    Never,
}

pub(crate) struct Times {
    cron: Cron,
    zone: Tz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Due {
    pub(crate) many: u32,
    pub(crate) before: Option<DateTime<Utc>>,
    pub(crate) last: DateTime<Utc>,
}

struct Field {
    name: &'static str,
    least: u8,
    most: u8,
    words: &'static [&'static str],
}

pub fn next(schedule: &str, timezone: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>, Unfit> {
    Times::of(schedule, timezone)?.after(after)
}

impl Times {
    pub(crate) fn of(schedule: &str, timezone: &str) -> Result<Self, Unfit> {
        let zone: Tz = timezone.parse().map_err(|_| Unfit::Timezone)?;
        let given: Vec<&str> = schedule
            .split([' ', '\t'])
            .filter(|f| !f.is_empty())
            .collect();
        if schedule.len() > LINE_MAX || given.len() != FIELDS.len() {
            return Err(Unfit::Fields);
        }
        if let Some((field, _)) = FIELDS
            .iter()
            .zip(&given)
            .find(|(field, text)| !field.takes(text))
        {
            return Err(Unfit::Field(field.name));
        }
        let days = [given[2], given[4]];
        if !days.contains(&"*") && days.iter().any(|field| field.starts_with('*')) {
            return Err(Unfit::Days);
        }
        let cron = CronParser::builder()
            .seconds(Seconds::Disallowed)
            .year(Year::Disallowed)
            .build()
            .parse(&given.join(" "))
            .map_err(|_| Unfit::Fields)?;
        Ok(Self { cron, zone })
    }

    pub(crate) fn after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>, Unfit> {
        self.cron
            .find_next_occurrence(&after.with_timezone(&self.zone), false)
            .map(|next| next.with_timezone(&Utc))
            .map_err(|_| Unfit::Never)
    }

    pub(crate) fn due(
        &self,
        after: DateTime<Utc>,
        now: DateTime<Utc>,
        recent: TimeDelta,
    ) -> Result<Option<Due>, Unfit> {
        let (mut due, mut at): (Option<Due>, _) = (None, after);
        loop {
            let next = self.after(at)?;
            if next > now || next <= at {
                return Ok(due);
            }
            let many = due.map_or(0, |due| due.many).saturating_add(1);
            due = Some(Due {
                many,
                before: due.map(|due| due.last),
                last: next,
            });
            at = if many == COUNT_MAX {
                next.max(now - recent)
            } else {
                next
            };
        }
    }
}

impl Field {
    const fn numbers(name: &'static str, least: u8, most: u8) -> Self {
        Self {
            name,
            least,
            most,
            words: &[],
        }
    }

    fn takes(&self, text: &str) -> bool {
        text.split(',').all(|part| {
            let (span, step) = match part.split_once('/') {
                Some((span, step)) => (span, Some(step)),
                None => (part, None),
            };
            let is_span = span == "*"
                || match span.split_once('-') {
                    Some((from, to)) => self
                        .value(from)
                        .zip(self.last(to))
                        .is_some_and(|(from, to)| from <= to),
                    None => step.is_none() && self.value(span).is_some(),
                };
            is_span && step.is_none_or(|step| number(step).is_some_and(|step| step > 0))
        })
    }

    fn value(&self, text: &str) -> Option<u8> {
        let named = |word: &&str| word.eq_ignore_ascii_case(text);
        match self.words.iter().position(named) {
            Some(position) => u8::try_from(position).ok().map(|at| at + self.least),
            None => number(text).filter(|value| (self.least..=self.most).contains(value)),
        }
    }

    fn last(&self, text: &str) -> Option<u8> {
        let is_sunday = self.words.first() == DAYS.first() && DAYS[0].eq_ignore_ascii_case(text);
        if is_sunday {
            Some(self.most)
        } else {
            self.value(text)
        }
    }
}

fn number(text: &str) -> Option<u8> {
    let is_plain = (1..=2).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit());
    is_plain.then(|| text.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: &str = "Europe/Budapest";

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn runs(schedule: &str, after: &str, many: usize) -> Vec<String> {
        let mut now = at(after);
        let mut runs = Vec::new();
        for _ in 0..many {
            now = next(schedule, ZONE, now).unwrap();
            runs.push(now.format("%d %H:%M").to_string());
        }
        runs
    }

    #[test]
    fn five_fields_of_numbers_and_names_are_read_and_nothing_else() {
        let monday = "2027-01-04T00:00:00Z";
        for (schedule, first) in [
            ("*/15 * * * *", "04 00:15"),
            (" 05  4 * \t* * ", "04 03:05"),
            ("0 12 * jan-Mar tue,THU", "05 11:00"),
            ("0 12 * * FRI-SUN", "08 11:00"),
            ("0 12 * * 7", "10 11:00"),
            ("0 8-18/4 6 1 *", "06 07:00"),
            ("0 12 20 * WED", "06 11:00"),
            ("0 12 */6 * *", "07 11:00"),
            ("0 12 * * */3", "06 11:00"),
        ] {
            assert_eq!(runs(schedule, monday, 1), [first], "{schedule}");
        }
        let many = format!("{} * * * *", "0,".repeat(200) + "0");
        for (schedule, unfit) in [
            ("", Unfit::Fields),
            ("* * * *", Unfit::Fields),
            ("0 * * * * *", Unfit::Fields),
            ("@daily", Unfit::Fields),
            ("@reboot", Unfit::Fields),
            ("0\n0 * * *", Unfit::Fields),
            (many.as_str(), Unfit::Fields),
            ("60 * * * *", Unfit::Field("minute")),
            ("5/10 * * * *", Unfit::Field("minute")),
            ("*/0 * * * *", Unfit::Field("minute")),
            ("1,,2 * * * *", Unfit::Field("minute")),
            ("0 JAN * * *", Unfit::Field("hour")),
            ("0 22-2 * * *", Unfit::Field("hour")),
            ("0 0 L * *", Unfit::Field("day of the month")),
            ("0 0 15W * *", Unfit::Field("day of the month")),
            ("0 0 ? * *", Unfit::Field("day of the month")),
            ("0 0 * 13 *", Unfit::Field("month")),
            ("0 0 * * MON#2", Unfit::Field("day of the week")),
            ("0 0 * * 5L", Unfit::Field("day of the week")),
            ("0 0 * * +1", Unfit::Field("day of the week")),
            ("0 0 * * SUNDAY", Unfit::Field("day of the week")),
            ("0 0 */2 * MON", Unfit::Days),
            ("0 0 1 * */2", Unfit::Days),
            ("0 0 */2 * */2", Unfit::Days),
            ("0 0 *,5 * MON", Unfit::Days),
            ("0 0 31 2 *", Unfit::Never),
        ] {
            assert_eq!(next(schedule, ZONE, at(monday)), Err(unfit), "{schedule}");
        }
        for zone in ["", "Mars/Olympus", "europe/budapest", "+02:00"] {
            assert_eq!(next("0 0 * * *", zone, at(monday)), Err(Unfit::Timezone));
        }
    }

    #[test]
    fn what_is_due_is_counted_up_to_a_thousand_and_its_last_time_is_exact() {
        let times = Times::of("*/5 * * * *", ZONE).unwrap();
        let recent = TimeDelta::minutes(15);
        let due = |after: &str, now: &str| {
            let due = times.due(at(after), at(now), recent).unwrap();
            due.map(|due| (due.many, due.last.format("%d %H:%M").to_string()))
        };
        for (after, now, told) in [
            ("2027-01-04T00:00:00Z", "2027-01-04T00:04:59Z", None),
            (
                "2027-01-04T00:00:00Z",
                "2027-01-04T00:05:00Z",
                Some((1, "04 00:05")),
            ),
            (
                "2027-01-04T00:00:00Z",
                "2027-01-04T00:17:00Z",
                Some((3, "04 00:15")),
            ),
            ("2027-01-04T01:00:00Z", "2027-01-04T00:17:00Z", None),
            (
                "2026-01-04T00:00:00Z",
                "2027-01-04T00:01:00Z",
                Some((1003, "04 00:00")),
            ),
        ] {
            let told = told.map(|(many, last)| (many, last.to_owned()));
            assert_eq!(due(after, now), told, "{after} {now}");
        }
    }

    #[test]
    fn a_time_the_clock_jumps_over_comes_right_after_the_jump_when_it_is_exact_alone() {
        let before = "2027-03-27T12:00:00Z";
        assert_eq!(runs("30 2 * * *", before, 2), ["28 01:00", "29 00:30"]);
        assert_eq!(runs("30 2,14 * * *", before, 2), ["27 13:30", "28 12:30"]);
        assert_eq!(runs("0,30 2 * * *", before, 1), ["29 00:00"]);
        assert_eq!(
            runs("*/30 * * * *", "2027-03-28T00:00:00Z", 3),
            ["28 00:30", "28 01:00", "28 01:30"]
        );
    }

    #[test]
    fn a_time_the_clock_repeats_comes_once_when_it_is_exact_alone() {
        let before = "2027-10-30T12:00:00Z";
        assert_eq!(runs("30 2 * * *", before, 2), ["31 00:30", "01 01:30"]);
        assert_eq!(
            runs("0,30 2 * * *", before, 5),
            ["31 00:00", "31 00:30", "31 01:00", "31 01:30", "01 01:00"]
        );
        assert_eq!(
            runs("*/30 * * * *", "2027-10-30T23:30:00Z", 6),
            [
                "31 00:00", "31 00:30", "31 01:00", "31 01:30", "31 02:00", "31 02:30"
            ]
        );
    }
}
