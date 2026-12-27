use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_kube_client::status::PodStatus;
use keel_kube_client::{Capacity, Client, Error, NodeStatus, Object, ServicePod};

use crate::node_list::{decimal, gib};
use crate::object_facts::{FactView, joined, parts, status_of, text, word};
use crate::object_page::Placed;
use crate::object_place::ObjectAddress;
use crate::pod_list::states;

const CORE: &str = "kube.workload.view.spec.core";
const CORES: &str = "kube.workload.view.spec.cores";

pub(crate) fn facts(object: &Object, texts: &dyn Texts, lang: &str) -> Vec<FactView> {
    let (value, status) = (object.value(), status_of(object));
    let state = format!("kube.node.status.{}", NodeStatus::of(object).key());
    let state = texts.text(lang, &state, &json!({})).unwrap_or(state);
    let Capacity { cpu, memory, pods } = Capacity::of(object);
    let taints: Vec<String> = parts(value, "/spec/taints").filter_map(taint).collect();
    [
        Some(FactView::new("kube.node.fact.status", state)),
        word(status, "/nodeInfo/osImage").map(|os| FactView::new("kube.node.fact.os", os)),
        word(status, "/nodeInfo/kernelVersion")
            .map(|kernel| FactView::new("kube.node.fact.kernel", kernel)),
        word(status, "/nodeInfo/containerRuntimeVersion")
            .map(|runtime| FactView::new("kube.node.fact.runtime", runtime)),
        word(status, "/nodeInfo/architecture")
            .map(|kind| FactView::new("kube.node.fact.architecture", kind)),
        cpu.map(|cores| {
            let is_whole = cores.fract() == 0.0;
            let unit = if cores > 1.0 { CORES } else { CORE };
            let value = decimal(cores, if is_whole { 0 } else { 2 }, texts, lang);
            let told = texts.text(lang, unit, &json!({ "value": &value }));
            FactView::new("kube.node.fact.cpu", told.unwrap_or(value))
        }),
        memory.map(|bytes| FactView::new("kube.node.fact.memory", gib(bytes as f64, texts, lang))),
        pods.map(|pods| FactView::new("kube.node.fact.pods", pods.to_string())),
        joined(taints.iter().map(String::as_str))
            .map(|taints| FactView::mono("kube.node.fact.taints", taints)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn taint(taint: &Value) -> Option<String> {
    let key = text(taint, "/key")?;
    let value = text(taint, "/value").map_or_else(String::new, |value| format!("={value}"));
    let effect = text(taint, "/effect").map_or_else(String::new, |effect| format!(":{effect}"));
    Some(format!("{key}{value}{effect}"))
}

pub(crate) async fn pods(client: &Client, address: &ObjectAddress) -> Result<Vec<Placed>, Error> {
    let table = client.node_pods(&address.name).await?;
    let states = states(&table);
    Ok(table
        .rows
        .into_iter()
        .zip(states)
        .filter(|(_, state)| *state != Some(PodStatus::Finished))
        .map(|(pod, state)| {
            let ready = state == Some(PodStatus::Running);
            let shown = ServicePod {
                name: pod.name,
                ready,
                node: Some(address.name.to_string()),
            };
            Placed {
                namespace: pod.namespace,
                pod: shown,
                created_at: pod.created_at,
            }
        })
        .collect())
}
