use keel::prelude::*;

const EMPTY: &str = "hosting.schedule.error.empty";
const EVERY_MINUTES: &str = "hosting.schedule.error.every_minutes";
const TIME: &str = "hosting.schedule.error.time";
const DAY_OF_MONTH: &str = "hosting.schedule.error.day_of_month";
const HOUR_MINUTES: u8 = 60;
const MINUTES_MAX: u8 = 30;
const MINUTES_DEFAULT: u8 = 5;
const AT_DEFAULT: &str = "03:00";
const AT_LONGEST: usize = 8;
const DAY_MAX: u8 = 28;
const DAY_DEFAULT: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingScheduleEvery",
    rename_all = "lowercase"
)]
pub(crate) enum Every {
    Minutes,
    Hour,
    Day,
    Week,
    Month,
    Own,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingScheduleWeekday",
    rename_all = "lowercase"
)]
pub(crate) enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    const FROM_SUNDAY: [Self; 7] = [
        Self::Sunday,
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
    ];

    fn numbered(number: u8) -> Option<Self> {
        Self::FROM_SUNDAY
            .get(usize::from(number % 7))
            .copied()
            .filter(|_| number <= 7)
    }

    fn number(self) -> usize {
        Self::FROM_SUNDAY
            .iter()
            .position(|day| *day == self)
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Timing {
    #[serde(default)]
    #[schemars(extend("default" = "day", "x-ui" = json!({ "control": "switcher" })))]
    pub(crate) every: Option<Every>,
    #[serde(default)]
    #[schemars(
        range(min = 1, max = MINUTES_MAX),
        extend("default" = MINUTES_DEFAULT, "x-ui" = json!({ "unlimited": false, "help": "hosting.schedule.hint.minutes" }))
    )]
    pub(crate) minutes: Option<u8>,
    #[serde(default)]
    #[schemars(
        length(max = AT_LONGEST),
        extend("default" = AT_DEFAULT, "x-ui" = json!({ "control": "time" }))
    )]
    pub(crate) at: Option<String>,
    #[serde(default)]
    #[schemars(extend("default" = "monday"))]
    pub(crate) weekday: Option<Weekday>,
    #[serde(default)]
    #[schemars(
        range(min = 1, max = DAY_MAX),
        extend("default" = DAY_DEFAULT, "x-ui" = json!({ "unlimited": false }))
    )]
    pub(crate) day: Option<u8>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "help": "hosting.schedule.hint.schedule" })))]
    pub(crate) schedule: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    pub(crate) every: Every,
    pub(crate) minutes: u8,
    pub(crate) at: String,
    pub(crate) weekday: Weekday,
    pub(crate) day: u8,
}

impl Timing {
    pub(crate) const FIELDS: [&'static str; 6] =
        ["every", "minutes", "at", "weekday", "day", "schedule"];

    pub(crate) fn shown(form: Form, recompute: &str) -> Form {
        form.field("every")
            .recompute(recompute)
            .field("minutes")
            .show_if("every == 'minutes'")
            .recompute(recompute)
            .field("at")
            .show_if("every in ['day', 'week', 'month']")
            .recompute(recompute)
            .field("weekday")
            .show_if("every == 'week'")
            .recompute(recompute)
            .field("day")
            .show_if("every == 'month'")
            .recompute(recompute)
            .field("schedule")
            .show_if("every == 'own'")
            .required_if("every == 'own'")
            .recompute(recompute)
            .field("timezone")
            .recompute(recompute)
    }

    pub(crate) fn expression(&self, current: Option<&str>) -> Result<String> {
        let missing = |field: &str| KeelError::validation(EMPTY).field(field);
        let refused = |key: &str, field: &str| KeelError::validation(key).field(field);
        let is_said_without_every = self.every.is_none()
            && (self.minutes.is_some()
                || self.at.is_some()
                || self.weekday.is_some()
                || self.day.is_some());
        if is_said_without_every {
            return Err(missing("every"));
        }
        let time = || {
            let at = self.at.as_deref().ok_or_else(|| missing("at"))?;
            clock(at).ok_or_else(|| refused(TIME, "at"))
        };
        Ok(match self.every.unwrap_or(Every::Own) {
            Every::Own => self
                .schedule
                .as_deref()
                .or(current)
                .ok_or_else(|| missing("schedule"))?
                .to_owned(),
            Every::Minutes => {
                let minutes = self.minutes.ok_or_else(|| missing("minutes"))?;
                if !divides_the_hour(minutes) {
                    return Err(refused(EVERY_MINUTES, "minutes"));
                }
                if minutes == 1 {
                    "* * * * *".to_owned()
                } else {
                    format!("*/{minutes} * * * *")
                }
            }
            Every::Hour => "0 * * * *".to_owned(),
            Every::Day => {
                let (hour, minute) = time()?;
                format!("{minute} {hour} * * *")
            }
            Every::Week => {
                let (hour, minute) = time()?;
                let weekday = self.weekday.ok_or_else(|| missing("weekday"))?;
                format!("{minute} {hour} * * {}", weekday.number())
            }
            Every::Month => {
                let (hour, minute) = time()?;
                let day = self.day.ok_or_else(|| missing("day"))?;
                if !(1..=DAY_MAX).contains(&day) {
                    return Err(refused(DAY_OF_MONTH, "day").param("max", DAY_MAX));
                }
                format!("{minute} {hour} {day} * *")
            }
        })
    }
}

impl Parts {
    pub(crate) fn of(schedule: &str) -> Self {
        let own = Self {
            every: Every::Own,
            minutes: MINUTES_DEFAULT,
            at: AT_DEFAULT.to_owned(),
            weekday: Weekday::Monday,
            day: DAY_DEFAULT,
        };
        let fields: Vec<&str> = schedule.split_whitespace().collect();
        let [minute, hour, day, "*", weekday] = fields[..] else {
            return own;
        };
        if [hour, day, weekday] == ["*"; 3] {
            let every = match minute {
                "*" => Some(1),
                _ => minute.strip_prefix("*/").and_then(number),
            };
            return match every {
                Some(minutes) if divides_the_hour(minutes) => Self {
                    every: Every::Minutes,
                    minutes,
                    ..own
                },
                _ if minute == "0" => Self {
                    every: Every::Hour,
                    ..own
                },
                _ => own,
            };
        }
        let (Some(minute), Some(hour)) = (
            number(minute).filter(|minute| *minute < HOUR_MINUTES),
            number(hour).filter(|hour| *hour < 24),
        ) else {
            return own;
        };
        let at = format!("{hour:02}:{minute:02}");
        match (day, weekday) {
            ("*", "*") => Self {
                every: Every::Day,
                at,
                ..own
            },
            ("*", weekday) => match number(weekday).and_then(Weekday::numbered) {
                Some(weekday) => Self {
                    every: Every::Week,
                    at,
                    weekday,
                    ..own
                },
                None => own,
            },
            (day, "*") => match number(day).filter(|day| (1..=DAY_MAX).contains(day)) {
                Some(day) => Self {
                    every: Every::Month,
                    at,
                    day,
                    ..own
                },
                None => own,
            },
            _ => own,
        }
    }
}

fn divides_the_hour(minutes: u8) -> bool {
    (1..=MINUTES_MAX).contains(&minutes) && HOUR_MINUTES.is_multiple_of(minutes)
}

fn number(text: &str) -> Option<u8> {
    text.parse().ok()
}

fn clock(at: &str) -> Option<(u8, u8)> {
    let mut parts = at.split(':');
    let hour = number(parts.next()?).filter(|hour| *hour < 24)?;
    let minute = number(parts.next()?).filter(|minute| *minute < HOUR_MINUTES)?;
    matches!(parts.next(), None | Some("00")).then_some((hour, minute))
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json;

    use super::*;

    fn timed(params: Value) -> Result<String> {
        serde_json::from_value::<Timing>(params)
            .expect("timing fields")
            .expression(None)
    }

    #[test]
    fn a_ready_choice_makes_the_cron_line_and_is_read_back_from_it() {
        for (params, schedule) in [
            (json!({ "every": "minutes", "minutes": 1 }), "* * * * *"),
            (json!({ "every": "minutes", "minutes": 15 }), "*/15 * * * *"),
            (json!({ "every": "hour" }), "0 * * * *"),
            (json!({ "every": "day", "at": "03:30" }), "30 3 * * *"),
            (
                json!({ "every": "week", "at": "08:00", "weekday": "sunday" }),
                "0 8 * * 0",
            ),
            (
                json!({ "every": "month", "at": "23:59", "day": 28 }),
                "59 23 28 * *",
            ),
        ] {
            assert_eq!(timed(params.clone()).unwrap(), schedule, "{params}");
            let parts = Parts::of(schedule);
            let back = Timing {
                every: Some(parts.every),
                minutes: Some(parts.minutes),
                at: Some(parts.at),
                weekday: Some(parts.weekday),
                day: Some(parts.day),
                schedule: None,
            };
            assert_eq!(back.expression(None).unwrap(), schedule, "{params}");
        }
    }

    #[test]
    fn any_other_cron_line_stays_as_written() {
        for schedule in [
            "*/7 * * * *",
            "5 * * * *",
            "0,30 * * * *",
            "0 3 * * 1-5",
            "0 3 29 * *",
            "0 3 1 1 *",
            "0 3 1 * 1",
            "0 3 * *",
        ] {
            assert_eq!(Parts::of(schedule).every, Every::Own, "{schedule}");
        }
    }

    #[test]
    fn a_cron_line_is_taken_on_its_own_and_a_choice_wins_over_it() {
        let line = json!({ "schedule": "5 * * * *" });
        assert_eq!(timed(line).unwrap(), "5 * * * *");
        let own = json!({ "every": "own", "at": "03:00", "schedule": "5 * * * *" });
        assert_eq!(timed(own).unwrap(), "5 * * * *");
        let both = json!({ "every": "hour", "schedule": "5 * * * *" });
        assert_eq!(timed(both).unwrap(), "0 * * * *");
        let kept = Timing::default().expression(Some("1 2 * * *"));
        assert_eq!(kept.unwrap(), "1 2 * * *");
    }

    #[test]
    fn what_a_choice_lacks_is_told_at_its_field() {
        for (params, field, key) in [
            (json!({}), "schedule", EMPTY),
            (json!({ "every": "own" }), "schedule", EMPTY),
            (json!({ "at": "03:00" }), "every", EMPTY),
            (json!({ "every": "minutes" }), "minutes", EMPTY),
            (
                json!({ "every": "minutes", "minutes": 7 }),
                "minutes",
                EVERY_MINUTES,
            ),
            (json!({ "every": "day" }), "at", EMPTY),
            (json!({ "every": "day", "at": "24:00" }), "at", TIME),
            (json!({ "every": "week", "at": "03:00" }), "weekday", EMPTY),
            (json!({ "every": "month", "at": "03:00" }), "day", EMPTY),
            (
                json!({ "every": "month", "at": "03:00", "day": 29 }),
                "day",
                DAY_OF_MONTH,
            ),
        ] {
            let refusal = timed(params.clone()).expect_err("a refusal");
            assert_eq!(
                (refusal.key(), refusal.field_path()),
                (key, Some(field)),
                "{params}"
            );
        }
    }
}
