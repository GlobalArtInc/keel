use Change::{Full, Never, Work};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Never,
    Work,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub kind: &'static str,
    pub group: &'static str,
    pub versions: &'static [&'static str],
    pub plural: &'static str,
    pub namespaced: bool,
    pub change: Change,
}

const CORE: &str = "";
const APPS: &str = "apps";
const BATCH: &str = "batch";
const GATEWAY: &str = "gateway.networking.k8s.io";
const NETWORKING: &str = "networking.k8s.io";
const SOURCE: &str = "source.toolkit.fluxcd.io";
const RBAC: &str = "rbac.authorization.k8s.io";
const V1: &[&str] = &["v1"];
const FLUX_V1: &[&str] = &["v1", "v1beta2"];
const GATEWAY_V1: &[&str] = &["v1", "v1beta1"];

pub static KINDS: &[Entry] = &[
    whole("node", "Node", CORE, V1, "nodes", Full),
    whole("namespace", "Namespace", CORE, V1, "namespaces", Full),
    placed("event", "Event", CORE, V1, "events", Never),
    placed("pod", "Pod", CORE, V1, "pods", Never),
    placed("deployment", "Deployment", APPS, V1, "deployments", Work),
    placed(
        "stateful_set",
        "StatefulSet",
        APPS,
        V1,
        "statefulsets",
        Work,
    ),
    placed("daemon_set", "DaemonSet", APPS, V1, "daemonsets", Work),
    placed("replica_set", "ReplicaSet", APPS, V1, "replicasets", Never),
    placed("job", "Job", BATCH, V1, "jobs", Work),
    placed("cron_job", "CronJob", BATCH, V1, "cronjobs", Work),
    placed("config_map", "ConfigMap", CORE, V1, "configmaps", Work),
    placed("secret", "Secret", CORE, V1, "secrets", Never),
    placed(
        "autoscaler",
        "HorizontalPodAutoscaler",
        "autoscaling",
        &["v2", "v1"],
        "horizontalpodautoscalers",
        Work,
    ),
    placed("quota", "ResourceQuota", CORE, V1, "resourcequotas", Full),
    placed("limit_range", "LimitRange", CORE, V1, "limitranges", Full),
    placed(
        "disruption_budget",
        "PodDisruptionBudget",
        "policy",
        V1,
        "poddisruptionbudgets",
        Work,
    ),
    placed("service", "Service", CORE, V1, "services", Work),
    placed(
        "endpoint",
        "EndpointSlice",
        "discovery.k8s.io",
        V1,
        "endpointslices",
        Never,
    ),
    placed("ingress", "Ingress", NETWORKING, V1, "ingresses", Work),
    placed("gateway", "Gateway", GATEWAY, GATEWAY_V1, "gateways", Work),
    placed(
        "http_route",
        "HTTPRoute",
        GATEWAY,
        GATEWAY_V1,
        "httproutes",
        Work,
    ),
    placed(
        "grpc_route",
        "GRPCRoute",
        GATEWAY,
        &["v1", "v1alpha2"],
        "grpcroutes",
        Work,
    ),
    placed(
        "tls_route",
        "TLSRoute",
        GATEWAY,
        &["v1", "v1alpha3", "v1alpha2"],
        "tlsroutes",
        Work,
    ),
    placed(
        "network_policy",
        "NetworkPolicy",
        NETWORKING,
        V1,
        "networkpolicies",
        Work,
    ),
    placed(
        "volume_claim",
        "PersistentVolumeClaim",
        CORE,
        V1,
        "persistentvolumeclaims",
        Work,
    ),
    whole(
        "volume",
        "PersistentVolume",
        CORE,
        V1,
        "persistentvolumes",
        Full,
    ),
    whole(
        "storage_class",
        "StorageClass",
        "storage.k8s.io",
        V1,
        "storageclasses",
        Full,
    ),
    placed(
        "kustomization",
        "Kustomization",
        "kustomize.toolkit.fluxcd.io",
        FLUX_V1,
        "kustomizations",
        Full,
    ),
    placed(
        "helm_release",
        "HelmRelease",
        "helm.toolkit.fluxcd.io",
        &["v2", "v2beta2", "v2beta1"],
        "helmreleases",
        Full,
    ),
    placed(
        "git_repository",
        "GitRepository",
        SOURCE,
        FLUX_V1,
        "gitrepositories",
        Full,
    ),
    placed(
        "oci_repository",
        "OCIRepository",
        SOURCE,
        FLUX_V1,
        "ocirepositories",
        Full,
    ),
    placed(
        "helm_repository",
        "HelmRepository",
        SOURCE,
        FLUX_V1,
        "helmrepositories",
        Full,
    ),
    placed(
        "helm_chart",
        "HelmChart",
        SOURCE,
        FLUX_V1,
        "helmcharts",
        Full,
    ),
    placed("bucket", "Bucket", SOURCE, FLUX_V1, "buckets", Full),
    placed(
        "service_account",
        "ServiceAccount",
        CORE,
        V1,
        "serviceaccounts",
        Full,
    ),
    placed("role", "Role", RBAC, V1, "roles", Full),
    whole(
        "cluster_role",
        "ClusterRole",
        RBAC,
        V1,
        "clusterroles",
        Full,
    ),
    placed(
        "role_binding",
        "RoleBinding",
        RBAC,
        V1,
        "rolebindings",
        Full,
    ),
    whole(
        "cluster_role_binding",
        "ClusterRoleBinding",
        RBAC,
        V1,
        "clusterrolebindings",
        Full,
    ),
    whole(
        "definition",
        "CustomResourceDefinition",
        "apiextensions.k8s.io",
        V1,
        "customresourcedefinitions",
        Full,
    ),
];

pub fn by_id(id: &str) -> Option<&'static Entry> {
    KINDS.iter().find(|entry| entry.id == id)
}

pub fn by_kind(group: &str, kind: &str) -> Option<&'static Entry> {
    KINDS
        .iter()
        .find(|entry| entry.group == group && entry.kind == kind)
}

pub fn has_group(group: &str) -> bool {
    KINDS.iter().any(|entry| entry.group == group)
}

const fn placed(
    id: &'static str,
    kind: &'static str,
    group: &'static str,
    versions: &'static [&'static str],
    plural: &'static str,
    change: Change,
) -> Entry {
    Entry {
        id,
        kind,
        group,
        versions,
        plural,
        namespaced: true,
        change,
    }
}

const fn whole(
    id: &'static str,
    kind: &'static str,
    group: &'static str,
    versions: &'static [&'static str],
    plural: &'static str,
    change: Change,
) -> Entry {
    Entry {
        namespaced: false,
        ..placed(id, kind, group, versions, plural, change)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::model::Kind;

    #[test]
    fn a_kind_is_found_by_its_id_and_by_its_group_and_name() {
        let ids: BTreeSet<&str> = KINDS.iter().map(|entry| entry.id).collect();
        assert_eq!(ids.len(), KINDS.len());
        for entry in KINDS {
            assert_eq!(by_id(entry.id), Some(entry));
            assert_eq!(by_kind(entry.group, entry.kind), Some(entry));
            assert!(has_group(entry.group) && !entry.versions.is_empty());
            assert_eq!(entry.plural, entry.plural.to_lowercase());
        }
        assert_eq!(by_id("configmaps"), None);
        assert_eq!(by_kind("example.com", "Secret"), None);
        assert!(!has_group("example.com"));
    }

    #[test]
    fn the_workloads_are_the_same_in_the_catalog_and_in_the_calls() {
        for kind in Kind::ALL {
            let served = kind.api_version();
            let (group, version) = served.split_once('/').unwrap();
            let entry = by_kind(group, kind.as_str()).unwrap();
            assert_eq!(entry.plural, kind.resource().plural);
            assert_eq!(entry.versions[0], version);
            assert!(entry.namespaced);
        }
    }
}
