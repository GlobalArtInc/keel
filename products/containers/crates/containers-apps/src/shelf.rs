use crate::manifest::App;
use crate::shipped::{Catalog, catalog};

pub(crate) struct Shelf {
    apps: Vec<App>,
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
        Self { apps: catalog.apps }
    }

    pub(crate) fn apps(&self) -> &[App] {
        &self.apps
    }

    pub(crate) fn find(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|app| app.id == id)
    }

    pub(crate) fn of_revision(&self, id: &str, revision: i32) -> Option<&App> {
        self.find(id)
            .filter(|app| i64::from(app.revision) == i64::from(revision))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::Fault;
    use crate::shipped::Broken;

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
        assert!(shelf.of_revision(&whole.apps[1].id, 2).is_none());
    }
}
