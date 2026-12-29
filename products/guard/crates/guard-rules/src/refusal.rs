use ipnet::IpNet;

use crate::rules::{ADDRESSES_LIMIT, ID_LIMIT, NOTE_LIMIT, RANGES_LIMIT, RULES_LIMIT};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("more than {} rules", RULES_LIMIT)]
    TooManyRules,
    #[error(
        "rule {rule}: an id is up to {} lowercase letters, digits and dashes",
        ID_LIMIT
    )]
    Id { rule: usize },
    #[error("rule {rule}: an earlier rule has the same id")]
    IdTwice { rule: usize },
    #[error(
        "rule {rule}: a note is up to {} characters without control characters",
        NOTE_LIMIT
    )]
    Note { rule: usize },
    #[error("rule {rule}: it names no ports")]
    NoPorts { rule: usize },
    #[error("rule {rule}: more than {} ranges of ports", RANGES_LIMIT)]
    TooManyRanges { rule: usize },
    #[error("rule {rule}: it is open to no address")]
    NoAddresses { rule: usize },
    #[error("more than {} addresses in one list", ADDRESSES_LIMIT)]
    TooManyAddresses,
    #[error("{0} is an IPv4 network written as IPv6: no packet comes from it")]
    MappedNetwork(IpNet),
    #[error("{0:?} is not a name of an interface")]
    Interface(String),
    #[error("ports {from}-{to}: a range starts at 1 or above and does not end before it starts")]
    Range { from: u16, to: u16 },
}
