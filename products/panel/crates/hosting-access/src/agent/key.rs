use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use sha2::{Digest, Sha256};

const TEXT_MAX: usize = 8 * 1024;
const ED25519: &str = "ssh-ed25519";
const ED25519_OF_A_TOKEN: &str = "sk-ssh-ed25519@openssh.com";
const ECDSA: &str = "ecdsa-sha2-";
const ECDSA_OF_A_TOKEN: &str = "sk-ecdsa-sha2-nistp256@openssh.com";
const RSA: &str = "ssh-rsa";
const DSA: &str = "ssh-dss";
const OF_A_TOKEN: &str = "nistp256";
const CURVES: [(&str, usize); 3] = [(OF_A_TOKEN, 32), ("nistp384", 48), ("nistp521", 66)];
const UNCOMPRESSED: u8 = 4;
const RSA_LEAST: usize = 2048;
const RSA_MOST: usize = 16 * 1024;
const EXPONENT_MOST: usize = 64;
const APPLICATION_MAX: usize = 255;
const PRIVATE: [&str; 2] = ["-----BEGIN ", "PuTTY-User-Key-File"];

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    kind: String,
    blob: Vec<u8>,
}

struct Fields<'a>(&'a [u8]);

impl Key {
    pub(crate) fn read(text: &str) -> Result<Self, &'static str> {
        if PRIVATE.iter().any(|mark| text.contains(mark)) {
            return Err("it is a private key, and only the public one belongs here");
        }
        if text.len() > TEXT_MAX {
            return Err("it is over 8192 bytes");
        }
        let text = text.trim();
        if text.contains(char::is_control) {
            return Err("it is not one line of text");
        }
        let mut words = text.split(' ').filter(|word| !word.is_empty());
        let (Some(kind), body) = (words.next(), words.next()) else {
            return Err("it is empty");
        };
        let body = match body {
            _ if kind == DSA => return Err("sshd takes no DSA keys"),
            _ if kind.contains("-cert-") => return Err("a certificate is not taken"),
            _ if !is_taken(kind) => {
                return Err("it does not begin with the type of a key that is taken");
            }
            Some(body) => body,
            None => return Err("there is no key after its type"),
        };
        let blob = STANDARD
            .decode(body)
            .map_err(|_| "what follows its type is not base64")?;
        is_whole(kind, &blob)?;
        Ok(Self {
            kind: kind.to_owned(),
            blob,
        })
    }

    pub(crate) fn fingerprint(&self) -> String {
        let digest = Sha256::digest(&self.blob);
        format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
    }

    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.kind, STANDARD.encode(&self.blob))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.fingerprint())
    }
}

impl<'a> Fields<'a> {
    fn string(&mut self) -> Option<&'a [u8]> {
        let (length, rest) = self.0.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        let (string, rest) = rest.split_at_checked(length)?;
        self.0 = rest;
        Some(string)
    }

    fn number(&mut self) -> Option<&'a [u8]> {
        let number = self.string()?;
        let is_shortest = match number {
            [] => false,
            [0, second, ..] => second & 0x80 != 0,
            [first, ..] => *first != 0 && first & 0x80 == 0,
        };
        let digits = number.strip_prefix(&[0]).unwrap_or(number);
        is_shortest.then_some(digits)
    }

    fn is_read(&self) -> bool {
        self.0.is_empty()
    }
}

fn is_taken(kind: &str) -> bool {
    [ED25519, ED25519_OF_A_TOKEN, ECDSA_OF_A_TOKEN, RSA].contains(&kind) || curve_of(kind).is_some()
}

fn curve_of(kind: &str) -> Option<(&'static str, usize)> {
    let name = kind.strip_prefix(ECDSA)?;
    CURVES.into_iter().find(|(known, _)| *known == name)
}

fn is_whole(kind: &str, blob: &[u8]) -> Result<(), &'static str> {
    const BROKEN: &str = "the key is broken: its parts do not add up";
    let mut fields = Fields(blob);
    if fields.string() != Some(kind.as_bytes()) {
        return Err("the key is of another type than it says");
    }
    let is_sound = match kind {
        RSA => {
            let exponent = fields.number().ok_or(BROKEN)?;
            let modulus = fields.number().ok_or(BROKEN)?;
            let bits = bits_of(modulus);
            if bits < RSA_LEAST {
                return Err("an RSA key under 2048 bits is not taken");
            }
            bits <= RSA_MOST
                && bits_of(exponent) <= EXPONENT_MOST
                && is_odd(exponent)
                && *exponent != [1]
                && is_odd(modulus)
        }
        ED25519 | ED25519_OF_A_TOKEN => fields.string().is_some_and(|point| point.len() == 32),
        ECDSA_OF_A_TOKEN => is_on_a_curve(&mut fields, CURVES[0]),
        _ => is_on_a_curve(&mut fields, curve_of(kind).ok_or(BROKEN)?),
    };
    let is_named = match kind {
        ED25519_OF_A_TOKEN | ECDSA_OF_A_TOKEN => fields.string().is_some_and(|application| {
            (1..=APPLICATION_MAX).contains(&application.len())
                && application.iter().all(u8::is_ascii_graphic)
        }),
        _ => true,
    };
    match is_sound && is_named && fields.is_read() {
        true => Ok(()),
        false => Err(BROKEN),
    }
}

fn is_on_a_curve(fields: &mut Fields<'_>, (curve, size): (&str, usize)) -> bool {
    let is_named = fields.string() == Some(curve.as_bytes());
    let point = fields.string();
    is_named && point.is_some_and(|point| point.len() == 2 * size + 1 && point[0] == UNCOMPRESSED)
}

fn bits_of(digits: &[u8]) -> usize {
    let first = digits.first().map_or(0, |first| first.leading_zeros());
    (digits.len() * 8).saturating_sub(first as usize)
}

fn is_odd(digits: &[u8]) -> bool {
    digits.last().is_some_and(|last| last & 1 == 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const REAL: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const OF_REAL: &str = "SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU";

    fn string(bytes: &[u8]) -> Vec<u8> {
        let length = u32::try_from(bytes.len()).unwrap().to_be_bytes();
        [&length, bytes].concat()
    }

    fn line(kind: &str, fields: &[&[u8]]) -> String {
        let fields = [kind.as_bytes()].into_iter().chain(fields.iter().copied());
        let blob: Vec<u8> = fields.flat_map(string).collect();
        format!("{kind} {}", STANDARD.encode(blob))
    }

    pub(crate) fn ed25519(fill: u8) -> String {
        line(ED25519, &[&[fill; 32]])
    }

    fn rsa(bits: usize) -> Vec<u8> {
        let mut modulus = vec![0xff; bits.div_ceil(8)];
        modulus[0] = 0xff >> (modulus.len() * 8 - bits);
        match modulus[0] & 0x80 {
            0 => modulus,
            _ => [&[0], modulus.as_slice()].concat(),
        }
    }

    #[test]
    fn a_key_is_written_anew_from_its_parts_without_what_came_around_it() {
        let key = Key::read(&format!("  {REAL}  alice at home \n")).unwrap();
        assert_eq!(key.to_string(), REAL);
        assert_eq!(key.fingerprint(), OF_REAL);
        assert_eq!(format!("{key:?}"), OF_REAL);
        let (exponent, point) = ([1, 0, 1], |size: usize| {
            [&[4][..], &vec![7; 2 * size]].concat()
        });
        for (kind, fields) in [
            (RSA, vec![&exponent[..], &rsa(2048)]),
            (RSA, vec![&exponent[..], &rsa(4095)]),
            ("ecdsa-sha2-nistp256", vec![&b"nistp256"[..], &point(32)]),
            ("ecdsa-sha2-nistp384", vec![&b"nistp384"[..], &point(48)]),
            ("ecdsa-sha2-nistp521", vec![&b"nistp521"[..], &point(66)]),
            (ED25519_OF_A_TOKEN, vec![&[7; 32][..], b"ssh:"]),
            (
                ECDSA_OF_A_TOKEN,
                vec![&b"nistp256"[..], &point(32), b"ssh:keel"],
            ),
        ] {
            let line = line(kind, &fields);
            let key = Key::read(&line).unwrap();
            assert_eq!((key.kind(), key.to_string()), (kind, line));
        }
    }

    #[test]
    fn a_line_that_is_not_one_whole_public_key_is_refused() {
        let (exponent, point) = ([1, 0, 1], [&[4][..], &[7; 64]].concat());
        let spoiled = |change: fn(&mut Vec<u8>)| {
            let mut blob = STANDARD.decode(&REAL[12..]).unwrap();
            change(&mut blob);
            format!("{ED25519} {}", STANDARD.encode(blob))
        };
        let other = format!("{RSA} {}", &REAL[12..]);
        for (text, why) in [
            (String::new(), "empty"),
            (
                "-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n".to_owned(),
                "private",
            ),
            ("PuTTY-User-Key-File-3: ssh-ed25519".to_owned(), "private"),
            (format!("command=\"sh\" {REAL}"), "begin with the type"),
            (format!("no-pty {REAL}"), "begin with the type"),
            (REAL[12..].to_owned(), "begin with the type"),
            (format!("{REAL}\n{REAL}"), "one line"),
            (format!("{REAL}\0"), "one line"),
            (format!("{REAL}{}", " x".repeat(5000)), "8192"),
            (ED25519.to_owned(), "no key"),
            (format!("{ED25519} ????"), "base64"),
            (format!("{DSA} AAAA"), "DSA"),
            (
                format!("{ED25519}-cert-v01@openssh.com AAAA"),
                "certificate",
            ),
            (other, "another type"),
            (spoiled(|blob| blob.push(0)), "add up"),
            (spoiled(|blob| blob.truncate(blob.len() - 1)), "add up"),
            (spoiled(|blob| blob[15] = 0xff), "add up"),
            (line(ED25519, &[&[7; 31]]), "add up"),
            (line(RSA, &[&exponent, &rsa(2047)]), "2048"),
            (line(RSA, &[&exponent, &rsa(16_392)]), "add up"),
            (line(RSA, &[&[2], &rsa(2048)]), "add up"),
            (line(RSA, &[&exponent, &rsa(2048)[1..]]), "add up"),
            (
                line("ecdsa-sha2-nistp256", &[b"nistp384", &point]),
                "add up",
            ),
            (
                line("ecdsa-sha2-nistp256", &[b"nistp256", &point[1..]]),
                "add up",
            ),
            (line(ED25519_OF_A_TOKEN, &[&[7; 32]]), "add up"),
            (line(ED25519_OF_A_TOKEN, &[&[7; 32], b"a b"]), "add up"),
        ] {
            let refused = Key::read(&text).unwrap_err();
            assert!(refused.contains(why), "{text:.60}: {refused}");
        }
    }
}
