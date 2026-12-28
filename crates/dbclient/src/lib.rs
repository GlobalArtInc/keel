pub mod api;
mod client;
mod dump;
mod error;
mod mariadb;
mod name;
mod network;
mod postgres;
mod rows;
mod scram;

use keel_sdk::prelude::*;

use api::{DbClient, DbDumps, DbReturns};
use client::Client;
use dump::{Dumps, Returns};

pub static MODULE: ModuleDef = ModuleDef {
    id: "dbclient",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let client = Arc::new(Client::default());
    r.provide::<dyn DbClient>(client.clone())
        .provide::<dyn DbDumps>(Arc::new(Dumps::new(client.clone())))
        .provide::<dyn DbReturns>(Arc::new(Returns::new(client)))
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"));
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use crate::api::{Password, Server, ServerKind, Tls};

    pub(crate) const HOSTILE: [&str; 9] = [
        "it's",
        "a\\'b",
        "\"quoted\"",
        "back`tick",
        "\\",
        "%_",
        "line\nbreak\r",
        "\u{a0}\u{2028}é\u{1a}",
        "'; DROP TABLE x; --",
    ];

    pub(crate) fn server_from(variable: &str, kind: ServerKind) -> Option<Server> {
        let url = std::env::var(variable).ok()?;
        let (_, rest) = url.split_once("://")?;
        let (credentials, rest) = rest.rsplit_once('@')?;
        let (login, password) = credentials.split_once(':')?;
        let address = rest.split('/').next()?;
        let (host, port) = address.rsplit_once(':')?;
        Some(Server {
            kind,
            host: host.to_owned(),
            port: port.parse().ok()?,
            socket: None,
            login: login.to_owned(),
            password: Password::new(password),
            maintenance_db: "postgres".to_owned(),
            tls: Tls::Off,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_provides_the_client_the_dumps_the_returns_and_its_dictionaries_and_nothing_else()
    {
        let mut registrar = Registrar::new(MODULE.id);
        (MODULE.init)(&mut registrar).expect("init registers");
        let registrations = registrar
            .into_registrations()
            .expect("the registrations are valid");
        assert!(registrations.functions.is_empty());
        assert!(registrations.menu.is_empty());
        assert!(registrations.requires.is_empty());
        assert_eq!(registrations.provides.keys().count(), 3);
        assert!(registrations.provides.get::<dyn DbClient>().is_some());
        assert!(registrations.provides.get::<dyn DbDumps>().is_some());
        assert!(registrations.provides.get::<dyn DbReturns>().is_some());
        let languages: Vec<&str> = registrations
            .i18n
            .iter()
            .map(|bundle| bundle.lang.as_str())
            .collect();
        assert_eq!(languages, ["en", "ru"]);
        assert!(MODULE.migrations.is_none());
        assert!(MODULE.requires.is_empty());
    }
}
