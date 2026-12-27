use chrono::{DateTime, Utc};
use reqwest::header::{DATE, HeaderMap};
use reqwest::{Method, Response, StatusCode};
use roxmltree::Node;

use crate::client::Ask;
use crate::fault::Fault;
use crate::place::is_region;
use crate::xml;

const REGION: &str = "x-amz-bucket-region";
const ERROR: &str = "Error";
const CODE_CAP: usize = 64;

pub(crate) async fn fault(answer: Response, ask: &Ask<'_>, used: &str) -> Fault {
    let status = answer.status();
    let headers = answer.headers().clone();
    let text = match xml::text(answer).await {
        Ok(text) => text,
        Err(Fault::NotStorage) => String::new(),
        Err(fault) => return fault,
    };
    match xml::document(&text) {
        Some(document) if document.root_element().tag_name().name() == ERROR => {
            told(status, &headers, document.root_element(), used)
        }
        _ => silent(status, &headers, ask, used),
    }
}

pub(crate) fn hidden(text: &str) -> Result<(), Fault> {
    match xml::document(text) {
        Some(document) if document.root_element().tag_name().name() == ERROR => Err(told(
            StatusCode::OK,
            &HeaderMap::new(),
            document.root_element(),
            "",
        )),
        _ => Ok(()),
    }
}

fn silent(status: StatusCode, headers: &HeaderMap, ask: &Ask<'_>, used: &str) -> Fault {
    if let Some(found) = region_of(headers, used) {
        return Fault::Region { found: Some(found) };
    }
    match status {
        StatusCode::NOT_FOUND if ask.method == Method::HEAD => Fault::Missing,
        StatusCode::NOT_FOUND => Fault::NotStorage,
        StatusCode::FORBIDDEN if ask.key.is_some() => Fault::Denied,
        StatusCode::INSUFFICIENT_STORAGE => Fault::NoRoom,
        _ => refused(status, None),
    }
}

fn told(status: StatusCode, headers: &HeaderMap, error: Node<'_, '_>, used: &str) -> Fault {
    let code = xml::value(error, "Code").unwrap_or_default();
    match code {
        "InvalidAccessKeyId" => Fault::AccessKey,
        "SignatureDoesNotMatch" => Fault::SecretKey,
        "NoSuchBucket" | "InvalidBucketName" => Fault::Bucket,
        "NoSuchKey" | "NoSuchUpload" => Fault::Missing,
        "QuotaExceeded" => Fault::NoRoom,
        "InvalidStorageClass" | "InvalidObjectState" => Fault::Class,
        "RequestTimeTooSkewed" => Fault::Clock {
            server: xml::value(error, "ServerTime").and_then(moment),
            date: headers
                .get(DATE)
                .and_then(|date| date.to_str().ok())
                .and_then(|date| DateTime::parse_from_rfc2822(date).ok())
                .map(|date| date.to_utc()),
        },
        "PermanentRedirect"
        | "AuthorizationHeaderMalformed"
        | "IllegalLocationConstraintException" => Fault::Region {
            found: region_of(headers, used)
                .or_else(|| known(xml::value(error, "Region")?, used))
                .or_else(|| known(region_in(xml::value(error, "Endpoint")?)?, used)),
        },
        "AccessDenied" => match region_of(headers, used) {
            Some(found) => Fault::Region { found: Some(found) },
            None => Fault::Denied,
        },
        _ if status == StatusCode::INSUFFICIENT_STORAGE => Fault::NoRoom,
        code => refused(status, Some(code)),
    }
}

fn refused(status: StatusCode, code: Option<&str>) -> Fault {
    let code = code.filter(|code| {
        (1..=CODE_CAP).contains(&code.len())
            && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    Fault::Refused {
        status: status.as_u16(),
        code: code.map(str::to_owned),
    }
}

fn region_of(headers: &HeaderMap, used: &str) -> Option<String> {
    known(headers.get(REGION)?.to_str().ok()?, used)
}

fn known(region: &str, used: &str) -> Option<String> {
    (is_region(region) && region != used).then(|| region.to_owned())
}

fn region_in(endpoint: &str) -> Option<&str> {
    let labels: Vec<&str> = endpoint.split('.').collect();
    let service = labels
        .iter()
        .rposition(|label| *label == "s3" || label.starts_with("s3-"))?;
    let region = match labels[service].strip_prefix("s3-") {
        Some(region) if region != "fips" => region,
        _ => labels[service + 1..]
            .iter()
            .find(|label| **label != "dualstack")?,
    };
    region.contains('-').then_some(region)
}

pub(crate) fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.to_utc())
}
