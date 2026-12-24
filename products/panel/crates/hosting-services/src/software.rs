use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::tokio::sync::Mutex;
use keel_host::api::{HostExecutor, Origin};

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
    nginx: Option<String>,
    php: Option<String>,
    mariadb: Option<String>,
    postfix: Option<String>,
    dovecot: Option<String>,
    vsftpd: Option<String>,
    bind: Option<String>,
}

impl Software {
    fn set(&mut self, key: &str, version: Option<String>) {
        match key {
            "nginx" => self.nginx = version,
            "php" => self.php = version.map(series),
            "mariadb" => self.mariadb = version,
            "postfix" => self.postfix = version,
            "dovecot" => self.dovecot = version,
            "vsftpd" => self.vsftpd = version,
            "bind" => self.bind = version,
            _ => {}
        }
    }
}

fn series(version: String) -> String {
    let without_epoch = version
        .split_once(':')
        .map_or(version.as_str(), |(_, rest)| rest);
    without_epoch
        .split(['+', '-', '~'])
        .next()
        .unwrap_or(without_epoch)
        .to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_metapackage_version_reads_as_the_series_it_pulls() {
        assert_eq!(series("2:8.4+96".to_owned()), "8.4");
        assert_eq!(series("8.2.29-1~deb13u1".to_owned()), "8.2.29");
        assert_eq!(series("1:2.4.1+dfsg1-6".to_owned()), "2.4.1");
    }
}
