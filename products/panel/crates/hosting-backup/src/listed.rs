use std::collections::BTreeSet;
use std::slice;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;

use crate::away::SOURCE;
use crate::plan::storages_of;
use crate::seat::{Attempt, Kept, Passage, Remedy, Seat, Voice, WHEN};
use crate::{SITE_ICON, STATE_ACTIVE, STATE_ERROR, backup, names};

pub(crate) const SCOPE_SITE: &str = "site";
const HEADING: &str = "hosting.backup.list.heading";
const ONLY_HERE: &str = "hosting.backup.list.only_here";
const ONLY_HERE_MANY: &str = "hosting.backup.list.only_here_many";
const SEND_BY_HAND: &str = "hosting.backup.list.send_by_hand";
const VOLUMES_TITLE: &str = "hosting.backup.list.volumes";
const BESIDE: &str = "hosting.backup.list.beside";
pub(crate) const IN_VOLUMES: &str = "hosting.backup.reason.volumes";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupStage",
    rename_all = "lowercase"
)]
pub(crate) enum Stage {
    Pending,
    Failed,
    Unsent,
    Waiting,
    Sending,
    Incomplete,
    Ready,
}

pub(crate) const STAGE_TONES: [(&str, Tone); 7] = [
    (Stage::Pending.as_str(), Tone::Info),
    (Stage::Failed.as_str(), Tone::Danger),
    (Stage::Unsent.as_str(), Tone::Warning),
    (Stage::Waiting.as_str(), Tone::Warning),
    (Stage::Sending.as_str(), Tone::Info),
    (Stage::Incomplete.as_str(), Tone::Warning),
    (Stage::Ready.as_str(), Tone::Success),
];

impl Stage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Unsent => "unsent",
            Self::Waiting => "waiting",
            Self::Sending => "sending",
            Self::Incomplete => "incomplete",
            Self::Ready => "ready",
        }
    }

    pub(crate) fn of(seat: Seat<'_>) -> Self {
        match seat.attempt.state.as_str() {
            STATE_ERROR => Self::Failed,
            _ if !seat.attempt.is_made() => Self::Pending,
            _ => match seat.passage() {
                Some(Passage::Failed) => Self::Unsent,
                Some(Passage::Waiting) => Self::Waiting,
                Some(Passage::Queued | Passage::Sending) => Self::Sending,
                None if seat.is_incomplete() => Self::Incomplete,
                None => Self::Ready,
            },
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRow",
    rename_all = "camelCase"
)]
pub(crate) struct Listed {
    #[serde(flatten)]
    row: backup::Model,
    stage: Stage,
    places: Vec<String>,
    sending: Option<Passage>,
    reason: Option<String>,
    sendable: bool,
    available: bool,
    icon: &'static str,
}

struct Shown {
    domain: Option<String>,
    is_forwarding: bool,
    partial_root: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Listing {
    ByDate,
    OfASite,
}

impl Listing {
    async fn shown(call: &Call<ListQuery>, site: &str, rows: &[backup::Model]) -> Result<Shown> {
        let sites = call.require::<dyn Sites>()?;
        let standing = sites
            .standing_in(call.db(), call.account_scope())
            .await?
            .into_iter()
            .find(|standing| standing.id == site);
        let is_forwarding = match &standing {
            Some(seen) => !sites
                .forwarding(call.db(), slice::from_ref(&seen.id))
                .await?
                .is_empty(),
            None => false,
        };
        let partial_root = match &standing {
            Some(seen) => sites
                .roots(call.db(), slice::from_ref(&seen.id))
                .await?
                .remove(&seen.id)
                .filter(|root| names::has_folders_beside(root, &seen.domain)),
            None => None,
        };
        let domain = standing
            .map(|standing| standing.domain)
            .or_else(|| rows.first().map(|row| row.domain.clone()));
        Ok(Shown {
            domain,
            is_forwarding,
            partial_root,
        })
    }

    fn beside(voice: &Voice, root: &str, notice: Option<Notice>) -> Notice {
        let told = voice.say(BESIDE, json!({ "root": root }));
        let Some(notice) = notice else {
            return Notice::new(told).tone(NoticeTone::Warning);
        };
        let text = match &notice.text {
            Some(text) => format!("{}. {told}", text.trim_end_matches('.')),
            None => told,
        };
        notice.text(text)
    }

    fn without_volumes(voice: &Voice) -> Notice {
        Notice::new(voice.say(VOLUMES_TITLE, Value::Null))
            .tone(NoticeTone::Warning)
            .text(voice.say(IN_VOLUMES, Value::Null))
    }

    async fn only_here(
        call: &Call<ListQuery>,
        voice: &Voice,
        site: &str,
        is_sent: bool,
        is_forwarding: bool,
    ) -> Result<Option<Notice>> {
        let newest_first = call
            .account_scope()
            .apply(backup::Entity::find())
            .select_only()
            .columns(Attempt::COLUMNS)
            .filter(backup::Column::SiteId.eq(site))
            .filter(backup::Column::State.eq(STATE_ACTIVE))
            .filter(backup::Column::Local.eq(true))
            .order_by_desc(backup::Column::CreatedAt)
            .order_by_desc(backup::Column::Id)
            .into_model::<Attempt>()
            .all(call.db())
            .await?;
        let ids: Vec<String> = newest_first.iter().map(|one| one.id.clone()).collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(call.db(), copies.as_ref(), SOURCE, &ids).await?;
        let left: Vec<(Seat<'_>, Passage)> = newest_first
            .iter()
            .map(|one| kept.seat(one).when_meant(is_sent))
            .filter(|seat| seat.is_only_here())
            .filter_map(|seat| Some((seat, seat.passage()?)))
            .collect();
        let worst = left
            .iter()
            .find(|(_, passage)| *passage == Passage::Failed)
            .or_else(|| left.first());
        let Some((worst, passage)) = worst else {
            return Ok(None);
        };
        let title = if left.len() == 1 {
            let at = worst.attempt.created_at.with_timezone(&call.tz());
            voice.say(ONLY_HERE, json!({ "date": at.format(WHEN).to_string() }))
        } else {
            voice.say(ONLY_HERE_MANY, json!({ "count": left.len() }))
        };
        let is_up_to_the_reader = *passage == Passage::Failed && voice.is_of_an_administrator();
        let why = voice.reason(*worst).map(|why| {
            if is_up_to_the_reader {
                voice.say(SEND_BY_HAND, json!({ "why": why }))
            } else {
                why
            }
        });
        let volumes = is_forwarding.then(|| voice.say(IN_VOLUMES, Value::Null));
        let text = match (why, volumes) {
            (Some(why), Some(volumes)) => Some(format!("{}. {volumes}", why.trim_end_matches('.'))),
            (why, volumes) => why.or(volumes),
        };
        let notice = Notice::new(title).tone(NoticeTone::Warning);
        Ok(Some(match text {
            Some(text) => notice.text(text),
            None => notice,
        }))
    }
}

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let site = match self {
            Self::ByDate => None,
            Self::OfASite => Some(
                call.params()
                    .scope
                    .get(SCOPE_SITE)
                    .and_then(Value::as_str)
                    .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?,
            ),
        };
        let mut select = call.account_scope().apply(backup::Entity::find());
        if let Some(site) = site {
            select = select.filter(backup::Column::SiteId.eq(site));
        }
        let page = fetch_page(select, call, spec).await?;
        let voice = Voice::of(call).await?;
        let sites: BTreeSet<&str> = page
            .data
            .iter()
            .map(|row| row.site_id.as_str())
            .chain(site)
            .collect();
        let sent = storages_of(call.db(), &sites).await?;
        let (heading, notice) = match site {
            Some(site) => {
                let Shown {
                    domain,
                    is_forwarding,
                    partial_root,
                } = Self::shown(call, site, &page.data).await?;
                let is_sent = sent.contains_key(site);
                let notice = Self::only_here(call, &voice, site, is_sent, is_forwarding)
                    .await?
                    .or_else(|| is_forwarding.then(|| Self::without_volumes(&voice)));
                let notice = match partial_root {
                    Some(root) => Some(Self::beside(&voice, &root, notice)),
                    None => notice,
                };
                (
                    domain.map(|domain| voice.say(HEADING, json!({ "domain": domain }))),
                    notice.map(Box::new),
                )
            }
            None => (page.heading, page.notice),
        };
        let ids: Vec<String> = page.data.iter().map(|row| row.id.clone()).collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(call.db(), copies.as_ref(), SOURCE, &ids).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let attempt = Attempt::of(&row);
                let is_sent = sent.contains_key(&row.site_id);
                let seat = kept.seat(&attempt).when_meant(is_sent);
                Listed {
                    stage: Stage::of(seat),
                    places: voice.places(seat),
                    sending: seat.passage(),
                    reason: voice.reason(seat),
                    sendable: seat.remedy().is_some_and(|remedy| {
                        !seat.is_archive_gone() && (remedy == Remedy::Hurry || is_sent)
                    }),
                    available: seat.is_available(),
                    icon: SITE_ICON,
                    row,
                }
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading,
            notes: page.notes,
            footer: page.footer,
            notice,
            columns: page.columns,
        })
    }
}
