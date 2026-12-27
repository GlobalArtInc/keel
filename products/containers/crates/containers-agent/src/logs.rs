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
const LEFT_BEHIND: u64 = 60;
const STREAMS: [&str; 2] = ["o", "e"];
const DAY: i64 = 24 * 60 * 60;
const FRAME: &str = r#"{"at":,"is_error":false,"text":"","is_cut":false,"is_continued":false},"#;
const NO_TIME: &str = "null";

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

impl ShownLine {
    fn sent(&self) -> usize {
        let at = self.at.as_deref();
        let at = at.map_or(NO_TIME.len(), |at| length_in_json(at) + 2);
        FRAME.len() + at + length_in_json(&self.text)
    }

    fn cut_to(mut self, most: usize) -> Self {
        let sent = self.sent();
        if sent <= most {
            return self;
        }
        let mut room = most.saturating_sub(sent - length_in_json(&self.text));
        let fits = self.text.chars().take_while(|character| {
            let left = room.checked_sub(width_in_json(*character));
            room = left.unwrap_or(room);
            left.is_some()
        });
        let end: usize = fits.map(char::len_utf8).sum();
        self.text.truncate(end);
        self.is_cut = true;
        self
    }
}

fn length_in_json(text: &str) -> usize {
    text.chars().map(width_in_json).sum()
}

fn width_in_json(character: char) -> usize {
    match character {
        '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
        '\0'..='\u{1f}' => 6,
        plain => plain.len_utf8(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LogPlace {
    line: Begun,
    parts: [Option<Part>; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    line: Begun,
    bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Begun {
    at: Moment,
    given: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Moment {
    seconds: u64,
    nanos: u32,
}

impl fmt::Display for Begun {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Moment { seconds, nanos } = self.at;
        write!(formatter, "{seconds}.{nanos:09}:{}", self.given)
    }
}

impl Begun {
    fn parse(text: &str) -> Option<Self> {
        let (at, given) = text.split_once(':')?;
        let (seconds, nanos) = at.split_once('.')?;
        let at = Moment {
            seconds: seconds.parse().ok()?,
            nanos: nanos.parse().ok()?,
        };
        at.time()?;
        Some(Self {
            at,
            given: given.parse().ok()?,
        })
    }
}

impl fmt::Display for LogPlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.line)?;
        for (stream, part) in STREAMS.iter().zip(&self.parts) {
            if let Some(Part { line, bytes }) = part {
                write!(formatter, ",{stream}{line}+{bytes}")?;
            }
        }
        Ok(())
    }
}

impl LogPlace {
    fn parse(text: &str) -> Option<Self> {
        let mut pieces = text.split(',');
        let line = Begun::parse(pieces.next()?)?;
        let mut parts = [None; 2];
        for piece in pieces {
            let (stream, part) = piece.split_at_checked(1)?;
            let (line, bytes) = part.split_once('+')?;
            let side = STREAMS.iter().position(|known| *known == stream)?;
            parts[side] = Some(Part {
                line: Begun::parse(line)?,
                bytes: bytes.parse().ok()?,
            });
        }
        let place = Self { line, parts };
        (place.to_string() == text).then_some(place)
    }

    fn since(&self) -> Option<SystemTime> {
        let parts = self.parts.iter().flatten().map(|part| part.line);
        parts.fold(self.line, Ord::min).at.time()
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
        Self::parse(text).ok_or("expected a place in a log")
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
    line: Option<Begun>,
    is_skipped: bool,
    read: usize,
    given: usize,
}

#[derive(Clone, Copy)]
struct Reader {
    after: Option<LogPlace>,
    counted: Option<Begun>,
    newest: Option<Begun>,
    is_skipping: bool,
    flows: [Flow; 2],
    parts: [Option<Part>; 2],
}

impl Reader {
    fn new(after: Option<LogPlace>) -> Self {
        Self {
            after,
            counted: None,
            newest: after.map(|after| after.line),
            is_skipping: after.is_some(),
            flows: [Flow::default(); 2],
            parts: after.map(|after| after.parts).unwrap_or_default(),
        }
    }

    fn begin(&mut self, moment: Moment, side: usize) -> Flow {
        let given = match self.counted {
            Some(last) if last.at == moment => last.given.saturating_add(1),
            _ => 1,
        };
        let line = Begun { at: moment, given };
        self.counted = Some(line);
        self.is_skipping = self.after.is_some_and(|after| line <= after.line);
        if !self.is_skipping {
            self.newest = self.newest.max(Some(line));
        }
        let part = self.after.and_then(|after| after.parts[side]);
        let part = part.filter(|part| part.line == line);
        Flow {
            line: Some(line),
            is_skipped: self.is_skipping && part.is_none(),
            read: 0,
            given: part.map_or(0, |part| part.bytes),
        }
    }

    fn take(&mut self, line: LogLine) -> Option<ShownLine> {
        let is_error = line.stream == LogStream::Stderr;
        let side = usize::from(is_error);
        let (mut at, mut text) = (None, line.text);
        if !line.continued {
            let stamp = text.split_once(' ');
            let stamp = stamp.and_then(|(stamp, _)| Some((Moment::parse(stamp)?, stamp.len())));
            self.flows[side] = match stamp {
                Some((moment, length)) => {
                    let rest = text.split_off(length + 1);
                    text.truncate(length);
                    at = Some(std::mem::replace(&mut text, rest));
                    self.begin(moment, side)
                }
                None => Flow {
                    is_skipped: self.is_skipping,
                    ..Flow::default()
                },
            };
        }
        let flow = &mut self.flows[side];
        if flow.is_skipped {
            return None;
        }
        let given = flow.given.saturating_sub(flow.read).min(text.len());
        flow.read += text.len();
        self.parts[side] = flow.line.filter(|_| line.cut).map(|line| Part {
            line,
            bytes: flow.read.max(flow.given),
        });
        if given > 0 {
            let mut places = given..text.len();
            let start = places.find(|place| text.is_char_boundary(*place));
            text = text.split_off(start.unwrap_or(text.len()));
            if text.is_empty() {
                return None;
            }
        }
        Some(ShownLine {
            at: at.filter(|_| given == 0),
            is_error,
            text,
            is_cut: false,
            is_continued: line.continued || given > 0,
        })
    }

    fn give_up_what_is_left_behind(&mut self) -> Vec<ShownLine> {
        let newest = self.newest.map_or(0, |line| line.at.seconds);
        let mut given_up = Vec::new();
        for (side, part) in self.parts.iter_mut().enumerate() {
            let is_left =
                |part: &mut Part| newest.saturating_sub(part.line.at.seconds) > LEFT_BEHIND;
            if part.take_if(is_left).is_some() {
                given_up.push(ShownLine {
                    at: None,
                    is_error: side == 1,
                    text: String::new(),
                    is_cut: true,
                    is_continued: true,
                });
            }
        }
        given_up
    }

    fn place(&self) -> Option<LogPlace> {
        self.newest.map(|line| LogPlace {
            line,
            parts: self.parts,
        })
    }
}

struct Page {
    reader: Reader,
    wanted: usize,
    lines: Vec<ShownLine>,
    bytes: usize,
}

impl Page {
    fn new(after: Option<LogPlace>, wanted: usize) -> Self {
        Self {
            reader: Reader::new(after),
            wanted,
            lines: Vec::new(),
            bytes: 0,
        }
    }

    fn has_taken(&mut self, line: LogLine) -> bool {
        let mut reader = self.reader;
        if let Some(line) = reader.take(line) {
            let line = line.cut_to(MOST_BYTES);
            let bytes = self.bytes + line.sent();
            if self.lines.len() >= self.wanted || bytes > MOST_BYTES {
                return false;
            }
            self.bytes = bytes;
            self.lines.push(line);
        }
        self.reader = reader;
        true
    }

    fn shown(mut self, is_running: bool, has_more: bool) -> LogPage {
        if is_running {
            self.lines.extend(self.reader.give_up_what_is_left_behind());
        }
        LogPage {
            lines: self.lines,
            after: self.reader.place(),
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
        let since = request.after.and_then(|place| place.since());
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
                return Ok(page.shown(container.is_running(), true));
            }
        }
        Ok(page.shown(container.is_running(), false))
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
        let lines: Vec<LogLine> = lines.iter().map(|text| line(text)).collect();
        let page = page(after.map(|place| place.parse().unwrap()), 500, &lines);
        (texts(&page), page.after.map(|place| place.to_string()))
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
            "1.000000000:1,",
            "1.000000000:1,x1.000000000:1+5",
            "1.000000000:1,o1.000000000:1",
            "1.000000000:1,e1.000000000:1+5,o1.000000000:1+5",
            "1.000000000:1,o1.000000000:1+5,o1.000000000:1+5",
        ] {
            assert!(wrong.parse::<LogPlace>().is_err(), "{wrong}");
        }
    }

    fn piece(stream: LogStream, text: &str, cut: bool, continued: bool) -> LogLine {
        LogLine {
            stream,
            text: text.to_owned(),
            cut,
            continued,
        }
    }

    fn page(after: Option<LogPlace>, wanted: usize, lines: &[LogLine]) -> LogPage {
        let mut page = Page::new(after, wanted);
        let is_full = lines.iter().any(|line| !page.has_taken(line.clone()));
        page.shown(true, is_full)
    }

    fn texts(page: &LogPage) -> Vec<String> {
        page.lines.iter().map(|line| line.text.clone()).collect()
    }

    #[test]
    fn pages_of_any_size_give_every_piece_of_mixed_lines_once() {
        let (out, err) = (LogStream::Stdout, LogStream::Stderr);
        let lines = [
            piece(out, "2026-12-25T19:11:55Z one", false, false),
            piece(out, "2026-12-25T19:11:56Z long", true, false),
            piece(err, "2026-12-25T19:11:57Z bro", true, false),
            piece(out, "er", true, true),
            piece(err, "ken", false, true),
            piece(out, "est", false, true),
            piece(out, "2026-12-25T19:11:58Z last", false, false),
        ];
        for wanted in 1..=lines.len() {
            let (mut after, mut given) = (None, Vec::new());
            loop {
                let page = page(after, wanted, &lines);
                assert!(page.lines.len() <= wanted);
                assert!(page.lines.iter().all(|line| !line.is_cut));
                given.extend(texts(&page));
                assert_ne!(page.after, after);
                after = page.after.map(|place| place.to_string().parse().unwrap());
                if !page.has_more {
                    break;
                }
            }
            assert_eq!(
                given,
                ["one", "long", "bro", "er", "ken", "est", "last"],
                "{wanted}"
            );
        }
    }

    #[test]
    fn the_rest_of_a_line_is_given_up_and_marked_when_the_other_stream_is_far_ahead() {
        let long = piece(LogStream::Stdout, "2026-12-25T19:11:57Z long", true, false);
        let ahead = |time: &str| {
            let error = format!("2026-12-25T{time}Z error");
            let error = piece(LogStream::Stderr, &error, false, false);
            let first = page(None, 9, &[long.clone(), error.clone()]);
            let rest = piece(LogStream::Stdout, "est", false, true);
            let next = page(first.after, 9, &[long.clone(), error, rest]);
            let cut = first.lines.iter().filter(|line| line.is_cut).count();
            (cut, texts(&next))
        };
        assert_eq!(ahead("19:12:57"), (0, vec!["est".to_owned()]));
        assert_eq!(ahead("19:12:58"), (1, Vec::new()));
    }

    #[test]
    fn a_page_is_measured_as_it_is_sent_and_gives_every_line_once() {
        let kinds = ["\"", "\0", "\\", "\n\r\t\u{8}\u{c}", "\u{1f}\u{7f}", "é€😀"];
        let lines: Vec<LogLine> = (0..60)
            .map(|number| {
                let kind = kinds[number % kinds.len()];
                let text = kind.repeat(16_000 / kind.len());
                let stream = [LogStream::Stdout, LogStream::Stderr][number % 2];
                let text = format!("2026-12-25T19:11:{number:02}Z {number} {text}");
                piece(stream, &text, false, false)
            })
            .collect();
        let (mut after, mut given, mut pages) = (None, Vec::new(), 0);
        loop {
            let page = page(after, 500, &lines);
            let sent = serde_json::to_string(&page).unwrap().len();
            assert!(sent <= MOST_BYTES + 512, "{sent}");
            for line in &page.lines {
                let sent = serde_json::to_string(line).unwrap().len() + 1;
                assert!((sent..sent + 4).contains(&line.sent()), "{sent}");
            }
            given.extend(texts(&page));
            pages += 1;
            after = page.after;
            if !page.has_more {
                break;
            }
        }
        let whole = lines.iter().map(|line| line.text.split_once(' ').unwrap());
        assert_eq!(given, Vec::from_iter(whole.map(|(_, text)| text)));
        assert!(pages > 1);
    }

    #[test]
    fn a_line_longer_than_a_page_is_cut_and_marked_and_the_next_page_goes_on_after_it() {
        let long = format!("2026-12-25T19:11:56Z {}", "é\0".repeat(MOST_BYTES / 4));
        let lines = [
            line("2026-12-25T19:11:55Z one"),
            line(&long),
            line("2026-12-25T19:11:57Z last"),
        ];
        let first = page(None, 500, &lines);
        assert_eq!(
            (texts(&first), first.has_more),
            (vec!["one".to_owned()], true)
        );
        let second = page(first.after, 500, &lines);
        let [cut] = &second.lines[..] else {
            panic!("{} lines", second.lines.len());
        };
        assert!(cut.is_cut && second.has_more);
        assert!(long.contains(&cut.text));
        assert!((MOST_BYTES - 8..=MOST_BYTES).contains(&cut.sent()));
        let third = page(second.after, 500, &lines);
        assert_eq!(
            (texts(&third), third.has_more),
            (vec!["last".to_owned()], false)
        );
    }
}
