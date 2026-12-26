use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditOutcome};
use keel::types::{ErrorCode, Scope};
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Fake, REVIEWS, Seen, reviewed};
use crate::object_yaml::{address, announced, holding, key, refusal, writes};
use crate::rights::group;
use crate::support::{PRODUCTION, attach, data, execute, journal, seeded};

const DELETE: &str = "kube.object.delete";
const PREVIEW: &str = "kube.object.delete.preview";
const LIST: &str = "/api/v1/configmaps";
const APPLICATIONS: &str = "/apis/argoproj.io/v1alpha1/applications";
const GROUPS: &str = "/apis";
const WORDS: &str = "the policy words-of-the-cluster says no";
const EVERYWHERE: &str = "null";
const HERE: &str = "[\"shop\"]";

fn path(kind: &str, name: &str) -> String {
    let resource = match kind {
        "pod" => "api/v1/namespaces/shop/pods",
        "service" => "api/v1/namespaces/shop/services",
        "ingress" => "apis/networking.k8s.io/v1/namespaces/shop/ingresses",
        _ => "api/v1/namespaces/shop/configmaps",
    };
    format!("/{resource}/{name}")
}

fn made(kind: &str, name: &str, marks: Value) -> (String, Value) {
    let (version, shown) = match kind {
        "pod" => ("v1", "Pod"),
        "service" => ("v1", "Service"),
        "ingress" => ("networking.k8s.io/v1", "Ingress"),
        _ => ("v1", "ConfigMap"),
    };
    let mut object = json!({
        "apiVersion": version,
        "kind": shown,
        "metadata": { "name": name, "namespace": "shop", "uid": format!("u-{name}"),
                      "resourceVersion": "41" },
    });
    for (part, value) in marks.as_object().into_iter().flatten() {
        object["metadata"][part] = value.clone();
    }
    (path(kind, name), object)
}

fn flux() -> Value {
    json!({ "labels": { "kustomize.toolkit.fluxcd.io/name": "apps",
                        "kustomize.toolkit.fluxcd.io/namespace": "flux-system" } })
}

fn cluster(
    objects: &[(String, Value)],
    instead: impl Fn(&Seen) -> Option<Answer> + Send + Sync + 'static,
) -> Fake {
    let objects: Vec<(&str, Value)> = objects
        .iter()
        .map(|(path, object)| (path.as_str(), object.clone()))
        .collect();
    holding(&objects, move |seen, _| instead(seen))
}

fn row(kind: &str, name: &str) -> String {
    format!("{}/u-{name}", address(kind, name))
}

async fn swept(harness: &Harness, ids: &[String], managed: bool) -> Value {
    let params = json!({ "ids": ids, "managed": managed });
    data(&harness.call(Who::Admin, DELETE, params).await).clone()
}

fn fates(answer: &Value) -> Vec<(&str, &str)> {
    answer["results"]
        .as_array()
        .expect("the results")
        .iter()
        .map(|ended| {
            let outcome = ended["outcome"].as_str().expect("an outcome");
            (outcome, ended["error"].as_str().unwrap_or_default())
        })
        .collect()
}

fn told(id: &str, fits: impl Fn(&AuditEvent) -> bool) -> AuditEvent {
    journal()
        .into_iter()
        .find(|event| {
            event.function == DELETE && event.subject.as_deref() == Some(id) && fits(event)
        })
        .unwrap_or_else(|| panic!("the audit does not name {id}"))
}

#[tokio::test]
async fn every_object_gets_its_own_answer_and_only_the_one_that_was_seen_is_deleted() {
    let (place, mut other) = made("service", "two", json!({}));
    other["metadata"]["uid"] = json!("u-other");
    let objects = [
        made("config_map", "one", json!({})),
        (place, other),
        made("pod", "three", flux()),
        made("ingress", "four", json!({})),
    ];
    let kept = path("ingress", "four");
    let fake = cluster(&objects, move |seen| {
        (seen.method == "DELETE" && seen.path == kept)
            .then(|| Answer::Json(403, json!({ "message": "not for you" })))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;

    let ids = [
        row("config_map", "one"),
        row("config_map", "gone"),
        row("service", "two"),
        row("pod", "three"),
        row("ingress", "four"),
    ];
    let answer = swept(&harness, &ids, false).await;
    assert_eq!(answer["deleted"], json!(1));
    assert_eq!(
        fates(&answer),
        [
            ("deleted", ""),
            ("gone", "kube.object.error.gone"),
            ("replaced", "kube.object.error.replaced"),
            ("managed", "kube.object.error.managed"),
            ("refused", "kube.workload.error.refused"),
        ]
    );
    assert_eq!(answer["notices"].as_array().map(Vec::len), Some(4));
    let first = &answer["results"][0];
    assert_eq!(
        (&first["id"], &first["object"], &first["kind"]),
        (
            &json!(ids[0]),
            &json!(address("config_map", "one")),
            &json!("ConfigMap")
        )
    );

    let mut sent: Vec<(String, Value)> = writes(&fake)
        .into_iter()
        .map(|seen| (seen.path, seen.body["preconditions"].clone()))
        .collect();
    sent.sort_by(|one, other| one.0.cmp(&other.0));
    assert_eq!(
        sent,
        [
            (path("config_map", "one"), json!({ "uid": "u-one" })),
            (path("ingress", "four"), json!({ "uid": "u-four" })),
        ]
    );
    assert_eq!(
        announced(&harness).await,
        [
            json!({ "cluster": PRODUCTION, "kind": "config_map",
                    "objects": [address("config_map", "one"), address("config_map", "gone")] }),
            json!({ "cluster": PRODUCTION, "kind": "service",
                    "objects": [address("service", "two")] }),
        ]
    );
    let done = told(&address("config_map", "one"), |event| {
        event.outcome.is_committed()
    });
    assert_eq!(done.params["uid"], json!("u-one"));
    assert_eq!(done.params["cluster"], json!("production"));
    let stays = told(&address("pod", "three"), |event| {
        matches!(&event.outcome, AuditOutcome::Failed { .. })
    });
    assert_eq!(stays.params["managed"], json!("Flux"));
    harness.finish().await;
}

#[tokio::test]
async fn an_object_made_anew_between_the_read_and_the_deletion_stays() {
    let place = path("pod", "web");
    let (_, object) = made("pod", "web", json!({}));
    let fake = holding(&[(place.as_str(), object)], |seen, kept| {
        if seen.method == "DELETE" {
            let object = kept.get_mut(&seen.path).expect("the object");
            object["metadata"]["uid"] = json!("u-anew");
        }
        None
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;

    let ids = [row("pod", "web")];
    for _ in 0..2 {
        let answer = swept(&harness, &ids, true).await;
        assert_eq!(answer["deleted"], json!(0));
        assert_eq!(fates(&answer), [("replaced", "kube.object.error.replaced")]);
    }
    let sent = writes(&fake);
    assert_eq!(sent.len(), 1, "the second reading already tells: {sent:?}");
    assert_eq!(sent[0].body["preconditions"], json!({ "uid": "u-web" }));
    harness.finish().await;
}

#[tokio::test]
async fn a_conflict_is_told_by_what_the_cluster_holds_after_it() {
    let harness = seeded().await;
    let (place, object) = made("config_map", "one", json!({}));
    let ids = [row("config_map", "one")];
    let refusal = "kube.workload.error.refused";
    for (after, fate, error, events) in [
        ("kept", "refused", refusal, 0),
        ("replaced", "replaced", "kube.object.error.replaced", 1),
        ("gone", "gone", "kube.object.error.gone", 1),
        ("unreadable", "refused", refusal, 0),
    ] {
        let fake = holding(&[(place.as_str(), object.clone())], move |seen, kept| {
            if seen.method != "DELETE" {
                return None;
            }
            match after {
                "replaced" => {
                    let object = kept.get_mut(&seen.path).expect("the object");
                    object["metadata"]["uid"] = json!("u-anew");
                }
                "gone" => drop(kept.remove(&seen.path)),
                "unreadable" => drop(kept.insert(seen.path.clone(), json!({}))),
                _ => {}
            }
            Some(Answer::Json(409, json!({ "message": WORDS })))
        });
        attach(&harness, &fake, "work", HERE).await;
        let before = announced(&harness).await.len();
        let answer = swept(&harness, &ids, false).await;
        assert_eq!(answer["deleted"], json!(0));
        assert_eq!(fates(&answer), [(fate, error)], "{after}");
        let reason = answer["results"][0]["reason"].as_str().expect("a reason");
        assert_eq!(reason.contains(WORDS), fate == "refused", "{reason}");
        assert_eq!(writes(&fake).len(), 1, "{after}: it is not repeated");
        assert_eq!(announced(&harness).await.len() - before, events, "{after}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_words_of_a_refusal_are_for_the_person_and_the_audit_holds_its_code() {
    let harness = seeded().await;
    let id = address("config_map", "guarded");
    for status in [400, 409, 422] {
        let fake = cluster(&[made("config_map", "guarded", json!({}))], move |seen| {
            (seen.method == "DELETE").then(|| Answer::Json(status, json!({ "message": WORDS })))
        });
        attach(&harness, &fake, "work", HERE).await;
        let answer = swept(&harness, &[row("config_map", "guarded")], false).await;
        assert_eq!(
            fates(&answer),
            [("refused", "kube.workload.error.refused")],
            "{status}"
        );
        let reason = answer["results"][0]["reason"].as_str().expect("a reason");
        assert!(reason.contains(WORDS), "{reason}");
        let told = told(&id, |event| event.params["status"] == json!(status));
        assert!(
            matches!(&told.outcome, AuditOutcome::Failed { error } if error.key == "kube.workload.error.refused")
        );
        assert!(!format!("{told:?}").contains(WORDS), "{told:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_key_closed_to_argo_cd_is_a_doubt_only_where_argo_cd_is_served() {
    let harness = seeded().await;
    for (plurals, fate) in [
        (["rollouts", "workflows"], ("deleted", "")),
        (
            ["applications", "rollouts"],
            ("unsent", "kube.object.error.source"),
        ),
    ] {
        let objects = [made("config_map", "one", json!({}))];
        let fake = cluster(&objects, move |seen| match seen.path.as_str() {
            APPLICATIONS => Some(Answer::Json(403, json!({ "message": "not for you" }))),
            GROUPS => {
                let items = [group("argoproj.io", "Current", &plurals)];
                let kinds = json!({ "kind": "APIGroupDiscoveryList", "items": items });
                Some(Answer::Json(200, kinds))
            }
            _ => None,
        });
        attach(&harness, &fake, "work", EVERYWHERE).await;

        let id = json!({ "id": address("config_map", "one") });
        let page = harness.call(Who::Admin, "kube.object.get", id).await;
        assert_eq!(
            data(&page)["actions"]["delete"]["allowed"],
            json!(fate.0 == "deleted"),
            "{plurals:?}"
        );
        let answer = swept(&harness, &[row("config_map", "one")], true).await;
        assert_eq!(fates(&answer), [fate], "{plurals:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_object_of_flux_or_argo_cd_is_deleted_only_with_consent() {
    let tracked = json!({ "annotations": {
        "argocd.argoproj.io/tracking-id": "shop:/ConfigMap:shop/tracked" } });
    let labelled = || json!({ "labels": { "app.kubernetes.io/instance": "shop" } });
    let objects = [
        made("config_map", "applied", flux()),
        made("config_map", "tracked", tracked),
        made("config_map", "listed", json!({})),
        made("config_map", "free", labelled()),
    ];
    let applications = |seen: &Seen| {
        let item = json!({
            "metadata": { "name": "shop", "namespace": "argocd" },
            "spec": { "destination": { "name": "in-cluster" } },
            "status": { "resources": [{ "kind": "ConfigMap", "namespace": "shop", "name": "listed" }] },
        });
        (seen.path == APPLICATIONS).then(|| Answer::Json(200, json!({ "items": [item] })))
    };
    let fake = cluster(&objects, applications);
    let harness = seeded().await;
    attach(&harness, &fake, "work", EVERYWHERE).await;
    let ids = ["applied", "tracked", "listed", "free"].map(|name| row("config_map", name));

    let asked = harness
        .call(Who::Admin, PREVIEW, json!({ "ids": ids }))
        .await;
    let shown = data(&asked);
    let items = |shown: &Value| -> Vec<bool> {
        let items = shown["items"].as_array().expect("the items");
        let is_marked = |item: &Value| item.as_str().is_some_and(|item| item.contains("CD ("));
        items.iter().map(is_marked).collect()
    };
    assert_eq!(shown["title"], json!("Delete 4 objects?"));
    assert_eq!(shown["banner_status"], json!("warning"));
    assert_eq!(shown["option"]["param"], json!("managed"));
    assert_eq!(
        items(&shown["option"]["content"]),
        [false, true, true, false]
    );
    assert_eq!(shown["items"].as_array().map(Vec::len), Some(4));
    let asked = harness
        .call(Who::Admin, PREVIEW, json!({ "ids": ids[3..] }))
        .await;
    assert_eq!(data(&asked)["title"], json!("Delete free?"));
    assert_eq!(data(&asked)["option"], Value::Null);
    assert!(writes(&fake).is_empty(), "a preview deletes nothing");

    let stays = ("managed", "kube.object.error.managed");
    let answer = swept(&harness, &ids, false).await;
    assert_eq!(fates(&answer), [stays, stays, stays, ("deleted", "")]);
    let answer = swept(&harness, &ids[..3], true).await;
    assert_eq!(fates(&answer), [("deleted", ""); 3]);

    let fake = cluster(&objects, |seen| {
        (seen.path == APPLICATIONS).then(|| Answer::Json(403, json!({ "message": "not for you" })))
    });
    attach(&harness, &fake, "work", HERE).await;
    let answer = swept(&harness, &ids[3..], true).await;
    assert_eq!(fates(&answer), [("unsent", "kube.object.error.source")]);
    assert!(writes(&fake).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn what_may_not_be_deleted_is_refused_before_the_cluster_is_asked() {
    let fake = cluster(&[made("config_map", "one", json!({}))], |_| None);
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let id = row("config_map", "one");

    let many: Vec<String> = (0..51)
        .map(|number| row("config_map", &format!("map-{number}")))
        .collect();
    for ids in [json!(many), json!([])] {
        for function in [DELETE, PREVIEW] {
            let reply = harness
                .call(Who::Admin, function, json!({ "ids": ids }))
                .await;
            assert_eq!(refusal(&reply).code, ErrorCode::Validation, "{function}");
        }
    }
    for (other, expected) in [
        (row("secret", "key"), "kube.workload.error.kind"),
        (row("deployment", "web"), "kube.workload.error.kind"),
        (address("config_map", "one"), "kube.object.error.address"),
    ] {
        for function in [DELETE, PREVIEW] {
            let params = json!({ "ids": [id, other] });
            let reply = harness.call(Who::Admin, function, params).await;
            assert_eq!(key(&reply), expected, "{function} {other}");
        }
    }

    let params = json!({ "ids": [id] });
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let reply = harness
        .call_as_principal(&reader, DELETE, params.clone())
        .await;
    assert_eq!(key(&reply), "keel.error.token_read_only");
    for (access, namespaces, expected) in [
        ("view", HERE, "kube.workload.error.view_only"),
        ("work", "[\"blog\"]", "kube.workload.error.namespace"),
    ] {
        attach(&harness, &fake, access, namespaces).await;
        for function in [DELETE, PREVIEW] {
            let reply = harness.call(Who::Admin, function, params.clone()).await;
            assert_eq!(key(&reply), expected, "{function}");
        }
        told(
            &address("config_map", "one"),
            |event| matches!(&event.outcome, AuditOutcome::Failed { error } if error.key == expected),
        );
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    for function in [DELETE, PREVIEW] {
        let reply = harness.call(Who::Reseller, function, json!({})).await;
        assert_eq!(key(&reply), "keel.error.level", "{function}");
        let known = harness.registry().function(function).expect("a function");
        let permission = known.def().access().permission.as_deref();
        assert_eq!(permission, Some("kube.object.delete"), "{function}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_right_to_delete_the_cluster_does_not_give_is_told_before_the_confirmation() {
    let objects = [
        made("config_map", "one", json!({})),
        made("config_map", "two", json!({})),
        made("ingress", "four", json!({})),
        made("pod", "mine", json!({})),
        made("pod", "other", json!({})),
    ];
    let fake = cluster(&objects, |seen| {
        let asked = &seen.body["spec"]["resourceAttributes"];
        if seen.path == REVIEWS {
            let is_delete = asked["verb"] == "delete" && asked["namespace"] == "shop";
            let is_named = asked["resource"] == "pods" && asked["name"] == "mine";
            let is_given = asked["resource"] == "configmaps" || is_named;
            return Some(reviewed(is_delete && is_given));
        }
        let text = "User \"keel\" cannot delete resource \"ingresses\" in API group";
        (seen.method == "DELETE").then(|| Answer::Json(403, json!({ "message": text })))
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", HERE).await;
    let ids = [
        row("config_map", "one"),
        row("config_map", "two"),
        row("ingress", "four"),
    ];
    let preview = async |ids: &[String]| {
        let params = json!({ "ids": ids });
        harness.call(Who::Admin, PREVIEW, params).await
    };
    let shown = preview(&ids[..2]).await;
    assert_eq!(data(&shown)["title"], json!("Delete 2 objects?"));
    let reviews = fake
        .seen()
        .iter()
        .filter(|seen| seen.path == REVIEWS)
        .count();
    assert_eq!(reviews, 1, "one kind in one namespace is asked once");
    let pods = [row("pod", "mine"), row("pod", "other")];
    let named = preview(&pods[..1]).await;
    assert_eq!(data(&named)["title"], json!("Delete mine?"));
    assert_eq!(key(&preview(&pods).await), "kube.object.action.foreign");
    for (own, expected) in [
        (false, "kube.object.action.foreign"),
        (true, "kube.object.action.waiting"),
    ] {
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET own_account = {own}"),
        )
        .await;
        assert_eq!(key(&preview(&ids).await), expected);
        let answer = swept(&harness, &ids[2..], true).await;
        assert_eq!(fates(&answer), [("refused", expected)]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_lost_answer_is_not_a_refusal_and_the_list_is_read_anew() {
    let fake = cluster(&[made("config_map", "one", json!({}))], |seen| {
        match (seen.method.as_str(), seen.path.as_str()) {
            ("DELETE", _) => Some(Answer::Torn),
            (_, LIST) => Some(Answer::Json(
                200,
                json!({ "kind": "Table", "metadata": { "continue": "" }, "rows": [],
                        "columnDefinitions": [{ "name": "Name" }, { "name": "Data" }] }),
            )),
            _ => None,
        }
    });
    let harness = seeded().await;
    attach(&harness, &fake, "work", EVERYWHERE).await;
    let read = async || {
        let params = json!({ "scope": { "cluster": PRODUCTION } });
        data(
            &harness
                .call(Who::Admin, "kube.config_map.list", params)
                .await,
        );
        fake.seen().iter().filter(|seen| seen.path == LIST).count()
    };
    assert_eq!((read().await, read().await), (1, 1));

    let answer = swept(&harness, &[row("config_map", "one")], false).await;
    assert_eq!(answer["deleted"], json!(0));
    assert_eq!(fates(&answer), [("lost", "kube.workload.error.lost")]);
    assert_eq!(writes(&fake).len(), 1, "it is not repeated");
    assert_eq!(read().await, 2);
    harness.finish().await;
}
