use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
    PublicKeyData, SignatureAlgorithm,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};

use crate::message::{Hidden, LARGEST};
use crate::names::{self, NameError};
use crate::x509;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const YEAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);
const TWENTY_YEARS: Duration = Duration::from_secs((20 * 365 + 5) * 24 * 60 * 60);
const END_OF_9999: u64 = 253_402_300_799;
const POINT: usize = 65;
const UNCOMPRESSED: u8 = 4;
const SHORT: usize = 16;
const DIGEST_PREFIX: &str = "sha256:";
const SESSION_KEY: &[u8] = b"keel-link session key 1";
const SESSION_RECORD: &str = "keel-link session 1";
const CERTIFICATE_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const CERTIFICATE_END: &str = "-----END CERTIFICATE-----";

#[derive(Debug, thiserror::Error)]
pub enum PkiError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("the key is not one ECDSA P-256 private key in PKCS#8 PEM")]
    Key,
    #[error("the public key is not an uncompressed point of P-256")]
    PublicKey,
    #[error("the certificate is not one readable X.509 certificate of the expected form")]
    Certificate,
    #[error("the certificate of the authority belongs to another key or another installation")]
    Authority,
    #[error("the fingerprint is not the SHA-256 of a public key, 64 hex digits")]
    Fingerprint,
    #[error("the clock is at a time no certificate can carry")]
    Time,
    #[error("the term or the number of the session is outside 1 to 2^53 - 1")]
    Session,
    #[error("the certificate could not be issued: {0}")]
    Issue(#[source] rcgen::Error),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub(crate) fn of(key_info: &[u8]) -> Self {
        Self(Sha256::digest(key_info).into())
    }

    pub fn of_certificate(pem: &str) -> Result<Self, PkiError> {
        x509::fingerprint(&certificate(pem)?)
    }

    pub fn short(&self) -> String {
        self.0[..SHORT]
            .chunks(2)
            .map(hex)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

impl FromStr for Fingerprint {
    type Err = PkiError;

    fn from_str(text: &str) -> Result<Self, PkiError> {
        let digits = text.strip_prefix(DIGEST_PREFIX).unwrap_or(text).as_bytes();
        let mut digest = [0; 32];
        if digits.len() != digest.len() * 2 {
            return Err(PkiError::Fingerprint);
        }
        for (byte, pair) in digest.iter_mut().zip(digits.chunks(2)) {
            for digit in pair {
                let digit = char::from(*digit)
                    .to_digit(16)
                    .and_then(|digit| u8::try_from(digit).ok())
                    .ok_or(PkiError::Fingerprint)?;
                *byte = *byte << 4 | digit;
            }
        }
        Ok(Self(digest))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey([u8; POINT]);

impl PublicKey {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PkiError> {
        match <[u8; POINT]>::try_from(bytes) {
            Ok(point) if point[0] == UNCOMPRESSED => Ok(Self(point)),
            _ => Err(PkiError::PublicKey),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.subject_public_key_info())
    }
}

impl PublicKeyData for PublicKey {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ECDSA_P256_SHA256
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&STANDARD.encode(self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint())
    }
}

impl FromStr for PublicKey {
    type Err = PkiError;

    fn from_str(text: &str) -> Result<Self, PkiError> {
        let bytes = STANDARD.decode(text).map_err(|_| PkiError::PublicKey)?;
        Self::from_bytes(&bytes)
    }
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

pub struct NodeKey {
    pair: KeyPair,
    public_key: PublicKey,
}

impl NodeKey {
    pub fn generate() -> Result<Self, PkiError> {
        KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(PkiError::Issue)
            .and_then(Self::of)
    }

    pub fn from_pem(pem: &str) -> Result<Self, PkiError> {
        KeyPair::from_pkcs8_pem_and_sign_algo(pem, &PKCS_ECDSA_P256_SHA256)
            .map_err(|_| PkiError::Key)
            .and_then(Self::of)
    }

    fn of(pair: KeyPair) -> Result<Self, PkiError> {
        let public_key = PublicKey::from_bytes(pair.public_key_raw())?;
        Ok(Self { pair, public_key })
    }

    pub fn pem(&self) -> String {
        self.pair.serialize_pem()
    }

    pub fn public_key(&self) -> &PublicKey {
        &self.public_key
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.public_key.fingerprint()
    }

    pub(crate) fn der(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.pair.serialize_der()).into()
    }
}

impl fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeKey({})", self.fingerprint())
    }
}

pub struct PanelPair {
    pub(crate) chain: Vec<CertificateDer<'static>>,
    pub(crate) key: NodeKey,
}

impl fmt::Debug for PanelPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PanelPair({})", self.key.fingerprint())
    }
}

pub struct Issued {
    pub certificate: String,
    pub fingerprint: Fingerprint,
    pub not_after: SystemTime,
}

impl fmt::Debug for Issued {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issued")
            .field("fingerprint", &self.fingerprint)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

pub struct Authority {
    instance: String,
    issuer: Issuer<'static, KeyPair>,
    sessions: Hmac<Sha256>,
    certificate: CertificateDer<'static>,
    certificate_pem: String,
}

impl Authority {
    pub fn create(instance: &str, now: SystemTime) -> Result<Self, PkiError> {
        let key = NodeKey::generate()?.pair;
        let mut params = authority(instance)?;
        lasting(&mut params, now, TWENTY_YEARS)?;
        let certificate = params.self_signed(&key).map_err(PkiError::Issue)?;
        Ok(Self {
            instance: instance.to_owned(),
            certificate: certificate.der().clone(),
            certificate_pem: certificate.pem(),
            sessions: sessions(&key)?,
            issuer: Issuer::new(params, key),
        })
    }

    pub fn open(instance: &str, certificate_pem: &str, key_pem: &str) -> Result<Self, PkiError> {
        let key = NodeKey::from_pem(key_pem)?;
        let params = authority(instance)?;
        let certificate = certificate(certificate_pem)?;
        if x509::fingerprint(&certificate)? != key.fingerprint()
            || x509::common_name(&certificate)? != authority_name(instance)
        {
            return Err(PkiError::Authority);
        }
        Ok(Self {
            instance: instance.to_owned(),
            certificate,
            certificate_pem: certificate_pem.to_owned(),
            sessions: sessions(&key.pair)?,
            issuer: Issuer::new(params, key.pair),
        })
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn certificate_pem(&self) -> &str {
        &self.certificate_pem
    }

    pub fn key_pem(&self) -> String {
        self.issuer.key().serialize_pem()
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.issuer.key().subject_public_key_info())
    }

    pub fn panel(&self, now: SystemTime) -> Result<PanelPair, PkiError> {
        let key = NodeKey::generate()?;
        let name = names::panel_name(&self.instance)?;
        let usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let (certificate, _) = self.issue(name, "Keel panel", usages, &key.public_key, now)?;
        Ok(PanelPair {
            chain: vec![certificate.der().clone(), self.certificate.clone()],
            key,
        })
    }

    pub fn node(
        &self,
        node: &str,
        public_key: &PublicKey,
        now: SystemTime,
    ) -> Result<Issued, PkiError> {
        let name = names::node_name(node, &self.instance)?;
        let usages = vec![
            ExtendedKeyUsagePurpose::ClientAuth,
            ExtendedKeyUsagePurpose::ServerAuth,
        ];
        let (certificate, not_after) = self.issue(name, "Keel node", usages, public_key, now)?;
        Ok(Issued {
            certificate: certificate.pem(),
            fingerprint: public_key.fingerprint(),
            not_after,
        })
    }

    pub fn session_proof(&self, node: &str, term: i64, session: i64) -> Result<Hidden, PkiError> {
        let proof = self.session(node, term, session)?.finalize().into_bytes();
        Ok(Hidden::new(format!("{term}.{}", STANDARD.encode(proof))))
    }

    pub fn proves(&self, node: &str, session: i64, proof: &str) -> Option<i64> {
        let (written, proof) = proof.split_once('.')?;
        let term = written.parse::<i64>().ok()?;
        if term.to_string() != written {
            return None;
        }
        let expected = self.session(node, term, session).ok()?;
        let proof = STANDARD.decode(proof).ok()?;
        expected.verify_slice(&proof).ok().map(|()| term)
    }

    fn session(&self, node: &str, term: i64, session: i64) -> Result<Hmac<Sha256>, PkiError> {
        if !names::is_number(node) {
            return Err(NameError::Number.into());
        }
        if ![term, session]
            .iter()
            .all(|number| (1..=LARGEST).contains(number))
        {
            return Err(PkiError::Session);
        }
        let record = format!(
            "{SESSION_RECORD}\n{}\n{node}\n{term}\n{session}",
            self.instance
        );
        Ok(self.sessions.clone().chain_update(record))
    }

    fn issue(
        &self,
        name: String,
        subject: &str,
        usages: Vec<ExtendedKeyUsagePurpose>,
        public_key: &impl PublicKeyData,
        now: SystemTime,
    ) -> Result<(Certificate, SystemTime), PkiError> {
        let mut params = CertificateParams::new([name]).map_err(PkiError::Issue)?;
        params.distinguished_name = common_name(subject);
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = usages;
        let not_after = lasting(&mut params, now, YEAR)?;
        let certificate = params
            .signed_by(public_key, &self.issuer)
            .map_err(PkiError::Issue)?;
        Ok((certificate, not_after))
    }
}

impl fmt::Debug for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authority")
            .field("instance", &self.instance)
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

pub(crate) fn certificate(pem: &str) -> Result<CertificateDer<'static>, PkiError> {
    let text = pem.trim();
    let alone = text
        .strip_prefix(CERTIFICATE_BEGIN)
        .and_then(|rest| rest.strip_suffix(CERTIFICATE_END))
        .is_some_and(|body| !body.contains('-'));
    if !alone {
        return Err(PkiError::Certificate);
    }
    CertificateDer::from_pem_slice(text.as_bytes()).map_err(|_| PkiError::Certificate)
}

fn sessions(authority: &KeyPair) -> Result<Hmac<Sha256>, PkiError> {
    let own = keyed(authority.serialized_der())?.chain_update(SESSION_KEY);
    keyed(&own.finalize().into_bytes())
}

fn keyed(key: &[u8]) -> Result<Hmac<Sha256>, PkiError> {
    Hmac::new_from_slice(key).map_err(|_| PkiError::Key)
}

fn authority_name(instance: &str) -> String {
    format!("Keel {instance}")
}

fn authority(instance: &str) -> Result<CertificateParams, PkiError> {
    if !names::is_number(instance) {
        return Err(NameError::Number.into());
    }
    let mut params = CertificateParams::default();
    params.distinguished_name = common_name(&authority_name(instance));
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    Ok(params)
}

fn common_name(name: &str) -> DistinguishedName {
    let mut distinguished = DistinguishedName::new();
    distinguished.push(DnType::CommonName, name);
    distinguished
}

fn lasting(
    params: &mut CertificateParams,
    now: SystemTime,
    validity: Duration,
) -> Result<SystemTime, PkiError> {
    let now = now
        .duration_since(UNIX_EPOCH)
        .map(|since| Duration::from_secs(since.as_secs()))
        .map_err(|_| PkiError::Time)?;
    let from = now.checked_sub(DAY).ok_or(PkiError::Time)?;
    let until = now
        .checked_add(validity)
        .filter(|until| until.as_secs() <= END_OF_9999)
        .ok_or(PkiError::Time)?;
    let epoch = rcgen::date_time_ymd(1970, 1, 1);
    params.not_before = epoch + from;
    params.not_after = epoch + until;
    UNIX_EPOCH.checked_add(until).ok_or(PkiError::Time)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
    const ANOTHER: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T9";
    const NODE: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVW";
    const PEER: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVX";
    const RFC_6979_KEY: &str = concat!(
        "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgya+p2EW6dRZrXCFX",
        "Z7HWk05Qw9s26JsSe4piKxIPZyGhRANCAARg/tS6JVqdMclh63TGNW1owEm4kjth",
        "+mzmaWIuYPKftnkD/hAIuLyZpBrp6VYovGTy8bIMLX6fUXejwpTURiKZ",
    );

    fn of_key(instance: &str, key: &str) -> Authority {
        let pair = NodeKey::from_pem(key).unwrap().pair;
        let mut params = authority(instance).unwrap();
        lasting(&mut params, SystemTime::now(), YEAR).unwrap();
        let certificate = params.self_signed(&pair).unwrap().pem();
        Authority::open(instance, &certificate, key).unwrap()
    }

    #[test]
    fn an_authority_opens_only_with_its_own_key_and_installation() {
        let ours = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let theirs = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let certificate = ours.certificate_pem();
        for (instance, key) in [(INSTANCE, theirs.key_pem()), (ANOTHER, ours.key_pem())] {
            assert!(matches!(
                Authority::open(instance, certificate, &key),
                Err(PkiError::Authority)
            ));
        }
        assert_eq!(
            Fingerprint::of_certificate(certificate).unwrap(),
            ours.fingerprint()
        );
    }

    #[test]
    fn a_certificate_is_taken_only_from_a_text_that_holds_nothing_else() {
        let authority = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let another = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let (pem, key) = (authority.certificate_pem(), authority.key_pem());
        let unknown = key.replace("PRIVATE KEY", "NOTE");
        for (place, text) in [
            format!("{pem}{key}"),
            format!("{key}{pem}"),
            format!("{pem}{unknown}"),
            format!("{pem}{}", key.replace("-----", "")),
            format!("{pem}{}", another.certificate_pem()),
            key.clone(),
            String::new(),
        ]
        .iter()
        .enumerate()
        {
            let opened = Authority::open(INSTANCE, text, &key);
            assert!(matches!(opened, Err(PkiError::Certificate)), "{place}");
        }
        let opened = Authority::open(INSTANCE, &pem.replace('\n', "\r\n"), &key).unwrap();
        assert_eq!(opened.fingerprint(), authority.fingerprint());
    }

    #[test]
    fn a_proof_holds_for_one_authority_installation_node_term_and_number() {
        let ours = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let (certificate, key) = (ours.certificate_pem(), ours.key_pem());
        let again = Authority::open(INSTANCE, certificate, &key).unwrap();
        let proof = ours.session_proof(NODE, 7, 42).unwrap();
        let proof = proof.expose();
        assert_eq!(ours.proves(NODE, 42, proof), Some(7));
        assert_eq!(again.proves(NODE, 42, proof), Some(7));

        let another = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        for (who, proven) in [
            ("another authority", another.proves(NODE, 42, proof)),
            (
                "another installation",
                of_key(ANOTHER, &key).proves(NODE, 42, proof),
            ),
            ("another node", ours.proves(PEER, 42, proof)),
            ("another number", ours.proves(NODE, 43, proof)),
        ] {
            assert_eq!(proven, None, "{who}");
        }
        let (_, code) = proof.split_once('.').unwrap();
        for text in [
            "",
            ".",
            "7.",
            "7.=",
            "not a proof",
            code,
            &proof[..proof.len() - 1],
            &proof[..proof.len() - 4],
            &format!("{proof}\n"),
            &format!("{proof}{code}"),
            &format!("7.{}", STANDARD.encode([0; 32])),
            &format!("7.{}", STANDARD.encode([0; 33])),
            another.session_proof(NODE, 7, 42).unwrap().expose(),
        ] {
            assert_eq!(ours.proves(NODE, 42, text), None, "{text}");
        }
    }

    #[test]
    fn a_proof_names_the_term_of_its_number_and_in_one_way_only() {
        let authority = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let proof = authority.session_proof(NODE, 7, 42).unwrap();
        let (_, code) = proof.expose().split_once('.').unwrap();
        for term in [
            "6",
            "8",
            "42",
            "07",
            "+7",
            "-7",
            " 7",
            "7 ",
            "7\n",
            "",
            "0",
            "7.",
            ".7",
            "7.7",
            "0x7",
            "\u{667}",
            "9007199254740992",
            "9223372036854775807",
            "9223372036854775808",
        ] {
            let text = format!("{term}.{code}");
            assert_eq!(authority.proves(NODE, 42, &text), None, "{text}");
        }
        assert_eq!(authority.proves(NODE, 7, &format!("42.{code}")), None);
        let later = authority.session_proof(NODE, 8, 42).unwrap();
        assert_eq!(authority.proves(NODE, 42, later.expose()), Some(8));
        assert_ne!(later.expose().split_once('.').unwrap().1, code);
    }

    #[test]
    fn a_term_or_number_no_session_can_have_and_a_node_of_no_name_have_no_proof() {
        let authority = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        for (term, session) in [(1, 1), (1, LARGEST), (LARGEST, 1), (LARGEST, LARGEST)] {
            let proof = authority.session_proof(NODE, term, session).unwrap();
            assert_eq!(authority.proves(NODE, session, proof.expose()), Some(term));
        }
        let proof = authority.session_proof(NODE, 1, 1).unwrap();
        for number in [0, -1, LARGEST + 1, i64::MIN, i64::MAX] {
            for (term, session) in [(1, number), (number, 1)] {
                assert!(matches!(
                    authority.session_proof(NODE, term, session),
                    Err(PkiError::Session)
                ));
            }
            assert_eq!(authority.proves(NODE, number, proof.expose()), None);
        }
        let split = format!("{NODE}\n1");
        for node in ["", &NODE.to_ascii_lowercase(), &split] {
            assert!(matches!(
                authority.session_proof(node, 1, 1),
                Err(PkiError::Name(NameError::Number))
            ));
            assert_eq!(authority.proves(node, 1, proof.expose()), None, "{node}");
        }
    }

    #[test]
    fn a_proof_is_the_same_text_in_every_version() {
        let key =
            format!("-----BEGIN PRIVATE KEY-----\n{RFC_6979_KEY}\n-----END PRIVATE KEY-----\n");
        let proof = of_key(INSTANCE, &key).session_proof(NODE, 7, 42).unwrap();
        assert_eq!(
            proof.expose(),
            "7.B1WuYG8b9eaKLe5BHDfQO/OFEE7HYE9uh9uJJQk9TJk="
        );
    }

    #[test]
    fn a_key_reads_back_and_neither_its_debug_nor_its_errors_carry_it() {
        let key = NodeKey::generate().unwrap();
        let pem = key.pem();
        let again = NodeKey::from_pem(&pem).unwrap();
        assert_eq!(again.public_key(), key.public_key());
        let authority = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        let panel = authority.panel(SystemTime::now()).unwrap();
        let broken = pem.replacen('\n', "\n\n", 2);
        let error = NodeKey::from_pem(&broken)
            .err()
            .map(|error| error.to_string());
        let secret = pem.lines().nth(1).unwrap();
        for text in [
            format!("{key:?}"),
            format!("{authority:?}"),
            format!("{panel:?}"),
            error.unwrap(),
        ] {
            assert!(!text.contains(secret) && !text.contains("BEGIN"), "{text}");
        }
        let other = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        assert!(matches!(
            NodeKey::from_pem(&other.serialize_pem()),
            Err(PkiError::Key)
        ));
    }

    #[test]
    fn a_public_key_is_exactly_one_uncompressed_point() {
        let key = NodeKey::generate().unwrap().public_key().clone();
        assert_eq!(key.to_string().parse::<PublicKey>().unwrap(), key);
        let bytes = key.as_bytes();
        let mut compressed = bytes.to_vec();
        compressed[0] = 2;
        for refused in [&bytes[..64], &[bytes, &[0]].concat(), &compressed, &[]] {
            assert!(matches!(
                PublicKey::from_bytes(refused),
                Err(PkiError::PublicKey)
            ));
        }
    }

    #[test]
    fn a_fingerprint_is_64_digits_and_eight_groups_of_four_for_people() {
        let digits = "00112233445566778899aabbccddeeff".repeat(2);
        let fingerprint: Fingerprint = digits.parse().unwrap();
        assert_eq!(fingerprint.to_string(), digits);
        assert_eq!(
            fingerprint.short(),
            "0011 2233 4455 6677 8899 aabb ccdd eeff"
        );
        for same in [format!("sha256:{digits}"), digits.to_ascii_uppercase()] {
            assert_eq!(same.parse::<Fingerprint>().unwrap(), fingerprint);
        }
        for refused in ["", &digits[1..], &digits.replace("00", "0g"), "sha256:"] {
            assert!(refused.parse::<Fingerprint>().is_err(), "{refused}");
        }
    }

    #[test]
    fn a_clock_outside_the_dates_of_a_certificate_is_refused() {
        let authority = Authority::create(INSTANCE, SystemTime::now()).unwrap();
        for now in [
            UNIX_EPOCH,
            UNIX_EPOCH - DAY,
            UNIX_EPOCH + Duration::from_secs(END_OF_9999),
        ] {
            assert!(matches!(authority.panel(now), Err(PkiError::Time)));
        }
    }
}
