use std::collections::HashSet;
use std::error::Error as StdError;
use std::io;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ResolvesClientCert, WebPkiServerVerifier};
use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{
    AlertDescription, CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore,
    SignatureScheme,
};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};
use zeroize::Zeroize;

use crate::credential::{Credential, SecretText};
use crate::error::clip;

const ALPN: &[u8] = b"http/1.1";
const PRIVATE: &str = "PRIVATE KEY-----";
const API_NAMES: [&str; 2] = [
    "kubernetes.default.svc",
    "kubernetes.default.svc.cluster.local",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CertificateFault {
    #[error("the certificate of the cluster is not signed by the given authority")]
    UnknownIssuer,
    #[error("the certificate of the cluster is issued for another name")]
    WrongName,
    #[error("the certificate of the server does not name a Kubernetes API")]
    NotKubernetes,
    #[error("the certificate of the cluster has expired")]
    Expired,
    #[error("the certificate of the cluster is not valid yet")]
    NotYetValid,
    #[error("the certificate of the cluster is not acceptable")]
    Unacceptable,
    #[error("the certificate of the authority is not readable")]
    Authority,
    #[error("the client certificate is not readable")]
    ClientCertificate,
    #[error("the key of the client certificate is not readable or belongs to another certificate")]
    ClientKey,
    #[error("the cluster does not accept the client certificate")]
    ClientRefused,
}

impl CertificateFault {
    pub fn key(self) -> &'static str {
        match self {
            Self::UnknownIssuer => "unknown_issuer",
            Self::WrongName => "wrong_name",
            Self::NotKubernetes => "not_kubernetes",
            Self::Expired => "expired",
            Self::NotYetValid => "not_yet_valid",
            Self::Unacceptable => "unacceptable",
            Self::Authority => "authority",
            Self::ClientCertificate => "client_certificate",
            Self::ClientKey => "client_key",
            Self::ClientRefused => "client_refused",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Names {
    Address,
    AddressAndKubernetes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority(String);

impl Authority {
    pub fn from_pem(text: &str) -> Result<Self, CertificateFault> {
        if holds_key(text) {
            return Err(CertificateFault::Authority);
        }
        let authority = Self(text.trim().to_owned());
        authority.roots()?;
        Ok(authority)
    }

    pub fn pem(&self) -> &str {
        &self.0
    }

    pub fn is_single(&self) -> bool {
        certificates(&self.0).is_some_and(|found| found.len() == 1)
    }

    pub fn holds_the_same(&self, other: &Self) -> bool {
        let set = |authority: &Self| {
            certificates(&authority.0).map(|found| found.into_iter().collect::<HashSet<_>>())
        };
        set(self)
            .zip(set(other))
            .is_some_and(|(own, other)| own == other)
    }

    pub fn until(&self) -> Option<DateTime<Utc>> {
        certificates(&self.0)?
            .iter()
            .filter_map(|der| Certificate::read(der))
            .map(|certificate| certificate.not_after)
            .max()
    }

    fn roots(&self) -> Result<RootCertStore, CertificateFault> {
        let mut roots = RootCertStore::empty();
        for certificate in certificates(&self.0).ok_or(CertificateFault::Authority)? {
            roots
                .add(certificate)
                .map_err(|_| CertificateFault::Authority)?;
        }
        Ok(roots)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    pub name: String,
    pub not_after: DateTime<Utc>,
}

impl Certificate {
    pub(crate) fn read(der: &[u8]) -> Option<Self> {
        let (_, certificate) = X509Certificate::from_der(der).ok()?;
        let common = certificate
            .subject()
            .iter_common_name()
            .find_map(|name| name.as_str().ok());
        let alternative = certificate.subject_alternative_name().ok().flatten();
        let host = alternative.iter().find_map(|names| {
            names
                .value
                .general_names
                .iter()
                .find_map(|name| match name {
                    GeneralName::DNSName(name) => Some(*name),
                    _ => None,
                })
        });
        Some(Self {
            name: clip(common.or(host).unwrap_or_default()),
            not_after: DateTime::from_timestamp(certificate.validity().not_after.timestamp(), 0)?,
        })
    }
}

#[derive(Debug)]
struct NamedKubernetes(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for NamedKubernetes {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verified = self.0.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        if names_an_api(end_entity) {
            Ok(verified)
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

fn names_an_api(der: &[u8]) -> bool {
    let Ok((_, certificate)) = X509Certificate::from_der(der) else {
        return false;
    };
    let Ok(Some(alternative)) = certificate.subject_alternative_name() else {
        return false;
    };
    alternative
        .value
        .general_names
        .iter()
        .any(|name| match name {
            GeneralName::DNSName(name) => {
                API_NAMES.iter().any(|api| api.eq_ignore_ascii_case(name))
            }
            _ => false,
        })
}

pub(crate) fn config(
    authority: &Authority,
    credential: &Credential,
    names: Names,
) -> Result<ClientConfig, CertificateFault> {
    let provider = Arc::new(ring::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| CertificateFault::Unacceptable)?;
    let roots = authority.roots()?;
    let builder = match names {
        Names::Address => builder.with_root_certificates(roots),
        Names::AddressAndKubernetes => {
            let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .map_err(|_| CertificateFault::Authority)?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NamedKubernetes(verifier)))
        }
    };
    let mut config = match credential {
        Credential::Token(_) => builder.with_no_client_auth(),
        Credential::ClientCertificate { cert, key } => {
            builder.with_client_cert_resolver(identity(cert, key)?)
        }
    };
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(config)
}

pub(crate) fn identity(
    cert: &str,
    key: &SecretText,
) -> Result<Arc<dyn ResolvesClientCert>, CertificateFault> {
    let chain = certificates(cert).ok_or(CertificateFault::ClientCertificate)?;
    let mut der = PrivateKeyDer::from_pem_slice(key.expose().as_bytes())
        .map_err(|_| CertificateFault::ClientKey)?;
    let signing = ring::sign::any_supported_type(&der);
    der.zeroize();
    let certified = CertifiedKey::new(chain, signing.map_err(|_| CertificateFault::ClientKey)?);
    certified
        .keys_match()
        .map_err(|_| CertificateFault::ClientKey)?;
    Ok(Arc::new(SingleCertAndKey::from(certified)))
}

pub(crate) fn holds_key(pem: &str) -> bool {
    pem.contains(PRIVATE)
}

fn certificates(pem: &str) -> Option<Vec<CertificateDer<'static>>> {
    if holds_key(pem) {
        return None;
    }
    let found = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (!found.is_empty()).then_some(found)
}

pub(crate) fn fault(error: &(dyn StdError + 'static)) -> Option<CertificateFault> {
    match cause(error)? {
        rustls::Error::InvalidCertificate(reason) => Some(match reason {
            CertificateError::UnknownIssuer | CertificateError::BadSignature => {
                CertificateFault::UnknownIssuer
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                CertificateFault::WrongName
            }
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                CertificateFault::Expired
            }
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                CertificateFault::NotYetValid
            }
            CertificateError::ApplicationVerificationFailure => CertificateFault::NotKubernetes,
            _ => CertificateFault::Unacceptable,
        }),
        rustls::Error::NoCertificatesPresented => Some(CertificateFault::Unacceptable),
        rustls::Error::AlertReceived(
            AlertDescription::BadCertificate
            | AlertDescription::UnsupportedCertificate
            | AlertDescription::CertificateRevoked
            | AlertDescription::CertificateExpired
            | AlertDescription::CertificateUnknown
            | AlertDescription::UnknownCA
            | AlertDescription::AccessDenied
            | AlertDescription::CertificateRequired,
        ) => Some(CertificateFault::ClientRefused),
        _ => None,
    }
}

fn cause<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a rustls::Error> {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(found) = error.downcast_ref::<rustls::Error>() {
            return Some(found);
        }
        next = inner(error);
    }
    None
}

pub(crate) fn inner<'a>(
    error: &'a (dyn StdError + 'static),
) -> Option<&'a (dyn StdError + 'static)> {
    match error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
    {
        Some(wrapped) => Some(wrapped),
        None => error.source(),
    }
}
