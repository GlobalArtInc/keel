use std::net::IpAddr;

use crate::mac::Mac;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Question {
    pub bridge: String,
    pub vlan: Option<u16>,
    pub from: Option<Mac>,
    pub address: IpAddr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Answer {
    pub address: IpAddr,
    pub mac: Mac,
}
