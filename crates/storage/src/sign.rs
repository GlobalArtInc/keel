use bytes::Bytes;
use chrono::{DateTime, Utc};
use reqwest::header::HeaderValue;
use ring::digest::{SHA256, digest};
use ring::hmac::{self, HMAC_SHA256};
use zeroize::Zeroizing;

use crate::encode::hex;
use crate::keys::Keys;

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const SERVICE: &str = "s3";
const END: &str = "aws4_request";

pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub payload: &'a str,
}

pub(crate) fn moment(time: DateTime<Utc>) -> String {
    time.format("%Y%m%dT%H%M%SZ").to_string()
}

pub(crate) fn hash_of(bytes: &[u8]) -> String {
    hex(digest(&SHA256, bytes).as_ref())
}

// https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html
pub(crate) fn authorization(
    keys: &Keys,
    region: &str,
    time: DateTime<Utc>,
    request: &Request<'_>,
) -> Zeroizing<String> {
    let names: Vec<&str> = request.headers.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let headers: String = request
        .headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let canonical = [
        request.method,
        request.path,
        request.query,
        &headers,
        &names,
        request.payload,
    ]
    .join("\n");
    let day = time.format("%Y%m%d").to_string();
    let scope = format!("{day}/{region}/{SERVICE}/{END}");
    let signed = [
        ALGORITHM,
        &moment(time),
        &scope,
        &hash_of(canonical.as_bytes()),
    ]
    .join("\n");
    let secret = Zeroizing::new(format!("AWS4{}", keys.secret()));
    let mut key = hmac::Key::new(HMAC_SHA256, secret.as_bytes());
    for part in [day.as_str(), region, SERVICE, END] {
        key = hmac::Key::new(HMAC_SHA256, hmac::sign(&key, part.as_bytes()).as_ref());
    }
    let signature = hex(hmac::sign(&key, signed.as_bytes()).as_ref());
    Zeroizing::new(format!(
        "{ALGORITHM} Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
        keys.access()
    ))
}

pub(crate) fn sensitive(text: Zeroizing<String>) -> Option<HeaderValue> {
    let bytes = Zeroizing::new(text.as_bytes().to_vec());
    let mut value = HeaderValue::from_maybe_shared(Bytes::from_owner(bytes)).ok()?;
    value.set_sensitive(true);
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: (&str, &str) = ("host", "examplebucket.s3.amazonaws.com");
    const TIME: &str = "20130524T000000Z";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn signature(request: &Request<'_>) -> String {
        let keys = Keys::new(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        )
        .unwrap();
        let time = "2013-05-24T00:00:00Z".parse().unwrap();
        let text = authorization(&keys, "us-east-1", time, request);
        assert!(text.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,"
        ));
        text.rsplit('=').next().unwrap().to_owned()
    }

    // https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-header-based-auth.html
    #[test]
    fn the_published_examples_have_the_published_signatures() {
        let date = ("x-amz-date", TIME);
        let empty = ("x-amz-content-sha256", EMPTY);
        assert_eq!(hash_of(b""), EMPTY);
        let read = Request {
            method: "GET",
            path: "/test.txt",
            query: "",
            headers: &[HOST, ("range", "bytes=0-9"), empty, date],
            payload: EMPTY,
        };
        assert_eq!(
            signature(&read),
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        let hash = hash_of(b"Welcome to Amazon S3.");
        let written = Request {
            method: "PUT",
            path: &crate::encode::path("/test$file.text"),
            query: "",
            headers: &[
                ("date", "Fri, 24 May 2013 00:00:00 GMT"),
                HOST,
                ("x-amz-content-sha256", &hash),
                date,
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ],
            payload: &hash,
        };
        assert_eq!(
            signature(&written),
            "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
        );
        let listed = Request {
            method: "GET",
            path: "/",
            query: &crate::encode::query(&[("prefix", "J"), ("max-keys", "2")]),
            headers: &[HOST, empty, date],
            payload: EMPTY,
        };
        assert_eq!(
            signature(&listed),
            "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        );
    }
}
