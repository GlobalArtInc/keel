use std::fmt;

use keel_kernel::ctl::{self, Out};
use keel_kernel::socket::ClientError;
use keel_kernel::{Composition, Config, Storage, products};
use keel_sdk::ProductManifest;
use keel_sdk::chrono::Utc;
use keel_sdk::sea_orm::TransactionTrait;
use serde_json::{Value, json};
use tokio::net::UnixStream;

use crate::VERSION;
use crate::error::Error;
use crate::runtime::Runtime;

pub(crate) const NOT_CARRIED: &str = "not carried by this binary";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductState {
    pub id: String,
    pub version: Option<&'static str>,
    pub enabled: bool,
}

pub(crate) struct Stored {
    pub(crate) kernel: Vec<String>,
    pub(crate) ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Enabled,
    AlreadyEnabled,
    Disabled,
    AlreadyDisabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    Enabled,
    Disabled,
}

#[derive(Debug)]
pub(crate) enum Switched {
    Stopped(Change),
    Running(Change),
    Needing(Box<Switched>, Needs),
    Refused(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Needs {
    programs: Vec<String>,
    checked: bool,
}

impl Needs {
    fn of(bundle: &ProductManifest) -> Option<Self> {
        let setup = bundle.setup.as_ref()?;
        Some(Self {
            programs: setup.programs.iter().map(|id| (*id).to_owned()).collect(),
            checked: false,
        })
    }

    fn told(needs: &Value) -> Option<Self> {
        let programs = needs["programs"].as_array()?;
        Some(Self {
            programs: programs
                .iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect(),
            checked: needs["checked"].as_bool().unwrap_or(false),
        })
    }
}

impl fmt::Display for Needs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let programs = self.programs.join(", ");
        if self.checked {
            write!(
                f,
                "this command installs no programs, and these are missing: {programs}\npress Finish in Installation, Products, and the panel installs them"
            )
        } else {
            write!(
                f,
                "the product needs these programs: {programs}\nthis command installs none of them and did not check them; if one is missing, press Finish in Installation, Products"
            )
        }
    }
}

impl Wanted {
    fn function(self) -> &'static str {
        match self {
            Wanted::Enabled => "keel.product.enable",
            Wanted::Disabled => "keel.product.disable",
        }
    }

    fn change(self, changed: bool) -> Change {
        match (self, changed) {
            (Wanted::Enabled, true) => Change::Enabled,
            (Wanted::Enabled, false) => Change::AlreadyEnabled,
            (Wanted::Disabled, true) => Change::Disabled,
            (Wanted::Disabled, false) => Change::AlreadyDisabled,
        }
    }
}

impl Switched {
    fn needing(self, needs: Option<Needs>) -> Self {
        match needs {
            Some(needs) => Switched::Needing(Box::new(self), needs),
            None => self,
        }
    }
}

impl fmt::Display for Switched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Switched::Stopped(change) => write!(f, "{change}"),
            Switched::Running(Change::Enabled) => {
                f.write_str("enabled; the service restarts to load its modules")
            }
            Switched::Running(Change::Disabled) => {
                f.write_str("disabled; the service restarts without its modules")
            }
            Switched::Running(change) => write!(f, "{change}"),
            Switched::Needing(switched, needs) => write!(f, "{switched}\n{needs}"),
            Switched::Refused(text) => f.write_str(text),
        }
    }
}

impl fmt::Display for ProductState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if self.enabled { "enabled" } else { "disabled" };
        match self.version {
            Some(version) => write!(f, "{}\t{state}\t{version}", self.id),
            None => write!(f, "{}\t{state}\t{NOT_CARRIED}", self.id),
        }
    }
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Change::Enabled => "enabled",
            Change::AlreadyEnabled => "already enabled",
            Change::Disabled => "disabled",
            Change::AlreadyDisabled => "already disabled",
        })
    }
}

impl Runtime {
    pub(crate) fn bundle(&self, id: &str) -> Option<&'static ProductManifest> {
        self.products.iter().copied().find(|bundle| bundle.id == id)
    }

    pub(crate) fn known_ids(&self) -> Vec<String> {
        self.products
            .iter()
            .map(|bundle| bundle.id.to_owned())
            .collect()
    }

    pub(crate) fn composition(&self, enabled: &[String]) -> Result<Composition, Error> {
        let mut composition = Composition::new().version(VERSION);
        for module in &self.modules {
            composition = composition.module(module);
        }
        for manifest in &self.products {
            composition = composition.product(manifest);
        }
        for id in enabled {
            if self.bundle(id).is_none() {
                return Err(Error::UnknownProduct {
                    id: id.clone(),
                    known: self.known_ids(),
                });
            }
        }
        Ok(composition.enabled(enabled.iter().cloned()))
    }

    pub async fn list_products(&self, config: &Config) -> Result<Vec<ProductState>, Error> {
        let storage = Storage::connect(config).await?;
        let outcome = self.states(&storage).await;
        storage.close().await?;
        outcome
    }

    pub(crate) async fn switch_product(
        &self,
        config: &Config,
        id: &str,
        wanted: Wanted,
        switch_remote: bool,
    ) -> Result<Switched, Error> {
        let mut params = json!({ "id": id });
        if switch_remote {
            params["switchRemote"] = json!(true);
        }
        let needs = match wanted {
            Wanted::Enabled => self.bundle(id).and_then(Needs::of),
            Wanted::Disabled => None,
        };
        if needs.is_some() {
            params["install"] = json!(false);
        }
        let request = ctl::Request {
            func: wanted.function().to_owned(),
            params,
            out: Out::Json,
            lang: "en".to_owned(),
            run_as: None,
            idempotency_key: None,
        };
        let output = match ctl::run(&config.socket, &request).await {
            Ok(output) => output,
            Err(ctl::CtlError::Client(ClientError::Connect { .. })) => {
                let change = match wanted {
                    Wanted::Enabled => self.enable_product(config, id).await?,
                    Wanted::Disabled => self.disable_bridged(config, id, switch_remote).await?,
                };
                return Ok(Switched::Stopped(change).needing(needs));
            }
            Err(error) => return Err(error.into()),
        };
        if !output.ok {
            return Ok(Switched::Refused(output.text));
        }
        let answer = serde_json::from_str::<Value>(&output.text)
            .ok()
            .map(|envelope| envelope["data"].clone())
            .unwrap_or_default();
        Ok(match answer["changed"].as_bool() {
            Some(changed) => {
                Switched::Running(wanted.change(changed)).needing(Needs::told(&answer["needs"]))
            }
            None => Switched::Refused(output.text),
        })
    }

    pub async fn enable_product(&self, config: &Config, id: &str) -> Result<Change, Error> {
        if self.bundle(id).is_none() {
            return Err(Error::UnknownProduct {
                id: id.to_owned(),
                known: self.known_ids(),
            });
        }
        refuse_while_running(config).await?;
        let storage = Storage::connect(config).await?;
        let outcome = async {
            storage.migrate().await?;
            let txn = storage
                .db()
                .begin()
                .await
                .map_err(products::ProductsError::from)?;
            let changed = products::enable(&txn, id, products::INSTALL, Utc::now()).await?;
            txn.commit().await.map_err(products::ProductsError::from)?;
            Ok(if changed {
                Change::Enabled
            } else {
                Change::AlreadyEnabled
            })
        }
        .await;
        storage.close().await?;
        outcome
    }

    pub async fn disable_product(&self, config: &Config, id: &str) -> Result<Change, Error> {
        self.disable_bridged(config, id, false).await
    }

    pub(crate) async fn disable_bridged(
        &self,
        config: &Config,
        id: &str,
        switch_remote: bool,
    ) -> Result<Change, Error> {
        refuse_while_running(config).await?;
        let storage = Storage::connect(config).await?;
        let outcome = async {
            storage.migrate().await?;
            let txn = storage
                .db()
                .begin()
                .await
                .map_err(products::ProductsError::from)?;
            let changed = products::disable(&txn, id, &self.products, switch_remote).await?;
            txn.commit().await.map_err(products::ProductsError::from)?;
            if changed {
                return Ok(Change::Disabled);
            }
            if self.bundle(id).is_none() {
                return Err(Error::UnknownProduct {
                    id: id.to_owned(),
                    known: self.known_ids(),
                });
            }
            Ok(Change::AlreadyDisabled)
        }
        .await;
        storage.close().await?;
        outcome
    }

    pub(crate) async fn enabled(&self, storage: &Storage) -> Result<Stored, Error> {
        let kernel = storage.migrate().await?;
        let ids = products::enabled(storage.db()).await?.into_keys().collect();
        Ok(Stored { kernel, ids })
    }

    async fn states(&self, storage: &Storage) -> Result<Vec<ProductState>, Error> {
        let enabled = self.enabled(storage).await?.ids;
        let mut states: Vec<ProductState> = self
            .products
            .iter()
            .map(|bundle| ProductState {
                id: bundle.id.to_owned(),
                version: Some(bundle.version),
                enabled: enabled.iter().any(|id| id == bundle.id),
            })
            .collect();
        for id in enabled {
            if self.bundle(&id).is_none() {
                states.push(ProductState {
                    id,
                    version: None,
                    enabled: true,
                });
            }
        }
        Ok(states)
    }
}

pub(crate) async fn refuse_while_running(config: &Config) -> Result<(), Error> {
    match UnixStream::connect(&config.socket).await {
        Ok(_) => Err(Error::ServiceRunning {
            socket: config.socket.clone(),
        }),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_product_state_prints_its_id_state_and_version() {
        let carried = ProductState {
            id: "demo".into(),
            version: Some("0.1.0"),
            enabled: true,
        };
        assert_eq!(carried.to_string(), "demo\tenabled\t0.1.0");
        let foreign = ProductState {
            id: "dns".into(),
            version: None,
            enabled: true,
        };
        assert_eq!(
            foreign.to_string(),
            "dns\tenabled\tnot carried by this binary"
        );
        assert_eq!(Change::AlreadyEnabled.to_string(), "already enabled");
    }

    #[test]
    fn a_switch_names_the_restart_only_when_the_running_service_changed_the_set() {
        assert_eq!(Switched::Stopped(Change::Enabled).to_string(), "enabled");
        assert_eq!(
            Switched::Running(Change::Enabled).to_string(),
            "enabled; the service restarts to load its modules"
        );
        assert_eq!(
            Switched::Running(Change::Disabled).to_string(),
            "disabled; the service restarts without its modules"
        );
        assert_eq!(
            Switched::Running(Change::AlreadyDisabled).to_string(),
            "already disabled"
        );
        assert_eq!(
            Switched::Refused("error: conflict x".into()).to_string(),
            "error: conflict x"
        );
        assert_eq!(
            Switched::Stopped(Change::Enabled).needing(None).to_string(),
            "enabled"
        );
        let told = Needs::told(&json!({ "programs": ["podman"], "checked": true }));
        assert_eq!(
            Switched::Running(Change::AlreadyEnabled)
                .needing(told)
                .to_string(),
            "already enabled\nthis command installs no programs, and these are missing: podman\npress Finish in Installation, Products, and the panel installs them"
        );
        assert_eq!(Needs::told(&Value::Null), None);
        assert_eq!(Wanted::Enabled.function(), "keel.product.enable");
        assert_eq!(Wanted::Disabled.function(), "keel.product.disable");
        assert_eq!(Wanted::Enabled.change(false), Change::AlreadyEnabled);
        assert_eq!(Wanted::Disabled.change(true), Change::Disabled);
    }
}
