use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::account::{self, CustomKind};
use keel_kube_client::{Client, Discovery, Scope};

use crate::access::{Granted, Rights};
use crate::api::{CLUSTER_PARAM, Clusters};
use crate::cluster;
use crate::connect::{APPLY, ID_MAX, MANAGE, missing};
use crate::probe::{self, PROOF};
use crate::workload_page::{opened, within};

pub(crate) const RIGHTS: &str = "kube.cluster.rights";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ClusterRightsPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    cluster: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ClusterRightsManifest",
    rename_all = "camelCase"
)]
struct Shown {
    name: String,
    own: bool,
    manifest: Option<String>,
    apply_command: Option<String>,
    cleanup_command: Option<String>,
    custom_known: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Drawn {
    pub manifest: String,
    pub custom_known: bool,
}

impl Drawn {
    pub(crate) fn without_custom(granted: &Granted) -> Self {
        Self {
            manifest: drawn(granted, &[]),
            custom_known: covers_all(granted),
        }
    }

    pub(crate) async fn asked(
        client: &Client,
        cluster: &str,
        granted: &Granted,
        until: Instant,
    ) -> Self {
        if covers_all(granted) {
            return Self::without_custom(granted);
        }
        match within(until, client.discovery()).await {
            Ok(Discovery::Known(found)) => {
                let custom = account::custom(&found);
                if custom.silent.is_empty() {
                    return Self {
                        manifest: drawn(granted, &custom.kinds),
                        custom_known: true,
                    };
                }
            }
            Ok(Discovery::Unknown) => {}
            Err(error) => untold(cluster, &probe::reason(&error)),
        }
        Self::without_custom(granted)
    }

    pub(crate) async fn read(
        clusters: &dyn Clusters,
        db: &Db,
        cluster: &str,
        granted: &Granted,
        until: Instant,
    ) -> Result<Self> {
        if covers_all(granted) {
            return Ok(Self::without_custom(granted));
        }
        Ok(match opened(clusters, db, cluster, until).await? {
            Ok(client) => Self::asked(&client, cluster, granted, until).await,
            Err(key) => {
                untold(cluster, &key);
                Self::without_custom(granted)
            }
        })
    }
}

fn covers_all(granted: &Granted) -> bool {
    granted.rights == Rights::Full && granted.scope == Scope::All
}

fn drawn(granted: &Granted, custom: &[CustomKind]) -> String {
    account::manifest(
        granted.rights.account(),
        &granted.scope,
        granted.switches(),
        custom,
    )
}

fn untold(cluster: &str, reason: &str) {
    tracing::debug!(cluster, reason, "a cluster did not name its own kinds");
}

pub(crate) fn register(r: &mut Registrar) {
    r.function(rights());
}

fn rights() -> FunctionDef {
    function::<Pick, Shown>(RIGHTS)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key(CLUSTER_PARAM)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let until = Instant::now() + PROOF;
            let row = cluster::Entity::find_by_id(call.params().cluster.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            if !row.own_account {
                return Ok(Shown {
                    name: row.name,
                    own: false,
                    manifest: None,
                    apply_command: None,
                    cleanup_command: None,
                    custom_known: false,
                });
            }
            let granted = Granted::stored(&row)?;
            let clusters = call.require::<dyn Clusters>()?;
            let drawn = Drawn::read(clusters.as_ref(), call.db(), &row.id, &granted, until).await?;
            Ok(Shown {
                name: row.name,
                own: true,
                manifest: Some(drawn.manifest),
                apply_command: Some(APPLY.to_owned()),
                cleanup_command: Some(account::cleanup()),
                custom_known: drawn.custom_known,
            })
        })
}
