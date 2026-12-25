use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::Error;

pub(crate) const INSTANT: &str = "%Y%m%dT%H%M%SZ";
const SCHEME: &str = "AWS4-HMAC-SHA256";

pub(crate) struct Signer {
    region: String,
    key: String,
    secret: Zeroizing<String>,
}

pub(crate) struct Subject<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub headers: &'a BTreeMap<&'static str, String>,
    pub payload: &'a str,
}

impl Signer {
    pub(crate) fn new(region: String, key: String, secret: String) -> Self {
        Self {
            region,
            key,
            secret: Zeroizing::new(secret),
        }
    }

    pub(crate) fn authorization(
        &self,
        at: DateTime<Utc>,
        subject: &Subject<'_>,
    ) -> Result<String, Error> {
        let day = at.format("%Y%m%d").to_string();
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let names: Vec<&str> = subject.headers.keys().copied().collect();
        let names = names.join(";");
        let lines: String = subject
            .headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"))
            .collect();
        let request = format!(
            "{}\n{}\n{}\n{lines}\n{names}\n{}",
            subject.method, subject.path, subject.query, subject.payload
        );
        let text = format!(
            "{SCHEME}\n{}\n{scope}\n{}",
            at.format(INSTANT),
            hex(&Sha256::digest(request.as_bytes()))
        );
        let seed = Zeroizing::new(format!("AWS4{}", self.secret.as_str()));
        let mut key = mac(seed.as_bytes(), &day)?;
        for part in [self.region.as_str(), "s3", "aws4_request", &text] {
            key = mac(key.as_slice(), part)?;
        }
        Ok(format!(
            "{SCHEME} Credential={}/{scope}, SignedHeaders={names}, Signature={}",
            self.key,
            hex(key.as_slice())
        ))
    }
}

fn mac(key: &[u8], message: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Invalid("secret"))?;
    mac.update(message.as_bytes());
    Ok(Zeroizing::new(mac.finalize().into_bytes().into()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn encode(text: &str, kept: &[u8]) -> String {
    text.bytes()
        .map(|byte| {
            let plain = byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte);
            if plain || kept.contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

pub(crate) fn query(pairs: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(name, value)| (encode(name, b""), encode(value, b"")))
        .collect();
    pairs.sort();
    let pairs: Vec<String> = pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    pairs.join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    struct Example<'a> {
        method: &'a str,
        path: &'a str,
        query: String,
        payload: &'a str,
        extra: &'a [(&'static str, &'a str)],
        signature: &'a str,
    }

    #[test]
    fn the_examples_published_for_the_signature_come_out_the_same() {
        let signer = Signer::new(
            "us-east-1".to_owned(),
            "AKIAIOSFODNN7EXAMPLE".to_owned(),
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_owned(),
        );
        let at: DateTime<Utc> = "2013-05-24T00:00:00Z".parse().unwrap();
        let welcome = hex(&Sha256::digest(b"Welcome to Amazon S3."));
        let cases = [
            Example {
                method: "GET",
                path: "/test.txt",
                query: String::new(),
                payload: EMPTY,
                extra: &[("range", "bytes=0-9")],
                signature: "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            },
            Example {
                method: "PUT",
                path: "/test$file.text",
                query: String::new(),
                payload: &welcome,
                extra: &[
                    ("date", "Fri, 24 May 2013 00:00:00 GMT"),
                    ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
                ],
                signature: "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
            },
            Example {
                method: "GET",
                path: "/",
                query: query(&[("lifecycle", "")]),
                payload: EMPTY,
                extra: &[],
                signature: "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            },
            Example {
                method: "GET",
                path: "/",
                query: query(&[("prefix", "J"), ("max-keys", "2")]),
                payload: EMPTY,
                extra: &[],
                signature: "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            },
        ];
        for example in cases {
            let (payload, path) = (example.payload, encode(example.path, b"/"));
            let mut headers = BTreeMap::from([
                ("host", "examplebucket.s3.amazonaws.com".to_owned()),
                ("x-amz-content-sha256", payload.to_owned()),
                ("x-amz-date", at.format(INSTANT).to_string()),
            ]);
            headers.extend(
                example
                    .extra
                    .iter()
                    .map(|(name, value)| (*name, (*value).to_owned())),
            );
            let names: Vec<&str> = headers.keys().copied().collect();
            let expected = format!(
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders={}, Signature={}",
                names.join(";"),
                example.signature
            );
            let subject = Subject {
                method: example.method,
                path: &path,
                query: &example.query,
                headers: &headers,
                payload,
            };
            assert_eq!(signer.authorization(at, &subject), Ok(expected), "{path}");
        }
    }

    #[test]
    fn a_plus_a_space_and_another_alphabet_are_written_in_percent() {
        assert_eq!(encode("a+b c/\u{43a}~", b"/"), "a%2Bb%20c/%D0%BA~");
        assert_eq!(
            query(&[("prefix", "a/b c"), ("list-type", "2")]),
            "list-type=2&prefix=a%2Fb%20c"
        );
    }
}
