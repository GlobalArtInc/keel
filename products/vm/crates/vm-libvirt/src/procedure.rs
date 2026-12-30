use std::time::Duration;

pub(crate) const REMOTE_PROGRAM: u32 = 0x2000_8086;
pub(crate) const QEMU_PROGRAM: u32 = 0x2000_8087;
pub(crate) const KEEPALIVE_PROGRAM: u32 = 0x6b65_6570;
pub(crate) const PROTOCOL_VERSION: u32 = 1;
pub(crate) const KEEPALIVE_PING: i32 = 1;
pub(crate) const KEEPALIVE_PONG: i32 = 2;

const QUERY: Duration = Duration::from_secs(5);
const CHANGE: Duration = Duration::from_secs(10);
const START: Duration = Duration::from_secs(60);
const STOP: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Procedure {
    pub(crate) program: u32,
    pub(crate) number: i32,
    pub(crate) name: &'static str,
    pub(crate) limit: Duration,
}

macro_rules! procedures {
    ($program:ident { $($constant:ident = $number:literal, $name:literal, $limit:ident;)+ }) => {
        $(pub(crate) const $constant: Procedure = Procedure {
            program: $program,
            number: $number,
            name: $name,
            limit: $limit,
        };)+
    };
}

procedures!(REMOTE_PROGRAM {
    CONNECT_OPEN = 1, "connect open", CHANGE;
    CONNECT_CLOSE = 2, "connect close", QUERY;
    CONNECT_GET_VERSION = 4, "hypervisor version", QUERY;
    CONNECT_GET_CAPABILITIES = 7, "capabilities", CHANGE;
    DOMAIN_GET_XML = 14, "domain xml", QUERY;
    DOMAIN_GET_AUTOSTART = 15, "domain autostart", QUERY;
    DOMAIN_LOOKUP_BY_UUID = 24, "domain lookup", QUERY;
    DOMAIN_REBOOT = 27, "domain reboot", CHANGE;
    DOMAIN_RESUME = 28, "domain resume", CHANGE;
    DOMAIN_SET_AUTOSTART = 29, "domain set autostart", CHANGE;
    CONNECT_SUPPORTS_FEATURE = 60, "feature query", QUERY;
    AUTH_LIST = 66, "authentication list", CHANGE;
    CONNECT_GET_LIBRARY_VERSION = 157, "library version", QUERY;
    DOMAIN_CREATE_WITH_FLAGS = 196, "domain start", START;
    DOMAIN_GET_STATE = 212, "domain state", QUERY;
    DOMAIN_UNDEFINE_FLAGS = 231, "domain undefine", CHANGE;
    DOMAIN_DESTROY_FLAGS = 234, "domain destroy", STOP;
    DOMAIN_RESET = 245, "domain reset", CHANGE;
    DOMAIN_BLOCK_RESIZE = 251, "domain disk resize", CHANGE;
    DOMAIN_SHUTDOWN_FLAGS = 258, "domain shutdown", CHANGE;
    DOMAIN_GET_DISK_ERRORS = 263, "domain disk errors", QUERY;
    CONNECT_LIST_ALL_DOMAINS = 273, "domain list", QUERY;
    CONNECT_GET_DOMAIN_CAPABILITIES = 342, "domain capabilities", CHANGE;
    DOMAIN_DEFINE_XML_FLAGS = 350, "domain define", CHANGE;
});

procedures!(QEMU_PROGRAM {
    DOMAIN_AGENT_COMMAND = 3, "guest agent command", CHANGE;
});
