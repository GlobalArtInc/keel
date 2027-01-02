mod master;
mod normalise;
mod pdns;

#[cfg(all(test, feature = "fuzz"))]
mod fuzz;

use std::collections::BTreeMap;

use serde::Serialize;

pub use pdns::PdnsRow;

pub const TTL_MIN: u32 = 60;
pub const TTL_MAX: u32 = 604_800;
pub const TTL_DEFAULT: u32 = 3_600;
pub const REFRESH_MIN: u32 = 60;
pub const REFRESH_MAX: u32 = 2_419_200;
pub const REFRESH_DEFAULT: u32 = 10_800;
pub const RETRY_MIN: u32 = 60;
pub const RETRY_MAX: u32 = 2_419_200;
pub const RETRY_DEFAULT: u32 = 3_600;
pub const EXPIRE_MIN: u32 = 3_600;
pub const EXPIRE_MAX: u32 = 4_838_400;
pub const EXPIRE_DEFAULT: u32 = 604_800;
pub const MINIMUM_MIN: u32 = 60;
pub const MINIMUM_MAX: u32 = 86_400;
pub const MINIMUM_DEFAULT: u32 = 3_600;
pub const ZONE_NAME_MIN: usize = 3;
pub const OWNER_MAX: usize = 253;
pub const LABEL_MAX: usize = 63;
pub const VALUE_MAX: usize = 4_000;
pub const FILE_MAX: usize = 16 * 1024 * 1024;
pub const LINE_MAX: usize = 64 * 1024;
pub const RECORDS_MAX: usize = 65_536;
pub const NESTING_MAX: usize = 1;
pub const TOKENS_MAX: usize = VALUE_MAX.div_ceil(3) + 4;
pub const CONTENT_MAX: usize = 4 * VALUE_MAX;
pub const PROBLEMS_MAX: usize = 1_000;
pub const ZONE_PROBLEMS: usize = 16;
pub const DISPLAY_MAX: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Blocker,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub key: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RecordKind {
    A,
    Aaaa,
    Cname,
    Mx,
    Txt,
    Ns,
    Srv,
    Caa,
}

impl RecordKind {
    pub const ALL: [RecordKind; 8] = [
        RecordKind::A,
        RecordKind::Aaaa,
        RecordKind::Cname,
        RecordKind::Mx,
        RecordKind::Txt,
        RecordKind::Ns,
        RecordKind::Srv,
        RecordKind::Caa,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            RecordKind::A => "A",
            RecordKind::Aaaa => "AAAA",
            RecordKind::Cname => "CNAME",
            RecordKind::Mx => "MX",
            RecordKind::Txt => "TXT",
            RecordKind::Ns => "NS",
            RecordKind::Srv => "SRV",
            RecordKind::Caa => "CAA",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannedRecord {
    pub name: String,
    pub kind: RecordKind,
    pub value: String,
    pub ttl: u32,
    pub priority: Option<u16>,
    pub weight: Option<u16>,
    pub port: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Soa {
    pub refresh: u32,
    pub retry: u32,
    pub expire: u32,
    pub minimum: u32,
}

impl Default for Soa {
    fn default() -> Self {
        Self {
            refresh: REFRESH_DEFAULT,
            retry: RETRY_DEFAULT,
            expire: EXPIRE_DEFAULT,
            minimum: MINIMUM_DEFAULT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedZone {
    pub name: String,
    pub unicode: String,
    pub soa: Soa,
    pub records: Vec<PlannedRecord>,
    pub problems: Vec<Problem>,
    pub serial: Option<u32>,
    pub nameservers: Vec<String>,
    pub largest_ttl: Option<u32>,
}

impl PlannedZone {
    pub fn blocked(&self) -> bool {
        self.problems
            .iter()
            .any(|problem| problem.severity == Severity::Blocker)
    }
}

pub fn names(zone: &str) -> Option<(String, String)> {
    normalise::zone_name(zone).map(normalise::ZoneName::into_names)
}

pub fn from_master(zone: &str, file: &[u8]) -> PlannedZone {
    let Some(name) = normalise::zone_name(zone) else {
        return normalise::refused(zone);
    };
    let origin = name.origin();
    let mut planner = normalise::Planner::new(name);
    master::parse(&origin, file, &mut planner);
    planner.finish()
}

pub fn from_pdns(zone: &str, rows: &[PdnsRow]) -> PlannedZone {
    from_pdns_rows(zone, rows)
}

pub fn from_pdns_rows<R: std::borrow::Borrow<PdnsRow>>(
    zone: &str,
    rows: impl IntoIterator<Item = R>,
) -> PlannedZone {
    let Some(name) = normalise::zone_name(zone) else {
        return normalise::refused(zone);
    };
    let mut planner = normalise::Planner::new(name);
    pdns::sources(rows, &mut planner);
    planner.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOA: &str =
        "@ IN SOA ns1.example.org. hostmaster.example.org. ( 2024010101 7200 3600 1209600 300 )\n";

    fn zone(body: &str) -> PlannedZone {
        from_master("example.org", format!("$TTL 3600\n{SOA}{body}").as_bytes())
    }

    fn record(name: &str, kind: RecordKind, value: &str) -> PlannedRecord {
        PlannedRecord {
            name: name.to_owned(),
            kind,
            value: value.to_owned(),
            ttl: 3_600,
            priority: None,
            weight: None,
            port: None,
        }
    }

    fn with(
        record: PlannedRecord,
        priority: u16,
        weight: Option<u16>,
        port: Option<u16>,
    ) -> PlannedRecord {
        PlannedRecord {
            priority: Some(priority),
            weight,
            port,
            ..record
        }
    }

    fn found(zone: &PlannedZone, key: &str) -> Vec<(Severity, Vec<(&'static str, String)>)> {
        zone.problems
            .iter()
            .filter(|problem| problem.key == key)
            .map(|problem| {
                (
                    problem.severity,
                    problem
                        .params
                        .iter()
                        .map(|(name, value)| (*name, value.clone()))
                        .collect(),
                )
            })
            .collect()
    }

    fn params(pairs: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        let mut list: Vec<_> = pairs
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect();
        list.sort();
        list
    }

    fn row(name: &str, kind: &str, content: &str, prio: Option<i64>) -> PdnsRow {
        PdnsRow {
            name: name.to_owned(),
            kind: kind.to_owned(),
            content: content.to_owned(),
            ttl: Some(3_600),
            prio,
            disabled: false,
        }
    }

    #[test]
    fn apex_ns_and_soa_are_replaced_and_delegations_kept() {
        let planned = zone(
            "@ NS ns1\n@ NS ns2.example.net.\nns1 A 192.0.2.1\nsub NS ns1.sub\nns1.sub A 192.0.2.53\n",
        );
        assert_eq!(
            planned.records,
            [
                record("ns1", RecordKind::A, "192.0.2.1"),
                record("ns1.sub", RecordKind::A, "192.0.2.53"),
                record("sub", RecordKind::Ns, "ns1.sub.example.org"),
            ]
        );
        assert_eq!(planned.nameservers, ["ns1.example.org", "ns2.example.net"]);
        assert_eq!(planned.serial, Some(2_024_010_101));
        assert_eq!(
            planned.soa,
            Soa {
                refresh: 7_200,
                retry: 3_600,
                expire: 1_209_600,
                minimum: 300
            }
        );
        assert!(found(&planned, "apex_ns_replaced").is_empty());
        assert_eq!(
            found(&planned, "soa_replaced"),
            [(
                Severity::Info,
                params(&[
                    ("primary", "ns1.example.org"),
                    ("hostmaster", "hostmaster.example.org"),
                    ("serial", "2024010101")
                ])
            )]
        );
        assert!(!planned.blocked());
    }

    #[test]
    fn relative_and_absolute_targets_lose_the_origin() {
        let planned = zone(
            "www CNAME web\nweb.example.org. A 192.0.2.10\nftp CNAME files.example.net.\n$ORIGIN sub.example.org.\napi CNAME @\n",
        );
        assert_eq!(
            planned.records,
            [
                record("api.sub", RecordKind::Cname, "sub.example.org"),
                record("ftp", RecordKind::Cname, "files.example.net"),
                record("web", RecordKind::A, "192.0.2.10"),
                record("www", RecordKind::Cname, "web.example.org"),
            ]
        );
    }

    #[test]
    fn unsupported_types_are_listed_with_their_values() {
        let planned = zone(
            "@ PTR host.example.org.\n_25._tcp.mail TLSA 3 1 1 ABCDEF\n@ HINFO \"PC\" \"Unix\"\n",
        );
        assert!(planned.records.is_empty());
        assert_eq!(
            found(&planned, "record_type_unsupported"),
            [
                (
                    Severity::Warning,
                    params(&[
                        ("name", "@"),
                        ("type", "PTR"),
                        ("value", "host.example.org."),
                        ("line", "3")
                    ])
                ),
                (
                    Severity::Warning,
                    params(&[
                        ("name", "_25._tcp.mail"),
                        ("type", "TLSA"),
                        ("value", "3 1 1 ABCDEF"),
                        ("line", "4")
                    ])
                ),
                (
                    Severity::Warning,
                    params(&[
                        ("name", "@"),
                        ("type", "HINFO"),
                        ("value", "\"PC\" \"Unix\""),
                        ("line", "5")
                    ])
                ),
            ]
        );
        let rows = from_pdns(
            "example.org",
            &[row("example.org", "LUA", "A \"192.0.2.1\"", None)],
        );
        assert_eq!(
            found(&rows, "record_type_unsupported"),
            [(
                Severity::Warning,
                params(&[("name", "@"), ("type", "LUA"), ("value", "A \"192.0.2.1\"")])
            )]
        );
    }

    #[test]
    fn ttl_out_of_range_is_clamped_with_a_warning() {
        let planned = from_master(
            "example.org",
            b"$TTL 1h30m\n@ SOA ns1 hostmaster 1 30 3600 600 172800\na 30 A 192.0.2.1\nb 2w A 192.0.2.2\nc A 192.0.2.3\n",
        );
        let ttls: Vec<_> = planned
            .records
            .iter()
            .map(|record| (record.name.as_str(), record.ttl))
            .collect();
        assert_eq!(ttls, [("a", 60), ("b", 604_800), ("c", 5_400)]);
        assert_eq!(
            found(&planned, "ttl_clamped"),
            [
                (
                    Severity::Warning,
                    params(&[
                        ("name", "a"),
                        ("type", "A"),
                        ("ttl", "30"),
                        ("clamped", "60"),
                        ("line", "3")
                    ])
                ),
                (
                    Severity::Warning,
                    params(&[
                        ("name", "b"),
                        ("type", "A"),
                        ("ttl", "1209600"),
                        ("clamped", "604800"),
                        ("line", "4")
                    ])
                ),
            ]
        );
        assert_eq!(
            planned.soa,
            Soa {
                refresh: 60,
                retry: 3_600,
                expire: 3_600,
                minimum: 86_400
            }
        );
        assert_eq!(found(&planned, "soa_clamped").len(), 3);
        assert_eq!(planned.largest_ttl, Some(1_209_600));
    }

    #[test]
    fn include_and_generate_block_the_zone() {
        let planned =
            zone("$INCLUDE /etc/passwd\n$GENERATE 1-10 host$ A 192.0.2.$\nwww A 192.0.2.1\n");
        assert!(planned.blocked());
        assert_eq!(
            found(&planned, "master_include"),
            [(Severity::Blocker, params(&[("line", "3")]))]
        );
        assert_eq!(
            found(&planned, "master_generate"),
            [(Severity::Blocker, params(&[("line", "4")]))]
        );
    }

    #[test]
    fn an_idn_label_becomes_ascii() {
        let planned = from_master(
            "B\u{fc}cher.example.",
            "$TTL 3600\n@ SOA ns1 hostmaster 1 7200 3600 1209600 300\nCaf\u{e9} A 192.0.2.1\nwww CNAME caf\u{e9}.b\u{fc}cher.example.\n".as_bytes(),
        );
        assert_eq!(planned.name, "xn--bcher-kva.example");
        assert_eq!(planned.unicode, "b\u{fc}cher.example");
        assert_eq!(
            planned.records,
            [
                record(
                    "www",
                    RecordKind::Cname,
                    "xn--caf-dma.xn--bcher-kva.example"
                ),
                record("xn--caf-dma", RecordKind::A, "192.0.2.1"),
            ]
        );
        let refused = from_pdns("\u{301}a.example", &[]);
        assert!(refused.blocked());
        assert_eq!(found(&refused, "zone_name_invalid").len(), 1);
        assert!(refused.records.is_empty());
    }

    #[test]
    fn mx_priority_comes_from_prio_or_from_content() {
        let planned = from_pdns(
            "example.org",
            &[
                row("example.org", "MX", "mx1.example.org", Some(10)),
                row("example.org", "MX", "20 mx2.example.org", None),
                row("example.org", "MX", "30 mx3.example.org", Some(0)),
                row("example.org", "MX", "mx4.example.org", None),
                row(
                    "_sip._tcp.example.org",
                    "SRV",
                    "5 5060 sip.example.org",
                    Some(10),
                ),
            ],
        );
        assert_eq!(
            planned.records,
            [
                with(
                    record("@", RecordKind::Mx, "mx1.example.org"),
                    10,
                    None,
                    None
                ),
                with(
                    record("@", RecordKind::Mx, "mx2.example.org"),
                    20,
                    None,
                    None
                ),
                with(
                    record("@", RecordKind::Mx, "mx3.example.org"),
                    30,
                    None,
                    None
                ),
                with(
                    record("_sip._tcp", RecordKind::Srv, "sip.example.org"),
                    10,
                    Some(5),
                    Some(5_060)
                ),
            ]
        );
        assert_eq!(
            found(&planned, "record_value_invalid"),
            [(
                Severity::Warning,
                params(&[("name", "@"), ("type", "MX"), ("value", "mx4.example.org")])
            )]
        );
    }

    #[test]
    fn a_cname_beside_data_is_not_carried() {
        let planned = zone(
            "www CNAME web.example.org.\nwww TXT \"x\"\nalias CNAME web.example.org.\n@ CNAME web.example.org.\n",
        );
        assert_eq!(
            planned.records,
            [
                record("alias", RecordKind::Cname, "web.example.org"),
                record("www", RecordKind::Txt, "\"x\""),
            ]
        );
        assert_eq!(
            found(&planned, "cname_beside_data"),
            [
                (
                    Severity::Warning,
                    params(&[("name", "@"), ("value", "web.example.org")])
                ),
                (
                    Severity::Warning,
                    params(&[("name", "www"), ("value", "web.example.org")])
                ),
            ]
        );
    }

    #[test]
    fn a_broken_line_is_reported_with_its_number() {
        let planned = zone(
            "a A 192.0.2.1\nbad A \"open\nb 99999999999 A 192.0.2.2\nc A 192.0.2.3\nd TXT ( \"never\"\n",
        );
        let names: Vec<_> = planned
            .records
            .iter()
            .map(|record| record.name.as_str())
            .collect();
        assert_eq!(names, ["a", "c"]);
        assert_eq!(
            found(&planned, "master_line_invalid"),
            [
                (
                    Severity::Warning,
                    params(&[("line", "4"), ("reason", "quote"), ("text", "bad A \"open")])
                ),
                (
                    Severity::Warning,
                    params(&[
                        ("line", "5"),
                        ("reason", "ttl"),
                        ("text", "b 99999999999 A 192.0.2.2")
                    ])
                ),
                (
                    Severity::Blocker,
                    params(&[
                        ("line", "7"),
                        ("reason", "parentheses"),
                        ("text", "d TXT ( \"never\"")
                    ])
                ),
            ]
        );
    }

    #[test]
    fn both_sources_of_one_zone_plan_the_same_records() {
        let master = zone(concat!(
            "@ NS ns1.example.org.\n",
            "@ A 192.0.2.1\n",
            "www CNAME @\n",
            "mail 300 A 192.0.2.2\n",
            "@ MX 10 mail\n",
            "@ TXT \"v=spf1 mx -all\"\n",
            "@ TXT \"say \\\"hi\\\"\" \"two\"\n",
            "_sip._tcp SRV 10 5 5060 sip\n",
            "@ CAA 0 issue \"ca.example.net\"\n",
            "v6 AAAA 2001:DB8:0:0::1\n",
        ));
        let rows = [
            row(
                "example.org",
                "SOA",
                "ns1.example.org hostmaster.example.org 2024010101 7200 3600 1209600 300",
                None,
            ),
            row("example.org", "NS", "ns1.example.org", None),
            row("example.org", "A", "192.0.2.1", None),
            row("www.example.org", "CNAME", "example.org", None),
            PdnsRow {
                ttl: Some(300),
                ..row("mail.example.org", "A", "192.0.2.2", None)
            },
            row("example.org", "MX", "mail.example.org", Some(10)),
            row("example.org", "TXT", "\"v=spf1 mx -all\"", None),
            row("example.org", "TXT", "\"say \\\"hi\\\"\" \"two\"", None),
            row(
                "_sip._tcp.example.org",
                "SRV",
                "5 5060 sip.example.org",
                Some(10),
            ),
            row("example.org", "CAA", "0 issue \"ca.example.net\"", None),
            row("V6.Example.org", "AAAA", "2001:db8::1", None),
        ];
        let pdns = from_pdns("example.org.", &rows);
        let expected = [
            record("@", RecordKind::A, "192.0.2.1"),
            record("@", RecordKind::Caa, "0 issue \"ca.example.net\""),
            with(
                record("@", RecordKind::Mx, "mail.example.org"),
                10,
                None,
                None,
            ),
            record("@", RecordKind::Txt, "\"say \\\"hi\\\"\" \"two\""),
            record("@", RecordKind::Txt, "\"v=spf1 mx -all\""),
            with(
                record("_sip._tcp", RecordKind::Srv, "sip.example.org"),
                10,
                Some(5),
                Some(5_060),
            ),
            PlannedRecord {
                ttl: 300,
                ..record("mail", RecordKind::A, "192.0.2.2")
            },
            record("v6", RecordKind::Aaaa, "2001:db8::1"),
            record("www", RecordKind::Cname, "example.org"),
        ];
        assert_eq!(master.records, expected);
        assert_eq!(pdns.records, expected);
        assert_eq!(pdns.serial, master.serial);
        assert_eq!(pdns.soa, master.soa);
        assert_eq!(pdns.nameservers, master.nameservers);
    }

    #[test]
    fn rows_outside_the_zone_disabled_or_empty_are_not_carried() {
        let mut disabled = row("old.example.org", "A", "192.0.2.9", None);
        disabled.disabled = true;
        let planned = from_pdns(
            "example.org",
            &[
                row("www.example.net", "A", "192.0.2.1", None),
                disabled,
                row("a.b.example.org", "", "", None),
            ],
        );
        assert!(planned.records.is_empty());
        assert_eq!(
            found(&planned, "record_outside_zone"),
            [(
                Severity::Warning,
                params(&[("name", "www.example.net"), ("type", "A")])
            )]
        );
        assert_eq!(
            found(&planned, "record_disabled"),
            [(
                Severity::Info,
                params(&[
                    ("name", "old.example.org"),
                    ("type", "A"),
                    ("value", "192.0.2.9")
                ])
            )]
        );
        assert_eq!(planned.problems.len(), 3);
        assert_eq!(found(&planned, "soa_missing").len(), 1);
    }

    #[test]
    fn txt_outside_printable_ascii_is_not_carried_and_escapes_are_decoded() {
        let planned = zone("a TXT \"caf\\233\"\nb TXT \"\\065\\\"z\" plain\n");
        assert_eq!(
            planned.records,
            [record("b", RecordKind::Txt, "\"A\\\"z\" \"plain\"")]
        );
        assert_eq!(
            found(&planned, "txt_not_printable"),
            [(
                Severity::Warning,
                params(&[("name", "a"), ("value", "\"caf\\233\""), ("line", "3")])
            )]
        );
    }

    #[test]
    fn the_limits_of_the_parser_are_reported_and_never_exceeded() {
        let long = format!(
            "a TXT \"{}\"\nb ( ( A 192.0.2.1 ) )\n",
            "x".repeat(LINE_MAX)
        );
        let planned = zone(&long);
        let reasons: Vec<_> = found(&planned, "master_line_invalid")
            .into_iter()
            .map(|(_, params)| params.into_iter().find(|(name, _)| *name == "reason"))
            .collect();
        assert_eq!(
            reasons,
            [
                Some(("reason", "too_long".to_owned())),
                Some(("reason", "nesting".to_owned()))
            ]
        );
        let many = "a A 192.0.2.1\n".repeat(RECORDS_MAX + 1);
        let planned = from_master("example.org", many.as_bytes());
        assert!(planned.blocked());
        assert_eq!(
            found(&planned, "zone_too_large"),
            [(Severity::Blocker, params(&[("limit", "65536")]))]
        );
    }

    type Case<T> = (&'static str, T, Vec<String>, Vec<&'static str>);

    const HEAD: &str = "$TTL 3600\n@ SOA ns1 hostmaster 1 7200 3600 1209600 300\n";

    fn lines(zone: &PlannedZone) -> Vec<String> {
        zone.records
            .iter()
            .map(|record| {
                let numbers: String = [record.priority, record.weight, record.port]
                    .iter()
                    .flatten()
                    .map(|number| format!("{number} "))
                    .collect();
                format!(
                    "{} {} {} {numbers}{}",
                    record.name,
                    record.ttl,
                    record.kind.as_str(),
                    record.value
                )
            })
            .collect()
    }

    fn keys(zone: &PlannedZone) -> Vec<String> {
        zone.problems
            .iter()
            .filter(|problem| problem.key != "soa_replaced")
            .map(|problem| {
                let detail: Vec<&str> = match problem.key {
                    "master_line_invalid" => vec!["reason"],
                    "soa_clamped" => vec!["field", "clamped"],
                    "ttl_defaulted" => vec!["from", "ttl"],
                    _ => Vec::new(),
                };
                let mut key = problem.key.to_owned();
                for name in detail {
                    key.push(':');
                    key.push_str(problem.params.get(name).map_or("", String::as_str));
                }
                key
            })
            .collect()
    }

    fn strings(length: usize) -> String {
        let mut parts = Vec::new();
        let mut left = length;
        while left > 0 {
            let part = left.min(255);
            parts.push(format!("\"{}\"", "a".repeat(part)));
            left -= part;
        }
        parts.join(" ")
    }

    #[test]
    fn each_rule_of_the_master_file_plans_its_records_and_problems() {
        let fits = "a".repeat(3_953);
        let over = "a".repeat(3_954);
        let cases: Vec<Case<String>> = vec![
            (
                "an empty owner inherits the previous one",
                format!("{HEAD}www A 192.0.2.1\n TXT x\n"),
                vec!["www 3600 A 192.0.2.1".into(), "www 3600 TXT \"x\"".into()],
                vec![],
            ),
            (
                "a failed line leaves the owner unknown until the next one",
                format!(
                    "{HEAD}www A 192.0.2.1\nbad..name A 192.0.2.2\n TXT x\nok A 192.0.2.3\nbad TXT \"open\n TXT y\n"
                ),
                vec!["ok 3600 A 192.0.2.3".into(), "www 3600 A 192.0.2.1".into()],
                vec![
                    "master_line_invalid:owner",
                    "master_line_invalid:owner",
                    "master_line_invalid:quote",
                    "master_line_invalid:owner",
                ],
            ),
            (
                "comments end at the line",
                format!("{HEAD}; a whole line\nwww A 192.0.2.1 ; trailing ( \"\n"),
                vec!["www 3600 A 192.0.2.1".into()],
                vec![],
            ),
            (
                "lines may end with CR LF",
                format!("{HEAD}www A 192.0.2.1\n").replace('\n', "\r\n"),
                vec!["www 3600 A 192.0.2.1".into()],
                vec![],
            ),
            (
                "a byte order mark is skipped",
                format!("\u{feff}{HEAD}www A 192.0.2.1\n"),
                vec!["www 3600 A 192.0.2.1".into()],
                vec![],
            ),
            (
                "class and type are read in any case",
                format!("{HEAD}www in a 192.0.2.1\nmail 600 in mx 10 www\n"),
                vec![
                    "mail 600 MX 10 www.example.org".into(),
                    "www 3600 A 192.0.2.1".into(),
                ],
                vec![],
            ),
            (
                "without $TTL the last stated TTL is inherited",
                "@ 7200 SOA ns1 hostmaster 1 7200 3600 1209600 300\nwww A 192.0.2.1\nmail 300 A 192.0.2.2\nftp A 192.0.2.3\n".into(),
                vec![
                    "ftp 300 A 192.0.2.3".into(),
                    "mail 300 A 192.0.2.2".into(),
                    "www 7200 A 192.0.2.1".into(),
                ],
                vec![],
            ),
            (
                "without any TTL the SOA minimum is the default",
                "@ SOA ns1 hostmaster 1 7200 3600 1209600 300\nwww A 192.0.2.1\n".into(),
                vec!["www 300 A 192.0.2.1".into()],
                vec!["ttl_defaulted:soa_minimum:300"],
            ),
            (
                "the SOA minimum as a default is clamped as other TTLs",
                "@ SOA ns1 hostmaster 1 7200 3600 1209600 30\nwww A 192.0.2.1\n".into(),
                vec!["www 60 A 192.0.2.1".into()],
                vec!["ttl_defaulted:soa_minimum:60", "soa_clamped:minimum:60"],
            ),
            (
                "without a TTL and a SOA the default is 3600",
                "www A 192.0.2.1\n".into(),
                vec!["www 3600 A 192.0.2.1".into()],
                vec!["ttl_defaulted:default:3600", "soa_missing"],
            ),
            (
                "a class other than IN is refused",
                format!("{HEAD}www CH A 192.0.2.1\n"),
                vec![],
                vec!["master_line_invalid:class"],
            ),
            (
                "a second SOA is ignored",
                format!("{HEAD}@ SOA ns2 hostmaster 2 7200 3600 1209600 300\n"),
                vec![],
                vec!["soa_ignored"],
            ),
            (
                "two CNAMEs at one name are both left out",
                format!("{HEAD}www CNAME a.example.net.\nwww CNAME b.example.net.\n"),
                vec![],
                vec!["cname_beside_data", "cname_beside_data"],
            ),
            (
                "retry is clamped",
                "$TTL 3600\n@ SOA ns1 hostmaster 1 7200 10 1209600 300\n".into(),
                vec![],
                vec!["soa_clamped:retry:60"],
            ),
            (
                "parentheses join several lines",
                format!("{HEAD}www TXT ( \"a\"\n  \"b\" ; inside\n  )\nnext A 192.0.2.1\n"),
                vec![
                    "next 3600 A 192.0.2.1".into(),
                    "www 3600 TXT \"a\" \"b\"".into(),
                ],
                vec![],
            ),
            (
                "an empty owner right after $ORIGIN keeps the previous owner",
                format!("{HEAD}www A 192.0.2.1\n$ORIGIN sub.example.org.\n TXT x\n"),
                vec!["www 3600 A 192.0.2.1".into(), "www 3600 TXT \"x\"".into()],
                vec!["master_owner_after_origin"],
            ),
            (
                "a directive with a lexical error blocks the zone",
                format!("{HEAD}$ORIGIN sub.example.org. )\n$TTL 300 )\nwww A 192.0.2.1\n"),
                vec!["www 3600 A 192.0.2.1".into()],
                vec!["master_directive_invalid", "master_directive_invalid"],
            ),
            (
                "generic data in a TXT record is refused",
                format!("{HEAD}www TXT \\# 4 03616263\n"),
                vec![],
                vec!["record_value_invalid"],
            ),
            (
                "a target that is not a domain is refused",
                format!("{HEAD}www CNAME .\nwww CNAME x._tcp.\n@ MX 10 .\n@ MX 10 _x.example.org.\n_x._tcp SRV 0 0 0 _y.example.org.\n"),
                vec![],
                vec!["record_value_invalid"; 5],
            ),
            (
                "an alias may lead to a name with an underscore, and a service may be nowhere",
                format!("{HEAD}s1._domainkey CNAME s1-org._domainkey.tenant.example.\n@ MX 0 .\n_x._tcp SRV 0 0 0 .\n"),
                vec![
                    "@ 3600 MX 0 .".into(),
                    "_x._tcp 3600 SRV 0 0 0 .".into(),
                    "s1._domainkey 3600 CNAME s1-org._domainkey.tenant.example".into(),
                ],
                vec![],
            ),
            (
                "an invalid CAA is refused",
                format!("{HEAD}@ CAA 0 issue\n@ CAA 256 issue \"ca.example.net\"\n"),
                vec![],
                vec!["record_value_invalid", "record_value_invalid"],
            ),
            (
                "a TXT is split into strings of 255 up to the value limit",
                format!("{HEAD}a TXT {fits}\nb TXT {over}\n"),
                vec![format!("a 3600 TXT {}", strings(3_953))],
                vec!["record_value_invalid"],
            ),
            (
                "an entry of more tokens than a value can need is refused",
                format!("{HEAD}www TXT {}\n", "x ".repeat(TOKENS_MAX)),
                vec![],
                vec!["master_line_invalid:too_many_tokens"],
            ),
            (
                "a file over its limit is refused before it is read",
                format!("{HEAD}{}", " ".repeat(FILE_MAX)),
                vec![],
                vec!["zone_file_too_large", "soa_missing"],
            ),
        ];
        for (rule, file, records, problems) in cases {
            let planned = from_master("example.org", file.as_bytes());
            assert_eq!(lines(&planned), records, "{rule}");
            assert_eq!(keys(&planned), problems, "{rule}");
        }
    }

    #[test]
    fn each_rule_of_the_rows_plans_its_records_and_problems() {
        let soa = row(
            "example.org",
            "SOA",
            "ns1.example.org hostmaster.example.org 1 7200 3600 1209600 300",
            None,
        );
        let cases: Vec<Case<Vec<PdnsRow>>> = vec![
            (
                "a TXT without quotes is one string",
                vec![
                    soa.clone(),
                    row("example.org", "TXT", "v=spf1 mx -all", None),
                ],
                vec!["@ 3600 TXT \"v=spf1 mx -all\"".into()],
                vec![],
            ),
            (
                "a TXT over 255 bytes is split into strings",
                vec![
                    soa.clone(),
                    row("example.org", "TXT", &"a".repeat(300), None),
                ],
                vec![format!("@ 3600 TXT {}", strings(300))],
                vec![],
            ),
            (
                "one trailing dot is stripped and a second is refused",
                vec![
                    soa.clone(),
                    row("www.example.org.", "A", "192.0.2.1", None),
                    row("ftp.example.org..", "A", "192.0.2.2", None),
                ],
                vec!["www 3600 A 192.0.2.1".into()],
                vec!["record_name_invalid"],
            ),
            (
                "content over its limit is refused before it is read",
                vec![
                    soa.clone(),
                    row("example.org", "TXT", &"\"a\" ".repeat(CONTENT_MAX), None),
                    row("example.org", "LUA", &"a".repeat(CONTENT_MAX + 1), None),
                ],
                vec![],
                vec!["record_value_invalid", "record_type_unsupported"],
            ),
            (
                "a row without a TTL takes the SOA minimum",
                vec![
                    soa.clone(),
                    PdnsRow {
                        ttl: None,
                        ..row("www.example.org", "A", "192.0.2.1", None)
                    },
                ],
                vec!["www 300 A 192.0.2.1".into()],
                vec!["ttl_defaulted:soa_minimum:300"],
            ),
        ];
        for (rule, rows, records, problems) in cases {
            let planned = from_pdns("example.org", &rows);
            assert_eq!(lines(&planned), records, "{rule}");
            assert_eq!(keys(&planned), problems, "{rule}");
        }
    }

    #[test]
    fn the_problem_list_keeps_blockers_and_warnings_over_notices() {
        let file = format!(
            "{HEAD}a A 192.0.2.1\n{}{}$INCLUDE other.zone\n",
            "$ORIGIN example.org.\n TXT x\n".repeat(1_200),
            "b CH A 192.0.2.1\n".repeat(1_200),
        );
        let planned = from_master("example.org", file.as_bytes());
        let count = |key: &str| {
            planned
                .problems
                .iter()
                .filter(|problem| problem.key == key)
                .count()
        };
        assert_eq!(count("master_owner_after_origin"), 0);
        assert_eq!(
            count("master_line_invalid"),
            PROBLEMS_MAX - ZONE_PROBLEMS - 1
        );
        assert_eq!(count("master_include"), 1);
        assert_eq!(count("soa_replaced"), 1);
        assert!(planned.blocked());
        let last = planned.problems.last().expect("a summary");
        assert_eq!(last.key, "problems_truncated");
        assert_eq!(last.severity, Severity::Warning);
        assert_eq!(last.params["count"], "2616");
    }

    #[test]
    fn exact_duplicates_are_planned_once() {
        let planned = zone("a A 192.0.2.1\na 600 A 192.0.2.1\na A 192.0.2.2\n");
        assert_eq!(
            planned.records,
            [
                PlannedRecord {
                    ttl: 600,
                    ..record("a", RecordKind::A, "192.0.2.1")
                },
                record("a", RecordKind::A, "192.0.2.2"),
            ]
        );
        assert_eq!(found(&planned, "record_duplicate").len(), 1);
    }
}
