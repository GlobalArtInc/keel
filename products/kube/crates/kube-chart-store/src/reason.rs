use keel_kube_charts::index;
use keel_registry::FileFault;

pub(crate) const PREFIX: &str = "kube.chart.repository.reason";
pub(crate) const ADDRESS: &str = "address";
pub(crate) const SEALED: &str = "sealed";
pub(crate) const UNSAVED: &str = "unsaved";
pub(crate) const NOT_INDEX: &str = "not_index";
pub(crate) const NOT_CHART: &str = "not_chart";
pub(crate) const NO_VERSIONS: &str = "no_versions";
const STORAGE: &str = "storage";
const TOO_LARGE: &str = "too_large";
const TOO_LONG: &str = "too_long";
const TOO_DEEP: &str = "too_deep";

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
        FileFault::TooManyTags => "too_many_tags",
        FileFault::Storage(_) => STORAGE,
    }
}

pub(crate) fn of_registry(fault: FileFault) -> &'static str {
    match fault {
        FileFault::NotFound => "no_chart",
        FileFault::NotFile => "not_registry",
        FileFault::TooLarge => "config_too_large",
        fault => of_file(fault),
    }
}

pub(crate) fn of_index(error: index::Error) -> &'static str {
    match error {
        index::Error::TooLarge => TOO_LARGE,
        index::Error::Unread(_) => STORAGE,
        index::Error::Damaged => "damaged",
        index::Error::TooLong { .. } => TOO_LONG,
        index::Error::TooDeep { .. } => TOO_DEEP,
        index::Error::NotAChart => NOT_CHART,
        _ => NOT_INDEX,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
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
            FileFault::TooManyTags,
            FileFault::Storage(ErrorKind::StorageFull),
        ];
        let own = [
            SEALED,
            NO_VERSIONS,
            UNSAVED,
            of_index(index::Error::Damaged),
            of_index(index::Error::TooLong { line: 1 }),
            of_index(index::Error::TooDeep { line: 1 }),
            of_index(index::Error::NotAnIndex),
            of_index(index::Error::NotAChart),
        ];
        let distinct: BTreeSet<&str> = own.into_iter().collect();
        assert_eq!(distinct.len(), own.len());
        for text in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            let reasons = &words["kube"]["chart"]["repository"]["reason"];
            let told = files
                .into_iter()
                .flat_map(|fault| [of_file(fault), of_registry(fault)]);
            for code in told.chain(own) {
                assert!(reasons[code].is_string(), "{code}");
            }
        }
    }
}
