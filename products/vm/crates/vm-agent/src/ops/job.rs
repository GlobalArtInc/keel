use std::net::IpAddr;

use keel::prelude::*;

use super::CLASS;
use super::image::{ANSWER, ONE_AT_A_TIME};
use super::seed::Hidden;
use crate::Parts;
use crate::images::digest::PATTERN;
use crate::images::{ImageFormat, Later, Wanted, WorkState, Works, WorksFound};
use crate::ledger::Ledger;
use crate::names::{JOB_CANCEL, JOB_LIST, JOB_START, JOB_STATUS};
use crate::policy::NodePolicy;

const ADDRESSES_LIMIT: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct JobStartArgs {
    pub operation: Id,
    pub job: ImageJob,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ImageJob {
    ImageFetch {
        storage: String,
        url: Hidden,
        #[schemars(length(min = 1, max = ADDRESSES_LIMIT))]
        addresses: Vec<IpAddr>,
        #[schemars(pattern(PATTERN))]
        digest: String,
        format: ImageFormat,
    },
    ImageDigest {
        work: Id,
    },
    ImageInspect {
        work: Id,
    },
    ImageConvert {
        work: Id,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct JobStatusArgs {
    pub work: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct JobCancelArgs {
    pub operation: Id,
    pub work: Id,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct JobListArgs {}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let [starting, asking, cancelling, listing] = [(); 4].map(|()| parts.clone());
    vec![
        AgentOp::on_object::<JobStartArgs, ()>(
            JOB_START,
            |_| ONE_AT_A_TIME.to_owned(),
            move |scope, args| start(&starting, scope, &args),
        )
        .policy(CLASS)
        .answers_within(ANSWER),
        AgentOp::read::<JobStatusArgs, WorkState>(JOB_STATUS, move |scope, args| {
            let policy = NodePolicy::of(scope)?;
            Works::of(&asking, &policy, scope.jobs()).state(args.work)
        })
        .policy(CLASS)
        .answers_within(ANSWER),
        AgentOp::on_object::<JobCancelArgs, ()>(
            JOB_CANCEL,
            |_| ONE_AT_A_TIME.to_owned(),
            move |scope, args| cancel(&cancelling, scope, &args),
        )
        .policy(CLASS)
        .answers_within(ANSWER),
        AgentOp::read::<JobListArgs, WorksFound>(JOB_LIST, move |scope, _| {
            let policy = NodePolicy::of(scope)?;
            Works::of(&listing, &policy, scope.jobs()).list()
        })
        .policy(CLASS)
        .answers_within(ANSWER),
    ]
}

fn start(parts: &Parts, scope: &dyn AgentScope, args: &JobStartArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let works = Works::of(parts, &policy, scope.jobs());
    let id = args.operation;
    Ledger::of(&policy, &parts.at_work).once(id, JOB_START, args, || match &args.job {
        ImageJob::ImageFetch {
            storage,
            url,
            addresses,
            digest,
            format,
        } => works.fetch(
            id,
            &Wanted {
                storage,
                url: url.expose(),
                addresses,
                digest,
                format: *format,
            },
        ),
        ImageJob::ImageDigest { work } => works.follow(*work, Later::Digest),
        ImageJob::ImageInspect { work } => works.follow(*work, Later::Inspect),
        ImageJob::ImageConvert { work } => works.follow(*work, Later::Convert),
    })
}

fn cancel(parts: &Parts, scope: &dyn AgentScope, args: &JobCancelArgs) -> Result<(), AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let works = Works::of(parts, &policy, scope.jobs());
    Ledger::of(&policy, &parts.at_work)
        .once(args.operation, JOB_CANCEL, args, || works.cancel(args.work))
}
