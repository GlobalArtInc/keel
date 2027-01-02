use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use keel_sdk::{KeelError, Result};
use zeroize::Zeroizing;

use crate::api::{Flavor, Password};
use crate::error::{self, CLIENT_HOST, NAME, PASSWORD, RESERVED};

pub(crate) const POSTGRES_NAME: usize = 63;
pub(crate) const OWNER_SUFFIX: &str = "_owner";
pub(crate) const POSTGRES_DATABASE: usize = POSTGRES_NAME - OWNER_SUFFIX.len();
pub(crate) const MARIADB_DATABASE: usize = 64;
pub(crate) const MYSQL_LOGIN: usize = 32;
pub(crate) const MARIADB_LOGIN: usize = 80;
pub(crate) const PASSWORD_LIMIT: usize = 256;
const STARTUP_LIMIT: usize = 80;
const HOST_LIMIT: usize = 253;
const LABEL_LIMIT: usize = 63;
const ANY_HOST: &str = "%";
const SYSTEM_ROLE_PREFIX: &str = "pg_";

const POSTGRES_DATABASES: &[&str] = &["postgres", "template0", "template1", "keel"];
const POSTGRES_ROLES: &[&str] = &["postgres", "keel"];
pub(crate) const AGENT_JOURNAL: &str = "keel_agent";
const MARIADB_DATABASES: &[&str] = &[
    "mysql",
    "information_schema",
    "performance_schema",
    "sys",
    AGENT_JOURNAL,
];
const MARIADB_LOGINS: &[&str] = &["root", "mariadb.sys", "mysql", "debian-sys-maint"];
const MARIADB_DEFINER: &str = "keel.definer.";

pub(crate) fn valid(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn checked<'a>(value: &'a str, limit: usize, what: &str) -> Result<&'a str> {
    if valid(value, limit) {
        Ok(value)
    } else {
        Err(error::failure(
            NAME,
            format!("a {what} is 1 to {limit} characters of a-z, 0-9, _ and -"),
        ))
    }
}

pub(crate) fn postgres_database(value: &str) -> Result<&str> {
    checked(value, POSTGRES_NAME, "database name")
}

pub(crate) fn postgres_new_database(value: &str) -> Result<&str> {
    let value = checked(value, POSTGRES_DATABASE, "new database name")?;
    if value.starts_with(SYSTEM_ROLE_PREFIX) {
        return Err(reserved(format!(
            "the owner role of {value} would start with {SYSTEM_ROLE_PREFIX}"
        )));
    }
    Ok(value)
}

pub(crate) fn postgres_login(value: &str) -> Result<&str> {
    checked(value, POSTGRES_NAME, "login name")
}

pub(crate) fn mariadb_database(value: &str) -> Result<&str> {
    checked(value, MARIADB_DATABASE, "database name")
}

pub(crate) fn mariadb_login(value: &str, flavor: Flavor) -> Result<&str> {
    let limit = match flavor {
        Flavor::Mysql => MYSQL_LOGIN,
        Flavor::Mariadb | Flavor::Postgresql => MARIADB_LOGIN,
    };
    checked(value, limit, "login name")
}

pub(crate) fn owner_of(database: &str) -> String {
    format!("{database}{OWNER_SUFFIX}")
}

pub(crate) fn startup(value: &str, what: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > STARTUP_LIMIT
        || value.chars().any(char::is_control)
        || stringprep::saslprep(value).is_err()
    {
        return Err(error::failure(
            NAME,
            format!("the {what} is 1 to {STARTUP_LIMIT} bytes of printable characters"),
        ));
    }
    Ok(())
}

pub(crate) fn password(value: &Password) -> Result<()> {
    let value = value.expose();
    if value.is_empty() || value.len() > PASSWORD_LIMIT || value.chars().any(char::is_control) {
        return Err(error::failure(
            PASSWORD,
            format!("a password is 1 to {PASSWORD_LIMIT} bytes without control characters"),
        ));
    }
    Ok(())
}

pub(crate) fn reserved(detail: impl Into<String>) -> KeelError {
    error::failure(RESERVED, detail)
}

pub(crate) fn postgres_reserved_database(name: &str, maintenance: &str) -> bool {
    POSTGRES_DATABASES.contains(&name) || name == maintenance
}

pub(crate) fn postgres_reserved_role(name: &str, service: &str) -> bool {
    POSTGRES_ROLES.contains(&name) || name.starts_with(SYSTEM_ROLE_PREFIX) || name == service
}

pub(crate) fn mariadb_reserved_database(name: &str) -> bool {
    MARIADB_DATABASES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

pub(crate) fn mariadb_reserved_login(name: &str, service: &str) -> bool {
    MARIADB_LOGINS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
        || name.eq_ignore_ascii_case(service)
        || name
            .get(..MARIADB_DEFINER.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(MARIADB_DEFINER))
}

pub(crate) fn postgres_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub(crate) fn postgres_literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    push_postgres_literal(&mut quoted, value);
    quoted
}

pub(crate) fn push_postgres_literal(out: &mut String, value: &str) {
    out.push('\'');
    for c in value.chars() {
        if c == '\'' {
            out.push('\'');
        }
        out.push(c);
    }
    out.push('\'');
}

pub(crate) fn mariadb_identifier(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
}

pub(crate) fn mariadb_literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    push_mariadb_literal(&mut quoted, value);
    quoted
}

pub(crate) fn push_mariadb_literal(out: &mut String, value: &str) {
    out.push('\'');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\0"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{1a}' => out.push_str("\\Z"),
            other => out.push(other),
        }
    }
    out.push('\'');
}

pub(crate) fn with_secret(
    prefix: &str,
    secret: &str,
    suffix: &str,
    push: fn(&mut String, &str),
) -> Zeroizing<String> {
    let mut statement = Zeroizing::new(String::with_capacity(
        prefix.len() + 2 * secret.len() + suffix.len() + 2,
    ));
    statement.push_str(prefix);
    push(&mut statement, secret);
    statement.push_str(suffix);
    statement
}

pub(crate) fn mariadb_pattern(database: &str) -> String {
    database
        .replace('\\', "\\\\")
        .replace('_', "\\_")
        .replace('%', "\\%")
}

pub(crate) fn mariadb_scope(database: &str) -> String {
    format!("{}.*", mariadb_identifier(&mariadb_pattern(database)))
}

pub(crate) fn mariadb_account(login: &str, host: &str) -> String {
    format!("{}@{}", mariadb_literal(login), mariadb_literal(host))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientHost(String);

impl ClientHost {
    pub fn parse(value: &str) -> Result<Self> {
        Self::written(value, host_name)
    }

    pub fn kept(value: &str) -> Result<Self> {
        Self::written(value, labels)
    }

    fn written(value: &str, name: fn(&str) -> bool) -> Result<Self> {
        canonical(value, name).map(Self).ok_or_else(|| {
            error::failure(
                CLIENT_HOST,
                "a client address is %, localhost, an IP address, an IPv4 subnet or a host name",
            )
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClientHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn canonical(value: &str, name: fn(&str) -> bool) -> Option<String> {
    if value == ANY_HOST {
        return Some(ANY_HOST.to_owned());
    }
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    if let Some((address, mask)) = value.split_once('/') {
        return subnet(address, mask);
    }
    let lower = value.to_ascii_lowercase();
    name(&lower).then_some(lower)
}

fn subnet(address: &str, mask: &str) -> Option<String> {
    let address: Ipv4Addr = address.parse().ok()?;
    let bits = match mask.parse::<Ipv4Addr>() {
        Ok(mask) => {
            let bits = u32::from(mask);
            (bits.leading_ones() + bits.trailing_zeros() == 32).then_some(bits)?
        }
        Err(_) => {
            if mask.is_empty() || !mask.bytes().all(|b| b.is_ascii_digit()) || mask.len() > 2 {
                return None;
            }
            let length: u32 = mask.parse().ok()?;
            if length == 0 || length > 32 {
                return None;
            }
            u32::MAX << (32 - length)
        }
    };
    if bits == 0 || u32::from(address) & !bits != 0 {
        return None;
    }
    Some(format!("{address}/{}", Ipv4Addr::from(bits)))
}

fn host_name(value: &str) -> bool {
    labels(value)
        && value
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn labels(value: &str) -> bool {
    value.len() <= HOST_LIMIT
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= LABEL_LIMIT
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod fuzz;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_lowercase_letters_digits_underscores_and_hyphens_within_the_limit() {
        assert!(valid("shop_db-1", 63));
        assert!(valid(&"a".repeat(63), 63));
        assert!(!valid(&"a".repeat(64), 63));
        for bad in [
            "", "Shop", "a b", "a.b", "a;b", "a\"b", "a'b", "a`b", "a%b", "a\\b", "é",
        ] {
            assert!(!valid(bad, 63), "{bad}");
        }
        assert!(postgres_new_database(&"a".repeat(57)).is_ok());
        assert!(postgres_new_database(&"a".repeat(58)).is_err());
        assert_eq!(owner_of(&"a".repeat(57)).len(), 63);
        assert_eq!(
            postgres_new_database("pg_shop").unwrap_err().key(),
            RESERVED
        );
        assert!(mariadb_login(&"a".repeat(32), Flavor::Mysql).is_ok());
        assert!(mariadb_login(&"a".repeat(33), Flavor::Mysql).is_err());
        assert!(mariadb_login(&"a".repeat(80), Flavor::Mariadb).is_ok());
        assert!(mariadb_login(&"a".repeat(81), Flavor::Mariadb).is_err());
        assert!(mariadb_database(&"a".repeat(64)).is_ok());
        assert!(mariadb_database(&"a".repeat(65)).is_err());
    }

    #[test]
    fn reserved_objects_are_matched_exactly_for_postgresql_and_without_case_for_mariadb() {
        for name in ["postgres", "template0", "template1", "keel", "maint"] {
            assert!(postgres_reserved_database(name, "maint"), "{name}");
        }
        assert!(!postgres_reserved_database("Postgres", "maint"));
        for name in ["postgres", "keel", "pg_monitor", "pg_x", "panel"] {
            assert!(postgres_reserved_role(name, "panel"), "{name}");
        }
        assert!(!postgres_reserved_role("shop", "panel"));
        for name in [
            "mysql",
            "MySQL",
            "INFORMATION_SCHEMA",
            "performance_schema",
            "Sys",
            "keel_agent",
        ] {
            assert!(mariadb_reserved_database(name), "{name}");
        }
        for name in [
            "root",
            "ROOT",
            "mariadb.sys",
            "Debian-Sys-Maint",
            "mysql",
            "Panel",
            "keel.definer.shop",
            "Keel.Definer.shop",
        ] {
            assert!(mariadb_reserved_login(name, "panel"), "{name}");
        }
        assert!(!mariadb_reserved_login("shop", "panel"));
        assert!(!mariadb_reserved_login("keel.definer", "panel"));
    }

    #[test]
    fn identifiers_and_literals_quote_every_hostile_character() {
        assert_eq!(postgres_identifier("a\"b"), "\"a\"\"b\"");
        assert_eq!(postgres_literal("it's"), "'it''s'");
        assert_eq!(postgres_literal("a\\'; DROP"), "'a\\''; DROP'");
        assert_eq!(mariadb_identifier("a`b"), "`a``b`");
        assert_eq!(
            mariadb_literal("it's \"a\" \\ ;\n\r\0\u{1a}"),
            "'it\\'s \\\"a\\\" \\\\ ;\\n\\r\\0\\Z'"
        );
        assert_eq!(mariadb_scope("a_b%c"), "`a\\_b\\%c`.*");
        assert_eq!(mariadb_account("shop", "%"), "'shop'@'%'");
    }

    #[test]
    fn a_client_address_is_any_localhost_an_ip_a_subnet_or_a_host_name() {
        let canonical = |value: &str| ClientHost::parse(value).map(|host| host.0);
        assert_eq!(canonical("%").unwrap(), "%");
        assert_eq!(canonical("localhost").unwrap(), "localhost");
        assert_eq!(canonical("10.0.0.7").unwrap(), "10.0.0.7");
        assert_eq!(canonical("2001:DB8::1").unwrap(), "2001:db8::1");
        assert_eq!(canonical("10.0.0.0/8").unwrap(), "10.0.0.0/255.0.0.0");
        assert_eq!(
            canonical("192.168.4.0/255.255.255.0").unwrap(),
            "192.168.4.0/255.255.255.0"
        );
        assert_eq!(canonical("App-1.Example.org").unwrap(), "app-1.example.org");
        for bad in [
            "",
            "%%",
            "10.0.%",
            "%.example.org",
            "a_b.example.org",
            "10.0.0.1/8",
            "10.0.0.0/0",
            "10.0.0.0/33",
            "10.0.0.0/255.0.255.0",
            "2001:db8::/32",
            "-a.example.org",
            "a..b",
            "a b",
            "a'b",
            "a@b",
            "a/b",
            "10.0.0.256",
            "192.168.1",
            "app.example.7",
            "123",
        ] {
            assert_eq!(
                ClientHost::parse(bad).unwrap_err().key(),
                CLIENT_HOST,
                "{bad}"
            );
        }
        assert_eq!(canonical("7.example.org").unwrap(), "7.example.org");
    }

    #[test]
    fn an_address_already_kept_may_end_in_digits_and_nothing_else_is_looser() {
        for value in ["10.0.0.256", "192.168.1", "app-1.example.org", "%"] {
            assert_eq!(ClientHost::kept(value).unwrap().as_str(), value);
        }
        for bad in ["10.0.%", "a_b.example.org", "a'b", "10.0.0.1/8", ""] {
            assert_eq!(
                ClientHost::kept(bad).unwrap_err().key(),
                CLIENT_HOST,
                "{bad}"
            );
        }
    }

    #[test]
    fn a_password_is_bounded_and_has_no_control_characters() {
        assert!(password(&Password::new("s3cr'et \\ \"")).is_ok());
        assert!(password(&Password::new("")).is_err());
        assert!(password(&Password::new("a\nb")).is_err());
        assert!(password(&Password::new("a\0b")).is_err());
        assert!(password(&Password::new("a".repeat(PASSWORD_LIMIT + 1))).is_err());
    }
}
