use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel::setup::{Fault, Found, Rights, Setup};
use keel_hosting_mail::wiring::POSTCONF;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair,
    PKCS_ECDSA_P256_SHA256,
};

use super::{
    ALL_DROP_INS, DOVECONF, DOVECOT_CONF, DOVECOT_FOLDER, DROP_IN, DROP_INS, FOR_A_QUESTION,
    OUR_DROP_IN, answer_of, included,
};

pub(super) const PEM: &str = "/etc/ssl/keel/keel-panel-mail.pem";
const FOLDER: (&str, Rights) = (
    "/etc/ssl/keel",
    Rights {
        user: "root",
        group: "root",
        mode: 0o700,
    },
);
const FOR_ROOT_ALONE: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o600,
};
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const TEN_YEARS: Duration = Duration::from_secs(3650 * 24 * 60 * 60);
const HOST_NAME: [&str; 2] = ["-xh", "myhostname"];
const SETTINGS: [&str; 2] = ["ssl_server_cert_file", "ssl_server_key_file"];
const WITHIN: &str = "ssl_server_";
const PACKAGED: [&str; 2] = [
    "/etc/dovecot/private/dovecot.pem",
    "/etc/dovecot/private/dovecot.key",
];
const SNAKEOIL: &str = "/etc/ssl/certs/ssl-cert-snakeoil.pem";

pub(super) fn place(setup: &mut Setup<'_>, found: &Found) -> Result<(), Fault> {
    setup.folder(FOLDER.0, FOLDER.1)?;
    if found.content().is_some() {
        return setup.own_file(PEM, FOR_ROOT_ALONE);
    }
    let pair = match setup.is_check() {
        true => String::new(),
        false => {
            let name = setup.ask(POSTCONF, &HOST_NAME, FOR_A_QUESTION)?;
            let name = name.whole()?.out.trim().to_owned();
            pair(&name, SystemTime::now()).map_err(|error| {
                Fault::refused(
                    "postfix_check",
                    format!(
                        "no certificate can be made for the name {name:?}, which postfix has as myhostname: {error}"
                    ),
                )
            })?
        }
    };
    let pair = pair.as_bytes();
    setup.write(found, pair, FOR_ROOT_ALONE, None).map(drop)
}

fn pair(name: &str, now: SystemTime) -> Result<String, rcgen::Error> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let mut params = CertificateParams::new(vec![name.to_owned()])?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, name);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let epoch = rcgen::date_time_ymd(1970, 1, 1);
    params.not_before = epoch + now.saturating_sub(DAY);
    params.not_after = epoch + now + TEN_YEARS;
    let certificate = params.self_signed(&key)?;
    Ok(key.serialize_pem() + &certificate.pem())
}

pub(super) fn is_given_to_dovecot(setup: &Setup<'_>) -> Result<bool, Fault> {
    let trial = setup.trial(&without_ours(setup)?)?;
    let path = trial.path().to_string_lossy();
    let [certificate, key] = SETTINGS;
    let read = answer_of(
        setup,
        DOVECONF,
        &["-c", &path, certificate, key],
        "dovecot_check",
    )?;
    if read.lines().any(names_another) {
        return Ok(true);
    }
    let [certificate, _] = PACKAGED;
    let packaged = setup.text(certificate)?;
    Ok(packaged.is_some() && packaged != setup.text(SNAKEOIL)?)
}

fn without_ours(setup: &Setup<'_>) -> Result<String, Fault> {
    let mut others = String::new();
    for name in setup.names(DROP_INS)? {
        let file = format!("{DROP_INS}/{name}");
        if name.ends_with(".conf") && !name.starts_with('.') && file != DROP_IN {
            others.push_str(&format!("!include {file}\n"));
        }
    }
    let text = setup.text(DOVECOT_CONF)?.unwrap_or_default();
    Ok(text
        .lines()
        .map(|line| match included(line) {
            Some((_, ALL_DROP_INS)) => others.clone(),
            Some((_, OUR_DROP_IN)) => String::new(),
            Some((verb, file)) if !file.starts_with('/') => {
                format!("{verb} {DOVECOT_FOLDER}/{file}\n")
            }
            _ => format!("{line}\n"),
        })
        .collect())
}

fn names_another(line: &str) -> bool {
    let Some((name, value)) = line.split_once('=') else {
        return false;
    };
    let (name, value) = (name.trim(), value.trim().trim_matches('"'));
    let is_one_of_these = SETTINGS
        .iter()
        .any(|setting| *setting == name || setting.strip_prefix(WITHIN) == Some(name));
    is_one_of_these && !value.is_empty() && !PACKAGED.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pair_is_one_file_with_the_key_before_its_certificate() {
        let pair = pair("mail.example.test", SystemTime::now()).unwrap();
        let begins: Vec<&str> = pair
            .lines()
            .filter(|line| line.starts_with("-----BEGIN "))
            .collect();
        assert_eq!(
            begins,
            ["-----BEGIN PRIVATE KEY-----", "-----BEGIN CERTIFICATE-----"]
        );
        assert!(pair.ends_with("-----END CERTIFICATE-----\n"));
    }

    #[test]
    fn a_certificate_that_is_not_of_the_package_is_seen() {
        for (line, is_another) in [
            (
                "ssl_server_cert_file = /etc/dovecot/private/dovecot.pem",
                false,
            ),
            (
                "ssl_server_key_file=/etc/dovecot/private/dovecot.key",
                false,
            ),
            ("ssl_server_cert_file =", false),
            ("  ssl_server_cert_file = \"/etc/ssl/own.pem\"", true),
            ("ssl_server_key_file = /etc/ssl/own.key", true),
            ("  cert_file = /etc/ssl/own.pem", true),
            ("  cert_file = /etc/dovecot/private/dovecot.pem", false),
            ("ssl_client_cert_file = /etc/ssl/own.pem", false),
        ] {
            assert_eq!(names_another(line), is_another, "{line}");
        }
    }
}
