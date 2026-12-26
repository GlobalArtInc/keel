use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel::sdk::tokio;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::catalog::Entry;
use keel_kube_client::{Client, Discovery, Error, Object, ObjectKind};

use crate::object_actions::{ERROR_BUSY, MANAGED, Seat, Site, announce, own, unagreed};
use crate::object_place::{AddressKind, ObjectAddress};
use crate::workload_actions::{self, Actor, Lane, Lanes, READ_ONLY, landed, manager};
use crate::workload_page::{ERROR_GONE, LIMIT, within};
use crate::workload_yaml::{
    self, Checked, Edit, Pen, Shown, TEXT_MAX, Target, VERSION_MAX, checked, shown,
};

const GET: &str = "kube.object.yaml";
const CHECK: &str = "kube.object.yaml.check";
const APPLY: &str = "kube.object.yaml.apply";
const EDIT: &str = "kube.object.edit";
const ID_MAX: usize = 512;
const EDITED: [&str; 3] = ["config_map", "service", "ingress"];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectYamlPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cluster: Option<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectYamlCheck")]
struct Check {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = VERSION_MAX))]
    version: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "maxLength" = TEXT_MAX))]
    text: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectYamlApply")]
struct Apply {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = VERSION_MAX))]
    version: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "maxLength" = TEXT_MAX))]
    text: Secret,
    #[serde(default)]
    managed: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeObjectYamlDone")]
struct Done {
    id: String,
    seen: bool,
}

pub(crate) async fn object(client: &Client, address: &ObjectAddress) -> Result<Object, Error> {
    let kinds = match &address.kind {
        AddressKind::Known(entry) => kinds(entry),
        AddressKind::Custom { group, plural } => served(client, address, group, plural).await?,
    };
    let mut read = Err(Error::NotFound {
        text: address.kind.to_string(),
    });
    for kind in &kinds {
        read = client
            .object(kind, address.namespace.as_ref(), &address.name)
            .await;
        if !matches!(read, Err(Error::NotFound { .. })) {
            break;
        }
    }
    read
}

fn kinds(entry: &Entry) -> Vec<ObjectKind> {
    entry
        .versions
        .iter()
        .map(|version| {
            ObjectKind::new(
                entry.group,
                version,
                entry.plural,
                entry.kind,
                entry.namespaced,
            )
        })
        .collect()
}

async fn served(
    client: &Client,
    address: &ObjectAddress,
    group: &str,
    plural: &str,
) -> Result<Vec<ObjectKind>, Error> {
    let unknown = || Error::Broken {
        status: None,
        text: "the cluster did not name its own kinds".to_owned(),
    };
    let Discovery::Known(found) = client.discovery().await? else {
        return Err(unknown());
    };
    let own = found.resources.iter().find(|own| {
        own.group == group && own.plural == plural && own.namespaced == address.namespace.is_some()
    });
    match own {
        Some(own) => own
            .versions
            .iter()
            .map(|version| ObjectKind::parse(group, version, plural, &own.kind, own.namespaced))
            .collect(),
        None if found.silent.iter().any(|silent| silent == group) => Err(unknown()),
        None => Ok(Vec::new()),
    }
}

fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, EDIT)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let params = call.params();
            let address = ObjectAddress::parse(&params.id)?;
            let seat = Seat::read(call.db(), address, params.cluster).await?;
            shown(&call, &seat).await.map_err(own)
        })
}

fn check() -> FunctionDef {
    function::<Check, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, EDIT)
        .key("id")
        .unowned()
        .handler(|call: Call<Check>| async move {
            let params = call.params();
            let address = ObjectAddress::parse(&params.id)?;
            let seat = Seat::read(call.db(), address, None).await?;
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(READ_ONLY).param("function", CHECK));
            }
            seat.operable(&EDITED)?;
            let edit = Edit {
                version: params.version.clone(),
                text: params.text.clone(),
            };
            let (_, checked) = checked(&call, &seat, &edit, None).await.map_err(own)?;
            Ok(checked)
        })
}

fn apply(lanes: &Arc<Lanes>) -> FunctionDef {
    let lanes = Arc::clone(lanes);
    function::<Apply, Done>(APPLY)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, EDIT)
        .key("id")
        .unowned()
        .handler(move |call: Call<Apply>| {
            let lanes = Arc::clone(&lanes);
            async move {
                let params = call.params();
                let address = ObjectAddress::parse(&params.id)?;
                let desk = Desk {
                    seat: Seat::read(call.db(), address, None).await?,
                    actor: Actor::of(&call, lanes)?,
                    edit: Edit {
                        version: params.version.clone(),
                        text: params.text.clone(),
                    },
                    managed: params.managed,
                };
                tokio::spawn(async move { desk.run().await })
                    .await
                    .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
            }
        })
}

struct Desk {
    seat: Seat,
    actor: Actor,
    edit: Edit,
    managed: bool,
}

impl Desk {
    async fn run(self) -> Result<Done> {
        let started = Instant::now();
        let id = self.seat.address.to_string();
        let mut told = self.seat.named();
        let ended = self.attempt(&id, &mut told).await.map_err(own);
        let error = ended.as_ref().err();
        self.actor.tell(APPLY, &id, told, error, started);
        if landed(error) {
            announce(&self.actor, &[&self.seat.address]).await;
        }
        ended.map(|()| Done { id, seen: true })
    }

    async fn attempt(&self, id: &str, told: &mut Map<String, Value>) -> Result<()> {
        let (actor, seat) = (&self.actor, &self.seat);
        actor.may_write(APPLY)?;
        let Some(_lane) = Lane::take(&actor.lanes, id) else {
            return Err(KeelError::conflict(ERROR_BUSY));
        };
        let reading = seat.operable(&EDITED)?;
        let draft = self.edit.read().await?;
        let until = Instant::now() + LIMIT;
        let site = Site::open(actor, seat.cluster(), reading, until).await?;
        let live = within(until, seat.live(&site.client))
            .await
            .map_err(|error| actor.unread(&error))?;
        if let Some(owner) = site.owner(actor, &live, until).await? {
            told.insert(MANAGED.to_owned(), json!(manager(owner.tool)));
            if !self.managed {
                return Err(unagreed(&owner));
            }
        }
        let sent = draft.over(&live, &self.edit.version)?;
        let (paths, total) = workload_yaml::changed(&live, &sent);
        told.insert("fields".to_owned(), json!(paths));
        told.insert("fieldsTotal".to_owned(), json!(total));
        if !seat.holds(&actor.db).await? {
            return Err(KeelError::conflict(workload_actions::ERROR_CHANGED));
        }
        let pen = Pen {
            client: &site.client,
            db: &actor.db,
            place: seat,
            draft: &draft,
            version: &self.edit.version,
            dry: false,
        };
        pen.put(live, sent).await.map(drop).map_err(|miss| {
            miss.told(
                |key| actor.words(key),
                |error| actor.failed(error, ERROR_GONE),
            )
        })
    }
}

pub(crate) fn register(r: &mut Registrar, lanes: &Arc<Lanes>) {
    r.function(get()).function(check()).function(apply(lanes));
}
