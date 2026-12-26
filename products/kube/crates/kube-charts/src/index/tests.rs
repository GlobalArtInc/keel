use std::io::{self, Cursor, Read, Write};

use flate2::Compression;
use flate2::write::GzEncoder;

use super::reader;
use super::{
    CHART_LIMIT, DESCRIPTION_LIMIT, Error, HELD_LIMIT, Index, LeftOut, TOTAL_VERSION_LIMIT,
    VALUE_LIMIT, VERSION_LIMIT, newer, newest, of_tags, read, unpack,
};
use crate::index::feed::unpack_within;

const ORDINARY: &str = r#"apiVersion: v1
entries:
  checkout:
    - apiVersion: v2
      appVersion: 1.10
      annotations:
        version: 9.9.9
      created: "2026-01-02T03:04:05.123456789Z"
      dependencies:
        - name: redis
          version: 1.x.x
      deprecated: true
      description: |
        Takes orders
        and payments
      home: https://example.com/checkout
      kubeVersion: ">=1.31.0-0"
      name: checkout
      urls: [checkout-1.10.0.tgz]
      version: v1.10.0
    - version: 2.0.0-rc.1
      description: A preview
    - version: v1.9.0
      appVersion: null
  shop:
    - version: 0.1.0-beta.2
    - version: 0.1.0-beta.10
generated: "2026-01-02T03:04:05Z"
"#;

fn of(text: &str) -> Result<Index, Error> {
    read(text.as_bytes())
}

fn packed(text: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(text).unwrap();
    encoder.finish().unwrap()
}

fn drained(input: impl Read) -> Result<u64, Error> {
    Ok(io::copy(&mut unpack(input)?, &mut io::sink())?)
}

struct Generated<I> {
    parts: I,
    part: Cursor<String>,
    sent: usize,
}

impl<I: Iterator<Item = String>> Read for Generated<I> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let got = self.part.read(into)?;
            if got > 0 || into.is_empty() {
                self.sent += got;
                return Ok(got);
            }
            match self.parts.next() {
                Some(part) => self.part = Cursor::new(part),
                None => return Ok(0),
            }
        }
    }
}

fn generated(charts: usize, versions: usize) -> Generated<impl Iterator<Item = String>> {
    let notes = "a line of notes long enough to look real\\n".repeat(30);
    let parts = (0..charts).flat_map(move |chart| {
        let notes = notes.clone();
        std::iter::once(format!("  chart-{chart}:\n")).chain((0..versions).map(move |minor| {
            format!(
                "  - annotations:\n      notes: \"{notes}\"\n    appVersion: 1.{minor}.0\n    \
                 created: \"2026-01-02T03:04:05Z\"\n    description: Chart {chart}\n    \
                 version: 1.{minor}.0\n"
            )
        }))
    });
    Generated {
        parts: std::iter::once("apiVersion: v1\nentries:\n".to_owned()).chain(parts),
        part: Cursor::new(String::new()),
        sent: 0,
    }
}

#[test]
fn an_ordinary_index_gives_its_charts() {
    let index = of(ORDINARY).unwrap();
    assert_eq!(index.over_limit, LeftOut::default());
    assert_eq!(index.unusable, LeftOut::default());
    let [checkout, shop] = &index.charts[..] else {
        panic!("{:?}", index.charts);
    };
    assert_eq!(checkout.name, "checkout");
    assert_eq!(checkout.version, "v1.10.0");
    assert_eq!(checkout.app_version.as_deref(), Some("1.10"));
    assert_eq!(
        checkout.description.as_deref(),
        Some("Takes orders and payments")
    );
    assert_eq!(
        checkout.home.as_deref(),
        Some("https://example.com/checkout")
    );
    assert_eq!(checkout.kube_version.as_deref(), Some(">=1.31.0-0"));
    assert!(checkout.deprecated);
    let versions: Vec<_> = checkout
        .versions
        .iter()
        .map(|entry| {
            (
                entry.version.as_str(),
                entry.app_version.as_deref(),
                entry.created_at.map(|at| at.timestamp()),
            )
        })
        .collect();
    assert_eq!(
        versions,
        [
            ("2.0.0-rc.1", None, None),
            ("v1.10.0", Some("1.10"), Some(1_767_323_045)),
            ("v1.9.0", None, None),
        ]
    );
    assert_eq!(shop.version, "0.1.0-beta.10");
    assert!(!shop.deprecated);
}

#[test]
fn the_json_form_and_an_empty_index_are_read() {
    let index = of(r#"{"apiVersion":"v1","entries":{"shop":[{"version":"1.0.0"}]}}"#).unwrap();
    assert_eq!(index.charts[0].version, "1.0.0");
    assert_eq!(of("entries: {}\n"), Ok(Index::default()));
    assert_eq!(of("entries:\n"), Ok(Index::default()));
}

#[test]
fn what_an_index_may_not_hold_is_refused() {
    let deep = format!("entries: {}{}", "[".repeat(40), "]".repeat(40));
    let nested = format!("other: {}{}", "[".repeat(40), "]".repeat(40));
    let key = format!("? {}\n: 1\nentries: {{}}\n", "k".repeat(1100));
    for (text, expected) in [
        ("", Error::NotAnIndex),
        ("just text", Error::NotAnIndex),
        ("- entries", Error::NotAnIndex),
        ("apiVersion: v1\n", Error::NotAnIndex),
        ("entries: text\n", Error::NotAnIndex),
        (deep.as_str(), Error::NotAnIndex),
        (nested.as_str(), Error::TooDeep { line: 1 }),
        (key.as_str(), Error::BadKey { line: 1 }),
        ("a: 1\n[a]: 1\n", Error::BadKey { line: 2 }),
        ("a: &x 1\nb: *x\nentries: {}\n", Error::Anchor { line: 1 }),
        ("a: &x {}\nentries: {}\n", Error::Anchor { line: 1 }),
        ("a: *x\nentries: {}\n", Error::Syntax { line: 1 }),
        ("a: !!str 1\nentries: {}\n", Error::Tag { line: 1 }),
        (
            "entries: {}\n---\nentries: {}\n",
            Error::SecondDocument { line: 2 },
        ),
        ("entries: {}\nentries: {}\n", Error::RepeatedKey { line: 2 }),
        (
            "entries:\n  a: [{version: 1.0.0}]\n  a: [{version: 1.0.0}]\n",
            Error::RepeatedKey { line: 3 },
        ),
        (
            "entries:\n  a:\n  - version: 1.0.0\n    version: 2.0.0\n",
            Error::RepeatedKey { line: 4 },
        ),
        ("entries: {}\nmore: \"\n", Error::Syntax { line: 3 }),
    ] {
        let found = of(text);
        match expected {
            Error::Syntax { .. } => assert!(
                matches!(found, Err(Error::Syntax { .. })),
                "{text}: {found:?}"
            ),
            _ => assert_eq!(found, Err(expected), "{text}"),
        }
    }
}

#[test]
fn bytes_that_are_not_text_are_refused() {
    assert_eq!(read(&b"entries: \xff\n"[..]), Err(Error::NotText));
    assert_eq!(read(&b"entries: {} # \xd0"[..]), Err(Error::NotText));
    let split = "entries: {shop: [{version: 1.0.0, description: Лавка}]}";
    let bytes = split.bytes().map(|byte| Cursor::new([byte]));
    let index = read(OneByOne(bytes)).unwrap();
    assert_eq!(index.charts[0].description.as_deref(), Some("Лавка"));
}

struct OneByOne<I>(I);

impl<I: Iterator<Item = Cursor<[u8; 1]>>> Read for OneByOne<I> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.0.next().map_or(Ok(0), |mut byte| byte.read(into))
    }
}

#[test]
fn a_value_or_a_bracketed_list_without_an_end_is_refused() {
    for text in [
        format!("a: {}\n", "x".repeat(HELD_LIMIT + 64)),
        format!("# {}\n", "x".repeat(HELD_LIMIT + 64)),
        format!("[{}]\n", "a,".repeat(VALUE_LIMIT)),
        format!("{{\"a\": {}}}", "1".repeat(2 * VALUE_LIMIT)),
    ] {
        assert!(matches!(of(&text), Err(Error::TooLong { .. })));
    }
}

#[test]
fn a_long_annotation_is_dropped_and_its_chart_stays() {
    let long = "a: [b], ".repeat(VALUE_LIMIT / 7);
    assert!(long.len() > VALUE_LIMIT);
    for notes in [
        format!("\"{long}\""),
        format!("'{long}'"),
        format!("|\n        {long}\n        the end"),
    ] {
        let index = of(&format!(
            "entries:\n  shop:\n  - annotations:\n      notes: {notes}\n    version: 1.0.0\n  \
             late:\n  - version: 2.0.0\n"
        ))
        .unwrap();
        assert_eq!(index.charts.len(), 2);
        assert_eq!(index.charts[0].version, "1.0.0");
    }
}

#[test]
fn a_large_json_index_is_read_as_a_stream_within_the_same_limits() {
    let long = "\\ud83d\\ude00\\n\\\"Лавка\\u0041".repeat(VALUE_LIMIT / 16);
    let mut versions = format!(
        "{{\"annotations\":{{\"notes\":\"{long}\"}},\"description\":\"{long}\",\"version\":\"9.0.0\"}}"
    );
    for minor in 0..=VERSION_LIMIT {
        versions.push_str(&format!(
            ",\n{{\"annotations\":{{\"notes\":\"{}\"}},\"appVersion\":{minor},\"deprecated\":true,\
             \"home\":null,\"version\":\"1.{minor}.0\"}}",
            "n".repeat(300)
        ));
    }
    let text = format!(
        "\u{feff} \n{{\"apiVersion\":\"v1\",\"entries\":{{\"shop\":[{versions}],\"late\":[]}},\"more\":[1.5]}}\n"
    );
    let index = of(&text).unwrap();
    let [shop] = &index.charts[..] else {
        panic!("{:?}", index.charts.len());
    };
    assert_eq!(shop.version, "9.0.0");
    let description = shop.description.as_deref().unwrap();
    assert!(description.starts_with("😀 \"ЛавкаA😀"), "{description}");
    assert_eq!(description.chars().count(), DESCRIPTION_LIMIT);
    assert_eq!(shop.versions.len(), VERSION_LIMIT);
    assert_eq!(shop.versions[1].app_version.as_deref(), Some("1000"));
    assert!(shop.versions_cut);
    assert_eq!(index.over_limit.versions, 2);
    assert_eq!(index.unusable.charts, 1);
}

#[test]
fn what_a_json_index_may_not_hold_is_refused() {
    let nested = format!("{{\"a\":{}{}}}", "[".repeat(40), "]".repeat(40));
    let key = format!("{{\"{}\":1}}", "k".repeat(1100));
    for (text, expected) in [
        (nested.as_str(), Error::TooDeep { line: 1 }),
        (key.as_str(), Error::BadKey { line: 1 }),
        ("{\"apiVersion\":\"v1\"}", Error::NotAnIndex),
        ("{\"entries\":[]}", Error::NotAnIndex),
        (
            "{\"entries\":{},\n\"entries\":{}}",
            Error::RepeatedKey { line: 2 },
        ),
        ("{\"entries\":{}", Error::Syntax { line: 1 }),
        ("{\"entries\":{}} x", Error::Syntax { line: 1 }),
    ] {
        assert_eq!(of(text), Err(expected), "{text}");
    }
}

#[test]
fn charts_and_versions_that_cannot_be_used_are_counted() {
    let long = "n".repeat(251);
    let index = of(&format!(
        "entries:\n  shop:\n  - version: 1.0.0\n  - version: 1.0.0\n  - version: '1.0'\n  \
         - version: [1]\n  - text\n  - []\n  - name: shop\n  bad name:\n  - version: 1.0.0\n  \
         --option:\n  - version: 1.0.0\n  {long}:\n  - version: 1.0.0\n  empty: []\n  none:\n  map: {{}}\n"
    ))
    .unwrap();
    assert_eq!(index.charts.len(), 1);
    assert_eq!(index.charts[0].versions.len(), 1);
    assert_eq!(
        index.unusable,
        LeftOut {
            charts: 6,
            versions: 6
        }
    );
    assert_eq!(index.over_limit, LeftOut::default());
}

#[test]
fn what_does_not_fit_is_left_out_and_counted() {
    let mut text = "entries:\n".to_owned();
    for chart in 0..CHART_LIMIT + 3 {
        text.push_str(&format!("  chart-{chart}:\n  - version: 1.0.0\n"));
    }
    let index = of(&text).unwrap();
    assert_eq!(index.charts.len(), CHART_LIMIT);
    assert_eq!(index.over_limit.charts, 3);
    assert_eq!(index.over_limit.versions, 0);
    assert!(index.charts.iter().all(|chart| !chart.versions_cut));

    let mut text = "entries:\n  shop:\n".to_owned();
    for minor in 0..VERSION_LIMIT + 2 {
        text.push_str(&format!("  - version: 1.{minor}.0\n"));
    }
    let index = of(&text).unwrap();
    let versions = &index.charts[0].versions;
    assert!(index.charts[0].versions_cut);
    assert_eq!(index.over_limit.versions, 2);
    assert_eq!(versions.len(), VERSION_LIMIT);
    assert_eq!(versions[0].version, "1.1001.0");
    assert_eq!(versions[VERSION_LIMIT - 1].version, "1.2.0");
}

#[test]
fn a_release_stays_the_newest_among_too_many_previews() {
    let mut text = "entries:\n  shop:\n  - version: 1.0.0\n    description: Stable\n".to_owned();
    for build in 0..VERSION_LIMIT {
        text.push_str(&format!("  - version: 2.0.0-dev.{build}\n"));
    }
    let index = of(&text).unwrap();
    let shop = &index.charts[0];
    assert_eq!(shop.version, "1.0.0");
    assert_eq!(shop.description.as_deref(), Some("Stable"));
    assert_eq!(shop.versions.len(), VERSION_LIMIT);
    assert_eq!(shop.versions[VERSION_LIMIT - 1].version, "1.0.0");
    assert_eq!(index.over_limit.versions, 1);
}

#[test]
fn the_total_of_versions_is_shared_and_no_chart_loses_its_newest() {
    let large = TOTAL_VERSION_LIMIT / VERSION_LIMIT;
    let small = "  - version: 1.0.0\n  - version: 0.2.0\n  - version: 0.1.0\n";
    let previews: String = (1..VERSION_LIMIT)
        .map(|build| format!("  - version: 2.0.0-dev.{build}\n"))
        .collect();
    let mut text = format!("entries:\n  early:\n{small}");
    for chart in 0..large {
        text.push_str(&format!("  large-{chart}:\n  - version: 1.0.0\n{previews}"));
    }
    text.push_str(&format!("  late:\n{small}"));

    let index = of(&text).unwrap();
    let counts: Vec<_> = index
        .charts
        .iter()
        .map(|chart| chart.versions.len())
        .collect();
    assert_eq!(index.over_limit.versions, 6);
    assert_eq!(counts.iter().sum::<usize>(), TOTAL_VERSION_LIMIT);
    assert_eq!((counts[0], counts[large + 1]), (3, 3));
    assert!(counts[1..=large].iter().all(|count| *count >= 999));
    for (chart, count) in index.charts.iter().zip(&counts) {
        let is_cut = *count > 3 && *count < VERSION_LIMIT;
        assert_eq!(chart.versions_cut, is_cut, "{}", chart.name);
    }
    for chart in &index.charts {
        assert_eq!(chart.version, "1.0.0");
        assert!(chart.versions.iter().any(|entry| entry.version == "1.0.0"));
    }
}

#[test]
fn foreign_text_is_cleaned_and_cut() {
    let long = "d".repeat(DESCRIPTION_LIMIT + 1);
    let index = of(&format!(
        "entries:\n  a:\n  - version: 1.0.0\n    description: \"a\\u202eb\\tc\"\n  b:\n  \
         - version: 1.0.0\n    description: {long}\n"
    ))
    .unwrap();
    assert_eq!(index.charts[0].description.as_deref(), Some("ab c"));
    assert_eq!(
        index.charts[1].description.as_deref(),
        Some(&long[..DESCRIPTION_LIMIT])
    );
}

#[test]
fn a_home_is_https_without_a_login() {
    for (home, expected) in [
        (
            "https://example.com/a?b=c",
            Some("https://example.com/a?b=c"),
        ),
        ("http://example.com/", None),
        ("javascript:alert(1)", None),
        ("https://user@example.com/", None),
        ("https://user:word@example.com/", None),
        ("example.com", None),
        ("", None),
    ] {
        let index = of(&format!(
            "entries:\n  a:\n  - version: 1.0.0\n    home: '{home}'\n"
        ))
        .unwrap();
        assert_eq!(index.charts[0].home.as_deref(), expected, "{home}");
    }
}

#[test]
fn an_index_over_the_limit_is_refused() {
    let text = "entries: {}\n";
    let size = text.len() as u64;
    assert_eq!(reader::read(text.as_bytes(), size), Ok(Index::default()));
    assert_eq!(
        reader::read(text.as_bytes(), size - 1),
        Err(Error::TooLarge)
    );
    assert_eq!(drained(io::repeat(b' ')), Err(Error::TooLarge));
}

#[test]
fn a_compressed_index_is_unpacked_and_a_plain_one_passes() {
    for bytes in [ORDINARY.as_bytes().to_vec(), packed(ORDINARY.as_bytes())] {
        let index = read(unpack(&bytes[..]).unwrap()).unwrap();
        assert_eq!(index, of(ORDINARY).unwrap());
    }
    assert_eq!(drained(&b""[..]), Ok(0));
    assert_eq!(drained(&b"a"[..]), Ok(1));
}

#[test]
fn a_compressed_bomb_and_a_damaged_stream_are_refused() {
    let limit = 64 * 1024;
    let bomb = packed(" ".repeat(1024 * 1024).as_bytes());
    assert!((bomb.len() as u64) < limit);
    let input = unpack_within(&bomb[..], limit).unwrap();
    assert_eq!(read(input), Err(Error::TooLarge));

    let whole = packed(ORDINARY.as_bytes());
    let cut = &whole[..whole.len() - 4];
    assert_eq!(drained(cut), Err(Error::Damaged));
    let trailing = [&whole[..], b"more bytes after the end"].concat();
    assert_eq!(drained(&trailing[..]), Err(Error::Damaged));
}

#[test]
fn a_broken_connection_is_told_from_a_damaged_index() {
    struct Reset;
    impl Read for Reset {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::ConnectionReset.into())
        }
    }
    let input = (&b"entries: {}\n"[..]).chain(Reset);
    assert_eq!(
        read(input),
        Err(Error::Unread(io::ErrorKind::ConnectionReset))
    );
}

#[test]
fn a_newer_version_is_offered() {
    for (candidate, installed, expected) in [
        ("1.10.0", "1.9.0", true),
        ("v1.10.0", "1.9.0", true),
        ("1.9.0", "v1.9.0", false),
        ("1.8.0", "1.9.0", false),
        ("1.9.0+2", "1.9.0+1", false),
        ("2.0.0-rc.1", "1.9.0", false),
        ("2.0.0-rc.2", "2.0.0-rc.1", true),
        ("2.0.0", "2.0.0-rc.1", true),
        ("2", "1.9.0", false),
        ("2.0.0", "latest", false),
    ] {
        assert_eq!(
            newer(candidate, installed),
            expected,
            "{candidate} over {installed}"
        );
    }
}

fn tags(tags: &[&str]) -> Vec<String> {
    tags.iter().map(|tag| (*tag).to_owned()).collect()
}

#[test]
fn the_tags_of_a_registry_are_the_versions_of_its_chart() {
    let kept = tags(&[
        "1.9.0",
        "sha256-0a.sig",
        "1.10.0_build.2",
        "2.0.0-rc.1",
        "latest",
        "v1.8.0",
        "1.9.0",
    ]);
    assert_eq!(newest(&kept), Some("1.10.0_build.2"));
    let config = r#"{ "name": "shop", "version": "7.7.7", "appVersion": "v3", "deprecated": true,
        "description": "Takes\u0007 orders", "home": "http://shop.example.com",
        "kubeVersion": ">=1.31.0-0", "maintainers": [{ "name": "a" }] }"#;
    let index = of_tags(&kept, config.as_bytes()).unwrap();
    assert_eq!(index.charts.len(), 1);
    let chart = &index.charts[0];
    let versions: Vec<&str> = chart
        .versions
        .iter()
        .map(|kept| kept.version.as_str())
        .collect();
    assert_eq!(
        versions,
        ["2.0.0-rc.1", "1.10.0+build.2", "1.9.0", "v1.8.0"]
    );
    assert_eq!(chart.name, "shop");
    assert_eq!(chart.version, "1.10.0+build.2");
    assert_eq!(chart.app_version.as_deref(), Some("v3"));
    assert_eq!(chart.kube_version.as_deref(), Some(">=1.31.0-0"));
    assert_eq!(chart.home, None);
    assert!(chart.deprecated);
    let described = chart.description.as_deref().unwrap();
    assert!(!described.contains('\u{7}'), "{described:?}");
    assert!(chart.versions[0].app_version.is_none());
}

#[test]
fn a_registry_keeps_the_newest_thousand_versions_and_only_of_a_chart() {
    let many: Vec<String> = (0..=VERSION_LIMIT)
        .map(|minor| format!("1.{minor}.0"))
        .collect();
    let index = of_tags(&many, br#"{ "name": "shop" }"#).unwrap();
    assert_eq!(index.over_limit.versions, 1);
    assert_eq!(index.charts[0].versions.len(), VERSION_LIMIT);
    assert!(index.charts[0].versions_cut);
    assert_eq!(newest(&tags(&["latest", "1.0"])), None);
    let one = tags(&["1.0.0"]);
    for config in ["", "[]", "{}", r#"{ "name": "--set" }"#, r#"{ "name": 1 }"#] {
        assert_eq!(
            of_tags(&one, config.as_bytes()),
            Err(Error::NotAChart),
            "{config}"
        );
    }
    let unversioned = of_tags(&tags(&["latest"]), br#"{ "name": "shop" }"#);
    assert_eq!(unversioned, Err(Error::NotAChart));
}

#[test]
fn a_generated_index_is_read_as_a_stream() {
    let mut input = generated(10, 50);
    let index = read(&mut input).unwrap();
    assert!(input.sent > 500_000);
    assert_eq!(index.charts.len(), 10);
    assert_eq!(index.charts[9].version, "1.49.0");
}

#[test]
#[ignore = "takes long without optimisation; run it with --release"]
fn thirty_megabytes_are_read_as_a_stream_too_slow_without_optimisation() {
    let mut input = generated(150, 150);
    let index = read(&mut input).unwrap();
    assert!(input.sent > 30_000_000, "{}", input.sent);
    assert_eq!(index.charts.len(), 150);
    assert_eq!(index.over_limit, LeftOut::default());
    assert!(index.charts.iter().all(|chart| chart.versions.len() == 150));
}
