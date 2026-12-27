use keel::prelude::*;
use keel_kube_client::account;
use keel_kube_client::catalog::{Entry, KINDS};
use keel_kube_client::{Kind as WorkloadKind, Scope, Shape};

use crate::definition_list::{self, Definitions};
use crate::event_list::{self, Events};
use crate::namespace_list::{self, Namespaces};
use crate::node_list::{self, Nodes};
use crate::object_list::{self, Own, Reader, Reads};
use crate::object_place::KIND_PARAM;
use crate::pending_pods::{self, PendingPods};
use crate::pod_list::{self, Pods};
use crate::service_list::{self, Services};
use crate::standing::Standing;
use crate::{custom_list, custom_options, namespaces, workloads};

const CUSTOM: &str = "kube/resources/custom";
const BRANCHES: [(&str, &str, &str, i32); 11] = [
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
    (
        "kube/resources/autoscaling",
        "kube.menu.autoscaling",
        "chevrons-up-down",
        65,
    ),
    ("kube/resources/network", "kube.menu.network", "network", 70),
    ("kube/resources/gateway", "kube.menu.gateway", "globe", 75),
    (
        "kube/resources/storage",
        "kube.menu.storage",
        "hard-drive",
        80,
    ),
    ("kube/resources/devices", "kube.menu.devices", "cpu", 85),
    ("kube/resources/helm", "kube.menu.helm", "package", 90),
    ("kube/resources/flux", "kube.menu.flux", "git-branch", 100),
    ("kube/resources/access", "kube.menu.access", "shield", 110),
    (CUSTOM, "kube.menu.custom", "puzzle", 120),
];

const ICONS: [(&str, &str); 3] = [
    ("kube/resources/nodes", "server"),
    ("kube/resources/namespaces", "layers"),
    ("kube/resources/events", "history"),
];

pub struct OwnColumn {
    pub key: &'static str,
    pub from: &'static str,
    pub other: Option<&'static str>,
    pub shape: Shape,
    pub(crate) standing: Option<Standing>,
    pub(crate) is_placed: bool,
    pub(crate) is_beside: bool,
}

pub struct Section {
    pub function: &'static str,
    pub path: &'static str,
    pub order: i32,
    pub kinds: &'static [&'static str],
    pub columns: &'static [OwnColumn],
    pub(crate) own: Option<&'static dyn Own>,
}

const SYNCED: OwnColumn = standing("ready", "Ready", Standing::Synced);
const READY: OwnColumn = standing("ready", "Ready", Standing::Ready);
const ACTIVE: OwnColumn = standing("active", "Active", Standing::Active);
const MESSAGE: OwnColumn = column("message", "Status", Shape::Text);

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
        function: "kube.replica_set.list",
        path: "kube/resources/workloads/replica-sets",
        order: 60,
        kinds: &["replica_set"],
        columns: &[
            column("desired", "Desired", Shape::Number),
            column("ready", "Ready", Shape::Number),
        ],
        own: None,
    },
    Section {
        function: "kube.replication_controller.list",
        path: "kube/resources/workloads/replication-controllers",
        order: 70,
        kinds: &["replication_controller"],
        columns: &[
            column("desired", "Desired", Shape::Number),
            column("ready", "Ready", Shape::Number),
        ],
        own: None,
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
        function: "kube.quota.list",
        path: "kube/resources/config/quotas",
        order: 30,
        kinds: &["quota"],
        columns: &[
            column("request", "Request", Shape::Text),
            column("limit", "Limit", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: "kube.limit_range.list",
        path: "kube/resources/config/limits",
        order: 40,
        kinds: &["limit_range"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.autoscaler.list",
        path: "kube/resources/config/autoscalers",
        order: 50,
        kinds: &["autoscaler"],
        columns: &[
            column("reference", "Reference", Shape::Text),
            column("targets", "Targets", Shape::Text),
            column("min", "MinPods", Shape::Number),
            column("max", "MaxPods", Shape::Number),
            column("replicas", "Replicas", Shape::Number),
        ],
        own: None,
    },
    Section {
        function: "kube.vertical_autoscaler.list",
        path: "kube/resources/config/vertical-autoscalers",
        order: 60,
        kinds: &["vertical_autoscaler"],
        columns: &[
            column("mode", "Mode", Shape::Text),
            column("cpu", "CPU", Shape::Text),
            column("memory", "Mem", Shape::Text),
            column("provided", "Provided", Shape::Flag),
        ],
        own: None,
    },
    Section {
        function: "kube.disruption_budget.list",
        path: "kube/resources/config/disruption-budgets",
        order: 70,
        kinds: &["disruption_budget"],
        columns: &[
            column("minAvailable", "Min Available", Shape::Text),
            column("maxUnavailable", "Max Unavailable", Shape::Text),
            column("allowed", "Allowed Disruptions", Shape::Number),
        ],
        own: None,
    },
    Section {
        function: "kube.priority_class.list",
        path: "kube/resources/config/priority-classes",
        order: 80,
        kinds: &["priority_class"],
        columns: &[
            column("value", "Value", Shape::Number),
            column("globalDefault", "Global-Default", Shape::Flag),
        ],
        own: None,
    },
    Section {
        function: "kube.runtime_class.list",
        path: "kube/resources/config/runtime-classes",
        order: 90,
        kinds: &["runtime_class"],
        columns: &[column("handler", "Handler", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.lease.list",
        path: "kube/resources/config/leases",
        order: 100,
        kinds: &["lease"],
        columns: &[column("holder", "Holder", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.mutating_webhook.list",
        path: "kube/resources/config/mutating-webhooks",
        order: 110,
        kinds: &["mutating_webhook"],
        columns: &[column("webhooks", "Webhooks", Shape::Number)],
        own: None,
    },
    Section {
        function: "kube.validating_webhook.list",
        path: "kube/resources/config/validating-webhooks",
        order: 120,
        kinds: &["validating_webhook"],
        columns: &[column("webhooks", "Webhooks", Shape::Number)],
        own: None,
    },
    Section {
        function: "kube.admission_policy.list",
        path: "kube/resources/config/admission-policies",
        order: 130,
        kinds: &[
            "validating_admission_policy",
            "validating_admission_policy_binding",
            "mutating_admission_policy",
            "mutating_admission_policy_binding",
        ],
        columns: &[
            column("paramKind", "ParamKind", Shape::Text),
            column("policy", "PolicyName", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: pending_pods::LIST,
        path: "kube/resources/autoscaling/pending-pods",
        order: 20,
        kinds: pending_pods::KINDS,
        columns: pending_pods::COLUMNS,
        own: Some(&PendingPods),
    },
    Section {
        function: "kube.scaled_object.list",
        path: "kube/resources/autoscaling/scaled-objects",
        order: 30,
        kinds: &["scaled_object"],
        columns: &[
            column("target", "ScaleTargetName", Shape::Text),
            column("min", "Min", Shape::Number),
            column("max", "Max", Shape::Number),
            READY,
            ACTIVE,
        ],
        own: None,
    },
    Section {
        function: "kube.scaled_job.list",
        path: "kube/resources/autoscaling/scaled-jobs",
        order: 40,
        kinds: &["scaled_job"],
        columns: &[
            column("min", "Min", Shape::Number),
            column("max", "Max", Shape::Number),
            READY,
            ACTIVE,
        ],
        own: None,
    },
    Section {
        function: "kube.trigger_authentication.list",
        path: "kube/resources/autoscaling/trigger-authentications",
        order: 50,
        kinds: &["trigger_authentication", "cluster_trigger_authentication"],
        columns: &[],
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
        function: "kube.endpoint.list",
        path: "kube/resources/network/endpoint-slices",
        order: 20,
        kinds: &["endpoint"],
        columns: &[
            column("addressType", "AddressType", Shape::Text),
            column("ports", "Ports", Shape::Text),
            column("endpoints", "Endpoints", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: "kube.endpoints.list",
        path: "kube/resources/network/endpoints",
        order: 25,
        kinds: &["endpoints"],
        columns: &[column("endpoints", "Endpoints", Shape::Text)],
        own: None,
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
    Section {
        function: "kube.ingress_class.list",
        path: "kube/resources/network/ingress-classes",
        order: 40,
        kinds: &["ingress_class"],
        columns: &[column("controller", "Controller", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.network_policy.list",
        path: "kube/resources/network/policies",
        order: 50,
        kinds: &["network_policy"],
        columns: &[column("podSelector", "Pod-Selector", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.gateway_class.list",
        path: "kube/resources/gateway/classes",
        order: 10,
        kinds: &["gateway_class"],
        columns: &[
            column("controller", "Controller", Shape::Text),
            beside(standing("accepted", "Accepted", Standing::Settled)),
        ],
        own: None,
    },
    Section {
        function: "kube.gateway.list",
        path: "kube/resources/gateway/gateways",
        order: 20,
        kinds: &["gateway"],
        columns: &[
            column("class", "Class", Shape::Text),
            column("address", "Address", Shape::Text),
            beside(standing("programmed", "Programmed", Standing::Settled)),
        ],
        own: None,
    },
    Section {
        function: "kube.http_route.list",
        path: "kube/resources/gateway/http-routes",
        order: 30,
        kinds: &["http_route"],
        columns: &[column("hostnames", "Hostnames", Shape::Words)],
        own: None,
    },
    Section {
        function: "kube.grpc_route.list",
        path: "kube/resources/gateway/grpc-routes",
        order: 40,
        kinds: &["grpc_route"],
        columns: &[column("hostnames", "Hostnames", Shape::Words)],
        own: None,
    },
    Section {
        function: "kube.tls_route.list",
        path: "kube/resources/gateway/tls-routes",
        order: 50,
        kinds: &["tls_route"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.tcp_route.list",
        path: "kube/resources/gateway/tcp-routes",
        order: 60,
        kinds: &["tcp_route"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.udp_route.list",
        path: "kube/resources/gateway/udp-routes",
        order: 70,
        kinds: &["udp_route"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.listener_set.list",
        path: "kube/resources/gateway/listener-sets",
        order: 80,
        kinds: &["listener_set"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.backend_tls_policy.list",
        path: "kube/resources/gateway/backend-tls-policies",
        order: 90,
        kinds: &["backend_tls_policy"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.reference_grant.list",
        path: "kube/resources/gateway/reference-grants",
        order: 100,
        kinds: &["reference_grant"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.volume_claim.list",
        path: "kube/resources/storage/volume-claims",
        order: 10,
        kinds: &["volume_claim"],
        columns: &[
            column("status", "Status", Shape::Text),
            column("volume", "Volume", Shape::Text),
            column("capacity", "Capacity", Shape::Size),
            column("accessModes", "Access Modes", Shape::Text),
            column("class", "StorageClass", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: "kube.volume.list",
        path: "kube/resources/storage/volumes",
        order: 20,
        kinds: &["volume"],
        columns: &[
            column("status", "Status", Shape::Text),
            column("capacity", "Capacity", Shape::Size),
            column("accessModes", "Access Modes", Shape::Text),
            column("reclaimPolicy", "Reclaim Policy", Shape::Text),
            placed("claim", "Claim"),
            column("class", "StorageClass", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: "kube.storage_class.list",
        path: "kube/resources/storage/storage-classes",
        order: 30,
        kinds: &["storage_class"],
        columns: &[
            column("provisioner", "Provisioner", Shape::Text),
            column("reclaimPolicy", "ReclaimPolicy", Shape::Text),
            column("bindingMode", "VolumeBindingMode", Shape::Text),
            column("expansion", "AllowVolumeExpansion", Shape::Flag),
        ],
        own: None,
    },
    Section {
        function: "kube.resource_claim.list",
        path: "kube/resources/devices/resource-claims",
        order: 10,
        kinds: &["resource_claim"],
        columns: &[column("state", "State", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.resource_claim_template.list",
        path: "kube/resources/devices/resource-claim-templates",
        order: 20,
        kinds: &["resource_claim_template"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.device_class.list",
        path: "kube/resources/devices/device-classes",
        order: 30,
        kinds: &["device_class"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.resource_slice.list",
        path: "kube/resources/devices/resource-slices",
        order: 40,
        kinds: &["resource_slice"],
        columns: &[
            column("node", "Node", Shape::Text),
            column("driver", "Driver", Shape::Text),
            column("pool", "Pool", Shape::Text),
        ],
        own: None,
    },
    Section {
        function: "kube.kustomization.list",
        path: "kube/resources/flux/kustomizations",
        order: 20,
        kinds: &["kustomization"],
        columns: &[beside(SYNCED), MESSAGE],
        own: None,
    },
    Section {
        function: "kube.helm_release.list",
        path: "kube/resources/flux/helm-releases",
        order: 30,
        kinds: &["helm_release"],
        columns: &[beside(SYNCED), MESSAGE],
        own: None,
    },
    Section {
        function: "kube.flux_source.list",
        path: "kube/resources/flux/sources",
        order: 40,
        kinds: &[
            "git_repository",
            "oci_repository",
            "helm_repository",
            "helm_chart",
            "bucket",
        ],
        columns: &[
            either("url", ["URL", "Endpoint"], Shape::Address),
            beside(SYNCED),
            MESSAGE,
        ],
        own: None,
    },
    Section {
        function: "kube.image_automation.list",
        path: "kube/resources/flux/image-automation",
        order: 50,
        kinds: &[
            "image_repository",
            "image_policy",
            "image_update_automation",
        ],
        columns: &[beside(SYNCED), MESSAGE],
        own: None,
    },
    Section {
        function: "kube.notification.list",
        path: "kube/resources/flux/notifications",
        order: 60,
        kinds: &["alert", "provider", "receiver"],
        columns: &[beside(SYNCED)],
        own: None,
    },
    Section {
        function: "kube.service_account.list",
        path: "kube/resources/access/service-accounts",
        order: 10,
        kinds: &["service_account"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.role.list",
        path: "kube/resources/access/roles",
        order: 20,
        kinds: &["role"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.cluster_role.list",
        path: "kube/resources/access/cluster-roles",
        order: 30,
        kinds: &["cluster_role"],
        columns: &[],
        own: None,
    },
    Section {
        function: "kube.role_binding.list",
        path: "kube/resources/access/role-bindings",
        order: 40,
        kinds: &["role_binding"],
        columns: &[column("role", "Role", Shape::Text)],
        own: None,
    },
    Section {
        function: "kube.cluster_role_binding.list",
        path: "kube/resources/access/cluster-role-bindings",
        order: 50,
        kinds: &["cluster_role_binding"],
        columns: &[column("role", "Role", Shape::Text)],
        own: None,
    },
    Section {
        function: definition_list::LIST,
        path: "kube/resources/custom/definitions",
        order: 10,
        kinds: definition_list::KINDS,
        columns: definition_list::COLUMNS,
        own: Some(&Definitions),
    },
];

const fn column(key: &'static str, from: &'static str, shape: Shape) -> OwnColumn {
    OwnColumn {
        key,
        from,
        other: None,
        shape,
        standing: None,
        is_placed: false,
        is_beside: false,
    }
}

const fn standing(key: &'static str, from: &'static str, standing: Standing) -> OwnColumn {
    OwnColumn {
        standing: Some(standing),
        ..column(key, from, Shape::Text)
    }
}

const fn beside(own: OwnColumn) -> OwnColumn {
    OwnColumn {
        is_beside: true,
        ..own
    }
}

const fn placed(key: &'static str, from: &'static str) -> OwnColumn {
    OwnColumn {
        is_placed: true,
        ..column(key, from, Shape::Text)
    }
}

const fn either(key: &'static str, [from, other]: [&'static str; 2], shape: Shape) -> OwnColumn {
    OwnColumn {
        other: Some(other),
        ..column(key, from, shape)
    }
}

pub(crate) const fn told(key: &'static str, shape: Shape) -> OwnColumn {
    column(key, "", shape)
}

impl Section {
    pub fn entity(&self) -> &'static str {
        self.function.strip_suffix(".list").unwrap_or(self.function)
    }

    pub(crate) fn is_mixed(&self) -> bool {
        self.kinds.len() > 1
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

type Resource = (&'static str, &'static str);

#[derive(Default)]
pub(crate) struct Resources {
    pub placed: Vec<Resource>,
    pub whole: Vec<Resource>,
}

pub(crate) fn resources(permitted: &Scope) -> Resources {
    let is_shown = |entry: &Entry| {
        let mut sections = SECTIONS.iter();
        sections.any(|section| section.kinds.contains(&entry.id))
            || WorkloadKind::parse(entry.kind).is_some()
    };
    let is_given =
        |entry: &Entry| *permitted == Scope::All || account::is_seen_from_namespaces(entry);
    let mut found = Resources::default();
    for entry in KINDS.iter().filter(|entry| is_shown(entry)) {
        let resource = (entry.group, entry.plural);
        if entry.namespaced {
            found.placed.push(resource);
        } else if is_given(entry) {
            found.whole.push(resource);
        }
    }
    found
}

pub(crate) fn register(r: &mut Registrar, reader: &Reader) {
    for (path, label, icon, order) in BRANCHES {
        let branch = MenuSection::new(path, label, icon).order(order);
        r.section(if path == CUSTOM {
            branch.grows(custom_options::OPTIONS, custom_list::LIST, KIND_PARAM)
        } else {
            branch
        });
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
    );
    for stored in workloads::STORED {
        r.function(workloads::of_kind(stored))
            .menu(MenuNode::new(stored.path, stored.function).order(stored.order));
    }
    r.function(namespaces::options(reader.clone()))
        .function(custom_options::options(reader.clone()))
        .permission("kube.object.read", &[])
        .permission("kube.object.edit", &[])
        .permission("kube.object.delete", &[]);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use keel_kube_client::catalog;

    use super::*;
    use crate::workloads::STORED;

    const PROVEN: &str = include_str!("../../kube-client/tests/columns.txt");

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
    fn every_kind_of_the_catalogue_has_a_section_or_a_page_of_its_own() {
        let missing: Vec<&str> = KINDS
            .iter()
            .filter(|entry| {
                let has_a_section = SECTIONS
                    .iter()
                    .any(|section| section.kinds.contains(&entry.id));
                let is_stored = STORED.iter().any(|stored| stored.kind == entry.kind);
                !has_a_section && !is_stored
            })
            .map(|entry| entry.id)
            .collect();
        assert_eq!(missing, ["secret"]);
        let places: BTreeSet<(&str, i32)> = SECTIONS
            .iter()
            .map(|section| (section.path, section.order))
            .chain(STORED.iter().map(|stored| (stored.path, stored.order)))
            .filter_map(|(path, order)| Some((path.rsplit_once('/')?.0, order)))
            .collect();
        assert_eq!(places.len(), SECTIONS.len() + STORED.len());
    }

    #[test]
    fn a_kind_whose_messages_may_hold_a_key_shows_none_of_them() {
        for section in SECTIONS {
            let has_keys = section
                .kinds
                .iter()
                .filter_map(|kind| catalog::by_id(kind))
                .any(|entry| catalog::has_keys_in_messages(entry.group));
            if has_keys {
                let shown: Vec<&str> = section.columns.iter().map(|own| own.from).collect();
                assert_eq!(shown, ["Ready"], "{}", section.function);
            }
        }
    }

    #[test]
    fn the_columns_of_the_built_in_kinds_are_the_ones_proven_against_a_cluster() {
        let is_built_in = |group: &str| {
            !group.contains('.')
                || (group.ends_with(".k8s.io")
                    && !["autoscaling.k8s.io", "gateway.networking.k8s.io"].contains(&group))
        };
        let mut drawn = BTreeSet::new();
        for section in SECTIONS.iter().filter(|section| section.own.is_none()) {
            for own in section.columns {
                let entries: Vec<_> = section
                    .kinds
                    .iter()
                    .filter_map(|kind| catalog::by_id(kind))
                    .filter(|entry| is_built_in(entry.group))
                    .collect();
                if !entries.is_empty() {
                    drawn.insert((section.function, own.from));
                }
            }
        }
        let mut proven = BTreeSet::new();
        for line in PROVEN.lines() {
            let (id, column) = line.split_once(": ").expect("a kind and a column");
            let section = SECTIONS
                .iter()
                .find(|section| section.kinds.contains(&id))
                .expect("a section of the kind");
            proven.insert((section.function, column));
        }
        assert_eq!(drawn, proven);
    }

    #[test]
    fn what_the_account_should_see_is_every_workload_and_section_it_was_given() {
        let narrow = resources(&Scope::Named(BTreeSet::new()));
        let all = resources(&Scope::All);
        assert_eq!(narrow.placed, all.placed);
        for resource in [
            ("", "pods"),
            ("", "configmaps"),
            ("", "services"),
            ("", "events"),
            ("networking.k8s.io", "ingresses"),
            ("apps", "deployments"),
            ("batch", "cronjobs"),
        ] {
            assert!(all.placed.contains(&resource), "{resource:?}");
        }
        assert!(!all.placed.contains(&("", "secrets")));
        for (resource, is_seen) in [
            (("", "nodes"), true),
            (("storage.k8s.io", "storageclasses"), true),
            (("", "persistentvolumes"), false),
            (("keda.sh", "clustertriggerauthentications"), false),
        ] {
            assert!(all.whole.contains(&resource), "{resource:?}");
            assert_eq!(narrow.whole.contains(&resource), is_seen, "{resource:?}");
        }
    }
}
