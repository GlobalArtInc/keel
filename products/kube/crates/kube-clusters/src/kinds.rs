use keel::prelude::*;
use keel_kube_client::Shape;

use crate::namespaces;
use crate::object_list::{self, Reader, Reads};

pub struct OwnColumn {
    pub key: &'static str,
    pub from: &'static str,
    pub shape: Shape,
}

pub struct Section {
    pub function: &'static str,
    pub path: &'static str,
    pub order: i32,
    pub kinds: &'static [&'static str],
    pub columns: &'static [OwnColumn],
}

pub static SECTIONS: &[Section] = &[
    Section {
        function: "kube.config_map.list",
        path: "kube/resources/config/config-maps",
        order: 10,
        kinds: &["config_map"],
        columns: &[column("keys", "Data", Shape::Number)],
    },
    Section {
        function: "kube.ingress.list",
        path: "kube/resources/network/ingresses",
        order: 30,
        kinds: &["ingress"],
        columns: &[
            column("class", "Class", Shape::Text),
            column("hosts", "Hosts", Shape::Text),
            column("address", "Address", Shape::Text),
            column("ports", "Ports", Shape::Text),
        ],
    },
];

const fn column(key: &'static str, from: &'static str, shape: Shape) -> OwnColumn {
    OwnColumn { key, from, shape }
}

impl Section {
    pub fn entity(&self) -> &'static str {
        self.function.strip_suffix(".list").unwrap_or(self.function)
    }

    pub(crate) fn reads(&self) -> Reads {
        Reads {
            section: self.function,
            kinds: self.kinds,
            columns: self.columns,
        }
    }
}

pub(crate) fn register(r: &mut Registrar, reader: &Reader) {
    for section in SECTIONS {
        r.function(object_list::list(section, reader.clone()));
    }
    r.function(namespaces::options(reader.clone()))
        .permission("kube.object.read", &[])
        .permission("kube.object.edit", &[])
        .permission("kube.object.delete", &[]);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use keel_kube_client::catalog;

    use super::*;

    #[test]
    fn a_section_reads_kinds_of_the_catalogue_and_has_its_own_place() {
        let mut places = BTreeSet::new();
        for section in SECTIONS {
            assert!(places.insert(section.function), "{}", section.function);
            assert!(places.insert(section.path), "{}", section.path);
            assert_eq!(section.function, format!("{}.list", section.entity()));
            assert!(section.path.starts_with("kube/resources/") && section.order > 0);
            assert!(!section.kinds.is_empty());
            for kind in section.kinds {
                let entry = catalog::by_id(kind).expect("a kind of the catalogue");
                assert_ne!(entry.id, "secret");
            }
        }
    }
}
