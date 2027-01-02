use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::types::{Check, ErrorCode, FieldError, is_alias_target, quote_text};

use crate::record;

const REQUIRED_CODE: &str = "schema.required";
const REQUIRED_KEY: &str = "keel.schema.required";
const PATTERN_CODE: &str = "schema.pattern";
const PATTERN_KEY: &str = "keel.schema.pattern";
const TOO_LONG_CODE: &str = "schema.maxLength";
const TOO_LONG_KEY: &str = "keel.schema.maxLength";
const TOO_HIGH_CODE: &str = "schema.maximum";
const TOO_HIGH_KEY: &str = "keel.schema.maximum";
const NOWHERE: &str = ".";
const APEX: &str = "@";
const CNAME_APEX: &str = "dns.record.error.cname_apex";
const CNAME_BESIDE: &str = "dns.record.error.cname_beside";
pub const VALUE_MAX: usize = 4000;
const OWNER_MAX: usize = 253;
const LABEL_MAX: usize = 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub enum RecordType {
    A,
    #[serde(rename = "AAAA")]
    Aaaa,
    #[serde(rename = "CNAME")]
    Cname,
    #[serde(rename = "MX")]
    Mx,
    #[serde(rename = "TXT")]
    Txt,
    #[serde(rename = "NS")]
    Ns,
    #[serde(rename = "SRV")]
    Srv,
    #[serde(rename = "CAA")]
    Caa,
}

impl RecordType {
    pub(crate) const ALL: [RecordType; 8] = [
        RecordType::A,
        RecordType::Aaaa,
        RecordType::Cname,
        RecordType::Mx,
        RecordType::Txt,
        RecordType::Ns,
        RecordType::Srv,
        RecordType::Caa,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            RecordType::A => "A",
            RecordType::Aaaa => "AAAA",
            RecordType::Cname => "CNAME",
            RecordType::Mx => "MX",
            RecordType::Txt => "TXT",
            RecordType::Ns => "NS",
            RecordType::Srv => "SRV",
            RecordType::Caa => "CAA",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    pub(crate) const fn check(self) -> Check {
        match self {
            RecordType::A => Check::Ipv4,
            RecordType::Aaaa => Check::Ipv6,
            RecordType::Cname | RecordType::Mx | RecordType::Ns | RecordType::Srv => Check::Domain,
            RecordType::Txt => Check::Quoted,
            RecordType::Caa => Check::Caa,
        }
    }

    pub(crate) const fn form_check(self) -> Option<Check> {
        match self {
            RecordType::Cname | RecordType::Mx | RecordType::Srv => None,
            _ => Some(self.check()),
        }
    }

    fn admits(self, value: &str) -> bool {
        match self {
            RecordType::Cname => is_alias_target(value),
            RecordType::Mx | RecordType::Srv if value == NOWHERE => true,
            _ => self.check().matches(value),
        }
    }

    const fn names_a_host(self) -> bool {
        matches!(
            self,
            RecordType::Cname | RecordType::Mx | RecordType::Ns | RecordType::Srv
        )
    }

    const fn has_priority(self) -> bool {
        matches!(self, RecordType::Mx | RecordType::Srv)
    }

    const fn has_target_port(self) -> bool {
        matches!(self, RecordType::Srv)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) kind: RecordType,
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) priority: Option<i32>,
    pub(crate) weight: Option<i32>,
    pub(crate) port: Option<i32>,
}

impl Entry {
    pub(crate) fn checked(
        kind: RecordType,
        name: &str,
        value: &str,
        priority: Option<u16>,
        weight: Option<u16>,
        port: Option<u16>,
    ) -> Result<Self> {
        if !is_owner(name) {
            return Err(refused(
                "name",
                PATTERN_CODE.to_owned(),
                PATTERN_KEY.to_owned(),
                None,
            ));
        }
        let check = kind.check();
        let Some(canonical) = canonical(kind, value) else {
            return Err(refused(
                "value",
                check.code(),
                check.key(),
                Some(("value", json!(value))),
            ));
        };
        if canonical.len() > VALUE_MAX {
            return Err(refused(
                "value",
                TOO_LONG_CODE.to_owned(),
                TOO_LONG_KEY.to_owned(),
                Some(("limit", json!(VALUE_MAX))),
            ));
        }
        let priority = kind
            .has_priority()
            .then(|| required("priority", priority))
            .transpose()?;
        if kind == RecordType::Mx && canonical == NOWHERE && priority != Some(0) {
            return Err(refused(
                "priority",
                TOO_HIGH_CODE.to_owned(),
                TOO_HIGH_KEY.to_owned(),
                Some(("limit", json!(0))),
            ));
        }
        let (weight, port) = if kind.has_target_port() {
            (
                Some(required("weight", weight)?),
                Some(required("port", port)?),
            )
        } else {
            (None, None)
        };
        Ok(Self {
            kind,
            name: name.to_ascii_lowercase(),
            value: canonical,
            priority,
            weight,
            port,
        })
    }
}

fn canonical(kind: RecordType, value: &str) -> Option<String> {
    if !kind.admits(value) {
        return None;
    }
    match kind {
        RecordType::Txt => quote_text(value),
        kind if kind.names_a_host() => Some(value.to_ascii_lowercase()),
        _ => Some(value.to_owned()),
    }
}

fn required(field: &str, value: Option<u16>) -> Result<i32> {
    value.map(i32::from).ok_or_else(|| {
        refused(
            field,
            REQUIRED_CODE.to_owned(),
            REQUIRED_KEY.to_owned(),
            Some(("property", json!(field))),
        )
    })
}

fn is_owner(name: &str) -> bool {
    if name == APEX || name == "*" {
        return true;
    }
    let labels = name.strip_prefix("*.").unwrap_or(name);
    name.len() <= OWNER_MAX
        && labels.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= LABEL_MAX
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
}

pub(crate) fn alone<'a>(
    kind: RecordType,
    name: &str,
    beside: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let key = if kind == RecordType::Cname && name == APEX {
        CNAME_APEX
    } else if beside
        .into_iter()
        .any(|other| kind == RecordType::Cname || other == RecordType::Cname.as_str())
    {
        CNAME_BESIDE
    } else {
        return Ok(());
    };
    Err(KeelError::validation(key).field("name").param("name", name))
}

fn refused(path: &str, code: String, key: String, param: Option<(&str, Value)>) -> KeelError {
    let mut params = Map::new();
    if let Some((name, value)) = param {
        params.insert(name.to_owned(), value);
    }
    KeelError::new(ErrorCode::Validation).fields([FieldError {
        path: path.to_owned(),
        code: Some(code),
        key: Some(key),
        params,
    }])
}

pub(crate) fn data(row: &record::Model) -> String {
    let Some(kind) = RecordType::parse(&row.kind) else {
        return row.value.clone();
    };
    let target = if kind.names_a_host() && row.value != NOWHERE {
        format!("{}.", row.value)
    } else {
        row.value.clone()
    };
    let number = |value: Option<i32>| value.unwrap_or_default().to_string();
    match kind {
        RecordType::Mx => format!("{} {target}", number(row.priority)),
        RecordType::Srv => format!(
            "{} {} {} {target}",
            number(row.priority),
            number(row.weight),
            number(row.port)
        ),
        _ => target,
    }
}

#[cfg(all(test, feature = "fuzz"))]
mod fuzz;

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::Utc;

    use super::*;

    fn row(
        kind: RecordType,
        value: &str,
        priority: Option<i32>,
        weight: Option<i32>,
        port: Option<i32>,
    ) -> record::Model {
        record::Model {
            id: "01J9R0000000000000000000R1".to_owned(),
            zone_id: "01J9Q3W6B1R8N5X2K4T7M0V9Z3".to_owned(),
            account_id: "01J8A0000000000000000000A1".to_owned(),
            kind: kind.as_str().to_owned(),
            name: "@".to_owned(),
            value: value.to_owned(),
            ttl: 3600,
            priority,
            weight,
            port,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn every_type_names_its_wire_form_and_the_check_of_its_value() {
        for kind in RecordType::ALL {
            assert_eq!(RecordType::parse(kind.as_str()), Some(kind));
            assert_eq!(
                keel::sdk::serde_json::to_value(kind).expect("a type serialises"),
                json!(kind.as_str())
            );
        }
        assert_eq!(RecordType::parse("a"), None);
        assert_eq!(RecordType::Srv.check(), Check::Domain);
        assert_eq!(RecordType::Txt.check(), Check::Quoted);
    }

    #[test]
    fn an_entry_is_checked_by_its_type_and_keeps_the_numbers_its_type_uses() {
        let refused = Entry::checked(RecordType::A, "www", "2001:db8::1", None, None, None)
            .expect_err("an IPv6 address is not an A record")
            .to_call_error();
        assert_eq!(refused.fields[0].path, "value");
        assert_eq!(refused.fields[0].code.as_deref(), Some("check.ipv4"));
        let mx = Entry::checked(RecordType::Mx, "@", "Mail.Example.org", None, None, None)
            .expect_err("an MX record needs a priority")
            .to_call_error();
        assert_eq!(mx.fields[0].path, "priority");
        let srv = Entry::checked(
            RecordType::Srv,
            "_sip._tcp",
            "sip.example.org",
            Some(10),
            Some(5),
            Some(5060),
        )
        .expect("a complete SRV record");
        assert_eq!(
            (srv.priority, srv.weight, srv.port),
            (Some(10), Some(5), Some(5060))
        );
        let a = Entry::checked(
            RecordType::A,
            "WWW",
            "192.0.2.1",
            Some(10),
            Some(5),
            Some(80),
        )
        .expect("an A record");
        assert_eq!(a.name, "www");
        assert_eq!((a.priority, a.weight, a.port), (None, None, None));
        let mx = Entry::checked(
            RecordType::Mx,
            "@",
            "Mail.Example.org",
            Some(10),
            None,
            None,
        )
        .expect("an MX record");
        assert_eq!(mx.value, "mail.example.org");
        let txt = Entry::checked(RecordType::Txt, "@", "v=spf1 mx -all", None, None, None)
            .expect("a TXT value without quotes");
        assert_eq!(txt.value, "\"v=spf1 mx -all\"");
        let quoted = Entry::checked(RecordType::Txt, "@", "\"a\" \"b\"", None, None, None)
            .expect("a TXT value in quotes");
        assert_eq!(quoted.value, "\"a\" \"b\"");
        let refused = Entry::checked(RecordType::Txt, "@", "a\nb", None, None, None)
            .expect_err("a line break in a TXT value")
            .to_call_error();
        assert_eq!(refused.fields[0].code.as_deref(), Some("check.quoted"));
    }

    #[test]
    fn a_target_follows_the_rule_of_its_type() {
        let entry = |kind, value, priority| {
            Entry::checked(kind, "x", value, priority, Some(0), Some(0))
                .map(|entry| entry.value)
                .map_err(|error| {
                    let field = error.to_call_error().fields.remove(0);
                    (field.path, field.code.unwrap_or_default())
                })
        };
        let refused = |path: &str, code: &str| Err((path.to_owned(), code.to_owned()));
        let dkim = "S1-Example._domainkey.tenant.example";
        assert_eq!(
            entry(RecordType::Cname, dkim, None),
            Ok(dkim.to_ascii_lowercase())
        );
        for kind in [RecordType::Mx, RecordType::Srv, RecordType::Ns] {
            assert_eq!(entry(kind, dkim, Some(0)), refused("value", "check.domain"));
        }
        for kind in [RecordType::Mx, RecordType::Srv] {
            assert_eq!(entry(kind, ".", Some(0)), Ok(".".to_owned()));
        }
        assert_eq!(entry(RecordType::Srv, ".", Some(10)), Ok(".".to_owned()));
        assert_eq!(
            entry(RecordType::Mx, ".", Some(10)),
            refused("priority", "schema.maximum")
        );
        for kind in [RecordType::Cname, RecordType::Ns] {
            assert_eq!(entry(kind, ".", None), refused("value", "check.domain"));
        }
        assert_eq!(data(&row(RecordType::Mx, ".", Some(0), None, None)), "0 .");
        assert_eq!(
            data(&row(RecordType::Srv, ".", Some(0), Some(0), Some(0))),
            "0 0 0 ."
        );
    }

    #[test]
    fn a_cname_stands_alone_and_below_the_zone_itself() {
        let key = |kind, name, beside: &[&str]| {
            alone(kind, name, beside.iter().copied()).map_err(|error| {
                (
                    error.field_path().map(str::to_owned),
                    error.key().to_owned(),
                )
            })
        };
        let refused = |key: &str| Err((Some("name".to_owned()), key.to_owned()));
        assert_eq!(key(RecordType::Cname, "www", &[]), Ok(()));
        assert_eq!(key(RecordType::A, "www", &["A", "TXT"]), Ok(()));
        assert_eq!(key(RecordType::Cname, "@", &[]), refused(CNAME_APEX));
        for (kind, beside) in [
            (RecordType::Cname, "TXT"),
            (RecordType::Cname, "CNAME"),
            (RecordType::Txt, "CNAME"),
        ] {
            assert_eq!(key(kind, "www", &[beside]), refused(CNAME_BESIDE));
        }
    }

    #[test]
    fn a_value_is_refused_when_its_canonical_form_is_longer_than_the_field() {
        let fits = "a".repeat(3953);
        let entry = Entry::checked(RecordType::Txt, "@", &fits, None, None, None)
            .expect("sixteen parts of exactly the limit once quoted");
        assert_eq!(entry.value.len(), VALUE_MAX);
        let over = "a".repeat(3954);
        let refused = Entry::checked(RecordType::Txt, "@", &over, None, None, None)
            .expect_err("one byte past the limit once quoted")
            .to_call_error();
        assert_eq!(refused.fields[0].path, "value");
        assert_eq!(refused.fields[0].code.as_deref(), Some("schema.maxLength"));
        assert_eq!(
            refused.fields[0].key.as_deref(),
            Some("keel.schema.maxLength")
        );
        assert_eq!(refused.fields[0].params["limit"], json!(VALUE_MAX));
    }

    #[test]
    fn an_owner_is_the_apex_a_wildcard_or_relative_labels() {
        for owner in [
            "@",
            "*",
            "www",
            "*.dev",
            "_sip._tcp",
            "a-b.c1",
            &"a".repeat(63),
        ] {
            assert!(is_owner(owner), "{owner}");
        }
        for owner in [
            "",
            "a..b",
            "-a",
            "a-",
            "www.",
            "a.*",
            "**",
            "a b",
            "a\nb",
            "\"a\"",
            &"a".repeat(64),
        ] {
            assert!(!is_owner(owner), "{owner:?}");
        }
        let refused = Entry::checked(
            RecordType::A,
            "a\n$INCLUDE /etc/passwd",
            "192.0.2.1",
            None,
            None,
            None,
        )
        .expect_err("a line break in the owner")
        .to_call_error();
        assert_eq!(refused.fields[0].path, "name");
        assert_eq!(refused.fields[0].code.as_deref(), Some("schema.pattern"));
    }

    #[test]
    fn the_data_of_a_record_ends_a_host_with_a_dot_and_leads_with_its_numbers() {
        assert_eq!(
            data(&row(RecordType::A, "192.0.2.1", None, None, None)),
            "192.0.2.1"
        );
        assert_eq!(
            data(&row(RecordType::Cname, "web.example.org", None, None, None)),
            "web.example.org."
        );
        assert_eq!(
            data(&row(
                RecordType::Mx,
                "mail.example.org",
                Some(10),
                None,
                None
            )),
            "10 mail.example.org."
        );
        assert_eq!(
            data(&row(
                RecordType::Srv,
                "sip.example.org",
                Some(10),
                Some(5),
                Some(5060)
            )),
            "10 5 5060 sip.example.org."
        );
        assert_eq!(
            data(&row(RecordType::Txt, "\"v=spf1 -all\"", None, None, None)),
            "\"v=spf1 -all\""
        );
        assert_eq!(
            data(&row(RecordType::Caa, "0 issue \"a.org\"", None, None, None)),
            "0 issue \"a.org\""
        );
    }
}
