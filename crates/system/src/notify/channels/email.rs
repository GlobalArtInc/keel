use std::time::Duration;

use keel_sdk::{KeelError, Result, Secret};
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use super::{Security, StoredEmail};

pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const SUBJECT_LIMIT: usize = 150;
pub const ERROR_ADDRESS: &str = "notify.error.email_address";
pub const ERROR_TRANSPORT: &str = "notify.error.email_transport";
pub const ERROR_SEND: &str = "notify.error.email_send";

pub struct Mail<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
}

pub fn transport(
    email: &StoredEmail,
    password: Option<Secret>,
) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let transport = |error: lettre::transport::smtp::Error| {
        KeelError::unavailable(ERROR_TRANSPORT)
            .param("host", email.host.as_str())
            .param("reason", error.to_string())
            .source(error)
    };
    let mut builder = match email.security {
        Security::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&email.host),
        Security::Starttls => {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&email.host).map_err(transport)?
        }
        Security::Tls => {
            AsyncSmtpTransport::<Tokio1Executor>::relay(&email.host).map_err(transport)?
        }
    }
    .port(email.port)
    .timeout(Some(TIMEOUT));
    if let Some(username) = &email.username {
        let password = password.map(Secret::into_inner).unwrap_or_default();
        builder = builder.credentials(Credentials::new(username.clone(), password));
    }
    Ok(builder.build())
}

pub fn subject_line(subject: &str) -> String {
    subject
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(SUBJECT_LIMIT)
        .collect()
}

pub fn message(email: &StoredEmail, mail: &Mail<'_>) -> Result<Message> {
    let address = |field: &str, value: &str| {
        value.parse::<lettre::message::Mailbox>().map_err(|error| {
            KeelError::validation(ERROR_ADDRESS)
                .field(format!("email.{field}"))
                .param("value", value)
                .source(error)
        })
    };
    Message::builder()
        .from(address("from", &email.from)?)
        .to(address("to", mail.to)?)
        .subject(subject_line(mail.subject))
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body.to_owned())
        .map_err(|error| unsent(KeelError::internal(ERROR_SEND), &email.host, error))
}

pub async fn send(email: &StoredEmail, password: Option<Secret>, mail: &Mail<'_>) -> Result<()> {
    let transport = transport(email, password)?;
    let message = message(email, mail)?;
    transport
        .send(message)
        .await
        .map_err(|error| unsent(KeelError::unavailable(ERROR_SEND), &email.host, error))?;
    Ok(())
}

fn unsent(
    refusal: KeelError,
    host: &str,
    error: impl std::error::Error + Send + Sync + 'static,
) -> KeelError {
    refusal
        .param("host", host)
        .param("reason", error.to_string())
        .source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(security: Security) -> StoredEmail {
        StoredEmail {
            host: "mail.example.org".into(),
            port: 2525,
            security,
            username: Some("keel".into()),
            password: None,
            from: "Keel <keel@example.org>".into(),
            to: "ops@example.org".into(),
        }
    }

    #[test]
    fn a_transport_builds_for_every_security_and_a_bad_address_names_its_field() {
        for security in Security::ALL {
            transport(&email(security), Some(Secret::new("pw"))).expect("the transport builds");
        }
        let mail = Mail {
            to: "ops@example.org",
            subject: "Hello",
            body: "World",
        };
        message(&email(Security::None), &mail).expect("the message builds");
        let broken = Mail {
            to: "not an address",
            ..mail
        };
        let error = message(&email(Security::None), &broken).expect_err("the address is refused");
        assert_eq!(error.key(), ERROR_ADDRESS);
        assert_eq!(error.field_path(), Some("email.to"));
    }

    #[test]
    fn a_subject_loses_its_control_characters_and_is_cut_at_the_limit() {
        assert_eq!(subject_line("a\r\nBcc: x\t\u{7}b"), "a  Bcc: x  b");
        assert_eq!(
            subject_line(&"я".repeat(200)).chars().count(),
            SUBJECT_LIMIT
        );
        let mail = Mail {
            to: "ops@example.org",
            subject: "Problem\r\nBcc: spy@example.org",
            body: "World",
        };
        let formatted = message(&email(Security::None), &mail)
            .expect("the message builds")
            .formatted();
        let text = String::from_utf8_lossy(&formatted);
        assert!(
            text.contains("Subject: Problem  Bcc: spy@example.org\r\n"),
            "{text}"
        );
        assert!(!text.contains("\r\nBcc:"), "{text}");
    }

    #[test]
    fn a_mail_that_was_not_built_names_the_host_and_the_reason() {
        let error = unsent(
            KeelError::internal(ERROR_SEND),
            "mail.example.org",
            lettre::error::Error::MissingTo,
        );
        assert_eq!(error.params()["host"], "mail.example.org");
        assert_eq!(
            keel_sdk::types::unfilled(
                include_str!("../../../i18n/notify/en.json"),
                error.key(),
                error.params()
            ),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
