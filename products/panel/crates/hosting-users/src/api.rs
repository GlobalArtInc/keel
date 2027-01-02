use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_host::api::Origin;

use crate::repair;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostingUser {
    pub id: Id,
    pub account: Id,
    pub name: String,
    pub home: Option<String>,
    pub confirmed: bool,
}

#[async_trait]
pub trait HostingUsers: Send + Sync {
    async fn get(&self, db: &Db, id: &Id) -> Result<Option<HostingUser>>;
    async fn named(&self, db: &Db, name: &str) -> Result<Option<HostingUser>>;
    async fn sole(&self, db: &Db, scope: &AccountScope) -> Result<Option<HostingUser>>;
    async fn unconfirmed(&self, db: &Db) -> Result<Vec<HostingUser>>;
    async fn absent(&self, db: &Db) -> Result<Vec<HostingUser>>;
    async fn uids(&self, db: &Db) -> Result<BTreeMap<Id, BTreeSet<u32>>>;
    async fn homes(&self, db: &Db) -> Result<BTreeMap<String, String>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hurdle {
    Name,
    Home(String),
    Suspended,
}

pub async fn hurdles<P>(call: &Call<P>, users: &[Id]) -> Result<BTreeMap<Id, (String, Hurdle)>> {
    repair::hurdles(call, users).await
}

const ACCOUNT_OPTIONS: &str = "keel.account.options";

pub async fn account_labels<P>(
    call: &Call<P>,
    accounts: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, String>> {
    if !call.principal().scope.admits(ACCOUNT_OPTIONS) {
        return Ok(BTreeMap::new());
    }
    let accounts: BTreeSet<&str> = accounts.into_iter().collect();
    let answer = match call
        .invoke(ACCOUNT_OPTIONS, json!({ "values": accounts }))
        .await
    {
        Ok(answer) => answer,
        Err(error) if error.code() == ErrorCode::Forbidden => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let choices: Choices = serde_json::from_value(answer)?;
    Ok(choices
        .data
        .into_iter()
        .map(|choice| (choice.value, choice.label))
        .collect())
}

pub const NOT_A_DIRECTORY: &str = "hosting.file.error.not_directory";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarterPage {
    pub name: &'static str,
    pub content: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prepared {
    Made,
    Found,
}

#[async_trait]
pub trait HostingHomes: Send + Sync {
    async fn prepare(
        &self,
        origin: Origin,
        user: &str,
        path: &str,
        page: &StarterPage,
    ) -> Result<Prepared>;
}

pub trait HostingTransfer: Send + Sync {
    fn path(&self, name: &str) -> Result<PathBuf>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameMode {
    Strict,
    Bare,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Naming {
    pub mode: NameMode,
    pub prefix: String,
    pub home_root: Option<String>,
    pub name_max: usize,
}

pub const STRICT_PREFIX: &str = "hp_";
pub const STRICT_NAME_MAX: usize = 29;
pub const BARE_NAME_MAX: usize = 32;

impl Naming {
    pub fn strict() -> Self {
        Self {
            mode: NameMode::Strict,
            prefix: STRICT_PREFIX.to_owned(),
            home_root: None,
            name_max: STRICT_NAME_MAX,
        }
    }

    pub fn bare(prefix: Option<&str>, home_root: &str) -> Self {
        Self {
            mode: NameMode::Bare,
            prefix: prefix.unwrap_or(STRICT_PREFIX).to_owned(),
            home_root: Some(home_root.to_owned()),
            name_max: BARE_NAME_MAX,
        }
    }

    pub fn is_bare(&self) -> bool {
        self.mode == NameMode::Bare
    }
}

#[async_trait]
pub trait HostNaming: Send + Sync {
    async fn naming(&self) -> Naming;
    async fn recheck(&self);
}

pub const FIGURE_SITES: &str = "sites";
pub const FIGURE_DATABASES: &str = "databases";
pub const FIGURES: [&str; 2] = [FIGURE_SITES, FIGURE_DATABASES];

#[async_trait]
pub trait FigureSource: Send + Sync {
    async fn counted(&self, db: &Db, users: &[Id]) -> Result<BTreeMap<Id, u64>>;
}

#[derive(Clone)]
pub struct HostingUserFigure {
    key: &'static str,
    source: Arc<dyn FigureSource>,
}

impl HostingUserFigure {
    pub fn new(key: &'static str, source: Arc<dyn FigureSource>) -> Self {
        Self { key, source }
    }

    pub fn key(&self) -> &'static str {
        self.key
    }

    pub async fn counted(&self, db: &Db, users: &[Id]) -> Result<BTreeMap<Id, u64>> {
        self.source.counted(db, users).await
    }
}

type Told = Arc<dyn Fn(Db) -> BoxFuture<'static, Result<()>> + Send + Sync>;

#[derive(Clone)]
pub struct HostingUserWatch(Told);

impl HostingUserWatch {
    pub fn new<F, Fut>(told: F) -> Self
    where
        F: Fn(Db) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self(Arc::new(move |db| Box::pin(told(db))))
    }

    pub async fn changed(&self, db: &Db) -> Result<()> {
        (self.0)(db.clone()).await
    }
}
