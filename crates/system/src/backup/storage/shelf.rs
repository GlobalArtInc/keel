use keel_sdk::Context;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::futures::future::BoxFuture;
use keel_sdk::prelude::*;

type Count = Arc<dyn Fn(Db) -> BoxFuture<'static, Result<Held>> + Send + Sync>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub copies: u64,
    pub bytes: u64,
    pub last_at: Option<DateTime<Utc>>,
}

impl Held {
    pub(super) fn add(&mut self, other: Held) {
        self.copies = self.copies.saturating_add(other.copies);
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.last_at = self.last_at.max(other.last_at);
    }
}

#[derive(Clone)]
pub struct HeldCopies {
    name: String,
    directory: fn(&Context) -> Result<String>,
    count: Count,
}

impl HeldCopies {
    pub fn new<F, Fut>(name: &str, directory: fn(&Context) -> Result<String>, count: F) -> Self
    where
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Held>> + Send + 'static,
    {
        Self {
            name: name.to_owned(),
            directory,
            count: Arc::new(move |db| Box::pin(count(db))),
        }
    }

    pub(super) fn shelf(&self, ctx: &Context) -> Result<Shelf> {
        Ok(Shelf {
            name: self.name.clone(),
            directory: (self.directory)(ctx)?,
            count: self.count.clone(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Shelf {
    pub name: String,
    pub directory: String,
    count: Count,
}

impl Shelf {
    pub(super) async fn held(&self, db: &Db) -> Result<Held> {
        (self.count)(db.clone()).await
    }
}
