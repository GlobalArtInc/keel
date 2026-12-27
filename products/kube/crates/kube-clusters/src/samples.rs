use keel::prelude::*;
use keel_kube_client::ObjectKind;
use keel_kube_client::catalog::Entry;

use crate::workload_yaml::written;

const NAME: &str = "my-object";
const SAMPLES: [(&str, &str); 23] = [
    ("autoscaler", include_str!("samples/autoscaler.yaml")),
    ("config_map", include_str!("samples/config_map.yaml")),
    ("cron_job", include_str!("samples/cron_job.yaml")),
    ("daemon_set", include_str!("samples/daemon_set.yaml")),
    ("deployment", include_str!("samples/deployment.yaml")),
    (
        "disruption_budget",
        include_str!("samples/disruption_budget.yaml"),
    ),
    ("gateway", include_str!("samples/gateway.yaml")),
    ("grpc_route", include_str!("samples/grpc_route.yaml")),
    ("http_route", include_str!("samples/http_route.yaml")),
    ("ingress", include_str!("samples/ingress.yaml")),
    ("job", include_str!("samples/job.yaml")),
    ("namespace", include_str!("samples/namespace.yaml")),
    (
        "network_policy",
        include_str!("samples/network_policy.yaml"),
    ),
    ("role", include_str!("samples/role.yaml")),
    ("role_binding", include_str!("samples/role_binding.yaml")),
    ("secret", include_str!("samples/secret.yaml")),
    ("service", include_str!("samples/service.yaml")),
    (
        "service_account",
        include_str!("samples/service_account.yaml"),
    ),
    ("stateful_set", include_str!("samples/stateful_set.yaml")),
    ("storage_class", include_str!("samples/storage_class.yaml")),
    ("tls_route", include_str!("samples/tls_route.yaml")),
    ("volume", include_str!("samples/volume.yaml")),
    ("volume_claim", include_str!("samples/volume_claim.yaml")),
];

pub(crate) fn of(entry: &Entry) -> Result<String> {
    if let Some((_, text)) = SAMPLES.iter().find(|(id, _)| *id == entry.id) {
        return Ok((*text).to_owned());
    }
    let version = entry.versions.first().copied().unwrap_or("v1");
    common(entry.group, version, entry.kind)
}

pub(crate) fn of_custom(kind: &ObjectKind) -> Result<String> {
    common(kind.group(), kind.version(), kind.kind())
}

fn common(group: &str, version: &str, kind: &str) -> Result<String> {
    let api = if group.is_empty() {
        version.to_owned()
    } else {
        format!("{group}/{version}")
    };
    written(&json!({
        "apiVersion": api,
        "kind": kind,
        "metadata": { "name": NAME },
        "spec": {},
    }))
}

#[cfg(test)]
mod tests {
    use keel_kube_client::catalog::{Change, KINDS, by_id};
    use keel_kube_client::yaml;

    use super::*;
    use crate::object_risks;

    #[test]
    fn a_sample_is_one_object_of_its_kind_without_a_namespace() {
        for entry in KINDS {
            let text = of(entry).expect("a sample");
            let object = yaml::read(&text).expect(entry.id);
            let api = [entry.group, entry.versions[0]].join("/");
            assert_eq!(object["kind"], json!(entry.kind));
            assert_eq!(object["apiVersion"], json!(api.trim_start_matches('/')));
            assert!(object["metadata"]["name"].is_string(), "{}", entry.id);
            assert_eq!(object["metadata"].get("namespace"), None, "{}", entry.id);
        }
    }

    #[test]
    fn every_kind_of_the_work_level_has_a_sample_of_its_own_that_asks_for_no_consent() {
        for entry in KINDS.iter().filter(|entry| entry.change == Change::Work) {
            let own = SAMPLES.iter().find(|(id, _)| *id == entry.id);
            let (_, text) = own.expect(entry.id);
            let object = yaml::read(text).expect(entry.id);
            assert!(
                object_risks::of(entry.group, Some(entry), &object).is_empty(),
                "{}",
                entry.id
            );
        }
        assert!(SAMPLES.iter().all(|(id, _)| by_id(id).is_some()));
    }

    #[test]
    fn a_kind_without_a_sample_of_its_own_gets_the_common_one() {
        let quota = by_id("quota").expect("a kind");
        assert_eq!(
            of(quota).expect("a sample"),
            "apiVersion: v1\nkind: ResourceQuota\nmetadata:\n  name: my-object\nspec: {}\n"
        );
    }
}
