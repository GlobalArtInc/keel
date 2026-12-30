use std::collections::BTreeMap;

use keel::prelude::*;
use keel_containers_compose::Variable as Given;

use crate::check::composed;
use crate::manifest::{App, Origin};
use crate::shipped::{Catalog, catalog};

const MEBIBYTE: u64 = 1024 * 1024;
const STANDIN_PORT: &str = "20000";
const STANDIN: &str = "example";

pub(crate) struct Shelf {
    apps: Vec<App>,
    limits: BTreeMap<String, Vec<Limit>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppLimit")]
pub(crate) struct Limit {
    service: String,
    memory: u64,
}

impl Shelf {
    pub(crate) fn open() -> Self {
        Self::of(catalog())
    }

    fn of(catalog: Catalog) -> Self {
        for broken in &catalog.broken {
            let faults: Vec<String> = broken.faults.iter().map(ToString::to_string).collect();
            tracing::error!(
                app = broken.id,
                faults = faults.join("; "),
                "the description of an application is broken, the catalogue goes without it"
            );
        }
        let apps = catalog.apps;
        let limits = apps.iter().map(|app| (app.id.clone(), limits_of(app)));
        Self {
            limits: limits.collect(),
            apps,
        }
    }

    pub(crate) fn apps(&self) -> &[App] {
        &self.apps
    }

    pub(crate) fn find(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|app| app.id == id)
    }

    pub(crate) fn limits(&self, id: &str) -> &[Limit] {
        self.limits.get(id).map_or(&[], Vec::as_slice)
    }
}

fn limits_of(app: &App) -> Vec<Limit> {
    let variables: Vec<Given> = app
        .variables
        .iter()
        .filter(|(_, variable)| !variable.setup_only)
        .map(|(name, variable)| Given {
            name: name.clone(),
            value: match &variable.origin {
                Origin::Port => STANDIN_PORT.to_owned(),
                Origin::Given { value } => value.clone(),
                Origin::Domain | Origin::Field { .. } | Origin::Generated { .. } => {
                    STANDIN.to_owned()
                }
            },
            secret: variable.is_secret(),
        })
        .collect();
    let stack = match composed(app, &app.id, false, &variables) {
        Ok(stack) => stack,
        Err(refusals) => {
            tracing::error!(
                app = app.id,
                refusals = refusals.len(),
                "the memory limits of an application cannot be read"
            );
            return Vec::new();
        }
    };
    let services = stack.services.into_iter();
    services
        .filter_map(|service| {
            Some(Limit {
                memory: service.memory?.div_ceil(MEBIBYTE),
                service: service.name,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::Fault;
    use crate::shipped::Broken;

    #[test]
    fn every_application_of_the_catalogue_tells_a_limit_of_every_service() {
        let shelf = Shelf::open();
        for app in shelf.apps() {
            let limits = shelf.limits(&app.id);
            assert!(!limits.is_empty(), "{}", app.id);
            assert!(limits.iter().all(|one| one.memory > 0), "{}", app.id);
            assert!(limits.iter().any(|one| one.service == app.publish.service));
        }
    }

    #[test]
    fn a_broken_description_leaves_the_catalogue_and_the_others_stay() {
        let whole = catalog();
        assert!(whole.broken.is_empty());
        let shelf = Shelf::of(Catalog {
            apps: whole.apps[1..].to_vec(),
            broken: vec![Broken {
                id: whole.apps[0].id.clone(),
                faults: vec![Fault::RevisionZero],
            }],
        });
        assert!(shelf.find(&whole.apps[0].id).is_none());
        assert!(shelf.find(&whole.apps[1].id).is_some());
    }
}
