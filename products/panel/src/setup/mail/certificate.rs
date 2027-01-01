use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel::setup::{Fault, Found, Rights, Setup};
use keel_hosting_mail::wiring::POSTCONF;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair,
    PKCS_ECDSA_P256_SHA256,
};

use super::{DOVECOT_CONF, DOVECOT_FOLDER, DROP_IN, DROP_INS, FOR_A_QUESTION};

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
    let mut files = vec![
        DOVECOT_CONF.to_owned(),
        format!("{DOVECOT_FOLDER}/local.conf"),
    ];
    for name in setup.names(DROP_INS)? {
        let file = format!("{DROP_INS}/{name}");
        if name.ends_with(".conf") && file != DROP_IN {
            files.push(file);
        }
    }
    for file in files {
        let text = setup.text(&file)?.unwrap_or_default();
        if text.lines().any(names_another) {
            return Ok(true);
        }
    }
    let [certificate, _] = PACKAGED;
    let packaged = setup.text(certificate)?;
    Ok(packaged.is_some() && packaged != setup.text(SNAKEOIL)?)
}

fn names_another(line: &str) -> bool {
    let Some((name, value)) = line.split_once('=') else {
        return false;
    };
    let value = value.split_whitespace().next().unwrap_or_default();
    let value = value.trim_matches('"');
    SETTINGS.contains(&name.trim()) && !value.is_empty() && !PACKAGED.contains(&value)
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
            ("#ssl_server_cert_file = /etc/ssl/own.pem", false),
            ("ssl_server_cert_file =", false),
            ("  ssl_server_cert_file = \"/etc/ssl/own.pem\"", true),
            ("ssl_server_key_file = /etc/ssl/own.key # of root", true),
        ] {
            assert_eq!(names_another(line), is_another, "{line}");
        }
    }
}
