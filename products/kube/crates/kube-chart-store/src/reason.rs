use keel_kube_charts::index;
use keel_registry::FileFault;

pub(crate) const PREFIX: &str = "kube.chart.repository.reason";
pub(crate) const ADDRESS: &str = "address";
pub(crate) const SEALED: &str = "sealed";
pub(crate) const UNSUPPORTED: &str = "unsupported";
pub(crate) const NOT_INDEX: &str = "not_index";
const STORAGE: &str = "storage";
const TOO_LARGE: &str = "too_large";

pub(crate) fn of_file(fault: FileFault) -> &'static str {
    match fault {
        FileFault::Address => ADDRESS,
        FileFault::Forbidden => "forbidden",
        FileFault::Unreachable => "unreachable",
        FileFault::Slow => "slow",
        FileFault::Certificate => "certificate",
        FileFault::Redirect => "redirect",
        FileFault::Redirects => "redirects",
        FileFault::LoginMissing => "login_missing",
        FileFault::LoginWrong => "login_wrong",
        FileFault::LoginElsewhere => "login_elsewhere",
        FileFault::LoginToken => "login_token",
        FileFault::Denied => "denied",
        FileFault::NotFound => "not_found",
        FileFault::NotFile => "not_file",
        FileFault::TooLarge => TOO_LARGE,
        FileFault::Storage(_) => STORAGE,
    }
}

pub(crate) fn of_index(error: index::Error) -> &'static str {
    match error {
        index::Error::TooLarge => TOO_LARGE,
        index::Error::Unread(_) => STORAGE,
        index::Error::Damaged => "damaged",
        _ => NOT_INDEX,
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use keel::prelude::*;
    use keel::sdk::serde_json;

    use super::*;

    #[test]
    fn every_reason_has_its_words_in_both_dictionaries() {
        let files = [
            FileFault::Address,
            FileFault::Forbidden,
            FileFault::Unreachable,
            FileFault::Slow,
            FileFault::Certificate,
            FileFault::Redirect,
            FileFault::Redirects,
            FileFault::LoginMissing,
            FileFault::LoginWrong,
            FileFault::LoginElsewhere,
            FileFault::LoginToken,
            FileFault::Denied,
            FileFault::NotFound,
            FileFault::NotFile,
            FileFault::TooLarge,
            FileFault::Storage(ErrorKind::StorageFull),
        ]
        .map(of_file);
        let own = [
            SEALED,
            UNSUPPORTED,
            of_index(index::Error::Damaged),
            of_index(index::Error::NotAnIndex),
        ];
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            let reasons = &words["kube"]["chart"]["repository"]["reason"];
            for code in files.iter().chain(&own) {
                assert!(reasons[code].is_string(), "{code}");
            }
        }
    }
}
