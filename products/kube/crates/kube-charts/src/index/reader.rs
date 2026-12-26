use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::io::{Cursor, Read};

use chrono::{DateTime, Utc};
use keel_kube_client::clean;
use saphyr_parser::{BufferedInput, Event, Parser, ScalarStyle};
use semver::Version;
use url::Url;

use super::feed::{Capped, Characters, Gauge, Head};
use super::{
    CHART_LIMIT, Chart, ChartVersion, DEPTH_LIMIT, DESCRIPTION_LIMIT, Error, HOME_LIMIT, Index,
    KEY_LIMIT, NAME_LIMIT, TEXT_LIMIT, TOTAL_VERSION_LIMIT, VERSION_LIMIT, json, version,
};

pub(super) fn read(input: impl Read, limit: u64) -> Result<Index, Error> {
    let gauge = Gauge::default();
    let mut input = Capped::new(input, limit);
    let outcome = Head::of(&mut input).and_then(|head| {
        let whole = Cursor::new(head.bytes).chain(input);
        if head.is_json {
            json::follow(whole, &gauge)
        } else {
            follow(Characters::new(whole, &gauge), &gauge)
        }
    });
    match gauge.fault() {
        Some(fault) => Err(fault),
        None => outcome,
    }
}

fn follow<R: Read>(characters: Characters<'_, R>, gauge: &Gauge) -> Result<Index, Error> {
    let mut reader = Reader::default();
    for event in Parser::new(BufferedInput::new(characters)) {
        let (event, span) = event.map_err(|error| Error::Syntax {
            line: error.marker().line(),
        })?;
        let line = span.start.line();
        gauge.event(line);
        reader.event(event, line)?;
    }
    reader.end()
}

#[derive(Clone, Copy)]
enum Place {
    Root,
    Entries,
    Chart,
    Release,
    Aside,
}

#[derive(Clone, Copy)]
enum Slot {
    Item,
    Key,
    Value(Field),
}

#[derive(Clone, Copy)]
enum Field {
    Entries,
    Chart,
    AppVersion,
    Created,
    Deprecated,
    Description,
    Home,
    KubeVersion,
    Version,
    Aside,
}

struct Frame {
    place: Place,
    slot: Slot,
}

#[derive(Default)]
pub(super) struct Reader {
    index: Index,
    names: HashSet<String>,
    largest: BinaryHeap<(usize, usize)>,
    held: usize,
    frames: Vec<Frame>,
    chart: Option<ChartDraft>,
    release: Option<ReleaseDraft>,
    started: bool,
    found: bool,
}

impl Reader {
    pub(super) fn end(self) -> Result<Index, Error> {
        if self.found {
            Ok(self.index)
        } else {
            Err(Error::NotAnIndex)
        }
    }

    fn event(&mut self, event: Event<'_>, line: usize) -> Result<(), Error> {
        match event {
            Event::DocumentStart(_) if self.started => Err(Error::SecondDocument { line }),
            Event::DocumentStart(_) => {
                self.started = true;
                Ok(())
            }
            Event::Scalar(_, _, 1.., _)
            | Event::SequenceStart(1.., _)
            | Event::MappingStart(1.., _)
            | Event::Alias(_) => Err(Error::Anchor { line }),
            Event::Scalar(_, _, _, Some(_))
            | Event::SequenceStart(_, Some(_))
            | Event::MappingStart(_, Some(_)) => Err(Error::Tag { line }),
            Event::Scalar(text, style, ..) => self.scalar(&text, style == ScalarStyle::Plain, line),
            Event::SequenceStart(..) => self.open(false, line),
            Event::MappingStart(..) => self.open(true, line),
            Event::SequenceEnd | Event::MappingEnd => {
                self.close();
                Ok(())
            }
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => Ok(()),
        }
    }

    fn spot(&mut self) -> Option<(Place, Slot)> {
        let frame = self.frames.last_mut()?;
        let slot = frame.slot;
        if let Slot::Value(_) = slot {
            frame.slot = Slot::Key;
        }
        Some((frame.place, slot))
    }

    pub(super) fn open(&mut self, mapping: bool, line: usize) -> Result<(), Error> {
        if self.frames.len() == DEPTH_LIMIT {
            return Err(Error::TooDeep { line });
        }
        let place = match (self.spot(), mapping) {
            (None, true) => Place::Root,
            (Some((_, Slot::Key)), _) => return Err(Error::BadKey { line }),
            (Some((_, Slot::Value(Field::Entries))), true) => Place::Entries,
            (None | Some((_, Slot::Value(Field::Entries))), false) => {
                return Err(Error::NotAnIndex);
            }
            (Some((_, Slot::Value(Field::Chart))), false) if self.chart.is_some() => Place::Chart,
            (Some((Place::Chart, Slot::Item)), true) => {
                self.release = Some(ReleaseDraft::default());
                Place::Release
            }
            (Some((Place::Chart, Slot::Item)), false) => {
                self.index.unusable.versions += 1;
                Place::Aside
            }
            _ => Place::Aside,
        };
        let slot = if mapping { Slot::Key } else { Slot::Item };
        self.frames.push(Frame { place, slot });
        Ok(())
    }

    pub(super) fn close(&mut self) {
        match self.frames.pop().map(|frame| frame.place) {
            Some(Place::Release) => self.finish_release(),
            Some(Place::Entries) => self.finish_chart(),
            _ => {}
        }
    }

    pub(super) fn scalar(&mut self, text: &str, plain: bool, line: usize) -> Result<(), Error> {
        let null = plain && matches!(text, "" | "~" | "null" | "Null" | "NULL");
        match self.spot() {
            None => return Err(Error::NotAnIndex),
            Some((place, Slot::Key)) => {
                let field = self.field(place, text, line)?;
                if let Some(frame) = self.frames.last_mut() {
                    frame.slot = Slot::Value(field);
                }
            }
            Some((_, Slot::Value(Field::Entries))) if !null => return Err(Error::NotAnIndex),
            Some((Place::Release, Slot::Value(field))) => {
                if let Some(release) = &mut self.release {
                    release.set(field, if null { "" } else { text }, line)?;
                }
            }
            Some((Place::Chart, Slot::Item)) => self.index.unusable.versions += 1,
            Some(_) => {}
        }
        Ok(())
    }

    fn field(&mut self, place: Place, text: &str, line: usize) -> Result<Field, Error> {
        if text.len() > KEY_LIMIT {
            return Err(Error::BadKey { line });
        }
        Ok(match (place, text) {
            (Place::Root, "entries") => {
                if self.found {
                    return Err(Error::RepeatedKey { line });
                }
                self.found = true;
                Field::Entries
            }
            (Place::Entries, name) => {
                self.finish_chart();
                self.start_chart(name, line)?;
                Field::Chart
            }
            (Place::Release, "appVersion") => Field::AppVersion,
            (Place::Release, "created") => Field::Created,
            (Place::Release, "deprecated") => Field::Deprecated,
            (Place::Release, "description") => Field::Description,
            (Place::Release, "home") => Field::Home,
            (Place::Release, "kubeVersion") => Field::KubeVersion,
            (Place::Release, "version") => Field::Version,
            _ => Field::Aside,
        })
    }

    fn start_chart(&mut self, name: &str, line: usize) -> Result<(), Error> {
        if self.names.contains(name) {
            return Err(Error::RepeatedKey { line });
        }
        if !is_name(name) {
            self.index.unusable.charts += 1;
        } else if self.index.charts.len() == CHART_LIMIT {
            self.index.over_limit.charts += 1;
        } else {
            self.chart = Some(ChartDraft::new(name));
        }
        Ok(())
    }

    fn finish_release(&mut self) {
        let (Some(chart), Some(release)) = (&mut self.chart, self.release.take()) else {
            return;
        };
        match chart.add(release) {
            Added::Kept => self.make_room(),
            Added::OverLimit => self.index.over_limit.versions += 1,
            Added::Unusable => self.index.unusable.versions += 1,
        }
    }

    fn make_room(&mut self) {
        let open = self.chart.as_ref().map_or(0, |chart| chart.versions.len());
        if self.held + open <= TOTAL_VERSION_LIMIT {
            return;
        }
        match self.largest.peek_mut() {
            Some(mut top) if top.0 > open => {
                drop_oldest(&mut self.index.charts[top.1]);
                top.0 -= 1;
                self.held -= 1;
            }
            _ => {
                if let Some(chart) = &mut self.chart {
                    chart.versions.pop_first();
                    chart.cut = true;
                }
            }
        }
        self.index.over_limit.versions += 1;
    }

    fn finish_chart(&mut self) {
        let Some(chart) = self.chart.take() else {
            return;
        };
        match chart.finish() {
            Some(chart) => {
                self.names.insert(chart.name.clone());
                self.held += chart.versions.len();
                self.largest
                    .push((chart.versions.len(), self.index.charts.len()));
                self.index.charts.push(chart);
            }
            None => self.index.unusable.charts += 1,
        }
    }
}

fn drop_oldest(chart: &mut Chart) {
    chart.versions_cut = true;
    let newest_is_last = chart
        .versions
        .last()
        .is_some_and(|last| last.version == chart.version);
    if !newest_is_last {
        chart.versions.pop();
    } else if chart.versions.len() > 1 {
        chart.versions.swap_remove(chart.versions.len() - 2);
    }
    if chart.versions.len() * 2 <= chart.versions.capacity() {
        chart.versions.shrink_to_fit();
    }
}

fn is_name(text: &str) -> bool {
    text.starts_with(|sign: char| sign.is_ascii_alphanumeric())
        && text.len() <= NAME_LIMIT
        && text
            .bytes()
            .all(|sign| sign.is_ascii_alphanumeric() || matches!(sign, b'-' | b'_' | b'.'))
}

#[derive(Default)]
struct ReleaseDraft {
    app_version: Option<String>,
    created: Option<String>,
    deprecated: Option<String>,
    description: Option<String>,
    home: Option<String>,
    kube_version: Option<String>,
    version: Option<String>,
}

impl ReleaseDraft {
    fn set(&mut self, field: Field, text: &str, line: usize) -> Result<(), Error> {
        let (kept, text) = match field {
            Field::AppVersion => (&mut self.app_version, clean(text, TEXT_LIMIT)),
            Field::Created => (&mut self.created, clean(text, TEXT_LIMIT)),
            Field::Deprecated => (&mut self.deprecated, clean(text, TEXT_LIMIT)),
            Field::Description => (&mut self.description, clean(text, DESCRIPTION_LIMIT)),
            Field::Home => (&mut self.home, home(text).unwrap_or_default()),
            Field::KubeVersion => (&mut self.kube_version, clean(text, TEXT_LIMIT)),
            Field::Version => (&mut self.version, exact(text)),
            Field::Entries | Field::Chart | Field::Aside => return Ok(()),
        };
        if kept.replace(text).is_some() {
            return Err(Error::RepeatedKey { line });
        }
        Ok(())
    }
}

fn exact(text: &str) -> String {
    if text.len() > TEXT_LIMIT {
        String::new()
    } else {
        text.to_owned()
    }
}

fn home(text: &str) -> Option<String> {
    if text.len() > HOME_LIMIT {
        return None;
    }
    let address = Url::parse(text).ok()?;
    let open = address.scheme() == "https"
        && address.username().is_empty()
        && address.password().is_none()
        && address.as_str().len() <= HOME_LIMIT;
    open.then(|| address.into())
}

fn filled(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|moment| moment.to_utc())
}

enum Added {
    Kept,
    OverLimit,
    Unusable,
}

struct Newest {
    rank: (bool, Version, String),
    description: Option<String>,
    home: Option<String>,
    kube_version: Option<String>,
    deprecated: bool,
    entry: ChartVersion,
}

struct ChartDraft {
    name: String,
    newest: Option<Newest>,
    versions: BTreeMap<(Version, String), ChartVersion>,
    cut: bool,
}

impl ChartDraft {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            newest: None,
            versions: BTreeMap::new(),
            cut: false,
        }
    }

    fn add(&mut self, release: ReleaseDraft) -> Added {
        let text = release.version.unwrap_or_default();
        let Some(version) = version::parse(&text) else {
            return Added::Unusable;
        };
        let place = (version.clone(), text.clone());
        if self.versions.contains_key(&place) {
            return Added::Unusable;
        }
        let entry = ChartVersion {
            version: text.clone(),
            app_version: filled(release.app_version),
            created_at: release.created.as_deref().and_then(moment),
        };
        let rank = (version.pre.is_empty(), version, text);
        if self.newest.as_ref().is_none_or(|known| known.rank < rank) {
            self.newest = Some(Newest {
                rank,
                description: filled(release.description),
                home: filled(release.home),
                kube_version: filled(release.kube_version),
                deprecated: release
                    .deprecated
                    .is_some_and(|text| text.eq_ignore_ascii_case("true")),
                entry: entry.clone(),
            });
        }
        self.versions.insert(place, entry);
        if self.versions.len() > VERSION_LIMIT {
            self.versions.pop_first();
            self.cut = true;
            return Added::OverLimit;
        }
        Added::Kept
    }

    fn finish(self) -> Option<Chart> {
        let newest = self.newest?;
        let mut versions: Vec<_> = self.versions.into_values().rev().collect();
        if !versions
            .iter()
            .any(|kept| kept.version == newest.entry.version)
        {
            versions.pop();
            versions.push(newest.entry.clone());
        }
        Some(Chart {
            name: self.name,
            version: newest.entry.version,
            app_version: newest.entry.app_version,
            description: newest.description,
            home: newest.home,
            kube_version: newest.kube_version,
            deprecated: newest.deprecated,
            versions,
            versions_cut: self.cut,
        })
    }
}
