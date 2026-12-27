use keel_sdk::async_trait::async_trait;
use keel_sdk::{Db, Id, Result, Secret};

pub use super::key::issuer_level;
pub use super::limits::{GUEST_PER_MINUTE, Lockout, RateLimit};
pub use super::mail::SETTING_SHELL_URL;
pub use super::policy::SETTING_RATE_GUEST_PER_MINUTE;
pub use super::retire::credentials as retire_credentials;
pub use super::session::hash as token_hash;
pub use super::standing::stands;
pub use super::token::{PEER_TOKEN_PREFIX, generate_peer as peer_token, is_peer_token};

pub const LOCAL_METHOD: &str = "local";

#[async_trait]
pub trait LoginMethod: Send + Sync {
    fn id(&self) -> &str;
    async fn verify(&self, login: &str, secret: &Secret, db: &Db) -> Result<Id>;
}

#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub user: Option<String>,
    pub jwks: Option<String>,
}

#[doc(hidden)]
pub trait Places: Send + Sync {
    fn issuer(&self, kind: &str, tenant: Option<&str>) -> Option<String>;
    fn place(&self, kind: &str) -> Option<Place>;
}
