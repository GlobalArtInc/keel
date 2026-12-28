use keel_sdk::KeelError;
use keel_sdk::types::ErrorCode;
use sqlx::error::DatabaseError;
use sqlx::mysql::MySqlDatabaseError;

use crate::api::Password;

const DETAIL: &str = "detail";
const CLIP: usize = 200;
const DETAIL_LIMIT: usize = 2000;
const UNDEFINED_DATABASE: &str = "3D000";
const HIDDEN: &str = "the server text is withheld because the statement carried a password";

pub(crate) const AUTH: &str = "dbclient.error.auth";
pub(crate) const BUSY: &str = "dbclient.error.busy";
pub(crate) const CLIENT_HOST: &str = "dbclient.error.client_host";
pub(crate) const CONNECT: &str = "dbclient.error.connect";
pub(crate) const DENIED: &str = "dbclient.error.denied";
pub(crate) const DUMP_FAILED: &str = "dbclient.error.dump_failed";
pub(crate) const DUMP_PROGRAM: &str = "dbclient.error.dump_program";
pub(crate) const DUMP_SPACE: &str = "dbclient.error.dump_space";
pub(crate) const DUMP_STOPPED: &str = "dbclient.error.dump_stopped";
pub(crate) const DUMP_TIMEOUT: &str = "dbclient.error.dump_timeout";
pub(crate) const DUMP_VERSION: &str = "dbclient.error.dump_version";
pub(crate) const ENVIRONMENT: &str = "dbclient.error.environment";
pub(crate) const EXISTS: &str = "dbclient.error.exists";
pub(crate) const HOST: &str = "dbclient.error.host";
pub(crate) const INTERNAL: &str = "dbclient.error.internal";
pub(crate) const LOST: &str = "dbclient.error.lost";
pub(crate) const MIXED: &str = "dbclient.error.mixed";
pub(crate) const NAME: &str = "dbclient.error.name";
pub(crate) const NOT_FOUND: &str = "dbclient.error.not_found";
pub(crate) const OWNER: &str = "dbclient.error.owner";
pub(crate) const OWNS: &str = "dbclient.error.owns";
pub(crate) const PASSWORD: &str = "dbclient.error.password";
pub(crate) const PUBLIC_ADDRESS: &str = "dbclient.error.public_address";
pub(crate) const RESERVED: &str = "dbclient.error.reserved";
pub(crate) const RESTORE_DENIED: &str = "dbclient.error.restore_denied";
pub(crate) const RESTORE_FAILED: &str = "dbclient.error.restore_failed";
pub(crate) const RESTORE_FILE: &str = "dbclient.error.restore_file";
pub(crate) const RESTORE_LOGIN: &str = "dbclient.error.restore_login";
pub(crate) const RESTORE_PROGRAM: &str = "dbclient.error.restore_program";
pub(crate) const RESTORE_SPACE: &str = "dbclient.error.restore_space";
pub(crate) const RESTORE_STOPPED: &str = "dbclient.error.restore_stopped";
pub(crate) const RESTORE_TIMEOUT: &str = "dbclient.error.restore_timeout";
pub(crate) const RESTORE_VERSION: &str = "dbclient.error.restore_version";
pub(crate) const RIGHTS_LEFT: &str = "dbclient.error.rights_left";
pub(crate) const ROW_SECURITY: &str = "dbclient.error.row_security";
pub(crate) const SERVER: &str = "dbclient.error.server";
pub(crate) const TIMEOUT: &str = "dbclient.error.timeout";
pub(crate) const TLS: &str = "dbclient.error.tls";
pub(crate) const UNSUPPORTED: &str = "dbclient.error.unsupported";

#[derive(Clone, Copy)]
pub(crate) enum Reveal<'a> {
    Text(&'a Password),
    Nothing,
}

pub(crate) fn failure(key: &str, detail: impl Into<String>) -> KeelError {
    KeelError::with_key(code(key), key).param(DETAIL, cut(detail.into()))
}

fn cut(mut detail: String) -> String {
    if let Some((end, _)) = detail.char_indices().nth(DETAIL_LIMIT - 1)
        && detail[end..].chars().nth(1).is_some()
    {
        detail.truncate(end);
        detail.push('…');
    }
    detail
}

pub(crate) fn detail(error: &KeelError) -> String {
    error
        .params()
        .get(DETAIL)
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| error.key().to_owned())
}

fn code(key: &str) -> ErrorCode {
    match key {
        NAME | HOST | CLIENT_HOST | PASSWORD | UNSUPPORTED | DUMP_VERSION | RESTORE_VERSION => {
            ErrorCode::Validation
        }
        DENIED | RESERVED | OWNER | PUBLIC_ADDRESS | ROW_SECURITY | RESTORE_DENIED => {
            ErrorCode::Forbidden
        }
        EXISTS | BUSY | OWNS | RIGHTS_LEFT | MIXED => ErrorCode::Conflict,
        NOT_FOUND => ErrorCode::NotFound,
        CONNECT | LOST | AUTH | TLS | TIMEOUT | ENVIRONMENT | DUMP_PROGRAM | DUMP_SPACE
        | DUMP_STOPPED | DUMP_TIMEOUT | RESTORE_FILE | RESTORE_LOGIN | RESTORE_PROGRAM
        | RESTORE_SPACE | RESTORE_STOPPED | RESTORE_TIMEOUT => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    }
}

pub(crate) fn sqlx(error: sqlx::Error, reveal: Reveal<'_>) -> KeelError {
    match error {
        sqlx::Error::Database(database) => from_database(database.as_ref(), reveal),
        sqlx::Error::Tls(source) => failure(TLS, tls(source.downcast_ref::<rustls::Error>())),
        sqlx::Error::Io(source) => match source
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        {
            Some(refused) => failure(TLS, tls(Some(refused))),
            None => failure(CONNECT, connection(source.kind())),
        },
        sqlx::Error::Protocol(_) => failure(
            CONNECT,
            "the server answered outside the protocol of a database server",
        ),
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed => {
            failure(CONNECT, "the connection was lost")
        }
        sqlx::Error::RowNotFound => failure(NOT_FOUND, "the server returned no row"),
        sqlx::Error::ColumnDecode { index, .. } => {
            failure(INTERNAL, format!("the column {index} could not be read"))
        }
        sqlx::Error::Configuration(_) => failure(INTERNAL, "the connection options were refused"),
        _ => failure(INTERNAL, "the driver failed"),
    }
}

fn tls(refused: Option<&rustls::Error>) -> &'static str {
    use rustls::CertificateError as Certificate;
    match refused {
        Some(rustls::Error::InvalidCertificate(certificate)) => match certificate {
            Certificate::NotValidForName | Certificate::NotValidForNameContext { .. } => {
                "the certificate of the server is not valid for its name"
            }
            Certificate::Expired | Certificate::ExpiredContext { .. } => {
                "the certificate of the server has expired"
            }
            Certificate::NotValidYet | Certificate::NotValidYetContext { .. } => {
                "the certificate of the server is not valid yet"
            }
            Certificate::UnknownIssuer => {
                "the certificate of the server comes from an issuer the panel does not trust"
            }
            _ => "the certificate of the server was refused",
        },
        Some(_) => "the TLS handshake with the server failed",
        None => "the TLS connection could not be set up; the server may not offer TLS",
    }
}

fn connection(kind: std::io::ErrorKind) -> &'static str {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::ConnectionRefused => "the server refused the connection",
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof => "the server closed the connection",
        ErrorKind::TimedOut => "the connection timed out",
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
            "the server cannot be reached over the network"
        }
        _ => "the connection to the server failed",
    }
}

fn from_database(error: &dyn DatabaseError, reveal: Reveal<'_>) -> KeelError {
    let state = error
        .code()
        .map(|code| code.into_owned())
        .unwrap_or_default();
    let number = error
        .try_downcast_ref::<MySqlDatabaseError>()
        .map(MySqlDatabaseError::number);
    let key = match number {
        Some(number) => mysql_key(number),
        None => postgres_key(&state),
    };
    let label = match number {
        Some(number) => format!("error {number}"),
        None => format!("SQLSTATE {state}"),
    };
    let detail = match reveal {
        Reveal::Nothing => format!("{label}; {HIDDEN}"),
        Reveal::Text(_) => format!("{label}: {}", shown(error.message(), reveal)),
    };
    failure(key, detail)
}

pub(crate) fn number(error: &sqlx::Error) -> Option<u16> {
    match error {
        sqlx::Error::Database(database) => database
            .try_downcast_ref::<MySqlDatabaseError>()
            .map(MySqlDatabaseError::number),
        _ => None,
    }
}

pub(crate) fn undefined_database(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.code().as_deref() == Some(UNDEFINED_DATABASE),
        _ => false,
    }
}

fn postgres_key(state: &str) -> &'static str {
    match state {
        "28P01" | "28000" => AUTH,
        "42501" => DENIED,
        "42P04" | "42710" => EXISTS,
        "55006" | "2BP01" | "55P03" | "40P01" | "40001" | "53300" => BUSY,
        "57014" => TIMEOUT,
        UNDEFINED_DATABASE | "42704" => NOT_FOUND,
        "0A000" => UNSUPPORTED,
        other if other.starts_with("08") => CONNECT,
        _ => SERVER,
    }
}

fn mysql_key(number: u16) -> &'static str {
    match number {
        1045 | 1130 | 1698 | 2059 => AUTH,
        1251 => UNSUPPORTED,
        1044 | 1142 | 1143 | 1227 | 1370 | 1410 => DENIED,
        1007 | 1396 => EXISTS,
        1008 | 1049 | 1141 => NOT_FOUND,
        1040 | 1203 | 1205 | 1213 => BUSY,
        1969 | 3024 => TIMEOUT,
        _ => SERVER,
    }
}

fn shown(text: &str, reveal: Reveal<'_>) -> String {
    let Reveal::Text(password) = reveal else {
        return HIDDEN.to_owned();
    };
    let secret = password.expose();
    if !secret.is_empty() && text.contains(secret) {
        return HIDDEN.to_owned();
    }
    clip(text)
}

pub(crate) fn clip(text: &str) -> String {
    let mut clipped: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(CLIP)
        .collect();
    if text.chars().count() > CLIP {
        clipped.push('…');
    }
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_answers_the_code_its_cause_deserves() {
        assert_eq!(failure(NAME, "x").code(), ErrorCode::Validation);
        assert_eq!(failure(RESERVED, "x").code(), ErrorCode::Forbidden);
        assert_eq!(failure(EXISTS, "x").code(), ErrorCode::Conflict);
        assert_eq!(failure(MIXED, "x").code(), ErrorCode::Conflict);
        assert_eq!(failure(NOT_FOUND, "x").code(), ErrorCode::NotFound);
        assert_eq!(failure(AUTH, "x").code(), ErrorCode::Unavailable);
        assert_eq!(failure(SERVER, "x").code(), ErrorCode::Internal);
        assert_eq!(failure(RESTORE_VERSION, "x").code(), ErrorCode::Validation);
        assert_eq!(failure(RESTORE_DENIED, "x").code(), ErrorCode::Forbidden);
        assert_eq!(failure(RESTORE_LOGIN, "x").code(), ErrorCode::Unavailable);
        assert_eq!(failure(RESTORE_FAILED, "x").code(), ErrorCode::Internal);
        assert_eq!(postgres_key("28P01"), AUTH);
        assert_eq!(postgres_key("42P04"), EXISTS);
        assert_eq!(postgres_key("55006"), BUSY);
        assert_eq!(postgres_key("08006"), CONNECT);
        assert_eq!(postgres_key("XX000"), SERVER);
        assert_eq!(mysql_key(1045), AUTH);
        assert_eq!(mysql_key(1130), AUTH);
        assert_eq!(mysql_key(1129), SERVER);
        assert_eq!(mysql_key(1396), EXISTS);
        assert_eq!(mysql_key(1969), TIMEOUT);
        assert_eq!(mysql_key(1064), SERVER);
    }

    #[test]
    fn server_text_is_clipped_and_withheld_when_it_could_carry_the_password() {
        let password = Password::new("s3cr3t-pass");
        let database = sqlx::Error::Protocol("near 'IDENTIFIED BY s3cr3t-pass'".to_owned());
        let error = sqlx(database, Reveal::Text(&password));
        assert!(!error.to_string().contains("s3cr3t"), "{error}");
        for (length, kept) in [
            (DETAIL_LIMIT, DETAIL_LIMIT),
            (DETAIL_LIMIT + 1, DETAIL_LIMIT),
        ] {
            let wide = failure(SERVER, "é".repeat(length));
            let shown = detail(&wide);
            assert_eq!(shown.chars().count(), kept);
            assert_eq!(shown.ends_with('…'), length > DETAIL_LIMIT, "{length}");
        }
        let long = "x\n".repeat(300);
        let clipped = clip(&long);
        assert_eq!(clipped.chars().count(), CLIP + 1);
        assert!(!clipped.contains('\n'));
    }

    #[test]
    fn protocol_connection_and_tls_errors_carry_fixed_texts_and_nothing_from_the_other_side() {
        let banner = sqlx(
            sqlx::Error::Protocol("unexpected response from SSLRequest: 0x48".to_owned()),
            Reveal::Nothing,
        );
        assert_eq!(banner.key(), CONNECT);
        assert!(!banner.to_string().contains("0x48"), "{banner}");
        let length = std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "expected to read 5526600 bytes, got 64 bytes at EOF",
        );
        let length = sqlx(sqlx::Error::Io(length), Reveal::Nothing);
        assert_eq!(length.key(), CONNECT);
        assert!(!length.to_string().contains("5526600"), "{length}");
        let refused = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName),
        );
        let refused = sqlx(sqlx::Error::Io(refused), Reveal::Nothing);
        assert_eq!(refused.key(), TLS);
        assert!(
            refused.to_string().contains("not valid for its name"),
            "{refused}"
        );
        let named =
            rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForNameContext {
                expected: rustls::pki_types::ServerName::try_from("db.internal").unwrap(),
                presented: vec!["attacker.example".to_owned()],
            });
        let named = sqlx(sqlx::Error::Tls(Box::new(named)), Reveal::Nothing);
        assert_eq!(named.key(), TLS);
        assert!(!named.to_string().contains("attacker"), "{named}");
        let plain = sqlx(
            sqlx::Error::Tls("server does not support TLS".into()),
            Reveal::Nothing,
        );
        assert_eq!(plain.key(), TLS);
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        assert_eq!(sqlx(sqlx::Error::Io(reset), Reveal::Nothing).key(), CONNECT);
    }
}
