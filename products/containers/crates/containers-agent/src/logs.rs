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
const PATIENCE: Duration = Duration::from_secs(10);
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

#[derive(Clone, Copy, Default)]
struct Flow {
    begun: Option<Moment>,
    is_open: bool,
    is_skipped: bool,
}

struct Reader {
    after: Option<LogPlace>,
    place: Option<LogPlace>,
    is_skipping: bool,
    stdout: Flow,
    stderr: Flow,
}

impl Reader {
    fn new(after: Option<LogPlace>) -> Self {
        Self {
            after,
            place: None,
            is_skipping: after.is_some(),
            stdout: Flow::default(),
            stderr: Flow::default(),
        }
    }

    fn is_inside_a_line(&self) -> bool {
        self.stdout.is_open || self.stderr.is_open
    }

    fn may_hear_the_rest(&self, now: SystemTime) -> bool {
        [self.stdout, self.stderr].into_iter().any(|flow| {
            let begun = flow.begun.and_then(Moment::time);
            let age = begun.and_then(|begun| now.duration_since(begun).ok());
            flow.is_open && age.is_some_and(|age| age < PATIENCE)
        })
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
                    self.is_skipping = self
                        .after
                        .is_some_and(|after| (place.at, place.given) <= (after.at, after.given));
                    self.place = Some(place);
                }
                (at, text)
            }
        };
        let begun = Flow {
            begun: self.place.map(|place| place.at),
            is_open: false,
            is_skipped: self.is_skipping,
        };
        let flow = match line.stream {
            LogStream::Stdout => &mut self.stdout,
            LogStream::Stderr => &mut self.stderr,
        };
        if !line.continued {
            *flow = begun;
        }
        flow.is_open = line.cut && !flow.is_skipped;
        (!flow.is_skipped).then_some(ShownLine {
            at,
            is_error: line.stream == LogStream::Stderr,
            text,
            is_cut: line.cut,
            is_continued: line.continued,
        })
    }
}

struct Page {
    reader: Reader,
    wanted: usize,
    lines: Vec<ShownLine>,
    bytes: usize,
    after: Option<LogPlace>,
    whole: usize,
    after_whole: Option<LogPlace>,
}

impl Page {
    fn new(after: Option<LogPlace>, wanted: usize) -> Self {
        Self {
            reader: Reader::new(after),
            wanted,
            lines: Vec::new(),
            bytes: 0,
            after,
            whole: 0,
            after_whole: after,
        }
    }

    fn has_taken(&mut self, line: LogLine) -> bool {
        let was_inside = self.reader.is_inside_a_line();
        let Some(line) = self.reader.take(line) else {
            return true;
        };
        if line.at.is_some() && !was_inside {
            self.whole = self.lines.len();
            self.after_whole = self.after;
        }
        self.bytes += line.text.len();
        let most = match self.whole {
            0 => MOST_LINES as usize,
            _ => self.wanted,
        };
        if self.lines.len() >= most || self.bytes > MOST_BYTES {
            return false;
        }
        self.after = self.reader.place.or(self.after);
        self.lines.push(line);
        true
    }

    fn full(mut self) -> LogPage {
        if self.whole > 0 {
            self.leave_the_last_line();
        }
        self.shown(true)
    }

    fn ended(mut self, is_running: bool, now: SystemTime) -> LogPage {
        if is_running && self.reader.may_hear_the_rest(now) {
            self.leave_the_last_line();
        }
        self.shown(false)
    }

    fn leave_the_last_line(&mut self) {
        self.lines.truncate(self.whole);
        self.after = self.after_whole;
    }

    fn shown(self, has_more: bool) -> LogPage {
        LogPage {
            lines: self.lines,
            after: self.after,
            has_more,
        }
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
        let mut page = Page::new(request.after, wanted as usize);
        while let Some(line) = logs.next_line()? {
            if !page.has_taken(line) {
                return Ok(page.full());
            }
        }
        Ok(page.ended(container.is_running(), SystemTime::now()))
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

    const NOW: u64 = 1_798_225_917;

    fn piece(text: &str, cut: bool, continued: bool) -> LogLine {
        LogLine {
            cut,
            continued,
            ..line(text)
        }
    }

    fn page(after: Option<LogPlace>, wanted: usize, lines: &[LogLine]) -> LogPage {
        let mut page = Page::new(after, wanted);
        for line in lines {
            if !page.has_taken(line.clone()) {
                return page.full();
            }
        }
        page.ended(false, SystemTime::UNIX_EPOCH)
    }

    fn texts(page: &LogPage) -> Vec<&str> {
        page.lines.iter().map(|line| line.text.as_str()).collect()
    }

    fn pages(wanted: usize, lines: &[LogLine]) -> Vec<Vec<String>> {
        let (mut after, mut pages) = (None, Vec::new());
        loop {
            let page = page(after, wanted, lines);
            pages.push(texts(&page).into_iter().map(str::to_owned).collect());
            if !page.has_more {
                return pages;
            }
            assert!(page.after != after, "a page that does not go on");
            after = page.after;
        }
    }

    #[test]
    fn a_page_ends_between_lines_and_never_inside_one() {
        let lines = [
            line("2026-12-25T19:11:56Z one"),
            piece("2026-12-25T19:11:57Z long", true, false),
            piece("er", true, true),
            piece("est", false, true),
            line("2026-12-25T19:11:57Z last"),
        ];
        let whole = [vec!["one"], vec!["long", "er", "est"], vec!["last"]];
        assert_eq!(pages(2, &lines), whole);
        assert_eq!(pages(1, &lines), whole);
    }

    #[test]
    fn a_line_of_one_stream_stays_whole_around_the_lines_of_the_other() {
        let error = LogLine {
            stream: LogStream::Stderr,
            ..line("2026-12-25T19:11:57Z error")
        };
        let lines = [
            line("2026-12-25T19:11:55Z one"),
            piece("2026-12-25T19:11:56Z long", true, false),
            error,
            piece("est", false, true),
            line("2026-12-25T19:11:58Z last"),
        ];
        let whole = [vec!["one"], vec!["long", "error", "est"], vec!["last"]];
        assert_eq!(pages(3, &lines), whole);
        let after = |place: &str| Some(place.parse().unwrap());
        let rest = page(after("1798225916.000000000:1"), 9, &lines);
        assert_eq!(texts(&rest), ["error", "last"]);
        let rest = page(after("1798225917.000000000:1"), 9, &lines);
        assert_eq!(texts(&rest), ["last"]);
    }

    #[test]
    fn a_line_longer_than_a_page_is_cut_and_the_next_page_goes_on_after_it() {
        let part = "x".repeat(MOST_BYTES / 64);
        let first = format!("2026-12-25T19:11:56Z {part}");
        let mut lines = vec![piece(&first, true, false)];
        lines.extend(vec![piece(&part, true, true); 99]);
        lines.push(piece("end", false, true));
        lines.push(line("2026-12-25T19:11:57Z next"));
        let cut = page(None, 500, &lines);
        assert_eq!((cut.lines.len(), cut.has_more), (64, true));
        assert!(cut.lines[63].is_cut);
        let next = page(cut.after, 500, &lines);
        assert_eq!((texts(&next), next.has_more), (vec!["next"], false));
    }

    #[test]
    fn a_line_still_being_written_waits_for_its_end_but_not_forever() {
        let lines = [
            line("2026-12-25T19:11:56Z one"),
            piece("2026-12-25T19:11:57Z long", true, false),
        ];
        let read = |is_running, age| {
            let mut page = Page::new(None, 9);
            assert!(lines.iter().all(|line| page.has_taken(line.clone())));
            let now = SystemTime::UNIX_EPOCH + Duration::from_secs(NOW + age);
            let page = page.ended(is_running, now);
            assert!(!page.has_more);
            (page.lines.len(), page.after.unwrap().to_string())
        };
        let (held, given) = ("1798225916.000000000:1", "1798225917.000000000:1");
        assert_eq!(read(true, 9), (1, held.to_owned()));
        assert_eq!(read(true, 10), (2, given.to_owned()));
        assert_eq!(read(false, 0), (2, given.to_owned()));
    }
}
