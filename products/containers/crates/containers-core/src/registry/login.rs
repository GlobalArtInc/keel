use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_containers_registry::{Fault, Host, Refused};
use keel_containers_rules::names::ImageRef;

use super::change::{ERROR_LOGIN_HOST, key_of, probe};
use super::keep::ERROR_HOST;
use crate::api::Registries;
use crate::wire::Told;

pub(crate) async fn credentials<P>(
    call: &Call<P>,
    reference: &ImageRef,
) -> std::result::Result<Value, Told> {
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
        return Ok(Value::Null);
    };
    let host = Host::parse(registry.as_str()).map_err(|_| Told::plain(ERROR_HOST))?;
    probe(call, &host, kept.login_host.as_ref(), Some(&kept.login))
        .await
        .map_err(|fault| of_fault(&fault))?;
    Ok(json!({ "username": kept.login.user(), "password": kept.login.password() }))
}

fn of_fault(fault: &Fault) -> Told {
    match fault {
        Fault::LoginRefused(Refused::Elsewhere(place)) => Told {
            key: ERROR_LOGIN_HOST.to_owned(),
            params: Map::from_iter([("host".to_owned(), json!(place.as_str()))]),
            refusals: Vec::new(),
        },
        _ => Told::plain(key_of(fault)),
    }
}
