use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use keel_containers_engine::{LogLine, LogQuery, LogStream};
use keel_containers_rules::gate::{self, Operation};
use keel_containers_rules::names::ContainerId;
use serde::{Deserialize, Serialize};

use crate::refused::Refused;
use crate::server::{READING, Server};

const LINES: u32 = 500;
const MOST_LINES: u32 = 5_000;
const MOST_BYTES: usize = 1 << 20;
const OVERLAP: Duration = Duration::from_secs(1);
const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogsRequest {
    pub id: ContainerId,
    pub after: Option<LogPlace>,
    pub lines: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LogPage {
    pub lines: Vec<ShownLine>,
    pub after: Option<LogPlace>,
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShownLine {
    pub at: Option<String>,
    pub is_error: bool,
    pub text: String,
    pub is_cut: bool,
    pub is_continued: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LogPlace {
    at: Moment,
    given: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Moment {
    seconds: u64,
    nanos: u32,
}

impl fmt::Display for LogPlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Moment { seconds, nanos } = self.at;
        write!(formatter, "{seconds}.{nanos:09}:{}", self.given)
    }
}

impl From<LogPlace> for String {
    fn from(place: LogPlace) -> Self {
        place.to_string()
    }
}

impl FromStr for LogPlace {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let read = || {
            let (at, given) = text.split_once(':')?;
            let (seconds, nanos) = at.split_once('.')?;
            let place = Self {
                at: Moment {
                    seconds: seconds.parse().ok()?,
                    nanos: nanos.parse().ok()?,
                },
                given: given.parse().ok()?,
            };
            (place.to_string() == text && place.at.time().is_some()).then_some(place)
        };
        read().ok_or("expected a place in a log")
    }
}

impl TryFrom<String> for LogPlace {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl Moment {
    fn parse(text: &str) -> Option<Self> {
        let (day, time) = text.split_once('T')?;
        let mut day = day.splitn(3, '-').map(str::parse::<i64>);
        let (year, month, date) = (day.next()?.ok()?, day.next()?.ok()?, day.next()?.ok()?);
        let zone = time.find(['Z', '+', '-'])?;
        let (time, zone) = time.split_at(zone);
        let (clock, part) = time.split_once('.').unwrap_or((time, "0"));
        let mut clock = clock.splitn(3, ':').map(str::parse::<i64>);
        let (hour, minute, second) = (
            clock.next()?.ok()?,
            clock.next()?.ok()?,
            clock.next()?.ok()?,
        );
        let is_plain = (1970..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=31).contains(&date)
            && (0..24).contains(&hour)
            && (0..60).contains(&minute)
            && (0..=60).contains(&second)
            && part.len() <= 9
            && part.bytes().all(|digit| digit.is_ascii_digit());
        if !is_plain {
            return None;
        }
        let local = days(year, month, date) * DAY + hour * 3600 + minute * 60 + second;
        Some(Self {
            seconds: u64::try_from(local - offset(zone)?).ok()?,
            nanos: format!("{part:0<9}").parse().ok()?,
        })
    }

    fn time(self) -> Option<SystemTime> {
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(self.seconds, self.nanos.min(999_999_999)))
    }
}

fn offset(zone: &str) -> Option<i64> {
    if zone == "Z" {
        return Some(0);
    }
    let (sign, rest) = zone.split_at_checked(1)?;
    let (hours, minutes) = rest.split_once(':')?;
    let whole = hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60;
    match sign {
        "+" => Some(whole),
        "-" => Some(-whole),
        _ => None,
    }
}

fn days(year: i64, month: i64, date: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + date - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

struct Reader {
    after: Option<LogPlace>,
    place: Option<LogPlace>,
    skipping: bool,
}

impl Reader {
    fn new(after: Option<LogPlace>) -> Self {
        Self {
            after,
            place: None,
            skipping: false,
        }
    }

    fn take(&mut self, line: LogLine) -> Option<ShownLine> {
        let (at, text) = match line.continued {
            true => (None, line.text),
            false => {
                let (at, text) = match line.text.split_once(' ') {
                    Some((at, text)) if Moment::parse(at).is_some() => {
                        (Some(at.to_owned()), text.to_owned())
                    }
                    _ => (None, line.text),
                };
                if let Some(moment) = at.as_deref().and_then(Moment::parse) {
                    let given = match self.place {
                        Some(place) if place.at == moment => place.given.saturating_add(1),
                        _ => 1,
                    };
                    let place = LogPlace { at: moment, given };
                    self.skipping = self
                        .after
                        .is_some_and(|after| (place.at, place.given) <= (after.at, after.given));
                    self.place = Some(place);
                }
                (at, text)
            }
        };
        (!self.skipping).then_some(ShownLine {
            at,
            is_error: line.stream == LogStream::Stderr,
            text,
            is_cut: line.cut,
            is_continued: line.continued,
        })
    }
}

impl Server {
    pub fn logs(&self, request: &LogsRequest) -> Result<LogPage, Refused> {
        let look = self.look()?;
        let container = look.expect(request.id.as_str())?;
        gate::allowed(
            Operation::Logs,
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?;
        let wanted = request.lines.unwrap_or(LINES).clamp(1, MOST_LINES);
        let since = request.after.and_then(|place| place.at.time());
        let query = LogQuery {
            since: since.map(|since| since.checked_sub(OVERLAP).unwrap_or(SystemTime::UNIX_EPOCH)),
            until: None,
            tail: request.after.is_none().then_some(wanted),
            follow: false,
            timestamps: true,
        };
        let containers = look.client.containers(READING);
        let mut logs = containers.logs(&container.seen.id, &query)?;
        let mut reader = Reader::new(request.after);
        let (mut lines, mut bytes) = (Vec::new(), 0);
        let mut after = request.after;
        while let Some(line) = logs.next_line()? {
            let Some(line) = reader.take(line) else {
                continue;
            };
            bytes += line.text.len();
            if lines.len() >= wanted as usize || bytes > MOST_BYTES {
                return Ok(LogPage {
                    lines,
                    after,
                    has_more: true,
                });
            }
            after = reader.place.or(after);
            lines.push(line);
        }
        Ok(LogPage {
            lines,
            after,
            has_more: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> LogLine {
        LogLine {
            stream: LogStream::Stdout,
            text: text.to_owned(),
            cut: false,
            continued: false,
        }
    }

    fn read(after: Option<&str>, lines: &[&str]) -> (Vec<String>, Option<String>) {
        let mut reader = Reader::new(after.map(|place| place.parse().unwrap()));
        let shown = lines.iter().filter_map(|text| reader.take(line(text)));
        let shown = shown.map(|line| line.text).collect();
        (shown, reader.place.map(|place| place.to_string()))
    }

    #[test]
    fn a_time_is_read_with_its_fraction_and_its_zone() {
        for (text, seconds, nanos) in [
            ("1970-01-01T00:00:00Z", 0, 0),
            ("2026-12-25T19:11:57Z", 1_798_225_917, 0),
            ("2026-12-25T22:11:57.5+03:00", 1_798_225_917, 500_000_000),
            ("2024-02-29T23:59:59.000000001Z", 1_709_251_199, 1),
        ] {
            assert_eq!(
                Moment::parse(text),
                Some(Moment { seconds, nanos }),
                "{text}"
            );
        }
        for text in [
            "",
            "time=x",
            "2026-13-01T00:00:00Z",
            "2026-12-25T19:11:57",
            "2026-12-25",
        ] {
            assert_eq!(Moment::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_page_goes_on_where_the_last_one_ended_even_inside_one_second() {
        let lines = [
            "2026-12-25T19:11:56Z one",
            "2026-12-25T19:11:57Z two",
            "2026-12-25T19:11:57Z three",
            "2026-12-25T19:11:57Z four",
        ];
        let (first, place) = read(None, &lines[..3]);
        assert_eq!(first, ["one", "two", "three"]);
        let place = place.unwrap();
        assert_eq!(place, "1798225917.000000000:2");
        assert_eq!(read(Some(&place), &lines).0, ["four"]);
        assert_eq!(read(Some(&place), &lines[1..]).0, ["four"]);
        for wrong in [
            "",
            "1:1",
            "1.5:1",
            "1.000000000:x",
            "99999999999999999999.000000000:1",
        ] {
            assert!(wrong.parse::<LogPlace>().is_err(), "{wrong}");
        }
    }
}
