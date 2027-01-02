use ipnet::IpNet;

use crate::blocks::{ATTEMPTS, WIDEST_V4, WIDEST_V6};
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
    #[error("it is neither an address nor a network")]
    NotNetwork,
    #[error("{0} is wider than /{} for IPv4 or /{} for IPv6", WIDEST_V4, WIDEST_V6)]
    TooWide(IpNet),
    #[error("a note is up to {} characters without control characters", NOTE_LIMIT)]
    AllowedNote,
    #[error(
        "the attempts are {} to {}, and the window and the term are 10 or 30 minutes, 1 or 6 hours, 1, 7 or 30 days",
        ATTEMPTS.start(),
        ATTEMPTS.end()
    )]
    Settings,
    #[error("the services are ssh, mail and ftp")]
    Service,
}
