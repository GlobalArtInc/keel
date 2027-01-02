use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::{self, Map, Value};
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ED25519, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents,
    UnparsedPublicKey,
};
use subtle::ConstantTimeEq;

const TOKEN_CAP: usize = 16 << 10;
const RSA_MIN_BITS: usize = 2048;
const COORDINATE_LEN: usize = 32;
const UNCOMPRESSED: u8 = 4;
const LEEWAY_SECONDS: f64 = 60.0;
const AGE_SECONDS: f64 = 600.0;
const SUBJECT_CAP: usize = 255;
const GOOGLE: &str = "https://accounts.google.com";
const GOOGLE_BARE: &str = "accounts.google.com";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Format,
    Algorithm,
    Key,
    Signature,
    Issuer,
    Audience,
    Expired,
    Nonce,
    Subject,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Reason::Format => "format",
            Reason::Algorithm => "algorithm",
            Reason::Key => "key",
            Reason::Signature => "signature",
            Reason::Issuer => "issuer",
            Reason::Audience => "audience",
            Reason::Expired => "expired",
            Reason::Nonce => "nonce",
            Reason::Subject => "subject",
        }
    }

    pub const fn error_key(self) -> &'static str {
        match self {
            Reason::Format => "auth.error.provider_answer_format",
            Reason::Algorithm => "auth.error.provider_answer_algorithm",
            Reason::Key => "auth.error.provider_answer_key",
            Reason::Signature => "auth.error.provider_answer_signature",
            Reason::Issuer => "auth.error.provider_answer_issuer",
            Reason::Audience => "auth.error.provider_answer_audience",
            Reason::Expired => "auth.error.provider_answer_expired",
            Reason::Nonce => "auth.error.provider_answer_nonce",
            Reason::Subject => "auth.error.provider_answer_subject",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Rs256,
    Es256,
    EdDsa,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub algorithm: Algorithm,
    pub kid: Option<String>,
}

pub struct Expected<'a> {
    pub issuer: &'a str,
    pub audience: &'a str,
    pub nonce: &'a str,
    pub now: DateTime<Utc>,
}

pub struct Claims {
    pub subject: String,
    pub all: Map<String, Value>,
}

struct Parts<'a> {
    header: Header,
    claims: Map<String, Value>,
    signed: &'a str,
    signature: Vec<u8>,
}

impl Algorithm {
    fn named(name: &str) -> Option<Self> {
        [Algorithm::Rs256, Algorithm::Es256, Algorithm::EdDsa]
            .into_iter()
            .find(|algorithm| algorithm.as_str() == name)
    }

    const fn as_str(self) -> &'static str {
        match self {
            Algorithm::Rs256 => "RS256",
            Algorithm::Es256 => "ES256",
            Algorithm::EdDsa => "EdDSA",
        }
    }

    fn fits(self, key: &Map<String, Value>) -> bool {
        let absent_or = |name: &str, value: &str| {
            key.get(name)
                .is_none_or(|found| found.as_str() == Some(value))
        };
        let shape = match self {
            Algorithm::Rs256 => text(key, "kty") == Some("RSA"),
            Algorithm::Es256 => text(key, "kty") == Some("EC") && text(key, "crv") == Some("P-256"),
            Algorithm::EdDsa => {
                text(key, "kty") == Some("OKP") && text(key, "crv") == Some("Ed25519")
            }
        };
        let verifies = key.get("key_ops").is_none_or(|operations| {
            operations.as_array().is_some_and(|operations| {
                operations
                    .iter()
                    .any(|operation| operation.as_str() == Some("verify"))
            })
        });
        shape && verifies && absent_or("use", "sig") && absent_or("alg", self.as_str())
    }
}

pub fn header(token: &str) -> Result<Header, Reason> {
    split(token).map(|parts| parts.header)
}

pub fn verify(token: &str, keys: &Value, expected: &Expected<'_>) -> Result<Claims, Reason> {
    let Parts {
        header,
        claims,
        signed,
        signature,
    } = split(token)?;
    let key = chosen(keys, &header)?;
    check_signature(header.algorithm, key, signed.as_bytes(), &signature)?;
    let issuer = text(&claims, "iss").ok_or(Reason::Issuer)?;
    if !issued_by(issuer, expected.issuer) {
        return Err(Reason::Issuer);
    }
    if !meant_for(&claims, expected.audience) {
        return Err(Reason::Audience);
    }
    if !fresh(&claims, expected.now) {
        return Err(Reason::Expired);
    }
    let nonce = text(&claims, "nonce").ok_or(Reason::Nonce)?;
    if expected.nonce.is_empty() || !bool::from(nonce.as_bytes().ct_eq(expected.nonce.as_bytes())) {
        return Err(Reason::Nonce);
    }
    let subject = text(&claims, "sub")
        .filter(|subject| {
            (1..=SUBJECT_CAP).contains(&subject.chars().count())
                && !subject.chars().any(char::is_control)
        })
        .ok_or(Reason::Subject)?
        .to_owned();
    Ok(Claims {
        subject,
        all: claims,
    })
}

fn split(token: &str) -> Result<Parts<'_>, Reason> {
    if token.len() > TOKEN_CAP {
        return Err(Reason::Format);
    }
    let (signed, signature) = token.rsplit_once('.').ok_or(Reason::Format)?;
    let (head, claims) = signed.split_once('.').ok_or(Reason::Format)?;
    let head = object(head)?;
    let claims = object(claims)?;
    let signature = decoded(signature).ok_or(Reason::Format)?;
    if head.contains_key("crit") {
        return Err(Reason::Format);
    }
    let kid = match head.get("kid") {
        None => None,
        Some(Value::String(kid)) => Some(kid.clone()),
        Some(_) => return Err(Reason::Format),
    };
    let algorithm = text(&head, "alg")
        .and_then(Algorithm::named)
        .ok_or(Reason::Algorithm)?;
    Ok(Parts {
        header: Header { algorithm, kid },
        claims,
        signed,
        signature,
    })
}

fn decoded(part: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(part).ok()
}

fn object(part: &str) -> Result<Map<String, Value>, Reason> {
    decoded(part)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or(Reason::Format)
}

fn text<'a>(members: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    members.get(name).and_then(Value::as_str)
}

fn chosen<'a>(keys: &'a Value, header: &Header) -> Result<&'a Map<String, Value>, Reason> {
    let mut fitting = keys
        .get("keys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|key| header.algorithm.fits(key));
    let found = match header.kid.as_deref() {
        Some(kid) => fitting.find(|key| text(key, "kid") == Some(kid)),
        None => fitting.next().filter(|_| fitting.next().is_none()),
    };
    found.ok_or(Reason::Key)
}

fn check_signature(
    algorithm: Algorithm,
    key: &Map<String, Value>,
    signed: &[u8],
    signature: &[u8],
) -> Result<(), Reason> {
    let checked = match algorithm {
        Algorithm::Rs256 => {
            let n = number(key, "n")?;
            let e = number(key, "e")?;
            if bits(&n) < RSA_MIN_BITS {
                return Err(Reason::Key);
            }
            RsaPublicKeyComponents { n, e }.verify(&RSA_PKCS1_2048_8192_SHA256, signed, signature)
        }
        Algorithm::Es256 => {
            let mut point = vec![UNCOMPRESSED];
            point.extend(coordinate(key, "x")?);
            point.extend(coordinate(key, "y")?);
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point).verify(signed, signature)
        }
        Algorithm::EdDsa => {
            UnparsedPublicKey::new(&ED25519, coordinate(key, "x")?).verify(signed, signature)
        }
    };
    checked.map_err(|_| Reason::Signature)
}

fn number(key: &Map<String, Value>, name: &str) -> Result<Vec<u8>, Reason> {
    let bytes = text(key, name).and_then(decoded).ok_or(Reason::Key)?;
    Ok(bytes.into_iter().skip_while(|byte| *byte == 0).collect())
}

fn bits(number: &[u8]) -> usize {
    number
        .first()
        .map_or(0, |top| number.len() * 8 - top.leading_zeros() as usize)
}

fn coordinate(key: &Map<String, Value>, name: &str) -> Result<Vec<u8>, Reason> {
    text(key, name)
        .and_then(decoded)
        .filter(|bytes| bytes.len() == COORDINATE_LEN)
        .ok_or(Reason::Key)
}

fn issued_by(issuer: &str, expected: &str) -> bool {
    issuer == expected || (expected == GOOGLE && issuer == GOOGLE_BARE)
}

fn meant_for(claims: &Map<String, Value>, audience: &str) -> bool {
    let (named, others) = match claims.get("aud") {
        Some(Value::String(only)) => (only == audience, false),
        Some(Value::Array(all)) => (
            all.iter().any(|one| one.as_str() == Some(audience)),
            all.len() > 1,
        ),
        _ => (false, false),
    };
    let party = match claims.get("azp") {
        Some(party) => party.as_str() == Some(audience),
        None => !others,
    };
    named && party
}

fn fresh(claims: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    let now = now.timestamp_millis() as f64 / 1000.0;
    let seconds = |name: &str| claims.get(name).and_then(Value::as_f64);
    let (Some(expires), Some(issued)) = (seconds("exp"), seconds("iat")) else {
        return false;
    };
    let begun = !claims.contains_key("nbf")
        || seconds("nbf").is_some_and(|begins| begins - LEEWAY_SECONDS <= now);
    begun
        && expires + LEEWAY_SECONDS > now
        && issued - LEEWAY_SECONDS <= now
        && issued + AGE_SECONDS + LEEWAY_SECONDS >= now
}

#[cfg(test)]
mod tests {
    use keel_sdk::serde_json::json;
    use ring::hmac;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};

    use super::*;

    const ISSUER: &str = "https://id.example";
    const ISSUED_AT: &str = "2026-12-25T09:00:00Z";
    const RSA_N: &str = concat!(
        "vdipA__RMvWEfpM8twW8EWBWQnKcJ0BiGLvqPoZrnsdJSD79f_11OwreN5hMbVIlYcT2ZxTgpz74CwUj",
        "5Q_ZHgxlSY-qZoqbInPTqS6IVCXRW-ha3baDglNyqW98UNwvcXmBEDmzgtaPF2bV5NCctKf_AkVCNZgk",
        "tiZuth9yAEhkQoECzPdylEhMalyc85mWqzD_noB11qg3VGDHHVE6xXUpWySstX7i1isMYEgmEXwtaZrB",
        "lxeVTIJy9VxQ9x9n5OiOIvZ7JJUthwWhn-wSzV85umMHfIxmfwzrZRhcPBQDh1775dsKaL4XGVpFt7za",
        "gPF0QjqRJT3x4-jo_5RSAQ",
    );
    const RSA_TOKEN: &str = concat!(
        "eyJhbGciOiJSUzI1NiIsImtpZCI6InIxIiwidHlwIjoiSldUIn0.",
        "eyJpc3MiOiJodHRwczovL2lkLmV4YW1wbGUiLCJhdWQiOiJjbGllbnQtMSIsInN1YiI6InBlcnNvbi0x",
        "Iiwibm9uY2UiOiJuLTEiLCJpYXQiOjE3OTgxODkyMDAsImV4cCI6MTc5ODE5MjgwMH0",
        ".",
        "A38uxFyO3PoCw_mILeNyOzTirfJGulXUPK1ODNnpGHQcm93qZWpcAVyyCSrUH24rgnjMljc32HIBrqKA",
        "iapZVlfaq46zFMVoSFtAjqdjQUOKaC9qwmBPthI6sz65STXka0aKspnldvcfRuPlV5ojpIFsZtIzFBK9",
        "yJ1_mDbZic9aR_Lk7Fhoc5aTdqJ9Fkjrm_0gb7bSKPKPfL9JuMf8Leiz8CzqG4VJAz5TqokE6ANbkiMZ",
        "7WbAkG2bEp_ZBAnX2RJHZih5WlcWQAPrpCwKYkgg14Knoc_N8qih9jVpLkvSeHZX2RBvJHFR0NRT1Wiz",
        "dFCDXzYnSIxLbHE36zfQug",
    );

    fn now() -> DateTime<Utc> {
        ISSUED_AT.parse().expect("an instant")
    }

    fn expected() -> Expected<'static> {
        Expected {
            issuer: ISSUER,
            audience: "client-1",
            nonce: "n-1",
            now: now(),
        }
    }

    fn encoded(bytes: impl AsRef<[u8]>) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn unsigned(header: &Value, claims: &Value) -> String {
        format!(
            "{}.{}",
            encoded(header.to_string()),
            encoded(claims.to_string())
        )
    }

    fn rsa_keys() -> Value {
        json!({ "keys": [{ "kty": "RSA", "kid": "r1", "use": "sig", "n": RSA_N, "e": "AQAB" }] })
    }

    fn claims() -> Value {
        let at = now().timestamp();
        json!({
            "iss": ISSUER, "aud": "client-1", "sub": "person-1", "nonce": "n-1",
            "iat": at, "exp": at + 3600,
        })
    }

    fn with(changes: Value) -> Value {
        let mut claims = claims();
        for (name, value) in changes.as_object().expect("an object") {
            claims[name] = value.clone();
        }
        claims
    }

    fn without(name: &str) -> Value {
        let mut claims = claims();
        claims.as_object_mut().expect("an object").remove(name);
        claims
    }

    struct Signer {
        pair: EcdsaKeyPair,
        random: SystemRandom,
    }

    impl Signer {
        fn new() -> Self {
            let random = SystemRandom::new();
            let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
            let document = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("a key");
            let pair = EcdsaKeyPair::from_pkcs8(algorithm, document.as_ref(), &random)
                .expect("a key pair");
            Self { pair, random }
        }

        fn key(&self, kid: &str) -> Value {
            let point = self.pair.public_key().as_ref();
            json!({
                "kty": "EC", "crv": "P-256", "kid": kid,
                "x": encoded(&point[1..33]), "y": encoded(&point[33..]),
            })
        }

        fn sign(&self, header: &Value, claims: &Value) -> String {
            let signed = unsigned(header, claims);
            let signature = self
                .pair
                .sign(&self.random, signed.as_bytes())
                .expect("a signature");
            format!("{signed}.{}", encoded(signature))
        }

        fn outcome(&self, claims: &Value) -> Result<String, Reason> {
            let token = self.sign(&json!({ "alg": "ES256", "kid": "e1" }), claims);
            verify(&token, &json!({ "keys": [self.key("e1")] }), &expected())
                .map(|claims| claims.subject)
        }
    }

    fn ed25519() -> (Ed25519KeyPair, Value) {
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("a key");
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).expect("a key pair");
        let key = json!({ "kty": "OKP", "crv": "Ed25519", "x": encoded(pair.public_key()) });
        (pair, json!({ "keys": [key] }))
    }

    fn refusal(token: &str, keys: &Value) -> Option<Reason> {
        verify(token, keys, &expected()).err()
    }

    #[test]
    fn a_token_of_each_algorithm_is_accepted_with_its_own_key() {
        let rsa = verify(RSA_TOKEN, &rsa_keys(), &expected()).map(|claims| claims.all);
        assert_eq!(rsa.expect("a valid token")["sub"], json!("person-1"));
        assert_eq!(
            header(RSA_TOKEN),
            Ok(Header {
                algorithm: Algorithm::Rs256,
                kid: Some("r1".to_owned())
            })
        );
        assert_eq!(Signer::new().outcome(&claims()), Ok("person-1".to_owned()));
        let (pair, keys) = ed25519();
        let signed = unsigned(&json!({ "alg": "EdDSA" }), &claims());
        let token = format!("{signed}.{}", encoded(pair.sign(signed.as_bytes())));
        assert_eq!(refusal(&token, &keys), None);
        let (_, foreign) = ed25519();
        assert_eq!(refusal(&token, &foreign), Some(Reason::Signature));
    }

    #[test]
    fn a_token_that_is_not_three_small_json_parts_is_a_format_refusal() {
        let head = encoded(r#"{"alg":"RS256"}"#);
        let body = encoded("{}");
        for token in [
            String::new(),
            format!("{head}.{body}"),
            format!("{head}.{body}.AA.AA"),
            format!("{head}.{body}.AA=="),
            format!("{head}.{}.AA", encoded("[]")),
            format!("{}.{body}.AA", encoded("null")),
            format!("{head}.{body}.{}", "A".repeat(TOKEN_CAP)),
            unsigned(&json!({ "alg": "RS256", "crit": ["b64"] }), &claims()) + ".AA",
            unsigned(&json!({ "alg": "RS256", "kid": 1 }), &claims()) + ".AA",
        ] {
            assert_eq!(refusal(&token, &rsa_keys()), Some(Reason::Format));
        }
    }

    #[test]
    fn a_token_without_a_signature_or_signed_with_the_public_key_as_a_secret_is_refused() {
        let none = unsigned(&json!({ "alg": "none" }), &claims()) + ".";
        assert_eq!(refusal(&none, &rsa_keys()), Some(Reason::Algorithm));
        let signed = unsigned(&json!({ "alg": "HS256", "kid": "r1" }), &claims());
        let secret = URL_SAFE_NO_PAD.decode(RSA_N).expect("a modulus");
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &secret),
            signed.as_bytes(),
        );
        let forged = format!("{signed}.{}", encoded(tag));
        assert_eq!(refusal(&forged, &rsa_keys()), Some(Reason::Algorithm));
    }

    #[test]
    fn a_key_is_the_one_named_by_the_token_and_fits_its_algorithm() {
        let signer = Signer::new();
        let refused = |key: Value| refusal(RSA_TOKEN, &json!({ "keys": [key] }));
        let rsa = |name: &str, value: Value| {
            let mut key = rsa_keys()["keys"][0].clone();
            key[name] = value;
            key
        };
        assert_eq!(refused(signer.key("r1")), Some(Reason::Key));
        assert_eq!(refused(rsa("kid", json!("r2"))), Some(Reason::Key));
        assert_eq!(refused(rsa("use", json!("enc"))), Some(Reason::Key));
        assert_eq!(refused(rsa("alg", json!("RS512"))), Some(Reason::Key));
        assert_eq!(refused(rsa("key_ops", json!(["verify"]))), None);
        assert_eq!(refused(rsa("key_ops", json!(["sign"]))), Some(Reason::Key));
        assert_eq!(refused(rsa("key_ops", json!("verify"))), Some(Reason::Key));
        let short = encoded([vec![0], vec![0x7f], vec![0xff; 255]].concat());
        assert_eq!(refused(rsa("n", json!(short))), Some(Reason::Key));
        assert_eq!(refusal(RSA_TOKEN, &json!({})), Some(Reason::Key));
        let nameless = signer.sign(&json!({ "alg": "ES256" }), &claims());
        let one = signer.key("e1");
        let two = Signer::new().key("e2");
        let rsa_beside = rsa_keys()["keys"][0].clone();
        assert_eq!(
            refusal(&nameless, &json!({ "keys": [&one, rsa_beside] })),
            None
        );
        assert_eq!(
            refusal(&nameless, &json!({ "keys": [one, two] })),
            Some(Reason::Key)
        );
    }

    #[test]
    fn a_signature_covers_the_claims_and_belongs_to_the_key() {
        let signer = Signer::new();
        let head = json!({ "alg": "ES256", "kid": "e1" });
        let foreign = json!({ "keys": [Signer::new().key("e1")] });
        assert_eq!(
            refusal(&signer.sign(&head, &claims()), &foreign),
            Some(Reason::Signature)
        );
        let (signed, signature) = RSA_TOKEN.rsplit_once('.').expect("three parts");
        let (head, _) = signed.split_once('.').expect("three parts");
        let swapped = encoded(with(json!({ "sub": "person-2" })).to_string());
        assert_eq!(
            refusal(&format!("{head}.{swapped}.{signature}"), &rsa_keys()),
            Some(Reason::Signature)
        );
    }

    #[test]
    fn each_claim_is_checked_after_the_signature() {
        let signer = Signer::new();
        let at = now().timestamp();
        let person = || Ok("person-1".to_owned());
        for (claims, outcome) in [
            (
                with(json!({ "iss": "https://id.example/" })),
                Err(Reason::Issuer),
            ),
            (without("iss"), Err(Reason::Issuer)),
            (with(json!({ "aud": "client-2" })), Err(Reason::Audience)),
            (without("aud"), Err(Reason::Audience)),
            (with(json!({ "aud": [] })), Err(Reason::Audience)),
            (with(json!({ "aud": ["client-2"] })), Err(Reason::Audience)),
            (
                with(json!({ "aud": ["client-2", "client-3"], "azp": "client-1" })),
                Err(Reason::Audience),
            ),
            (with(json!({ "aud": ["client-1"] })), person()),
            (
                with(json!({ "aud": ["client-1", "client-2"] })),
                Err(Reason::Audience),
            ),
            (
                with(json!({ "aud": ["client-1", "client-2"], "azp": "client-1" })),
                person(),
            ),
            (with(json!({ "azp": "client-2" })), Err(Reason::Audience)),
            (with(json!({ "exp": at - 60 })), Err(Reason::Expired)),
            (with(json!({ "exp": at - 59 })), person()),
            (with(json!({ "exp": "never" })), Err(Reason::Expired)),
            (without("iat"), Err(Reason::Expired)),
            (with(json!({ "iat": at + 60 })), person()),
            (with(json!({ "iat": at + 61 })), Err(Reason::Expired)),
            (with(json!({ "iat": at - 660 })), person()),
            (with(json!({ "iat": at - 661 })), Err(Reason::Expired)),
            (with(json!({ "nbf": at + 60 })), person()),
            (with(json!({ "nbf": at + 61 })), Err(Reason::Expired)),
            (with(json!({ "nbf": null })), Err(Reason::Expired)),
            (with(json!({ "nonce": "n-2" })), Err(Reason::Nonce)),
            (without("nonce"), Err(Reason::Nonce)),
            (with(json!({ "sub": "" })), Err(Reason::Subject)),
            (with(json!({ "sub": 7 })), Err(Reason::Subject)),
            (with(json!({ "sub": "a\nb" })), Err(Reason::Subject)),
            (
                with(json!({ "sub": "x".repeat(256) })),
                Err(Reason::Subject),
            ),
            (with(json!({ "sub": "é".repeat(255) })), Ok("é".repeat(255))),
        ] {
            assert_eq!(signer.outcome(&claims), outcome, "{claims}");
        }
    }

    #[test]
    fn an_empty_expected_nonce_accepts_no_token() {
        let signer = Signer::new();
        let token = signer.sign(&json!({ "alg": "ES256" }), &with(json!({ "nonce": "" })));
        let nothing = Expected {
            nonce: "",
            ..expected()
        };
        let keys = json!({ "keys": [signer.key("e1")] });
        assert_eq!(verify(&token, &keys, &nothing).err(), Some(Reason::Nonce));
    }

    #[test]
    fn the_bare_issuer_is_forgiven_to_one_service_alone() {
        assert!(issued_by(
            "accounts.google.com",
            "https://accounts.google.com"
        ));
        assert!(!issued_by(
            "https://accounts.google.com",
            "accounts.google.com"
        ));
        assert!(!issued_by("id.example", ISSUER));
    }
}
