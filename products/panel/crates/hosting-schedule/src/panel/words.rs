use keel::prelude::*;
use keel::sdk::system::Texts;

const WORDS: &str = "hosting.schedule.words";

pub(crate) fn of(texts: &dyn Texts, lang: &str, schedule: &str) -> String {
    let (key, params) = phrase(schedule);
    texts
        .text(lang, &format!("{WORDS}.{key}"), &params)
        .unwrap_or_else(|| schedule.to_owned())
}

fn phrase(schedule: &str) -> (String, Value) {
    let custom = || ("custom".to_owned(), json!({ "schedule": schedule }));
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = fields[..] else {
        return custom();
    };
    if month != "*" {
        return custom();
    }
    let number = |text: &str| text.parse::<u8>().ok();
    if [hour, day, weekday] == ["*"; 3] {
        let every = match minute {
            "*" => Some(1),
            _ => minute.strip_prefix("*/").and_then(number),
        };
        return match (every, number(minute)) {
            (Some(1), _) => ("every_minute".to_owned(), Value::Null),
            (Some(count @ 2..), _) if 60 % count == 0 => (
                format!("every_minutes_{}", form(count)),
                json!({ "count": count }),
            ),
            (_, Some(0)) => ("hourly".to_owned(), Value::Null),
            (_, Some(minute)) => (
                "hourly_at".to_owned(),
                json!({ "minute": format!("{minute:02}") }),
            ),
            _ => custom(),
        };
    }
    let (Some(minute), Some(hour)) = (number(minute), number(hour)) else {
        return custom();
    };
    let time = format!("{hour:02}:{minute:02}");
    match (day, weekday) {
        ("*", "*") => ("daily".to_owned(), json!({ "time": time })),
        ("*", "1-5") => ("weekdays".to_owned(), json!({ "time": time })),
        ("*", weekday) => match number(weekday) {
            Some(weekday @ 0..=7) => (format!("weekly_{}", weekday % 7), json!({ "time": time })),
            _ => custom(),
        },
        (day, "*") => match number(day) {
            Some(day) => ("monthly".to_owned(), json!({ "day": day, "time": time })),
            None => custom(),
        },
        _ => custom(),
    }
}

fn form(count: u8) -> &'static str {
    if (2..=4).contains(&count) {
        "few"
    } else {
        "many"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_common_schedule_has_words_of_its_own_and_any_other_is_told_as_written() {
        for (schedule, key) in [
            ("* * * * *", "every_minute"),
            ("*/1 * * * *", "every_minute"),
            ("*/2 * * * *", "every_minutes_few"),
            ("*/5 * * * *", "every_minutes_many"),
            ("*/4 * * * *", "every_minutes_few"),
            ("*/12 * * * *", "every_minutes_many"),
            ("*/30 * * * *", "every_minutes_many"),
            ("*/0 * * * *", "custom"),
            ("*/11 * * * *", "custom"),
            ("*/21 * * * *", "custom"),
            ("*/40 * * * *", "custom"),
            ("*/45 * * * *", "custom"),
            ("0 * * * *", "hourly"),
            ("7 * * * *", "hourly_at"),
            ("30 3 * * *", "daily"),
            ("15 3 * * 1-5", "weekdays"),
            ("0 8 * * 1", "weekly_1"),
            ("0 8 * * 7", "weekly_0"),
            ("0 8 1 * *", "monthly"),
            ("0 8 1 * 1", "custom"),
            ("0 8 * 1 *", "custom"),
            ("0,30 * * * *", "custom"),
            ("0 8 * * MON", "custom"),
        ] {
            assert_eq!(phrase(schedule).0, key, "{schedule}");
        }
        assert_eq!(phrase("5 3 9 * *").1, json!({ "day": 9, "time": "03:05" }));
    }
}
