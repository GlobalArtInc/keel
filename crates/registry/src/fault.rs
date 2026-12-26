use std::io;

use crate::reference::Host;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("the address of the registry is not allowed")]
    Forbidden,
    #[error("the registry does not answer")]
    Unreachable,
    #[error("the certificate of the registry is not trusted")]
    Certificate,
    #[error("there is no registry at this address")]
    NotRegistry,
    #[error("the registry has no such image")]
    NotFound,
    #[error("the login is refused: {0}")]
    LoginRefused(Refused),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the registry does not accept the login and the password")]
    Wrong,
    #[error("the registry asks for a login")]
    Missing,
    #[error("the registry sends logins to a foreign address: {0}")]
    Elsewhere(Host),
    #[error("the registry sends logins to an address that is not usable")]
    Realm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileFault {
    #[error("this is not an https address, or it holds a login or a fragment")]
    Address,
    #[error("the address is not allowed")]
    Forbidden,
    #[error("the site does not answer or breaks off")]
    Unreachable,
    #[error("the file did not come in time")]
    Slow,
    #[error("the certificate of the site is not trusted")]
    Certificate,
    #[error("the site redirects to an address that is not allowed")]
    Redirect,
    #[error("the site redirects too many times")]
    Redirects,
    #[error("the site asks for a login")]
    LoginMissing,
    #[error("the site does not accept the login and the password")]
    LoginWrong,
    #[error("the site redirects to another address that asks for a login")]
    LoginElsewhere,
    #[error("the site asks for a token, not for a login and a password")]
    LoginToken,
    #[error("the site does not give the file out")]
    Denied,
    #[error("the site has no such file")]
    NotFound,
    #[error("the site answers with something else than a file")]
    NotFile,
    #[error("the file is too large")]
    TooLarge,
    #[error("the registry lists more tags than are read")]
    TooManyTags,
    #[error("the file could not be kept on this server: {0}")]
    Storage(io::ErrorKind),
}

impl From<Fault> for FileFault {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Forbidden => Self::Forbidden,
            Fault::Unreachable => Self::Unreachable,
            Fault::Certificate => Self::Certificate,
            Fault::NotRegistry => Self::NotFile,
            Fault::NotFound => Self::NotFound,
            Fault::LoginRefused(Refused::Missing) => Self::LoginMissing,
            Fault::LoginRefused(Refused::Wrong) => Self::LoginWrong,
            Fault::LoginRefused(Refused::Elsewhere(_) | Refused::Realm) => Self::LoginElsewhere,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("this is not the address of a registry")]
    Host,
    #[error("this is not an image with its registry and a tag")]
    Reference,
    #[error("the login is empty, too long or holds foreign signs")]
    User,
    #[error("the password is empty, too long or holds foreign signs")]
    Password,
}
