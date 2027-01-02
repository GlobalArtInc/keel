use std::sync::Arc;

use keel_sdk::prelude::*;
use keel_sdk::system::{
    AccountSource, Caller, OutboxSubscriber, PeerReach, PrincipalSource, SecretCipher,
};
use tokio::sync::Notify;

use super::entity::subscription;
use super::targets::Resolver;

pub const PRIVATE_TARGETS_KEY: &str = "webhook.private_targets";
const PRIVATE_TARGETS_LEVEL: Level = Level::Admin;

pub struct Seams {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub cipher: Arc<dyn SecretCipher>,
    pub caller: Arc<dyn Caller>,
    pub principals: Arc<dyn PrincipalSource>,
    pub accounts: Arc<dyn AccountSource>,
    pub reach: Option<Arc<dyn PeerReach>>,
    pub subscriber: Arc<dyn OutboxSubscriber>,
    pub settings: Arc<dyn SettingsSource>,
    pub resolver: Arc<dyn Resolver>,
    pub instance: Option<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Links,
    Clients,
}

pub struct Started {
    pub seams: Seams,
    links: Notify,
    clients: Notify,
}

impl Started {
    pub fn new(seams: Seams) -> Arc<Self> {
        Arc::new(Self {
            seams,
            links: Notify::new(),
            clients: Notify::new(),
        })
    }

    pub fn db(&self) -> &Db {
        &self.seams.db
    }

    pub fn wake(&self) {
        self.links.notify_one();
        self.clients.notify_one();
    }

    pub async fn woken(&self, lane: Lane) {
        match lane {
            Lane::Links => self.links.notified().await,
            Lane::Clients => self.clients.notified().await,
        }
    }

    pub async fn admits_private(&self, subscription: &subscription::Model) -> Result<bool> {
        if !private_targets(self.seams.settings.as_ref(), self.db()).await? {
            return Ok(false);
        }
        if subscription.peer_id.is_some() {
            return Ok(true);
        }
        let level = match subscription.principal_id.parse::<Id>() {
            Ok(id) if id == Id::ROOT_ACCOUNT => Some(Level::Owner),
            Ok(id) => {
                let found = self.seams.principals.by_id(id, self.db()).await?;
                found.map(|principal| principal.level)
            }
            Err(_) => None,
        };
        Ok(level.is_some_and(|level| level >= PRIVATE_TARGETS_LEVEL))
    }

    pub fn emitted_here(&self, instance: Id) -> bool {
        self.seams.instance.is_none_or(|local| local == instance)
    }
}

pub async fn private_targets_for(
    level: Level,
    settings: &dyn SettingsSource,
    db: &Db,
) -> Result<bool> {
    Ok(level >= PRIVATE_TARGETS_LEVEL && private_targets(settings, db).await?)
}

pub async fn private_targets(settings: &dyn SettingsSource, db: &Db) -> Result<bool> {
    let value = settings
        .resolve(PRIVATE_TARGETS_KEY, Id::ROOT_ACCOUNT, db)
        .await?;
    Ok(value.and_then(|value| value.as_bool()).unwrap_or(false))
}
