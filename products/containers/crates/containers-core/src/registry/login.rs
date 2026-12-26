use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_containers_registry::{Fault, Host, Refused};
use keel_containers_rules::names::ImageRef;

use super::change::{ERROR_LOGIN_HOST, key_of, probe};
use super::keep::ERROR_HOST;
use crate::api::Registries;
use crate::wire::Told;

pub(crate) struct Access {
    pub(crate) credentials: Value,
    pub(crate) doubt: Option<&'static str>,
}

pub(crate) async fn credentials<P>(
    call: &Call<P>,
    reference: &ImageRef,
) -> std::result::Result<Access, Told> {
    let registry = reference.registry();
    let kept = match call.require::<dyn Registries>() {
        Ok(registries) => registries.login_for(call.db(), registry.as_str()).await,
        Err(error) => Err(error),
    };
    let kept = kept.map_err(|error| {
        tracing::warn!(%registry, %error, "the login of a registry is not read");
        Told {
            key: error.key().to_owned(),
            params: error.params().clone(),
            refusals: Vec::new(),
        }
    })?;
    let Some(kept) = kept else {
        return Ok(Access {
            credentials: Value::Null,
            doubt: None,
        });
    };
    let host = Host::parse(registry.as_str()).map_err(|_| Told::plain(ERROR_HOST))?;
    match probe(call, &host, kept.login_host.as_ref(), Some(&kept.login)).await {
        Ok(()) => Ok(Access {
            credentials: json!({
                "username": kept.login.user(),
                "password": kept.login.password(),
            }),
            doubt: None,
        }),
        Err(Fault::LoginRefused(Refused::Elsewhere(place))) => Err(Told {
            key: ERROR_LOGIN_HOST.to_owned(),
            params: Map::from_iter([("host".to_owned(), json!(place.as_str()))]),
            refusals: Vec::new(),
        }),
        Err(fault @ Fault::LoginRefused(Refused::Wrong | Refused::Realm)) => {
            Err(Told::plain(key_of(&fault)))
        }
        Err(fault) => {
            tracing::warn!(%registry, %fault, "a registry is not checked, its login is not sent");
            Ok(Access {
                credentials: Value::Null,
                doubt: Some(key_of(&fault)),
            })
        }
    }
}
