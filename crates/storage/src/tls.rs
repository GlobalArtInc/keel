use std::error::Error as StdError;
use std::io;
use std::sync::Arc;

use rustls::ClientConfig;
use rustls::crypto::ring;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use rustls_platform_verifier::Verifier;

use crate::address::Barred;
use crate::fault::{Fault, Invalid};

const ALPN: &[u8] = b"http/1.1";
const CA_CAP: usize = 64 << 10;

pub(crate) fn config(ca: Option<&str>) -> Result<ClientConfig, Invalid> {
    let provider = Arc::new(ring::default_provider());
    let verifier = Verifier::new_with_extra_roots(roots(ca)?, Arc::clone(&provider))
        .map_err(|_| ca.map_or(Invalid::Trust, |_| Invalid::Ca))?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Invalid::Trust)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(config)
}

fn roots(ca: Option<&str>) -> Result<Vec<CertificateDer<'static>>, Invalid> {
    let Some(ca) = ca else {
        return Ok(Vec::new());
    };
    if ca.len() > CA_CAP {
        return Err(Invalid::Ca);
    }
    let found: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(ca.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|_| Invalid::Ca)?;
    if found.is_empty() {
        return Err(Invalid::Ca);
    }
    Ok(found)
}

pub(crate) fn fault(error: &reqwest::Error) -> Fault {
    let mut next: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(error) = next {
        if let Some(Barred(fault)) = error.downcast_ref::<Barred>() {
            return fault.clone();
        }
        if let Some(found) = error.downcast_ref::<rustls::Error>() {
            return match found {
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                    Fault::Certificate
                }
                _ => Fault::Handshake,
            };
        }
        next = inner(error);
    }
    Fault::Unreachable
}

fn inner<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a (dyn StdError + 'static)> {
    match error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
    {
        Some(wrapped) => Some(wrapped),
        None => error.source(),
    }
}
