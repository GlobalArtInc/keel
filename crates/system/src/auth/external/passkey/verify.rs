use std::ops::RangeInclusive;

use keel_sdk::serde_json::{self, Map, Value};
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const CLIENT_DATA: RangeInclusive<usize> = 0..=4096;
const AUTHENTICATOR_DATA: RangeInclusive<usize> = HEADER_LEN..=2048;
const CREDENTIAL: RangeInclusive<usize> = 1..=1023;
const SIGNATURE: RangeInclusive<usize> = 0..=1024;

const HEADER_LEN: usize = 37;
const ATTESTED_LEN: usize = 18;
const COORDINATE_LEN: usize = 32;
const MODULUS_LEN: usize = 256;

const CREATE: &str = "webauthn.create";
const GET: &str = "webauthn.get";

const PRESENT: u8 = 0x01;
const VERIFIED: u8 = 0x04;
const BACKUP_ELIGIBLE: u8 = 0x08;
const BACKED_UP: u8 = 0x10;
const ATTESTED: u8 = 0x40;
const EXTENDED: u8 = 0x80;

const ES256_TO_X: [u8; 10] = [0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
const ES256_TO_Y: [u8; 3] = [0x22, 0x58, 0x20];
const RS256_TO_N: [u8; 11] = [
    0xa4, 0x01, 0x03, 0x03, 0x39, 0x01, 0x00, 0x20, 0x59, 0x01, 0x00,
];
const RS256_E: [u8; 5] = [0x21, 0x43, 0x01, 0x00, 0x01];
const UNCOMPRESSED: u8 = 4;
const RSA_EXPONENT: [u8; 3] = [1, 0, 1];

pub struct Site<'a> {
    pub origin: &'a str,
    pub host: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Es256,
    Rs256,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registered {
    pub algorithm: Algorithm,
    pub public_key: Vec<u8>,
    pub sign_count: u32,
    pub backup_eligible: bool,
}

pub struct Stored<'a> {
    pub algorithm: Algorithm,
    pub public_key: &'a [u8],
    pub sign_count: u32,
    pub backup_eligible: bool,
}

pub struct Signed<'a> {
    pub client_data: &'a [u8],
    pub authenticator_data: &'a [u8],
    pub signature: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Size,
    ClientData,
    Kind,
    Challenge,
    Origin,
    CrossOrigin,
    RelyingParty,
    Presence,
    Verification,
    Backup,
    Credential,
    Key,
    Signature,
    Counter,
}

impl Refusal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Refusal::Size => "size",
            Refusal::ClientData => "client_data",
            Refusal::Kind => "kind",
            Refusal::Challenge => "challenge",
            Refusal::Origin => "origin",
            Refusal::CrossOrigin => "cross_origin",
            Refusal::RelyingParty => "relying_party",
            Refusal::Presence => "presence",
            Refusal::Verification => "verification",
            Refusal::Backup => "backup",
            Refusal::Credential => "credential",
            Refusal::Key => "key",
            Refusal::Signature => "signature",
            Refusal::Counter => "counter",
        }
    }
}

#[derive(Clone, Copy)]
struct Flags(u8);

impl Flags {
    const fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
}

struct Authenticator<'a> {
    flags: Flags,
    sign_count: u32,
    rest: &'a [u8],
}

struct Key<'a> {
    algorithm: Algorithm,
    public_key: Vec<u8>,
    rest: &'a [u8],
}

pub fn challenge_of(client_data: &[u8]) -> Result<String, Refusal> {
    sized(client_data, &CLIENT_DATA)?;
    text(&object(client_data)?, "challenge")
        .map(str::to_owned)
        .ok_or(Refusal::Challenge)
}

pub fn registered(
    site: &Site<'_>,
    challenge: &str,
    client_data: &[u8],
    authenticator_data: &[u8],
    credential: &[u8],
) -> Result<Registered, Refusal> {
    sized(client_data, &CLIENT_DATA)?;
    sized(authenticator_data, &AUTHENTICATOR_DATA)?;
    sized(credential, &CREDENTIAL)?;
    check_client(site, CREATE, challenge, client_data)?;
    let Authenticator {
        flags,
        sign_count,
        rest,
    } = authenticator(site, authenticator_data)?;
    if !flags.has(ATTESTED) {
        return Err(Refusal::Credential);
    }
    let Key {
        algorithm,
        public_key,
        rest,
    } = key(attested(rest, credential)?)?;
    check_extensions(flags, rest)?;
    Ok(Registered {
        algorithm,
        public_key,
        sign_count,
        backup_eligible: flags.has(BACKUP_ELIGIBLE),
    })
}

pub fn asserted(
    site: &Site<'_>,
    challenge: &str,
    stored: &Stored<'_>,
    signed: &Signed<'_>,
) -> Result<u32, Refusal> {
    sized(signed.client_data, &CLIENT_DATA)?;
    sized(signed.authenticator_data, &AUTHENTICATOR_DATA)?;
    sized(signed.signature, &SIGNATURE)?;
    check_client(site, GET, challenge, signed.client_data)?;
    let Authenticator {
        flags,
        sign_count,
        rest,
    } = authenticator(site, signed.authenticator_data)?;
    if flags.has(ATTESTED) {
        return Err(Refusal::Size);
    }
    check_extensions(flags, rest)?;
    if flags.has(BACKUP_ELIGIBLE) != stored.backup_eligible {
        return Err(Refusal::Backup);
    }
    check_signature(stored, signed)?;
    let counted = sign_count != 0 || stored.sign_count != 0;
    if counted && sign_count <= stored.sign_count {
        return Err(Refusal::Counter);
    }
    Ok(sign_count)
}

fn sized(bytes: &[u8], allowed: &RangeInclusive<usize>) -> Result<(), Refusal> {
    if allowed.contains(&bytes.len()) {
        Ok(())
    } else {
        Err(Refusal::Size)
    }
}

fn object(client_data: &[u8]) -> Result<Map<String, Value>, Refusal> {
    let text = std::str::from_utf8(client_data).map_err(|_| Refusal::ClientData)?;
    serde_json::from_str(text).map_err(|_| Refusal::ClientData)
}

fn text<'a>(members: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    members.get(name).and_then(Value::as_str)
}

fn check_client(
    site: &Site<'_>,
    kind: &str,
    challenge: &str,
    client_data: &[u8],
) -> Result<(), Refusal> {
    let members = object(client_data)?;
    if text(&members, "type") != Some(kind) {
        return Err(Refusal::Kind);
    }
    let answered = text(&members, "challenge").ok_or(Refusal::Challenge)?;
    if challenge.is_empty() || !bool::from(answered.as_bytes().ct_eq(challenge.as_bytes())) {
        return Err(Refusal::Challenge);
    }
    if text(&members, "origin") != Some(site.origin) {
        return Err(Refusal::Origin);
    }
    let embedded = members
        .get("crossOrigin")
        .is_some_and(|crossed| *crossed != Value::Bool(false));
    if embedded || members.contains_key("topOrigin") {
        return Err(Refusal::CrossOrigin);
    }
    Ok(())
}

fn authenticator<'a>(site: &Site<'_>, data: &'a [u8]) -> Result<Authenticator<'a>, Refusal> {
    let ([party @ .., flags, a, b, c, d], rest) = data
        .split_first_chunk::<HEADER_LEN>()
        .ok_or(Refusal::Size)?;
    let own = Sha256::digest(site.host.as_bytes());
    if !bool::from(party.as_slice().ct_eq(own.as_slice())) {
        return Err(Refusal::RelyingParty);
    }
    let flags = Flags(*flags);
    if !flags.has(PRESENT) {
        return Err(Refusal::Presence);
    }
    if !flags.has(VERIFIED) {
        return Err(Refusal::Verification);
    }
    if flags.has(BACKED_UP) && !flags.has(BACKUP_ELIGIBLE) {
        return Err(Refusal::Backup);
    }
    Ok(Authenticator {
        flags,
        sign_count: u32::from_be_bytes([*a, *b, *c, *d]),
        rest,
    })
}

fn attested<'a>(data: &'a [u8], credential: &[u8]) -> Result<&'a [u8], Refusal> {
    let ([.., high, low], rest) = data
        .split_first_chunk::<ATTESTED_LEN>()
        .ok_or(Refusal::Credential)?;
    let length = usize::from(u16::from_be_bytes([*high, *low]));
    if !CREDENTIAL.contains(&length) {
        return Err(Refusal::Credential);
    }
    let (id, rest) = rest.split_at_checked(length).ok_or(Refusal::Credential)?;
    if id != credential {
        return Err(Refusal::Credential);
    }
    Ok(rest)
}

fn key(data: &[u8]) -> Result<Key<'_>, Refusal> {
    es256(data).or_else(|| rs256(data)).ok_or(Refusal::Key)
}

fn es256(data: &[u8]) -> Option<Key<'_>> {
    let (x, rest) = data
        .strip_prefix(&ES256_TO_X)?
        .split_first_chunk::<COORDINATE_LEN>()?;
    let (y, rest) = rest
        .strip_prefix(&ES256_TO_Y)?
        .split_first_chunk::<COORDINATE_LEN>()?;
    Some(Key {
        algorithm: Algorithm::Es256,
        public_key: [&[UNCOMPRESSED], x.as_slice(), y.as_slice()].concat(),
        rest,
    })
}

fn rs256(data: &[u8]) -> Option<Key<'_>> {
    let (n, rest) = data
        .strip_prefix(&RS256_TO_N)?
        .split_first_chunk::<MODULUS_LEN>()?;
    let rest = rest.strip_prefix(&RS256_E)?;
    let [top, ..] = n;
    (top.leading_zeros() == 0).then(|| Key {
        algorithm: Algorithm::Rs256,
        public_key: n.to_vec(),
        rest,
    })
}

fn check_extensions(flags: Flags, rest: &[u8]) -> Result<(), Refusal> {
    if flags.has(EXTENDED) == rest.is_empty() {
        return Err(Refusal::Size);
    }
    Ok(())
}

fn check_signature(stored: &Stored<'_>, signed: &Signed<'_>) -> Result<(), Refusal> {
    let client = Sha256::digest(signed.client_data);
    let message = [signed.authenticator_data, client.as_slice()].concat();
    let checked = match stored.algorithm {
        Algorithm::Es256 => UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, stored.public_key)
            .verify(&message, signed.signature),
        Algorithm::Rs256 => RsaPublicKeyComponents {
            n: stored.public_key,
            e: RSA_EXPONENT.as_slice(),
        }
        .verify(&RSA_PKCS1_2048_8192_SHA256, &message, signed.signature),
    };
    checked.map_err(|_| Refusal::Signature)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use keel_sdk::serde_json::json;
    use proptest::prelude::*;
    use proptest::test_runner::Config;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    use super::*;

    const SITE: Site<'static> = Site {
        origin: "https://panel.example:8443",
        host: "panel.example",
    };
    const CHALLENGE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    const ID: &[u8] = b"credential-1";
    const PERSON: u8 = 0x05;
    const CRED_PROTECT: &[u8] = b"\xa1\x6bcredProtect\x02";

    const RSA_CLIENT_DATA: &str = concat!(
        r#"{"type":"webauthn.get","challenge":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8","#,
        r#""origin":"https://panel.example:8443","crossOrigin":false}"#,
    );
    const RSA_AUTHENTICATOR_DATA: &str = "PR3R5HTr2zdLblBVtcZd5ttcULNisxxUkEk9sW3Pdx8FAAAABw";
    const RSA_N: &str = concat!(
        "uPCAECrWUGhQTo6smkpI4zeuHC6aCh_Fh5oZzb_tOYAbB2OC0IIe-j2r5V2yXtVT0T5estr9ZNoloL05",
        "Sv5GaJ4c1_WUh-u8LzwsB9YwCOGBAfurCWXk6CIE99TgcUHhOiMgD2bEQuc-28ydR5UoJM5_9WOYiyla",
        "VVFAHkzmvBqQ3hk5o-xtb75YnuYo-wdjrHP-sBwuqlcRziHvB6vl9_u70c3QMz0ks59j3KcptinbPjVK",
        "fYrR791CjY7dSyOdbiV92e-uFAjGTWKNFryqSqCu1CT0FSA0Fl0e4BE6hMctDHEr4WJfoOm9fzbaHcDE",
        "fnkJv_BsXjnB4-ELJaH4Hw",
    );
    const RSA_SIGNATURE: &str = concat!(
        "FPQu-lvHVxG2xkmf3-TGgb30g9Vr3WmnHK4_MxjHuIciy2kAfo_vT0shEvsWegjTIH1kO1-fs-Fmyjt-",
        "CGdSfs-1waDzbC7IIvB6azZTHkOaSGCH1uLpKfNODq1uxLgHH9N_DwCIj3o0-Vd9lLeLLvcDbxQuGJPU",
        "CseKpFotQYhyCxPCO6F7dSO_YTSV1QbHT1qVZdV7RrPlcdOgvG59pM5-ToZY5rDxEMsFAe425xXB205P",
        "5DbSt4hqhYfuGRQFggT4RNpZnPvshENQGnowVDyuiVEFNzZPaNXxvDUaa1JpctP6ZfMgpMgaa9ge_Yzi",
        "i6Y9yWQ6Int3EtgkmEK_Aw",
    );

    fn decoded(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).expect("base64url")
    }

    fn client(kind: &str, changes: Value) -> Vec<u8> {
        let mut members = json!({
            "type": kind, "challenge": CHALLENGE, "origin": SITE.origin, "crossOrigin": false,
        });
        for (name, value) in changes.as_object().expect("an object") {
            members[name] = value.clone();
        }
        members.to_string().into_bytes()
    }

    fn header(host: &str, flags: u8, count: u32) -> Vec<u8> {
        let mut data = Sha256::digest(host).to_vec();
        data.push(flags);
        data.extend(count.to_be_bytes());
        data
    }

    fn credential(id: &[u8], key: &[u8]) -> Vec<u8> {
        let length = u16::try_from(id.len()).expect("a short id").to_be_bytes();
        [&[0xaa; 16][..], &length, id, key].concat()
    }

    fn created(flags: u8, key: &[u8], rest: &[u8]) -> Vec<u8> {
        let start = header(SITE.host, flags | ATTESTED, 0);
        [&start, &credential(ID, key)[..], rest].concat()
    }

    fn stretched(mut data: Vec<u8>, length: usize, filler: u8) -> Vec<u8> {
        data.resize(length, filler);
        data
    }

    fn cose_ec(point: &[u8]) -> Vec<u8> {
        [
            b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20",
            &point[1..33],
            b"\x22\x58\x20",
            &point[33..],
        ]
        .concat()
    }

    fn cose_rsa(n: &[u8]) -> Vec<u8> {
        [
            b"\xa4\x01\x03\x03\x39\x01\x00\x20\x59\x01\x00",
            n,
            b"\x21\x43\x01\x00\x01",
        ]
        .concat()
    }

    fn added(client_data: &[u8], data: &[u8]) -> Result<Registered, Refusal> {
        registered(&SITE, CHALLENGE, client_data, data, ID)
    }

    fn added_key(key: &[u8]) -> Option<Refusal> {
        added(&client(CREATE, json!({})), &created(PERSON, key, &[])).err()
    }

    struct Device {
        pair: EcdsaKeyPair,
        random: SystemRandom,
    }

    impl Device {
        fn new() -> Self {
            let random = SystemRandom::new();
            let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
            let document = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("a key");
            let pair = EcdsaKeyPair::from_pkcs8(algorithm, document.as_ref(), &random)
                .expect("a key pair");
            Self { pair, random }
        }

        fn point(&self) -> &[u8] {
            self.pair.public_key().as_ref()
        }

        fn stored(&self, sign_count: u32) -> Stored<'_> {
            Stored {
                algorithm: Algorithm::Es256,
                public_key: self.point(),
                sign_count,
                backup_eligible: false,
            }
        }

        fn sign(&self, client_data: &[u8], data: &[u8]) -> Vec<u8> {
            let message = [data, Sha256::digest(client_data).as_slice()].concat();
            let signature = self.pair.sign(&self.random, &message);
            signature.expect("a signature").as_ref().to_vec()
        }

        fn enter(&self, client_data: &[u8], data: &[u8]) -> Result<u32, Refusal> {
            opened(
                &self.stored(0),
                client_data,
                data,
                &self.sign(client_data, data),
            )
        }
    }

    fn opened(
        stored: &Stored<'_>,
        client_data: &[u8],
        authenticator_data: &[u8],
        signature: &[u8],
    ) -> Result<u32, Refusal> {
        let signed = Signed {
            client_data,
            authenticator_data,
            signature,
        };
        asserted(&SITE, CHALLENGE, stored, &signed)
    }

    #[test]
    fn a_passkey_of_each_algorithm_is_added_and_then_signs_in() {
        let device = Device::new();
        let created_by = client(CREATE, json!({}));
        assert_eq!(
            added(
                &created_by,
                &created(PERSON | 0x18, &cose_ec(device.point()), &[])
            ),
            Ok(Registered {
                algorithm: Algorithm::Es256,
                public_key: device.point().to_vec(),
                sign_count: 0,
                backup_eligible: true,
            })
        );
        let answer = client(GET, json!({}));
        let unlisted = PERSON | 0x22;
        assert_eq!(
            device.enter(&answer, &header(SITE.host, unlisted, 1)),
            Ok(1)
        );

        let n = decoded(RSA_N);
        let rsa = added(&created_by, &created(PERSON, &cose_rsa(&n), &[])).expect("a passkey");
        assert_eq!((rsa.algorithm, &rsa.public_key), (Algorithm::Rs256, &n));
        let stored = Stored {
            algorithm: rsa.algorithm,
            public_key: &rsa.public_key,
            sign_count: rsa.sign_count,
            backup_eligible: rsa.backup_eligible,
        };
        assert_eq!(
            opened(
                &stored,
                RSA_CLIENT_DATA.as_bytes(),
                &decoded(RSA_AUTHENTICATOR_DATA),
                &decoded(RSA_SIGNATURE),
            ),
            Ok(7)
        );
    }

    #[test]
    fn an_answer_comes_from_the_exact_page_and_never_from_a_frame() {
        let device = Device::new();
        let outcome = |changes: Value| {
            let data = header(SITE.host, PERSON, 1);
            device.enter(&client(GET, changes), &data).err()
        };
        for origin in [
            "https://panel.example",
            "https://panel.example:8444",
            "https://a.panel.example:8443",
            "http://panel.example:8443",
            "https://panel.example:8443/",
            "https://PANEL.example:8443",
        ] {
            assert_eq!(
                outcome(json!({ "origin": origin })),
                Some(Refusal::Origin),
                "{origin}"
            );
        }
        for framed in [
            json!({ "crossOrigin": true }),
            json!({ "crossOrigin": null }),
            json!({ "topOrigin": SITE.origin }),
        ] {
            assert_eq!(outcome(framed), Some(Refusal::CrossOrigin));
        }
        let mut bare = json!({ "type": GET, "challenge": CHALLENGE, "origin": SITE.origin });
        let own = header(SITE.host, PERSON, 1);
        assert_eq!(device.enter(bare.to_string().as_bytes(), &own), Ok(1));
        bare.as_object_mut().expect("an object").remove("origin");
        assert_eq!(
            device.enter(bare.to_string().as_bytes(), &own),
            Err(Refusal::Origin)
        );
        assert_eq!(
            device.enter(&client(GET, json!({})), &header("example", PERSON, 1)),
            Err(Refusal::RelyingParty)
        );
    }

    #[test]
    fn an_answer_serves_its_own_challenge_and_its_own_step() {
        let device = Device::new();
        let data = header(SITE.host, PERSON, 1);
        let fresh = created(PERSON, &cose_ec(device.point()), &[]);
        for challenge in [
            json!("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh9"),
            json!(format!("{CHALLENGE}=")),
            json!(""),
            json!(null),
        ] {
            let changes = json!({ "challenge": challenge });
            assert_eq!(
                device.enter(&client(GET, changes.clone()), &data),
                Err(Refusal::Challenge)
            );
            assert_eq!(
                added(&client(CREATE, changes), &fresh),
                Err(Refusal::Challenge)
            );
        }
        let nothing = client(CREATE, json!({ "challenge": "" }));
        assert_eq!(
            registered(&SITE, "", &nothing, &fresh, ID),
            Err(Refusal::Challenge)
        );
        assert_eq!(
            device.enter(&client(CREATE, json!({})), &data),
            Err(Refusal::Kind)
        );
        assert_eq!(added(&client(GET, json!({})), &fresh), Err(Refusal::Kind));
    }

    #[test]
    fn client_data_is_one_small_json_object_in_utf8() {
        let own = client(GET, json!({ "type": "other", "origin": "elsewhere" }));
        assert_eq!(challenge_of(&own), Ok(CHALLENGE.to_owned()));
        assert_eq!(challenge_of(b"{}"), Err(Refusal::Challenge));
        let marked = [b"\xef\xbb\xbf".as_slice(), &own].concat();
        for broken in [
            &b""[..],
            b"[]",
            b"{} {}",
            b"{\"challenge\":\"\xff\"}",
            &marked,
        ] {
            assert_eq!(challenge_of(broken), Err(Refusal::ClientData));
        }
        let padded = |length: usize| stretched(own.clone(), length, b' ');
        assert_eq!(challenge_of(&padded(4096)), Ok(CHALLENGE.to_owned()));
        assert_eq!(challenge_of(&padded(4097)), Err(Refusal::Size));
    }

    #[test]
    fn a_person_is_present_and_verified_at_both_steps() {
        let device = Device::new();
        let key = cose_ec(device.point());
        for (flags, refusal) in [
            (0x04, Refusal::Presence),
            (0x01, Refusal::Verification),
            (PERSON | 0x10, Refusal::Backup),
        ] {
            assert_eq!(
                added(&client(CREATE, json!({})), &created(flags, &key, &[])),
                Err(refusal)
            );
            assert_eq!(
                device.enter(&client(GET, json!({})), &header(SITE.host, flags, 1)),
                Err(refusal)
            );
        }
    }

    #[test]
    fn a_new_passkey_carries_the_id_the_browser_named() {
        let device = Device::new();
        let answer = client(CREATE, json!({}));
        let own = created(PERSON, &cose_ec(device.point()), &[]);
        let named = |id: &[u8], data: &[u8]| registered(&SITE, CHALLENGE, &answer, data, id).err();
        assert_eq!(named(ID, &own), None);
        assert_eq!(named(b"credential-2", &own), Some(Refusal::Credential));
        assert_eq!(named(b"credential-", &own), Some(Refusal::Credential));
        assert_eq!(named(b"", &own), Some(Refusal::Size));
        assert_eq!(named(&[7; 1024], &own), Some(Refusal::Size));
        let bare = header(SITE.host, PERSON, 0);
        assert_eq!(named(ID, &bare), Some(Refusal::Credential));
        for cut in [
            HEADER_LEN,
            HEADER_LEN + 17,
            HEADER_LEN + 18,
            HEADER_LEN + 29,
        ] {
            assert_eq!(named(ID, &own[..cut]), Some(Refusal::Credential), "{cut}");
        }
        let nameless = [&header(SITE.host, PERSON | ATTESTED, 0)[..], &[0; 18]].concat();
        assert_eq!(named(ID, &nameless), Some(Refusal::Credential));
    }

    #[test]
    fn a_new_passkey_without_its_flag_is_no_passkey() {
        let own = credential(ID, &cose_ec(Device::new().point()));
        let data = [header(SITE.host, PERSON, 0), own].concat();
        assert_eq!(
            added(&client(CREATE, json!({})), &data),
            Err(Refusal::Credential)
        );
    }

    #[test]
    fn a_new_passkey_keeps_the_counter_it_was_created_with() {
        let own = credential(ID, &cose_ec(Device::new().point()));
        let data = [header(SITE.host, PERSON | ATTESTED, 0x0102_0304), own].concat();
        let found = added(&client(CREATE, json!({})), &data).expect("a passkey");
        assert_eq!(found.sign_count, 0x0102_0304);
    }

    #[test]
    fn an_id_of_the_greatest_length_is_accepted() {
        let id = [7; 1023];
        let own = credential(&id, &cose_ec(Device::new().point()));
        let data = [header(SITE.host, PERSON | ATTESTED, 0), own].concat();
        let answer = client(CREATE, json!({}));
        assert_eq!(
            registered(&SITE, CHALLENGE, &answer, &data, &id).err(),
            None
        );
    }

    #[test]
    fn an_answer_over_its_size_is_refused_at_both_steps() {
        let device = Device::new();
        let key = cose_ec(device.point());
        let own = created(PERSON, &key, &[]);
        let extended = created(PERSON | EXTENDED, &key, &[]);
        let data = header(SITE.host, PERSON, 1);
        for (length, refusal) in [(4096, None), (4097, Some(Refusal::Size))] {
            let padded = |kind: &str| stretched(client(kind, json!({})), length, b' ');
            assert_eq!(added(&padded(CREATE), &own).err(), refusal);
            assert_eq!(device.enter(&padded(GET), &data).err(), refusal);
        }
        for (length, refusal) in [(2048, None), (2049, Some(Refusal::Size))] {
            let long = stretched(extended.clone(), length, 0);
            assert_eq!(added(&client(CREATE, json!({})), &long).err(), refusal);
        }
    }

    #[test]
    fn a_public_key_has_one_of_two_exact_forms() {
        let device = Device::new();
        let point = device.point();
        let ec = cose_ec(point);
        let n = decoded(RSA_N);
        let rsa = cose_rsa(&n);
        assert_eq!((ec.len(), rsa.len()), (77, 272));
        assert_eq!((added_key(&ec), added_key(&rsa)), (None, None));
        let (to_x, from_y) = ec.split_at(42);
        let (kind, curve) = (b"\xa5\x03\x26\x01\x02\x20\x01\x21\x58\x20", &ec[10..]);
        let short = [&[0x7f], &n[1..]].concat();
        let exponent = [&rsa[..269], &[0, 0, 3]].concat();
        let ed25519 = [b"\xa4\x01\x01\x03\x27\x20\x06\x21\x58\x20", &point[1..33]].concat();
        for refused in [
            [to_x, &[0], from_y].concat(),
            [&kind[..], curve].concat(),
            ec[..76].to_vec(),
            cose_rsa(&short),
            cose_rsa(&n[1..]),
            exponent,
            rsa[..271].to_vec(),
            ed25519,
            Vec::new(),
        ] {
            assert_eq!(added_key(&refused), Some(Refusal::Key));
        }
    }

    #[test]
    fn what_follows_is_announced_by_its_flag() {
        let device = Device::new();
        let answer = client(CREATE, json!({}));
        for key in [cose_ec(device.point()), cose_rsa(&decoded(RSA_N))] {
            let outcome =
                |flags: u8, rest: &[u8]| added(&answer, &created(flags, &key, rest)).err();
            assert_eq!(outcome(PERSON | EXTENDED, CRED_PROTECT), None);
            assert_eq!(outcome(PERSON, CRED_PROTECT), Some(Refusal::Size));
            assert_eq!(outcome(PERSON, &[0]), Some(Refusal::Size));
            assert_eq!(outcome(PERSON | EXTENDED, &[]), Some(Refusal::Size));
        }
        let outcome = |flags: u8, rest: &[u8]| {
            let data = [&header(SITE.host, flags, 1), rest].concat();
            device.enter(&client(GET, json!({})), &data).err()
        };
        assert_eq!(outcome(PERSON | EXTENDED, b"\xa0"), None);
        assert_eq!(outcome(PERSON, b"\xa0"), Some(Refusal::Size));
        assert_eq!(outcome(PERSON | EXTENDED, &[]), Some(Refusal::Size));
        assert_eq!(outcome(PERSON | ATTESTED, &[]), Some(Refusal::Size));
        assert_eq!(outcome(PERSON | EXTENDED, &[0; 2048 - HEADER_LEN]), None);
        assert_eq!(
            outcome(PERSON | EXTENDED, &[0; 2049 - HEADER_LEN]),
            Some(Refusal::Size)
        );
    }

    #[test]
    fn a_signature_covers_the_whole_answer_and_belongs_to_the_stored_key() {
        let device = Device::new();
        let answer = client(GET, json!({}));
        let data = header(SITE.host, PERSON, 1);
        let signature = device.sign(&answer, &data);
        let stored = device.stored(0);
        assert_eq!(opened(&stored, &answer, &data, &signature), Ok(1));
        let spaced = [&answer[..], b" "].concat();
        let counted = header(SITE.host, PERSON, 2);
        let flagged = header(SITE.host, PERSON | 0x02, 1);
        let mut bent = signature.clone();
        *bent.last_mut().expect("a signature") ^= 1;
        for (answer, data, signature) in [
            (&spaced, &data, &signature),
            (&answer, &counted, &signature),
            (&answer, &flagged, &signature),
            (&answer, &data, &bent),
            (&answer, &data, &Vec::new()),
            (&answer, &data, &Device::new().sign(&answer, &data)),
        ] {
            assert_eq!(
                opened(&stored, answer, data, signature),
                Err(Refusal::Signature)
            );
        }
        let confused = Stored {
            algorithm: Algorithm::Rs256,
            ..device.stored(0)
        };
        assert_eq!(
            opened(&confused, &answer, &data, &signature),
            Err(Refusal::Signature)
        );
        assert_eq!(
            opened(&stored, &answer, &data, &[0; 1025]),
            Err(Refusal::Size)
        );
    }

    #[test]
    fn a_counter_that_does_not_grow_is_a_copied_key() {
        let device = Device::new();
        let answer = client(GET, json!({}));
        for (before, now, outcome) in [
            (0, 0, Ok(0)),
            (0, 1, Ok(1)),
            (5, 6, Ok(6)),
            (u32::MAX - 1, u32::MAX, Ok(u32::MAX)),
            (5, 5, Err(Refusal::Counter)),
            (5, 4, Err(Refusal::Counter)),
            (5, 0, Err(Refusal::Counter)),
        ] {
            let data = header(SITE.host, PERSON, now);
            let signature = device.sign(&answer, &data);
            assert_eq!(
                opened(&device.stored(before), &answer, &data, &signature),
                outcome
            );
        }
        let data = header(SITE.host, PERSON, 4);
        assert_eq!(
            opened(&device.stored(5), &answer, &data, &[]),
            Err(Refusal::Signature)
        );
    }

    #[test]
    fn the_backup_kind_of_a_passkey_never_changes() {
        let device = Device::new();
        let answer = client(GET, json!({}));
        for (eligible, flags, outcome) in [
            (true, PERSON | 0x08, Ok(1)),
            (true, PERSON | 0x18, Ok(1)),
            (true, PERSON, Err(Refusal::Backup)),
            (false, PERSON | 0x08, Err(Refusal::Backup)),
        ] {
            let stored = Stored {
                backup_eligible: eligible,
                ..device.stored(0)
            };
            let data = header(SITE.host, flags, 1);
            let signature = device.sign(&answer, &data);
            assert_eq!(opened(&stored, &answer, &data, &signature), outcome);
        }
    }

    fn bytes(most: usize) -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(any::<u8>(), 0..=most)
    }

    fn algorithm() -> impl Strategy<Value = Algorithm> {
        prop::sample::select(vec![Algorithm::Es256, Algorithm::Rs256])
    }

    proptest! {
        #![proptest_config(Config { failure_persistence: None, ..Config::default() })]

        #[test]
        fn arbitrary_bytes_are_refused_without_a_panic(
            answer in bytes(4200),
            data in bytes(2100),
            id in bytes(1100),
            public_key in bytes(600),
            signature in bytes(1100),
            algorithm in algorithm(),
            sign_count in any::<u32>(),
        ) {
            let stored = Stored {
                algorithm,
                public_key: &public_key,
                sign_count,
                backup_eligible: false,
            };
            prop_assert!(challenge_of(&answer).is_err());
            prop_assert!(registered(&SITE, CHALLENGE, &answer, &data, &id).is_err());
            prop_assert!(opened(&stored, &answer, &data, &signature).is_err());
        }

        #[test]
        fn a_real_answer_with_an_arbitrary_end_never_panics(
            flags in any::<u8>(),
            cut in 0..=400_usize,
            end in bytes(400),
            rsa in any::<bool>(),
            public_key in bytes(600),
            signature in bytes(600),
            algorithm in algorithm(),
        ) {
            let key = if rsa { cose_rsa(&[0xff; MODULUS_LEN]) } else { cose_ec(&[4; 65]) };
            let mut data = created(PERSON | flags, &key, &[]);
            data.truncate(cut);
            data.extend(&end);
            if let Ok(found) = added(&client(CREATE, json!({})), &data) {
                let length = match found.algorithm {
                    Algorithm::Es256 => 65,
                    Algorithm::Rs256 => MODULUS_LEN,
                };
                prop_assert_eq!(found.public_key.len(), length);
            }
            let stored = Stored {
                algorithm,
                public_key: &public_key,
                sign_count: 0,
                backup_eligible: false,
            };
            let answer = client(GET, json!({}));
            let data = header(SITE.host, PERSON, 1);
            prop_assert_eq!(opened(&stored, &answer, &data, &signature), Err(Refusal::Signature));
        }
    }
}
