use keel::prelude::*;
use keel_kube_client::catalog::KINDS;
use keel_kube_client::{Kind as WorkloadKind, Shape};

use crate::event_list::{self, Events};
use crate::namespace_list::{self, Namespaces};
use crate::node_list::{self, Nodes};
use crate::object_list::{self, Own, Reader, Reads};
use crate::pod_list::{self, Pods};
use crate::service_list::{self, Services};
use crate::{namespaces, workloads};

const BRANCHES: [(&str, &str, &str, i32); 4] = [
    (
        "kube/resources/workloads",
        "kube.menu.workloads",
        "boxes",
        50,
    ),
    (
        "kube/resources/config",
        "kube.menu.config",
        "sliders-horizontal",
        60,
    ),
    ("kube/resources/network", "kube.menu.network", "network", 70),
    ("kube/resources/helm", "kube.menu.helm", "package", 90),
];

const ICONS: [(&str, &str); 3] = [
    ("kube/resources/nodes", "server"),
    ("kube/resources/namespaces", "layers"),
    ("kube/resources/events", "history"),
];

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
    pub(crate) own: Option<&'static dyn Own>,
}

pub static SECTIONS: &[Section] = &[
    Section {
        function: "kube.node.list",
        path: "kube/resources/nodes",
        order: 20,
        kinds: &["node"],
        columns: node_list::COLUMNS,
        own: Some(&Nodes),
    },
    Section {
        function: "kube.namespace.list",
        path: "kube/resources/namespaces",
        order: 30,
        kinds: &["namespace"],
        columns: namespace_list::COLUMNS,
        own: Some(&Namespaces),
    },
    Section {
        function: "kube.event.list",
        path: "kube/resources/events",
        order: 40,
        kinds: &["event"],
        columns: event_list::COLUMNS,
        own: Some(&Events),
    },
    Section {
        function: "kube.pod.list",
        path: "kube/resources/workloads/pods",
        order: 20,
        kinds: &["pod"],
        columns: pod_list::COLUMNS,
        own: Some(&Pods),
    },
    Section {
        function: "kube.config_map.list",
        path: "kube/resources/config/config-maps",
        order: 10,
        kinds: &["config_map"],
        columns: &[column("keys", "Data", Shape::Number)],
        own: None,
    },
    Section {
        function: "kube.service.list",
        path: "kube/resources/network/services",
        order: 10,
        kinds: &["service"],
        columns: service_list::COLUMNS,
        own: Some(&Services),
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
        own: None,
    },
];

const fn column(key: &'static str, from: &'static str, shape: Shape) -> OwnColumn {
    OwnColumn { key, from, shape }
}

pub(crate) const fn told(key: &'static str, shape: Shape) -> OwnColumn {
    column(key, "", shape)
}

impl Section {
    pub fn entity(&self) -> &'static str {
        self.function.strip_suffix(".list").unwrap_or(self.function)
    }

    fn icon(&self) -> Option<&'static str> {
        let own = ICONS.iter().find(|(path, _)| *path == self.path);
        own.map(|(_, icon)| *icon)
    }

    pub(crate) fn reads(&self) -> Reads {
        Reads {
            section: self.function,
            kinds: self.kinds,
            columns: self.columns,
            own: self.own,
        }
    }
}

pub(crate) fn resources() -> Vec<(&'static str, &'static str)> {
    let has_a_section = |id: &str| SECTIONS.iter().any(|section| section.kinds.contains(&id));
    KINDS
        .iter()
        .filter(|entry| entry.namespaced)
        .filter(|entry| has_a_section(entry.id) || WorkloadKind::parse(entry.kind).is_some())
        .map(|entry| (entry.group, entry.plural))
        .collect()
}

pub(crate) fn register(r: &mut Registrar, reader: &Reader) {
    for (path, label, icon, order) in BRANCHES {
        r.section(MenuSection::new(path, label, icon).order(order));
    }
    for section in SECTIONS {
        let list = match section.own {
            Some(own) => own.function(section, reader.clone()),
            None => object_list::list(section, reader.clone()),
        };
        let mut entry = MenuNode::new(section.path, section.function).order(section.order);
        if let Some(icon) = section.icon() {
            entry = entry.icon(icon);
        }
        r.function(list).menu(entry);
    }
    r.menu(
        MenuNode::new("kube/resources/workloads/all", workloads::LIST)
            .label("kube.menu.all_workloads")
            .order(10),
    )
    .menu(
        MenuNode::new(
            "kube/resources/workloads/deployments",
            workloads::DEPLOYMENTS,
        )
        .order(30),
    );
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

    const TOP: &str = "kube/resources";

    #[test]
    fn a_section_reads_kinds_of_the_catalogue_and_has_its_own_place() {
        let mut places = BTreeSet::new();
        for section in SECTIONS {
            assert!(places.insert(section.function), "{}", section.function);
            assert!(places.insert(section.path), "{}", section.path);
            assert_eq!(section.function, format!("{}.list", section.entity()));
            let branch = section.path.rsplit_once('/').map(|(branch, _)| branch);
            let is_in_a_branch = BRANCHES.iter().any(|(path, ..)| Some(*path) == branch);
            let is_at_the_top = branch == Some(TOP) && section.icon().is_some();
            assert!(is_in_a_branch || is_at_the_top, "{}", section.path);
            assert!(section.order > 0);
            assert!(!section.kinds.is_empty());
            for kind in section.kinds {
                let entry = catalog::by_id(kind).expect("a kind of the catalogue");
                assert_ne!(entry.id, "secret");
            }
        }
    }

    #[test]
    fn what_the_account_should_see_is_every_workload_and_section_and_lies_in_a_namespace() {
        let resources = resources();
        for resource in [
            ("", "pods"),
            ("", "configmaps"),
            ("", "services"),
            ("", "events"),
            ("networking.k8s.io", "ingresses"),
            ("apps", "deployments"),
            ("batch", "cronjobs"),
        ] {
            assert!(resources.contains(&resource), "{resource:?}");
        }
        for (group, plural) in resources {
            let entry = KINDS
                .iter()
                .find(|entry| (entry.group, entry.plural) == (group, plural))
                .expect("a kind of the catalogue");
            assert!(entry.namespaced && entry.id != "secret", "{entry:?}");
        }
    }
}
