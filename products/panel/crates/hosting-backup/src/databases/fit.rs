use keel::prelude::*;
use keel::sdk::futures::future::try_join3;
use keel::sdk::serde_json;
use keel::sdk::tokio::time::timeout;
use keel_dbclient::api::{Database, DbClient, Probe, Server, Shape};
use keel_hosting_db::api::{RemotePostgres, RemoteServer};

use super::functions::finished;
use super::making::known;
use super::named::{Taken, free, stem};
use super::now::{WAIT, slow};
use super::row::Model;
use super::screen::sized;
use super::shelf::label_of;
use super::vault::Vault;
use super::{SOURCE, returned};
use crate::MANAGE;
use crate::back::Found;
use crate::functions::from_storage;
use crate::parting::dated;
use crate::run::NOT_READY;
use crate::seat::Voice;

pub(super) const PREVIEW: &str = "hosting.backup.database.restore.preview";
const RIGHTS: &str = "hosting.backup.database.error.rights";
const OLDER: &str = "hosting.backup.database.error.older";
const NO_NAME: &str = "hosting.backup.database.error.name";
const TITLE: &str = "hosting.backup.database.confirm.title";
const UNTOUCHED: &str = "hosting.backup.database.confirm.untouched";
const ABSENT: &str = "hosting.backup.database.confirm.absent";
const MAKES: &str = "hosting.backup.database.confirm.makes";
const ROOM: &str = "hosting.backup.database.confirm.room";
const ROOM_UNKNOWN: &str = "hosting.backup.database.confirm.room_unknown";
const WITHOUT: &str = "hosting.backup.database.confirm.without";
const GOES_ON: &str = "hosting.backup.database.confirm.goes_on";

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct Pick {
    pub(super) id: Id,
}

pub(super) struct Fit {
    pub(super) server: RemoteServer,
    pub(super) target: Server,
    pub(super) found: Found,
    pub(super) digest: String,
    pub(super) major: u32,
    pub(super) shape: Option<Shape>,
    source: Option<Database>,
    taken: Taken,
}

impl Fit {
    pub(super) fn name(&self, stem: &str) -> Result<String> {
        free(stem, &self.taken).ok_or_else(|| KeelError::conflict(NO_NAME).param("name", stem))
    }

    fn size(&self) -> Option<u64> {
        let kept = self.shape.as_ref().and_then(|shape| shape.size_bytes);
        kept.or_else(|| self.source.as_ref()?.size_bytes)
    }
}

pub(super) async fn found<P>(call: &Call<P>, copy: &Model) -> Result<Found> {
    let path = call.require::<Vault>()?.path(&copy.file)?;
    let path = copy.local.then_some(path);
    Found::among(call, SOURCE, &copy.id, path).await
}

pub(super) async fn fit<P>(call: &Call<P>, copy: &Model) -> Result<Fit> {
    let db = call.db();
    let unready = || KeelError::conflict(NOT_READY).param("id", copy.id.as_str());
    let digest = copy.digest.clone().ok_or_else(unready)?;
    let major = copy
        .major
        .and_then(|major| u32::try_from(major).ok())
        .ok_or_else(unready)?;
    let server = known(call, &copy.server_id).await?;
    let found = found(call, copy).await?;
    let target = call
        .require::<dyn RemotePostgres>()?
        .target(db, &server.id)
        .await?;
    let client = call.require::<dyn DbClient>()?;
    let asked = try_join3(
        client.probe(&target),
        client.databases(&target),
        client.logins(&target),
    );
    let (probe, databases, logins) = timeout(WAIT, asked).await.map_err(|_| slow(&server))??;
    takes(&probe, major, &server.login)?;
    let mut taken = Taken {
        databases: returned::in_work(db, &server.id).await?,
        roles: logins.into_iter().map(|login| login.name).collect(),
    };
    taken
        .databases
        .extend(databases.iter().map(|database| database.name.clone()));
    let source = databases
        .into_iter()
        .find(|database| database.name == copy.database);
    Ok(Fit {
        server,
        target,
        found,
        digest,
        major,
        shape: shape_of(copy),
        source,
        taken,
    })
}

fn takes(probe: &Probe, major: u32, login: &str) -> Result<()> {
    if probe.major < major {
        return Err(KeelError::conflict(OLDER)
            .param("copy", major)
            .param("server", probe.major));
    }
    if probe.superuser || (probe.create_databases && probe.create_logins) {
        return Ok(());
    }
    let quoted = login.replace('"', "\"\"");
    Err(KeelError::conflict(RIGHTS).param("login", login).param(
        "command",
        format!("ALTER ROLE \"{quoted}\" CREATEDB CREATEROLE;"),
    ))
}

fn shape_of(copy: &Model) -> Option<Shape> {
    let kept = copy.shape.clone()?;
    serde_json::from_value(kept)
        .inspect_err(|error| {
            tracing::warn!(
                backup = %copy.id,
                error = %error,
                "the locale kept with the copy of a database cannot be read, so that of the present database is taken"
            );
        })
        .ok()
}

pub(super) fn stem_of<P>(call: &Call<P>, copy: &Model) -> String {
    stem(&copy.database, copy.created_at, call.tz())
}

pub(crate) fn restore_preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let db = call.db();
            let copy = finished(db, &call.params().id).await?;
            let fit = fit(&call, &copy).await?;
            let voice = Voice::of(&call).await?;
            let asked = match returned::waiting(db, &copy.id).await? {
                Some(waiting) => ConfirmPreview {
                    text: Some(voice.say(
                        GOES_ON,
                        json!({ "restored": waiting.restored, "server": fit.server.name }),
                    )),
                    ..ConfirmPreview::default()
                },
                None => {
                    let name = fit.name(&stem_of(&call, &copy))?;
                    beside(&voice, &fit, &copy, &name)
                }
            };
            Ok(ConfirmPreview {
                title: Some(voice.say(TITLE, json!({ "database": copy.database }))),
                items: vec![dated(&label_of(&copy), copy.created_at, call.tz())],
                ..asked
            })
        })
}

fn beside(voice: &Voice, fit: &Fit, copy: &Model, name: &str) -> ConfirmPreview {
    let banner = if fit.source.is_some() {
        UNTOUCHED
    } else {
        ABSENT
    };
    let place = json!({ "database": copy.database, "server": fit.server.name, "restored": name });
    let mut said = vec![voice.say(MAKES, place.clone())];
    if let Found::Stored { bytes, .. } = &fit.found {
        let (key, params) = from_storage(*bytes);
        said.push(voice.say(key, params));
    }
    let (key, size) = match fit.size() {
        Some(size) => (ROOM, size),
        None => (
            ROOM_UNKNOWN,
            copy.bytes.unwrap_or_default().max(0).unsigned_abs(),
        ),
    };
    said.push(voice.say(key, json!({ "size": sized(voice, size) })));
    said.push(voice.say(WITHOUT, Value::Null));
    ConfirmPreview {
        banner: Some(voice.say(banner, place)),
        banner_status: Some(NoteTone::Info),
        text: Some(said.join(" ")),
        ..ConfirmPreview::default()
    }
}

#[cfg(test)]
mod tests {
    use keel_dbclient::api::Flavor;

    use super::*;

    fn probe(major: u32) -> Probe {
        Probe {
            flavor: Flavor::Postgresql,
            version: format!("PostgreSQL {major}.1"),
            major,
            minor: 1,
            login: "panel".to_owned(),
            create_databases: true,
            create_logins: true,
            superuser: false,
            minimum: "14",
            supported: true,
            public_schema_open: false,
            identity: None,
            agent_journal: false,
        }
    }

    #[test]
    fn a_copy_goes_to_a_server_that_is_not_older_and_lets_the_panel_make_what_it_needs() {
        for major in [16, 17, 18] {
            let refused = takes(&probe(major), 17, "panel").err();
            let key = refused.as_ref().map(KeelError::key);
            assert_eq!(key, (major < 17).then_some(OLDER), "{major}");
        }
        for (create_databases, create_logins, superuser, is_refused) in [
            (true, false, false, true),
            (false, true, false, true),
            (false, false, true, false),
        ] {
            let probe = Probe {
                create_databases,
                create_logins,
                superuser,
                ..probe(17)
            };
            let refused = takes(&probe, 17, "pa\"nel").err();
            assert_eq!(refused.is_some(), is_refused);
            if let Some(refused) = refused {
                assert_eq!(refused.key(), RIGHTS);
                assert_eq!(
                    refused.params()["command"],
                    "ALTER ROLE \"pa\"\"nel\" CREATEDB CREATEROLE;"
                );
            }
        }
    }
}
