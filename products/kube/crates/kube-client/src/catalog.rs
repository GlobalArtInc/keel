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
const ADMISSION: &str = "admissionregistration.k8s.io";
const APPS: &str = "apps";
const AUTOSCALING: &str = "autoscaling.k8s.io";
const BATCH: &str = "batch";
const DEVICES: &str = "resource.k8s.io";
const GATEWAY: &str = "gateway.networking.k8s.io";
const IMAGE: &str = "image.toolkit.fluxcd.io";
const KEDA: &str = "keda.sh";
const NETWORKING: &str = "networking.k8s.io";
const NOTIFICATION: &str = "notification.toolkit.fluxcd.io";
const SOURCE: &str = "source.toolkit.fluxcd.io";
const RBAC: &str = "rbac.authorization.k8s.io";
const V1: &[&str] = &["v1"];
const DEVICES_V1: &[&str] = &["v1", "v1beta2", "v1beta1"];
const FLUX_V1: &[&str] = &["v1", "v1beta2"];
const GATEWAY_V1: &[&str] = &["v1", "v1beta1"];
const IMAGE_V1: &[&str] = &["v1", "v1beta2", "v1beta1"];
const KEDA_V1: &[&str] = &["v1alpha1"];
const MUTATING_V1: &[&str] = &["v1", "v1beta1", "v1alpha1"];
const NOTIFICATION_V1: &[&str] = &["v1", "v1beta3", "v1beta2"];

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
    placed(
        "replication_controller",
        "ReplicationController",
        CORE,
        V1,
        "replicationcontrollers",
        Full,
    ),
    placed("job", "Job", BATCH, V1, "jobs", Work),
    placed("cron_job", "CronJob", BATCH, V1, "cronjobs", Work),
    placed("config_map", "ConfigMap", CORE, V1, "configmaps", Work),
    placed("secret", "Secret", CORE, V1, "secrets", Full),
    placed(
        "autoscaler",
        "HorizontalPodAutoscaler",
        "autoscaling",
        &["v2", "v1"],
        "horizontalpodautoscalers",
        Work,
    ),
    placed(
        "vertical_autoscaler",
        "VerticalPodAutoscaler",
        AUTOSCALING,
        V1,
        "verticalpodautoscalers",
        Full,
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
    whole(
        "priority_class",
        "PriorityClass",
        "scheduling.k8s.io",
        V1,
        "priorityclasses",
        Full,
    ),
    whole(
        "runtime_class",
        "RuntimeClass",
        "node.k8s.io",
        V1,
        "runtimeclasses",
        Full,
    ),
    placed("lease", "Lease", "coordination.k8s.io", V1, "leases", Never),
    whole(
        "mutating_webhook",
        "MutatingWebhookConfiguration",
        ADMISSION,
        V1,
        "mutatingwebhookconfigurations",
        Never,
    ),
    whole(
        "validating_webhook",
        "ValidatingWebhookConfiguration",
        ADMISSION,
        V1,
        "validatingwebhookconfigurations",
        Never,
    ),
    whole(
        "validating_admission_policy",
        "ValidatingAdmissionPolicy",
        ADMISSION,
        V1,
        "validatingadmissionpolicies",
        Full,
    ),
    whole(
        "validating_admission_policy_binding",
        "ValidatingAdmissionPolicyBinding",
        ADMISSION,
        V1,
        "validatingadmissionpolicybindings",
        Full,
    ),
    whole(
        "mutating_admission_policy",
        "MutatingAdmissionPolicy",
        ADMISSION,
        MUTATING_V1,
        "mutatingadmissionpolicies",
        Full,
    ),
    whole(
        "mutating_admission_policy_binding",
        "MutatingAdmissionPolicyBinding",
        ADMISSION,
        MUTATING_V1,
        "mutatingadmissionpolicybindings",
        Full,
    ),
    placed(
        "scaled_object",
        "ScaledObject",
        KEDA,
        KEDA_V1,
        "scaledobjects",
        Never,
    ),
    placed(
        "scaled_job",
        "ScaledJob",
        KEDA,
        KEDA_V1,
        "scaledjobs",
        Never,
    ),
    placed(
        "trigger_authentication",
        "TriggerAuthentication",
        KEDA,
        KEDA_V1,
        "triggerauthentications",
        Never,
    ),
    whole(
        "cluster_trigger_authentication",
        "ClusterTriggerAuthentication",
        KEDA,
        KEDA_V1,
        "clustertriggerauthentications",
        Never,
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
    placed("endpoints", "Endpoints", CORE, V1, "endpoints", Never),
    placed("ingress", "Ingress", NETWORKING, V1, "ingresses", Work),
    whole(
        "ingress_class",
        "IngressClass",
        NETWORKING,
        V1,
        "ingressclasses",
        Full,
    ),
    whole(
        "gateway_class",
        "GatewayClass",
        GATEWAY,
        GATEWAY_V1,
        "gatewayclasses",
        Full,
    ),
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
        "tcp_route",
        "TCPRoute",
        GATEWAY,
        &["v1", "v1alpha2"],
        "tcproutes",
        Full,
    ),
    placed(
        "udp_route",
        "UDPRoute",
        GATEWAY,
        &["v1", "v1alpha2"],
        "udproutes",
        Full,
    ),
    placed(
        "listener_set",
        "ListenerSet",
        GATEWAY,
        V1,
        "listenersets",
        Full,
    ),
    placed(
        "backend_tls_policy",
        "BackendTLSPolicy",
        GATEWAY,
        &["v1", "v1alpha3"],
        "backendtlspolicies",
        Full,
    ),
    placed(
        "reference_grant",
        "ReferenceGrant",
        GATEWAY,
        GATEWAY_V1,
        "referencegrants",
        Full,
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
        "resource_claim",
        "ResourceClaim",
        DEVICES,
        DEVICES_V1,
        "resourceclaims",
        Full,
    ),
    placed(
        "resource_claim_template",
        "ResourceClaimTemplate",
        DEVICES,
        DEVICES_V1,
        "resourceclaimtemplates",
        Full,
    ),
    whole(
        "device_class",
        "DeviceClass",
        DEVICES,
        DEVICES_V1,
        "deviceclasses",
        Full,
    ),
    whole(
        "resource_slice",
        "ResourceSlice",
        DEVICES,
        DEVICES_V1,
        "resourceslices",
        Never,
    ),
    placed(
        "kustomization",
        "Kustomization",
        "kustomize.toolkit.fluxcd.io",
        FLUX_V1,
        "kustomizations",
        Never,
    ),
    placed(
        "helm_release",
        "HelmRelease",
        "helm.toolkit.fluxcd.io",
        &["v2", "v2beta2", "v2beta1"],
        "helmreleases",
        Never,
    ),
    placed(
        "git_repository",
        "GitRepository",
        SOURCE,
        FLUX_V1,
        "gitrepositories",
        Never,
    ),
    placed(
        "oci_repository",
        "OCIRepository",
        SOURCE,
        FLUX_V1,
        "ocirepositories",
        Never,
    ),
    placed(
        "helm_repository",
        "HelmRepository",
        SOURCE,
        FLUX_V1,
        "helmrepositories",
        Never,
    ),
    placed(
        "helm_chart",
        "HelmChart",
        SOURCE,
        FLUX_V1,
        "helmcharts",
        Never,
    ),
    placed("bucket", "Bucket", SOURCE, FLUX_V1, "buckets", Never),
    placed(
        "image_repository",
        "ImageRepository",
        IMAGE,
        IMAGE_V1,
        "imagerepositories",
        Never,
    ),
    placed(
        "image_policy",
        "ImagePolicy",
        IMAGE,
        IMAGE_V1,
        "imagepolicies",
        Never,
    ),
    placed(
        "image_update_automation",
        "ImageUpdateAutomation",
        IMAGE,
        IMAGE_V1,
        "imageupdateautomations",
        Never,
    ),
    placed(
        "alert",
        "Alert",
        NOTIFICATION,
        NOTIFICATION_V1,
        "alerts",
        Never,
    ),
    placed(
        "provider",
        "Provider",
        NOTIFICATION,
        NOTIFICATION_V1,
        "providers",
        Never,
    ),
    placed("receiver", "Receiver", NOTIFICATION, V1, "receivers", Never),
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

pub fn by_plural(group: &str, plural: &str) -> Option<&'static Entry> {
    KINDS
        .iter()
        .find(|entry| entry.group == group && entry.plural == plural)
}

pub fn has_group(group: &str) -> bool {
    KINDS.iter().any(|entry| entry.group == group)
}

pub fn is_defined(group: &str) -> bool {
    let is_built_in = !group.contains('.') || group.ends_with(".k8s.io");
    has_group(group) && (!is_built_in || [AUTOSCALING, GATEWAY].contains(&group))
}

pub fn has_keys_in_messages(group: &str) -> bool {
    group == NOTIFICATION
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
            assert_eq!(by_plural(entry.group, entry.plural), Some(entry));
            assert!(has_group(entry.group) && !entry.versions.is_empty());
            assert_eq!(entry.plural, entry.plural.to_lowercase());
        }
        assert_eq!(by_id("configmaps"), None);
        assert_eq!(by_kind("example.com", "Secret"), None);
        assert!(!has_group("example.com"));
    }

    #[test]
    fn the_groups_that_come_from_definitions_are_told_from_those_of_kubernetes() {
        let groups: BTreeSet<&str> = KINDS.iter().map(|entry| entry.group).collect();
        let defined: Vec<&str> = groups
            .into_iter()
            .filter(|group| is_defined(group))
            .collect();
        assert_eq!(
            defined,
            [
                AUTOSCALING,
                GATEWAY,
                "helm.toolkit.fluxcd.io",
                IMAGE,
                KEDA,
                "kustomize.toolkit.fluxcd.io",
                NOTIFICATION,
                SOURCE,
            ]
        );
        assert!(!is_defined("example.com"));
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
