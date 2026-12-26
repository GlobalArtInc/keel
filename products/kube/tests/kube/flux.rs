use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::words;
use crate::support::{PRODUCTION, STAGING, attach, data, seeded};

const OVERVIEW: &str = "kube.flux.overview";
const COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";

fn list(items: Value) -> Answer {
    Answer::Json(200, json!({ "items": items }))
}

fn denied() -> Answer {
    Answer::Json(403, json!({ "message": "not for you" }))
}

fn missing() -> Answer {
    Answer::Json(404, json!({ "message": "not found" }))
}

pub(crate) fn discovered(group: &str, plural: &str, kind: &str) -> Answer {
    Answer::Json(
        200,
        json!({ "kind": "APIGroupDiscoveryList", "items": [{
            "metadata": { "name": group },
            "versions": [{ "version": "v1", "freshness": "Current", "resources": [{
                "resource": plural, "responseKind": { "kind": kind },
                "scope": "Namespaced", "verbs": ["get", "list"],
            }] }],
        }] }),
    )
}

fn object(name: &str, ready: &str, since: &str, status: Value) -> Value {
    let mut object = json!({
        "metadata": { "name": name, "namespace": "flux-system", "generation": 1 },
        "spec": {},
        "status": status,
    });
    object["status"]["conditions"] = json!([{
        "type": "Ready", "status": ready, "reason": "BuildFailed",
        "message": "no such\npath", "lastTransitionTime": since,
    }]);
    object
}

fn office(seen: &Seen) -> Answer {
    let revision = format!("main@sha1:{COMMIT}");
    match seen.path.as_str() {
        "/apis" => discovered("source.toolkit.fluxcd.io", "helmcharts", "HelmChart"),
        "/apis/kustomize.toolkit.fluxcd.io/v1/kustomizations" => {
            let mut paused = object("paused", "False", "2026-12-26T09:00:00Z", json!({}));
            paused["spec"]["suspend"] = json!(true);
            list(json!([
                object(
                    "apps",
                    "True",
                    "2026-12-26T08:00:00Z",
                    json!({ "lastAppliedRevision": revision }),
                ),
                object(
                    "broken",
                    "False",
                    "2026-12-26T07:00:00Z",
                    json!({ "lastAttemptedRevision": revision }),
                ),
                object("moving", "Unknown", "2026-12-26T09:00:00Z", json!({})),
                paused,
            ]))
        }
        "/apis/helm.toolkit.fluxcd.io/v2/helmreleases" => list(json!([object(
            "web",
            "True",
            "2026-12-26T06:00:00Z",
            json!({ "history": [{ "status": "deployed", "chartVersion": "2.1.0",
                                  "lastDeployed": "2026-12-26T10:00:00Z" }] }),
        )])),
        "/apis/source.toolkit.fluxcd.io/v1/gitrepositories" => list(json!([object(
            "fleet",
            "False",
            "2026-12-26T11:00:00Z",
            json!({ "artifact": { "revision": revision } }),
        )])),
        "/apis/source.toolkit.fluxcd.io/v1/ocirepositories" => list(json!([])),
        "/apis/source.toolkit.fluxcd.io/v1/helmcharts"
        | "/apis/source.toolkit.fluxcd.io/v1/buckets" => denied(),
        "/apis/source.toolkit.fluxcd.io/v1/helmrepositories" => Answer::Torn,
        _ => missing(),
    }
}

async fn overview(harness: &Harness) -> Value {
    let params = json!({ "cluster": PRODUCTION });
    data(&harness.call(Who::Admin, OVERVIEW, params).await).clone()
}

#[tokio::test]
async fn the_overview_counts_every_kind_and_a_refused_one_hides_no_other() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "null").await;

    let shown = overview(&harness).await;
    let asked = fake.seen().len();
    assert_eq!(overview(&harness).await, shown);
    assert_eq!(fake.seen().len(), asked, "the second one is from memory");

    assert_eq!(
        shown["cluster"],
        json!({ "id": PRODUCTION, "name": "production" })
    );
    assert_eq!(shown["refusal"], Value::Null);
    let counts: Vec<Value> = shown["counts"]
        .as_array()
        .expect("the counts")
        .iter()
        .map(|count| {
            let keys = [
                "kind",
                "total",
                "ready",
                "failed",
                "progressing",
                "suspended",
            ];
            json!(keys.map(|key| &count[key]))
        })
        .collect();
    assert_eq!(
        json!(counts),
        json!([
            ["kustomization", 4, 1, 1, 1, 1],
            ["helm_release", 1, 1, 0, 0, 0],
            ["source", 1, 0, 1, 0, 0],
        ])
    );
    let at = |kind: &str, name: &str| json!(format!("{PRODUCTION}/{kind}/flux-system/{name}"));
    let short = "main@sha1:abcdef0";
    assert_eq!(
        shown["failures"],
        json!([
            { "kind": "GitRepository", "name": "fleet", "namespace": "flux-system",
              "object": at("git_repository", "fleet"), "reason": "BuildFailed",
              "message": "no such path", "revision": short, "since": "2026-12-26T11:00:00Z" },
            { "kind": "Kustomization", "name": "broken", "namespace": "flux-system",
              "object": at("kustomization", "broken"), "reason": "BuildFailed",
              "message": "no such path", "revision": short, "since": "2026-12-26T07:00:00Z" },
        ])
    );
    assert_eq!(
        shown["suspended"],
        json!([{ "kind": "Kustomization", "name": "paused", "namespace": "flux-system",
                 "object": at("kustomization", "paused") }])
    );
    assert_eq!(
        shown["latest"],
        json!([
            { "kind": "HelmRelease", "name": "web", "namespace": "flux-system",
              "object": at("helm_release", "web"), "revision": "2.1.0",
              "appliedAt": "2026-12-26T10:00:00Z" },
            { "kind": "Kustomization", "name": "apps", "namespace": "flux-system",
              "object": at("kustomization", "apps"), "revision": short,
              "appliedAt": "2026-12-26T08:00:00Z" },
        ])
    );
    assert_eq!(shown["denied"], json!(["HelmChart"]));
    assert_eq!(shown["unread"], json!(["HelmRepository"]));
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_without_flux_is_told_from_one_that_does_not_let_it_be_seen() {
    let harness = seeded().await;
    let told = async |fake: Fake, reason: &str| {
        attach(&harness, &fake, "view", "null").await;
        let shown = overview(&harness).await;
        assert_eq!(shown["refusal"]["reason"], json!(reason), "{shown}");
        for part in ["counts", "failures", "suspended", "latest"] {
            assert_eq!(shown[part], json!([]), "{reason} {part}");
        }
        shown["refusal"]["title"].clone()
    };
    let title = told(Fake::start(|_| missing()), "absent").await;
    let expected = words(&harness, "kube.flux.absent.title", &json!({}));
    assert_eq!(title, json!(expected));
    let other = Fake::start(|seen| match seen.path.as_str() {
        "/apis" => discovered("apps", "deployments", "Deployment"),
        _ => denied(),
    });
    told(other, "absent").await;
    told(Fake::start(|_| denied()), "foreign").await;
    told(Fake::start(|_| Answer::Torn), "silent").await;

    let bare = json!({ "cluster": STAGING });
    let bare = harness.call(Who::Admin, OVERVIEW, bare).await;
    assert_eq!(data(&bare)["refusal"]["reason"], json!("silent"));
    let unknown = json!({ "cluster": "00000000000000000000000009" });
    let unknown = harness.call(Who::Admin, OVERVIEW, unknown).await;
    let code = unknown.error().map(|error| error.code);
    assert_eq!(code, Some(ErrorCode::NotFound));
    harness.finish().await;
}
