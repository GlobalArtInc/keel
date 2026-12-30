use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keel::prelude::*;

use super::CLASS;
use crate::Parts;
use crate::fetch::{OwnAddresses, of_the_host};
use crate::images::digest::PATTERN;
use crate::images::{ImageInfo, ImagesFound, Works, discard, list};
use crate::ledger::Ledger;
use crate::names::{IMAGE_DROP, IMAGE_LIST, IMAGE_PUBLISH};
use crate::policy::NodePolicy;

pub(super) const ANSWER: Duration = Duration::from_secs(15);
pub(super) const ONE_AT_A_TIME: &str = "images/";
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Ports {
    pub own_addresses: OwnAddresses,
    pub authorities: Option<PathBuf>,
    pub patience: Duration,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            own_addresses: Arc::new(of_the_host),
            authorities: None,
            patience: PATIENCE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ImagePublishArgs {
    pub operation: Id,
    pub work: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ImageDropArgs {
    pub operation: Id,
    pub storage: String,
    #[schemars(pattern(PATTERN))]
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ImageListArgs {
    pub storage: String,
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [publishing, dropping] = [(); 2].map(|()| parts.clone());
    vec![
        AgentOp::on_object::<ImagePublishArgs, ImageInfo>(
            IMAGE_PUBLISH,
            |_| ONE_AT_A_TIME.to_owned(),
            move |scope, args| publish(&publishing, scope, &args),
        )
        .policy(CLASS)
        .answers_within(ANSWER),
        AgentOp::on_object::<ImageDropArgs, ()>(
            IMAGE_DROP,
            |_| ONE_AT_A_TIME.to_owned(),
            move |scope, args| drop_image(&dropping, scope, &args),
        )
        .policy(CLASS)
        .answers_within(ANSWER),
        AgentOp::read::<ImageListArgs, ImagesFound>(IMAGE_LIST, |scope, args| {
            list(&NodePolicy::of(scope)?, &args.storage)
        })
        .policy(CLASS)
        .answers_within(ANSWER),
    ]
}

fn publish(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &ImagePublishArgs,
) -> Result<ImageInfo, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let works = Works::of(parts, &policy, scope.jobs());
    Ledger::of(&policy, &parts.at_work).once(args.operation, IMAGE_PUBLISH, args, || {
        works.publish(args.work)
    })
}

fn drop_image(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: &ImageDropArgs,
) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    Ledger::of(&policy, &parts.at_work).once(args.operation, IMAGE_DROP, args, || {
        discard(&policy, &args.storage, &args.digest)
    })
}
