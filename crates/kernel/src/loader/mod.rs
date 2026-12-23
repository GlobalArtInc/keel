mod composition;
mod extend;
mod freeze;
pub(crate) mod i18n;
mod icons;
mod init;
pub(crate) mod keys;
mod lifecycle;
mod migrate;
mod patch;
mod section;
mod settings;

pub use composition::{Composition, CompositionError, Graph, LEDGER_PREFIX, Problem, Sections};
pub use freeze::{FreezeError, FreezeProblem, Frozen};
pub use i18n::REQUIRED_LANGUAGE;
#[cfg(test)]
pub(crate) use i18n::leaves;
pub use init::{InitError, Initialised};
pub use lifecycle::{AttachError, Kernel, ReadyError, StartError, StopError};
pub use migrate::{ACTIVE, MigrateError, Migrated, ORPHANED};

use keel_sdk::Db;

use crate::backup::BackupError;
use crate::storage::Storage;

#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("the pending restore failed: {0}")]
    Restore(#[from] BackupError),
    #[error(transparent)]
    Composition(#[from] CompositionError),
    #[error(transparent)]
    Migrate(#[from] MigrateError),
    #[error(transparent)]
    Init(#[from] InitError),
    #[error(transparent)]
    Freeze(#[from] FreezeError),
    #[error(transparent)]
    Start(#[from] StartError),
    #[error(transparent)]
    Attach(#[from] AttachError),
    #[error(transparent)]
    Ready(#[from] ReadyError),
}

impl Kernel {
    pub async fn boot(composition: Composition, storage: &Storage) -> Result<Kernel, BootError> {
        let graph = composition.resolve()?;
        graph.migrate(storage).await?;
        let frozen = graph
            .load(Db::from_connection(storage.db().clone()))
            .await?;
        Ok(frozen.start(storage.db().clone()).await?)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io;
    use std::sync::{Arc, Mutex, PoisonError};

    use keel_sdk::prelude::*;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    pub struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Captured {
        pub fn text(&self) -> String {
            String::from_utf8(
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone(),
            )
            .expect("utf-8 logs")
        }
    }

    impl io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Captured {
        type Writer = Captured;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    pub struct Nothing {}

    #[derive(Deserialize, Serialize, JsonSchema)]
    pub struct Item {
        pub id: Option<Id>,
        pub title: String,
        pub kind: String,
        pub weight: i32,
    }

    pub fn get(name: &str) -> FunctionDef {
        function::<Nothing, Nothing>(name)
            .kind(Kind::Get)
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
    }

    pub fn options(name: &str) -> FunctionDef {
        function::<Nothing, Nothing>(name)
            .kind(Kind::Options)
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
    }

    pub fn form(name: &str, ui: Form) -> FunctionDef {
        function::<Item, Nothing>(name)
            .kind(Kind::Form)
            .level(Level::User)
            .key("id")
            .unowned()
            .ui(ui)
            .handler(|_: Call<Item>| async { Ok(Nothing {}) })
    }

    macro_rules! module {
        ($name:ident, $id:literal, [$($dep:literal),*], $init:expr) => {
            static $name: keel_sdk::ModuleDef = keel_sdk::ModuleDef {
                id: $id,
                version: "0.1.0",
                sdk: keel_sdk::VERSION,
                requires: &[$($dep),*],
                migrations: None,
                init: $init,
            };
        };
    }

    pub(crate) use module;
}
