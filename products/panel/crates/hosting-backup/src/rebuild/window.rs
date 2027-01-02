use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Datelike, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::sea_orm::EntityTrait;
use keel::types::NoteTone;
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::Sites;

use super::list::said;
use super::plan::{NONE, Outlook, PHP, POSTGRES, Planned, TAKEN, plan};
use super::row::{Entity, Model};
use super::task::{NOTHING, is_taken, of_site};
use super::{AT_REST, homeless};
use crate::names;
use crate::seat::Voice;

pub(super) const PREVIEW: &str = "hosting.backup.rebuild.preview";
const TITLE: &str = "hosting.backup.rebuild.confirm.title";
const BANNER: &str = "hosting.backup.rebuild.confirm.banner";
const TEXT: &str = "hosting.backup.rebuild.confirm.text";
const ONLY_PARTIAL: &str = "hosting.backup.rebuild.confirm.only_partial";
const COPIES: &str = "hosting.backup.rebuild.confirm.copies";
const COPIES_OLD: &str = "hosting.backup.rebuild.confirm.copies_old";
const PARTLY: &str = "hosting.backup.rebuild.confirm.partly";
const PART_PHP: &str = "hosting.backup.rebuild.confirm.part_php";
const PART_POSTGRES: &str = "hosting.backup.rebuild.confirm.part_postgres";
const PART_OTHER: &str = "hosting.backup.rebuild.confirm.part_other";
const BARRED_TAKEN: &str = "hosting.backup.rebuild.confirm.taken";
const BARRED_NONE: &str = "hosting.backup.rebuild.confirm.none";
const BARRED_OTHER: &str = "hosting.backup.rebuild.confirm.barred";
const BARRED_REST: &str = "hosting.backup.rebuild.confirm.rest";
const BESIDE: &str = "hosting.backup.rebuild.confirm.beside";
const CERTIFICATES: &str = "hosting.backup.rebuild.confirm.certificates";
const SITE_TITLE: &str = "hosting.backup.rebuild.confirm.site_title";
const SITE_TEXT: &str = "hosting.backup.rebuild.confirm.site_text";
const SITE_DATABASES: &str = "hosting.backup.rebuild.confirm.site_databases";
const PAIR: &str = "hosting.backup.rebuild.confirm.pair";
pub(crate) const MORE: &str = "hosting.backup.rebuild.confirm.more";
const CAPTION: &str = "hosting.backup.rebuild.caption.partial";
const HELP: &str = "hosting.backup.rebuild.help.partial";
const PARAM: &str = "partial";
const DATE: &str = "hosting.backup.rebuild.confirm.date";
const MONTHS: [&str; 12] = [
    "hosting.backup.month.jan",
    "hosting.backup.month.feb",
    "hosting.backup.month.mar",
    "hosting.backup.month.apr",
    "hosting.backup.month.may",
    "hosting.backup.month.jun",
    "hosting.backup.month.jul",
    "hosting.backup.month.aug",
    "hosting.backup.month.sep",
    "hosting.backup.month.oct",
    "hosting.backup.month.nov",
    "hosting.backup.month.dec",
];
const BARRED_LINES: usize = 3;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Looked {
    site: Option<Id>,
}

fn named(voice: &Voice, names: &[&str]) -> String {
    match names {
        [first, second] => voice.say(PAIR, json!({ "first": first, "second": second })),
        [first, second, rest @ ..] => voice.say(
            MORE,
            json!({ "names": format!("{first}, {second}"), "count": rest.len() }),
        ),
        _ => names.join(", "),
    }
}

fn day(voice: &Voice, at: DateTime<Utc>, tz: Tz) -> String {
    let local = at.with_timezone(&tz);
    let month = voice.say(MONTHS[local.month0() as usize], Value::Null);
    voice.say(
        DATE,
        json!({ "day": local.day(), "month": month, "year": local.year().to_string() }),
    )
}

fn dates(voice: &Voice, coming: &[&Planned], tz: Tz) -> Option<String> {
    let made = || {
        coming
            .iter()
            .filter_map(|one| Some((one.copy.as_ref()?.created_at, one.name.as_str())))
    };
    let date = day(voice, made().map(|(at, _)| at).max()?, tz);
    let (oldest, site) = made().min()?;
    let old = day(voice, oldest, tz);
    Some(if old == date {
        voice.say(COPIES, json!({ "date": date }))
    } else {
        voice.say(
            COPIES_OLD,
            json!({ "date": date, "site": site, "old": old }),
        )
    })
}

fn partly(voice: &Voice, coming: &[&Planned]) -> Option<String> {
    let phrases: Vec<String> = coming
        .iter()
        .filter(|one| one.outlook == Outlook::Short)
        .filter_map(|one| {
            let why = one.reasons.first()?;
            let site = one.name.as_str();
            Some(match why.key {
                PHP => voice.say(
                    PART_PHP,
                    json!({ "site": site, "version": why.params()["version"] }),
                ),
                POSTGRES => voice.say(PART_POSTGRES, json!({ "site": site })),
                _ => voice.say(PART_OTHER, json!({ "site": site })),
            })
        })
        .collect();
    if phrases.is_empty() {
        return None;
    }
    let list = match phrases.as_slice() {
        [first, second, rest @ ..] if !rest.is_empty() => voice.say(
            MORE,
            json!({ "names": format!("{first}, {second}"), "count": rest.len() }),
        ),
        _ => phrases.join(", "),
    };
    Some(voice.say(PARTLY, json!({ "list": list })))
}

fn kept_out(voice: &Voice, barred: &[&Planned]) -> Vec<String> {
    let mut groups: BTreeMap<(&'static str, String), Vec<&Planned>> = BTreeMap::new();
    for one in barred {
        if let Some(why) = one.reasons.first() {
            let told = said(voice, &one.reasons[..1]).unwrap_or_default();
            groups.entry((why.key, told)).or_default().push(one);
        }
    }
    let own = if groups.len() > BARRED_LINES {
        BARRED_LINES - 1
    } else {
        BARRED_LINES
    };
    let mut groups = groups.into_iter();
    let mut lines: Vec<String> = groups
        .by_ref()
        .take(own)
        .map(|((key, reason), theirs)| {
            let names: Vec<&str> = theirs.iter().map(|one| one.name.as_str()).collect();
            let sites = named(voice, &names);
            match key {
                TAKEN => {
                    let name = theirs
                        .first()
                        .and_then(|one| one.reasons.first())
                        .map(|why| why.params()["name"].clone());
                    voice.say(BARRED_TAKEN, json!({ "sites": sites, "name": name }))
                }
                NONE => voice.say(BARRED_NONE, json!({ "sites": sites })),
                _ => voice.say(BARRED_OTHER, json!({ "sites": sites, "reason": reason })),
            }
        })
        .collect();
    let rest: Vec<&str> = groups
        .flat_map(|(_, theirs)| theirs)
        .map(|one| one.name.as_str())
        .collect();
    if !rest.is_empty() {
        lines.push(voice.say(BARRED_REST, json!({ "sites": named(voice, &rest) })));
    }
    lines
}

type Roots = BTreeMap<String, String>;

async fn partial_roots(call: &Call<Looked>, planned: &[Planned]) -> Result<Roots> {
    let sites: Vec<String> = planned.iter().filter_map(|one| one.site.clone()).collect();
    let mut roots = call
        .require::<dyn Sites>()?
        .roots(call.db(), &sites)
        .await?;
    roots.retain(|site, root| {
        planned.iter().any(|one| {
            one.site.as_ref() == Some(site) && names::has_folders_beside(root, &one.name)
        })
    });
    Ok(roots)
}

fn beside(voice: &Voice, coming: &[&Planned], roots: &Roots) -> Option<String> {
    let roots: BTreeSet<&str> = coming
        .iter()
        .filter_map(|one| roots.get(one.site.as_ref()?))
        .map(String::as_str)
        .collect();
    let roots: Vec<&str> = roots.into_iter().collect();
    (!roots.is_empty()).then(|| voice.say(BESIDE, json!({ "roots": named(voice, &roots) })))
}

struct Told {
    text: String,
    items: Vec<String>,
}

fn told(
    voice: &Voice,
    coming: &[&Planned],
    barred: &[&Planned],
    absent: &BTreeSet<String>,
    roots: &Roots,
    tz: Tz,
) -> Told {
    if coming.is_empty() {
        return Told {
            text: voice.say(ONLY_PARTIAL, Value::Null),
            items: kept_out(voice, barred),
        };
    }
    let users: BTreeSet<&str> = coming
        .iter()
        .map(|one| one.user.as_str())
        .filter(|user| absent.contains(*user))
        .collect();
    let databases: BTreeSet<(bool, &str)> = coming
        .iter()
        .filter_map(|one| one.copy.as_ref())
        .flat_map(|copy| {
            let mariadb = copy.share.databases.iter().map(|name| (false, name));
            let postgres = copy.share.postgres.iter().map(|name| (true, name));
            mariadb.chain(postgres)
        })
        .map(|(is_postgres, name)| (is_postgres, name.as_str()))
        .collect();
    let sites = coming.iter().filter(|one| one.site.is_some()).count();
    let numbers = json!({
        "users": users.len(),
        "databases": databases.len(),
        "sites": sites,
    });
    let items = dates(voice, coming, tz)
        .into_iter()
        .chain(partly(voice, coming))
        .chain(beside(voice, coming, roots))
        .chain(kept_out(voice, barred))
        .chain([voice.say(CERTIFICATES, Value::Null)])
        .collect();
    Told {
        text: voice.say(TEXT, numbers),
        items,
    }
}

fn again(voice: &Voice, one: &Planned, roots: &Roots, tz: Tz) -> Result<ConfirmPreview> {
    let copy = one
        .copy
        .as_ref()
        .ok_or_else(|| KeelError::conflict(NOTHING))?;
    let share = &copy.share;
    let names: Vec<&str> = share
        .databases
        .iter()
        .chain(&share.postgres)
        .map(String::as_str)
        .collect();
    let databases = (!names.is_empty())
        .then(|| voice.say(SITE_DATABASES, json!({ "names": names.join(", ") })));
    Ok(ConfirmPreview {
        title: Some(voice.say(SITE_TITLE, json!({ "site": one.name }))),
        banner: Some(voice.say(BANNER, Value::Null)),
        banner_status: Some(NoteTone::Warning),
        text: Some(voice.say(
            SITE_TEXT,
            json!({ "date": day(voice, copy.created_at, tz) }),
        )),
        items: databases
            .into_iter()
            .chain(partly(voice, &[one]))
            .chain(beside(voice, &[one], roots))
            .collect(),
        ..ConfirmPreview::default()
    })
}

async fn of_one(
    call: &Call<Looked>,
    row: &Model,
    absent: &BTreeSet<String>,
) -> Result<ConfirmPreview> {
    if !AT_REST.contains(&row.state.as_str()) {
        return Err(KeelError::conflict(NOTHING));
    }
    let alone = BTreeSet::from([row.id.clone()]);
    let planned = plan(call, Some(&alone)).await?;
    let one = planned
        .iter()
        .find(|one| one.row.as_ref() == Some(&row.id))
        .ok_or_else(|| KeelError::conflict(NOTHING))?;
    let voice = Voice::of(call).await?;
    if one.outlook == Outlook::Barred {
        return Ok(ConfirmPreview {
            text: said(&voice, &one.reasons),
            refused: true,
            ..ConfirmPreview::default()
        });
    }
    let roots = partial_roots(call, &planned).await?;
    if row.is_in_part() {
        return again(&voice, one, &roots, call.tz());
    }
    let shown = told(&voice, &[one], &[], absent, &roots, call.tz());
    Ok(ConfirmPreview {
        title: Some(voice.say(TITLE, Value::Null)),
        banner: Some(voice.say(BANNER, Value::Null)),
        banner_status: Some(NoteTone::Warning),
        text: Some(shown.text),
        items: shown.items,
        ..ConfirmPreview::default()
    })
}

pub(crate) fn window() -> FunctionDef {
    function::<Looked, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Looked>| async move {
            let db = call.db();
            let records = Entity::find().all(db).await?;
            let users = call.require::<dyn HostingUsers>()?;
            let away = homeless(users.as_ref(), db, &records).await?;
            let absent: BTreeSet<String> = users
                .absent(db)
                .await?
                .into_iter()
                .map(|user| user.id.to_string())
                .collect();
            if let Some(site) = &call.params().site {
                return of_one(&call, of_site(&records, site)?, &absent).await;
            }
            let taken = |partial: bool| -> BTreeSet<String> {
                records
                    .iter()
                    .filter(|row| is_taken(row, partial, &away))
                    .map(|row| row.id.clone())
                    .collect()
            };
            let in_part: BTreeSet<&str> = records
                .iter()
                .filter(|row| Model::is_in_part(row))
                .map(|row| row.id.as_str())
                .collect();
            let is_in_part =
                |one: &Planned| one.row.as_deref().is_some_and(|row| in_part.contains(row));
            let plain = plan(&call, None).await?;
            let plain_taken = taken(false);
            let coming: Vec<&Planned> = plain
                .iter()
                .filter(|one| one.outlook != Outlook::Barred)
                .filter(|one| one.row.as_ref().is_none_or(|row| plain_taken.contains(row)))
                .collect();
            let barred: Vec<&Planned> = plain
                .iter()
                .filter(|one| one.outlook == Outlook::Barred && !is_in_part(one))
                .collect();
            let all_taken = taken(true);
            let has_partial = all_taken.iter().any(|row| in_part.contains(row.as_str()));
            if coming.is_empty() && !has_partial {
                return Err(KeelError::conflict(NOTHING));
            }
            let voice = Voice::of(&call).await?;
            let roots = partial_roots(&call, &plain).await?;
            let shown = told(&voice, &coming, &barred, &absent, &roots, call.tz());
            let option = if has_partial {
                let whole = plan(&call, Some(&all_taken)).await?;
                let coming: Vec<&Planned> = whole
                    .iter()
                    .filter(|one| one.row.as_ref().is_some_and(|row| all_taken.contains(row)))
                    .chain(plain.iter().filter(|one| one.row.is_none()))
                    .filter(|one| one.outlook != Outlook::Barred)
                    .collect();
                let barred: Vec<&Planned> = whole
                    .iter()
                    .filter(|one| one.outlook == Outlook::Barred)
                    .collect();
                let roots = partial_roots(&call, &whole).await?;
                let checked = told(&voice, &coming, &barred, &absent, &roots, call.tz());
                Some(ConfirmOption {
                    param: PARAM.to_owned(),
                    label: voice.say(CAPTION, Value::Null),
                    hint: Some(voice.say(HELP, Value::Null)),
                    always: false,
                    content: ConfirmContent {
                        banner: Some(voice.say(BANNER, Value::Null)),
                        banner_status: Some(NoteTone::Warning),
                        text: Some(checked.text),
                        items: checked.items,
                    },
                })
            } else {
                None
            };
            Ok(ConfirmPreview {
                title: Some(voice.say(TITLE, Value::Null)),
                banner: Some(voice.say(BANNER, Value::Null)),
                banner_status: Some(NoteTone::Warning),
                text: Some(shown.text),
                items: shown.items,
                option,
                ..ConfirmPreview::default()
            })
        })
}
