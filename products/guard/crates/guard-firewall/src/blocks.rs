use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_agent::{
    AllowedRow, Arrival, Blocks, BlocksLook, BlocksState, Refused, Source, TurnOn, Unready, WayIn,
};
use keel_guard_rules::blocks::{Block, Service, Settings, allowed_network, allowed_note};
use keel_guard_rules::refusal::Refusal;

use crate::ID;
use crate::ops::{Asked, Given, Nothing, answer, done, manages, read, step, told};
use crate::policy::{Firewall, Policy};
use crate::told::Told;

const LOOK: &str = "guard.blocks.look";
const LIST: &str = "guard.blocks.list";
const ALLOWED: &str = "guard.blocks.allowed";
const ON: &str = "guard.blocks.on";
const OFF: &str = "guard.blocks.off";
const TUNE: &str = "guard.blocks.tune";
const UNBLOCK: &str = "guard.blocks.unblock";
const ALLOW: &str = "guard.blocks.allow";
const DISALLOW: &str = "guard.blocks.disallow";
const OBJECT: &str = "blocks";
const ONE: &str = "blocks.one";
const TEND: &str = "guard.blocks.tend";
const PERIOD: Duration = Duration::from_secs(30);
const PAGE: usize = 200;

pub(crate) type Protection = fn() -> Blocks;

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Page {
    #[serde(default)]
    search: String,
    from: usize,
    size: usize,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Wanted {
    #[serde(default)]
    arrival: Option<Arrival>,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    settings: Option<Settings>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Tuned {
    settings: Settings,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct One {
    service: Service,
    network: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Noted {
    network: String,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Named {
    network: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Seen {
    pub(crate) state: BlocksState,
    pub(crate) is_on: bool,
    pub(crate) is_installed: bool,
    pub(crate) is_manageable: bool,
    pub(crate) policy: Option<Told>,
    pub(crate) files: Vec<String>,
    pub(crate) services: Vec<Service>,
    pub(crate) unready: Vec<Unready>,
    pub(crate) settings: Settings,
    pub(crate) way: WayIn,
    pub(crate) blocked: usize,
    pub(crate) watch: Option<Watched>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Row {
    pub(crate) service: Service,
    pub(crate) network: IpNet,
    pub(crate) left: u32,
    pub(crate) attempts: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Rows {
    pub(crate) total: usize,
    pub(crate) rows: Vec<Row>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Free {
    pub(crate) network: IpNet,
    pub(crate) note: String,
    pub(crate) source: Source,
    pub(crate) is_yours: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Watched {
    pub(crate) ago: u64,
    pub(crate) problems: Vec<Told>,
}

#[derive(Default)]
pub(crate) struct Watch(Mutex<Option<(Instant, Vec<Told>)>>);

impl Watch {
    fn last(&self) -> Option<Watched> {
        let last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        last.as_ref().map(|(at, problems)| Watched {
            ago: at.elapsed().as_secs(),
            problems: problems.clone(),
        })
    }

    fn remember(&self, problems: Vec<Told>) {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if last.as_ref().is_none_or(|(_, known)| *known != problems) {
            for Told { key, params } in &problems {
                tracing::warn!(key, %params, "the watch over the protection from guessing finds a problem");
            }
        }
        *last = Some((Instant::now(), problems));
    }
}

impl From<Block> for Row {
    fn from(block: Block) -> Self {
        Self {
            service: block.service,
            network: block.network,
            left: block.left,
            attempts: block.attempts,
        }
    }
}

impl From<AllowedRow> for Free {
    fn from(row: AllowedRow) -> Self {
        Self {
            network: row.network,
            note: row.note,
            source: row.source,
            is_yours: row.is_yours,
        }
    }
}

impl Seen {
    fn new(look: BlocksLook, scope: &dyn AgentScope, watch: Option<Watched>) -> Self {
        let policy = Policy::parse(scope.policy());
        Self {
            state: look.state,
            is_on: look.is_on,
            is_installed: look.is_installed,
            is_manageable: policy
                .as_ref()
                .is_ok_and(|policy| policy.firewall == Firewall::Manage),
            policy: policy.as_ref().err().map(Told::from),
            files: look.files,
            services: look.services,
            unready: look.unready,
            settings: look.settings,
            way: look.way,
            blocked: look.blocked,
            watch,
        }
    }
}

fn network(text: &str) -> Result<IpNet, AgentOpError> {
    allowed_network(text).map_err(refused)
}

fn refused(refusal: Refusal) -> AgentOpError {
    told(&Refused::from(refusal))
}

pub(crate) fn all(blocks: Protection, watch: &Arc<Watch>) -> Vec<AgentOp> {
    let watch = Arc::clone(watch);
    vec![
        AgentOp::read::<Given<Asked>, Value>(LOOK, move |scope, Given(asked)| {
            let look = blocks().look(asked.arrival);
            let look = look.map_err(|refused| told(&refused))?;
            answer(&Seen::new(look, scope, watch.last()))
        }),
        AgentOp::read::<Given<Page>, Value>(LIST, move |_, Given(page)| {
            let listed = blocks().list(&page.search, page.from, page.size.min(PAGE));
            done(listed.map(|listed| Rows {
                total: listed.total,
                rows: listed.rows.into_iter().map(Row::from).collect(),
            }))
        }),
        AgentOp::read::<Given<Asked>, Value>(ALLOWED, move |_, Given(asked)| {
            let rows = blocks().allowed(asked.arrival);
            done(rows.map(|rows| rows.into_iter().map(Free::from).collect::<Vec<_>>()))
        }),
        step(ON, OBJECT, manages, move |policy, wanted: &Wanted| {
            let allow = wanted.allow.iter().map(|text| network(text));
            done(blocks().on(TurnOn {
                arrival: wanted.arrival,
                allow: allow.collect::<Result<_, _>>()?,
                settings: wanted.settings,
                always_from: policy.always_from,
            }))
        }),
        step(OFF, OBJECT, read, move |_, _: &Nothing| {
            done(blocks().off())
        }),
        step(TUNE, OBJECT, manages, move |_, tuned: &Tuned| {
            done(blocks().tune(tuned.settings))
        }),
        step(UNBLOCK, ONE, manages, move |_, one: &One| {
            done(blocks().unblock(one.service, network(&one.network)?))
        }),
        step(ALLOW, OBJECT, manages, move |_, noted: &Noted| {
            let note = allowed_note(&noted.note).map_err(refused)?;
            done(blocks().allow(network(&noted.network)?, note))
        }),
        step(DISALLOW, OBJECT, manages, move |_, named: &Named| {
            done(blocks().disallow(network(&named.network)?))
        }),
    ]
    .into_iter()
    .map(|op| op.policy(ID))
    .collect()
}

pub(crate) fn tend(blocks: Protection, watch: Arc<Watch>) -> AgentDuty {
    AgentDuty::every(ID, TEND, PERIOD, move |agent| {
        let policy = Policy::parse(agent.scope().policy());
        let unread = policy.as_ref().err().map(Told::from);
        let tended = blocks().tend(policy.ok().map(|policy| policy.always_from));
        let problem = tended.err().map(|refused| Told::from(&refused));
        watch.remember(unread.into_iter().chain(problem).collect());
    })
    .policy(ID)
    .apart()
}
