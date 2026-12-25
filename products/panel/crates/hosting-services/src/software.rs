use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::tokio::sync::Mutex;
use keel_host::api::{HostExecutor, Origin, upstream_version};

use crate::PRODUCT;

pub(crate) const SOFTWARE: &str = "hosting.service.software";
const TTL: TimeDelta = TimeDelta::hours(1);
const PACKAGES: [(&str, &str); 7] = [
    ("nginx", "nginx"),
    ("php", "php-fpm"),
    ("mariadb", "mariadb-server"),
    ("postfix", "postfix"),
    ("dovecot", "dovecot-core"),
    ("vsftpd", "vsftpd"),
    ("bind", "bind9"),
];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Software {
    kernel: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.site" })))]
    nginx: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.site" })))]
    php: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.database" })))]
    mariadb: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.mail" })))]
    postfix: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.mail" })))]
    dovecot: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.ftp" })))]
    vsftpd: Option<String>,
    #[schemars(extend("x-keel" = json!({ "component": "dns" })))]
    bind: Option<String>,
}

impl Software {
    fn set(&mut self, key: &str, version: Option<String>) {
        match key {
            "nginx" => self.nginx = version,
            "php" => self.php = version.as_deref().map(upstream_version),
            "mariadb" => self.mariadb = version,
            "postfix" => self.postfix = version,
            "dovecot" => self.dovecot = version,
            "vsftpd" => self.vsftpd = version,
            "bind" => self.bind = version,
            _ => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    kept: Mutex<Option<(DateTime<Utc>, Software)>>,
}

impl Cache {
    async fn read(&self, call: &Call<Nothing>) -> Result<Software> {
        let now = call.require::<dyn Clock>()?.now();
        let mut kept = self.kept.lock().await;
        if let Some((at, software)) = kept.as_ref()
            && now - *at < TTL
        {
            return Ok(software.clone());
        }
        match gather(call).await {
            Ok(software) => {
                *kept = Some((now, software.clone()));
                Ok(software)
            }
            Err(error) => kept
                .as_ref()
                .map(|(_, software)| software.clone())
                .ok_or(error),
        }
    }
}

async fn gather(call: &Call<Nothing>) -> Result<Software> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let mut software = Software {
        kernel: host.system_info().await?.kernel,
        ..Software::default()
    };
    let packages = host.pkg();
    for (key, package) in PACKAGES {
        software.set(key, packages.get(package).await?);
    }
    Ok(software)
}

pub(crate) fn get(cache: Arc<Cache>) -> FunctionDef {
    function::<Nothing, Software>(SOFTWARE)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("hosting.service.software.title"))
        .handler(move |call: Call<Nothing>| {
            let cache = Arc::clone(&cache);
            async move { cache.read(&call).await }
        })
}
