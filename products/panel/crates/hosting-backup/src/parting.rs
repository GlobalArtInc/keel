use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_system::backup::api::Copies;

use crate::away::SOURCE;
use crate::seat::{Attempt, Kept, Seat, Voice, WHEN};
use crate::{MANAGE, backup};

pub(crate) const PREVIEW: &str = "hosting.backup.delete.preview";
const EVERYWHERE: &str = "everywhere";
const HERE: &str = "hosting.backup.deleting.here";
const HINT: &str = "hosting.backup.deleting.hint";
const ALL: &str = "hosting.backup.deleting.all";
const BOTH: Words = Words {
    plain: "hosting.backup.deleting.both",
    named: "hosting.backup.deleting.both_named",
};
const THERE: Words = Words {
    plain: "hosting.backup.deleting.there",
    named: "hosting.backup.deleting.there_named",
};
const ONLY_THERE: Words = Words {
    plain: "hosting.backup.deleting.only_there",
    named: "hosting.backup.deleting.only_there_named",
};
const OPTION: Words = Words {
    plain: "hosting.backup.deleting.option",
    named: "hosting.backup.deleting.option_named",
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

struct Words {
    plain: &'static str,
    named: &'static str,
}

impl Words {
    fn told(&self, voice: &Voice, copies: &Copied<'_>) -> String {
        let storages: Vec<&str> = copies.storages.iter().copied().collect();
        let key = if storages.is_empty() {
            self.plain
        } else {
            self.named
        };
        let params = json!({ "count": copies.count, "storage": storages.join(", ") });
        voice.say(key, params)
    }
}

#[derive(Default)]
struct Copied<'a> {
    count: usize,
    storages: BTreeSet<&'a str>,
}

impl<'a> Copied<'a> {
    fn add(&mut self, storages: impl Iterator<Item = &'a str>) {
        self.count += 1;
        self.storages.extend(storages);
    }

    fn with(&self, other: &Self) -> Self {
        Self {
            count: self.count + other.count,
            storages: self.storages.union(&other.storages).copied().collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Tally<'a> {
    here: usize,
    there: Copied<'a>,
    both: Copied<'a>,
}

impl<'a> Tally<'a> {
    pub(crate) fn add(&mut self, voice: &'a Voice, seat: Seat<'a>) {
        let names = seat
            .stored()
            .filter_map(move |copy| voice.name_of(&copy.storage_id));
        match (seat.attempt.local, seat.is_stored()) {
            (true, false) => self.here += 1,
            (true, true) => self.both.add(names),
            (false, _) => self.there.add(names),
        }
    }
}

pub(crate) fn previewed(voice: &Voice, tally: &Tally<'_>, items: Vec<String>) -> ConfirmPreview {
    let Tally { here, there, both } = tally;
    let stored = both.with(there);
    let is_only_there = here + both.count == 0;
    let mut lines = Vec::new();
    if *here > 0 {
        lines.push(voice.say(HERE, json!({ "count": here })));
    }
    if both.count > 0 {
        lines.push(BOTH.told(voice, both));
    }
    if there.count > 0 {
        let words = if is_only_there { ONLY_THERE } else { THERE };
        lines.push(words.told(voice, there));
    }
    let option = (stored.count > 0).then(|| ConfirmOption {
        param: EVERYWHERE.to_owned(),
        label: OPTION.told(voice, &stored),
        hint: Some(voice.say(HINT, Value::Null)),
        always: is_only_there,
        content: ConfirmContent {
            text: Some(voice.say(ALL, json!({ "count": here + stored.count }))),
            items: items.clone(),
            ..ConfirmContent::default()
        },
    });
    ConfirmPreview {
        text: Some(lines.join(" ")),
        items,
        option,
        ..ConfirmPreview::default()
    }
}

pub(crate) fn dated(label: &str, created_at: DateTime<Utc>, tz: Tz) -> String {
    let at = created_at.with_timezone(&tz).format(WHEN);
    format!("{label}, {at}")
}

pub(crate) fn preview() -> FunctionDef {
    function::<Batch, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<backup::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let db = call.db();
            let rows = backup::Entity::find()
                .filter(backup::Column::Id.is_in(&ids))
                .order_by_asc(backup::Column::Domain)
                .order_by_desc(backup::Column::CreatedAt)
                .all(db)
                .await?;
            let copies = call.require::<dyn Copies>()?;
            let kept = Kept::of(db, copies.as_ref(), SOURCE, &ids).await?;
            let voice = Voice::of(&call).await?;
            let attempts: Vec<Attempt> = rows.iter().map(Attempt::of).collect();
            let mut tally = Tally::default();
            for attempt in &attempts {
                tally.add(&voice, kept.seat(attempt));
            }
            let tz = call.tz();
            let items = rows
                .iter()
                .map(|row| dated(&row.domain, row.created_at, tz))
                .collect();
            Ok(previewed(&voice, &tally, items))
        })
}
