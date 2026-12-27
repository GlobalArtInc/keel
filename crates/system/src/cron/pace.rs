use std::borrow::Cow;
use std::fmt;

use keel_sdk::prelude::*;
use keel_sdk::schemars::{Schema, SchemaGenerator, json_schema};
use keel_sdk::system::Texts;

pub const ERROR_MISSING: &str = "cron.pace.error.missing";
const SAID: &str = "cron.pace";
const HOURS: u8 = 24;
const DAY_MAX: u8 = 28;
const EXPRESSION_MAX: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "CronEvery",
    rename_all = "camelCase"
)]
pub enum Every {
    Hour,
    SixHours,
    TwelveHours,
    Day,
    Week,
    Month,
    Own,
}

impl Every {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::SixHours => "sixHours",
            Self::TwelveHours => "twelveHours",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Own => "own",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "CronWeekday",
    rename_all = "lowercase"
)]
pub enum Weekday {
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

    const fn number(self) -> u8 {
        match self {
            Self::Sunday => 0,
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Monday => "monday",
            Self::Tuesday => "tuesday",
            Self::Wednesday => "wednesday",
            Self::Thursday => "thursday",
            Self::Friday => "friday",
            Self::Saturday => "saturday",
            Self::Sunday => "sunday",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel_sdk::serde", try_from = "String", into = "String")]
pub struct Hour(u8);

impl fmt::Display for Hour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:00", self.0)
    }
}

impl TryFrom<String> for Hour {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, String> {
        (0..HOURS)
            .map(Self)
            .find(|hour| hour.to_string() == text)
            .ok_or_else(|| format!("{text:?} is not a whole hour"))
    }
}

impl From<Hour> for String {
    fn from(hour: Hour) -> Self {
        hour.to_string()
    }
}

impl JsonSchema for Hour {
    fn schema_name() -> Cow<'static, str> {
        "CronHour".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let hours: Vec<String> = (0..HOURS).map(|hour| Self(hour).to_string()).collect();
        json_schema!({ "type": "string", "enum": hours })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Pace {
    pub every: Every,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Hour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekday: Option<Weekday>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<u8>,
}

impl Pace {
    pub fn of(expression: &str) -> Self {
        let own = Self {
            every: Every::Own,
            at: None,
            weekday: None,
            day: None,
        };
        let each = |every| Self { every, ..own };
        let daily = |every, hour: &str| {
            number(hour, HOURS - 1).map(|hour| Self {
                every,
                at: Some(Hour(hour)),
                ..own
            })
        };
        let fields: Vec<&str> = expression.split(' ').collect();
        let said = match fields[..] {
            ["0", "*", "*", "*", "*"] => Some(each(Every::Hour)),
            ["0", "*/6", "*", "*", "*"] => Some(each(Every::SixHours)),
            ["0", "*/12", "*", "*", "*"] => Some(each(Every::TwelveHours)),
            ["0", hour, "*", "*", "*"] => daily(Every::Day, hour),
            ["0", hour, "*", "*", weekday] => number(weekday, 7)
                .and_then(Weekday::numbered)
                .zip(daily(Every::Week, hour))
                .map(|(weekday, pace)| Self {
                    weekday: Some(weekday),
                    ..pace
                }),
            ["0", hour, day, "*", "*"] => number(day, DAY_MAX)
                .filter(|day| *day > 0)
                .zip(daily(Every::Month, hour))
                .map(|(day, pace)| Self {
                    day: Some(day),
                    ..pace
                }),
            _ => None,
        };
        said.unwrap_or(own)
    }

    pub fn expression(&self) -> Option<String> {
        let at = || self.at.map(|at| at.0);
        Some(match self.every {
            Every::Hour => "0 * * * *".to_owned(),
            Every::SixHours => "0 */6 * * *".to_owned(),
            Every::TwelveHours => "0 */12 * * *".to_owned(),
            Every::Day => format!("0 {} * * *", at()?),
            Every::Week => format!("0 {} * * {}", at()?, self.weekday?.number()),
            Every::Month => {
                let day = self.day.filter(|day| (1..=DAY_MAX).contains(day))?;
                format!("0 {} {day} * *", at()?)
            }
            Every::Own => return None,
        })
    }

    pub fn said(texts: &dyn Texts, lang: &str, expression: &str) -> String {
        let pace = Self::of(expression);
        let key = match (pace.every, pace.weekday) {
            (Every::Own, _) => return expression.to_owned(),
            (Every::Week, Some(weekday)) => format!("{SAID}.week.{}", weekday.as_str()),
            (every, _) => format!("{SAID}.{}", every.as_str()),
        };
        let params = json!({ "at": pace.at, "day": pace.day });
        texts
            .text(lang, &key, &params)
            .unwrap_or_else(|| expression.to_owned())
    }
}

fn number(text: &str, most: u8) -> Option<u8> {
    let number: u8 = text.parse().ok()?;
    (number <= most && number.to_string() == text).then_some(number)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Timing {
    #[serde(default)]
    #[schemars(extend("default" = "day"))]
    pub every: Option<Every>,
    #[serde(default)]
    #[schemars(extend("default" = "03:00", "x-ui" = json!({ "help": "cron.pace.help.at" })))]
    pub at: Option<Hour>,
    #[serde(default)]
    #[schemars(extend("default" = "monday"))]
    pub weekday: Option<Weekday>,
    #[serde(default)]
    #[schemars(
        range(min = 1, max = DAY_MAX),
        extend("default" = 1, "x-ui" = json!({ "unlimited": false }))
    )]
    pub day: Option<u8>,
    #[serde(default)]
    #[schemars(
        length(min = 1, max = EXPRESSION_MAX),
        extend("x-ui" = json!({ "help": "cron.pace.help.schedule" }))
    )]
    pub schedule: Option<String>,
}

impl Timing {
    pub const FIELDS: [&'static str; 5] = ["every", "at", "weekday", "day", "schedule"];

    pub fn shown(form: Form) -> Form {
        form.field("at")
            .show_if("every in ['day', 'week', 'month']")
            .field("weekday")
            .show_if("every == 'week'")
            .field("day")
            .show_if("every == 'month'")
            .field("schedule")
            .show_if("every == 'own'")
    }

    pub fn is_left_out(&self) -> bool {
        self.every.is_none() && self.schedule.is_none()
    }

    pub fn expression(&self) -> Result<String> {
        let missing = |field: &str| KeelError::validation(ERROR_MISSING).field(field);
        let Some(every) = self.every.filter(|every| *every != Every::Own) else {
            return self.schedule.clone().ok_or_else(|| missing("schedule"));
        };
        let pace = Pace {
            every,
            at: self.at,
            weekday: self.weekday,
            day: self.day,
        };
        pace.expression().ok_or_else(|| {
            missing(match every {
                _ if self.at.is_none() => "at",
                Every::Week => "weekday",
                _ => "day",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::serde_json;

    use super::*;

    #[test]
    fn an_expression_the_lists_can_say_becomes_fields_and_the_same_expression_again() {
        use Every::{Day, Hour as Hourly, Month, SixHours, TwelveHours, Week};
        for (expression, every, at, weekday, day) in [
            ("0 * * * *", Hourly, None, None, None),
            ("0 */6 * * *", SixHours, None, None, None),
            ("0 */12 * * *", TwelveHours, None, None, None),
            ("0 0 * * *", Day, Some(0), None, None),
            ("0 23 * * *", Day, Some(23), None, None),
            ("0 3 * * 0", Week, Some(3), Some(Weekday::Sunday), None),
            ("0 3 * * 6", Week, Some(3), Some(Weekday::Saturday), None),
            ("0 3 1 * *", Month, Some(3), None, Some(1)),
            ("0 3 28 * *", Month, Some(3), None, Some(28)),
        ] {
            let pace = Pace::of(expression);
            let wanted = Pace {
                every,
                at: at.map(Hour),
                weekday,
                day,
            };
            assert_eq!(pace, wanted, "{expression}");
            assert_eq!(pace.expression().as_deref(), Some(expression));
        }
        assert_eq!(Pace::of("0 3 * * 7"), Pace::of("0 3 * * 0"));
    }

    #[test]
    fn any_other_expression_is_its_own() {
        for expression in [
            "*/5 * * * *",
            "30 3 * * *",
            "0 03 * * *",
            "0 24 * * *",
            "0 */4 * * *",
            "0 3 0 * *",
            "0 3 29 * *",
            "0 3 * * 8",
            "0 3 * * mon",
            "0 3 1 * 1",
            "0 3 * 1 *",
            "0 3 * *",
        ] {
            let pace = Pace::of(expression);
            assert_eq!(pace.every, Every::Own, "{expression}");
            assert_eq!(pace.expression(), None, "{expression}");
        }
    }

    #[test]
    fn the_fields_of_a_form_make_the_expression_and_a_missing_one_is_named() {
        let timed = |params: Value| {
            serde_json::from_value::<Timing>(params)
                .expect("timing fields")
                .expression()
        };
        for (params, expression) in [
            (
                json!({ "every": "week", "at": "23:00", "weekday": "sunday" }),
                "0 23 * * 0",
            ),
            (
                json!({ "every": "day", "at": "03:00", "schedule": "*/5 * * * *" }),
                "0 3 * * *",
            ),
            (json!({ "every": "sixHours" }), "0 */6 * * *"),
            (json!({ "schedule": "*/5 * * * *" }), "*/5 * * * *"),
            (
                json!({ "every": "own", "at": "03:00", "schedule": "*/5 * * * *" }),
                "*/5 * * * *",
            ),
        ] {
            assert_eq!(timed(params).expect("an expression"), expression);
        }
        for (params, field) in [
            (json!({}), "schedule"),
            (json!({ "every": "own" }), "schedule"),
            (json!({ "every": "day" }), "at"),
            (json!({ "every": "week", "at": "03:00" }), "weekday"),
            (json!({ "every": "month", "at": "03:00" }), "day"),
            (json!({ "every": "month", "at": "03:00", "day": 29 }), "day"),
        ] {
            let refusal = timed(params).expect_err("a field is missing");
            assert_eq!(
                (refusal.key(), refusal.field_path()),
                (ERROR_MISSING, Some(field))
            );
        }
        assert!(serde_json::from_value::<Timing>(json!({ "at": "3:00" })).is_err());
    }
}
