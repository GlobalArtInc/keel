use std::net::{IpAddr, Ipv4Addr};

use async_trait::async_trait;

use crate::call::Call;
use crate::db::Db;
use crate::error::Result;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddress {
    pub address: IpAddr,
    pub interface: String,
    pub outside: Option<IpAddr>,
    pub is_main: bool,
}

impl ServerAddress {
    pub fn for_visitors(&self) -> IpAddr {
        self.outside.unwrap_or(self.address)
    }
}

#[async_trait]
pub trait ServerAddresses: Send + Sync {
    async fn list(&self, db: &Db) -> Result<Vec<ServerAddress>>;

    async fn main_v4(&self, db: &Db) -> Result<Option<Ipv4Addr>> {
        Ok(self
            .list(db)
            .await?
            .iter()
            .find_map(|one| match one.for_visitors() {
                IpAddr::V4(address) => Some(address),
                IpAddr::V6(_) => None,
            }))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordCount {
    pub records: u64,
    pub zones: u64,
}

#[async_trait]
pub trait AddressRecords: Send + Sync {
    async fn count(&self, db: &Db, address: IpAddr) -> Result<RecordCount>;
    async fn replace(&self, call: &Call<()>, from: IpAddr, to: IpAddr) -> Result<u64>;
}

#[cfg(test)]
mod tests {
    use sea_orm::DatabaseConnection;

    use super::*;

    struct Fixed(Vec<ServerAddress>);

    #[async_trait]
    impl ServerAddresses for Fixed {
        async fn list(&self, _: &Db) -> Result<Vec<ServerAddress>> {
            Ok(self.0.clone())
        }
    }

    fn address(address: &str, outside: Option<&str>, is_main: bool) -> ServerAddress {
        ServerAddress {
            address: address.parse().unwrap(),
            interface: "eth0".to_owned(),
            outside: outside.map(|outside| outside.parse().unwrap()),
            is_main,
        }
    }

    #[tokio::test]
    async fn the_main_ipv4_is_the_first_one_as_visitors_see_it() {
        let db = Db::from_connection(DatabaseConnection::Disconnected);
        let v6 = address("2001:db8::1", None, true);
        let behind = address("10.0.0.15", Some("203.0.113.10"), false);
        let plain = address("10.0.0.16", None, false);
        for (standing, expected) in [
            (
                vec![v6.clone(), behind, plain.clone()],
                Some("203.0.113.10"),
            ),
            (vec![plain], Some("10.0.0.16")),
            (vec![v6], None),
        ] {
            let main = Fixed(standing).main_v4(&db).await.unwrap();
            assert_eq!(main.map(|main| main.to_string()).as_deref(), expected);
        }
    }
}
