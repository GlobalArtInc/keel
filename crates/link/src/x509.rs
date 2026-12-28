use std::time::Duration;

use rustls::pki_types::{CertificateDer, UnixTime};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::names::Name;
use crate::pki::{Fingerprint, PkiError, PublicKey};

pub(crate) fn fingerprint(certificate: &CertificateDer<'_>) -> Result<Fingerprint, PkiError> {
    Ok(Fingerprint::of(parse(certificate)?.public_key().raw))
}

pub(crate) fn public_key(certificate: &CertificateDer<'_>) -> Result<PublicKey, PkiError> {
    PublicKey::from_bytes(&parse(certificate)?.public_key().subject_public_key.data)
}

pub(crate) fn common_name(certificate: &CertificateDer<'_>) -> Result<String, PkiError> {
    parse(certificate)?
        .subject()
        .iter_common_name()
        .next()
        .and_then(|name| name.as_str().ok())
        .map(str::to_owned)
        .ok_or(PkiError::Certificate)
}

pub(crate) fn name(certificate: &CertificateDer<'_>) -> Result<Name, PkiError> {
    let certificate = parse(certificate)?;
    let names = certificate
        .subject_alternative_name()
        .map_err(|_| PkiError::Certificate)?
        .map(|extension| extension.value.general_names.as_slice());
    match names {
        Some([GeneralName::DNSName(name)]) => Ok(name.parse()?),
        _ => Err(PkiError::Certificate),
    }
}

pub(crate) fn not_before(certificate: &CertificateDer<'_>) -> Result<UnixTime, PkiError> {
    let seconds = parse(certificate)?.validity().not_before.timestamp();
    u64::try_from(seconds)
        .map(|seconds| UnixTime::since_unix_epoch(Duration::from_secs(seconds)))
        .map_err(|_| PkiError::Certificate)
}

fn parse<'a>(certificate: &'a CertificateDer<'_>) -> Result<X509Certificate<'a>, PkiError> {
    match X509Certificate::from_der(certificate.as_ref()) {
        Ok(([], certificate)) => Ok(certificate),
        _ => Err(PkiError::Certificate),
    }
}
