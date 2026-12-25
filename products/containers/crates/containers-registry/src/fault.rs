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
