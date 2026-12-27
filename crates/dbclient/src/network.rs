use std::net::IpAddr;
use std::time::Duration;

use keel_sdk::Result;

use crate::api::{Server, Tls};
use crate::error::{self, CONNECT, HOST, PUBLIC_ADDRESS};
use crate::name;

const RESOLVE: Duration = Duration::from_secs(5);

pub(crate) fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => local(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local(),
        },
    }
}

pub(crate) fn forbidden(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_link_local() {
                Some("link-local")
            } else if v4.octets()[0] == 0 {
                Some("unspecified")
            } else if v4.is_multicast() {
                Some("multicast")
            } else if v4.is_broadcast() {
                Some("broadcast")
            } else {
                None
            }
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => forbidden(IpAddr::V4(v4)),
            None => {
                if v6.is_unicast_link_local() {
                    Some("link-local")
                } else if v6.is_unspecified() {
                    Some("unspecified")
                } else if v6.is_multicast() {
                    Some("multicast")
                } else {
                    None
                }
            }
        },
    }
}

pub(crate) fn host_of(value: &str) -> Result<String> {
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    let lower = value.to_ascii_lowercase();
    if name::host_name(&lower) {
        Ok(lower)
    } else {
        Err(error::failure(
            HOST,
            "the server address is a host name or an IP address",
        ))
    }
}

pub(crate) fn key_of(value: &str) -> Result<String> {
    let host = host_of(value)?;
    Ok(match host.parse::<IpAddr>() {
        Ok(ip) => ip.to_canonical().to_string(),
        Err(_) => host,
    })
}

pub(crate) fn refuse_forbidden(host: &str, addresses: &[IpAddr]) -> Result<()> {
    if addresses.is_empty() {
        return Err(error::failure(
            CONNECT,
            format!("{host} resolved to no address"),
        ));
    }
    match addresses
        .iter()
        .find_map(|ip| forbidden(*ip).map(|class| (ip, class)))
    {
        Some((ip, class)) => Err(error::failure(
            HOST,
            format!("{host} resolved to {ip}, a {class} address the panel never connects to"),
        )),
        None => Ok(()),
    }
}

pub(crate) fn refuse_public(host: &str, addresses: &[IpAddr]) -> Result<()> {
    if addresses.is_empty() {
        return Err(error::failure(
            CONNECT,
            format!("{host} resolved to no address"),
        ));
    }
    let public: Vec<String> = addresses
        .iter()
        .filter(|ip| !local(**ip))
        .map(ToString::to_string)
        .collect();
    if public.is_empty() {
        Ok(())
    } else {
        Err(error::failure(
            PUBLIC_ADDRESS,
            format!("{host} resolved to {}", public.join(", ")),
        ))
    }
}

pub(crate) fn server_key(server: &Server) -> Result<String> {
    Ok(format!(
        "{:?}|{}|{}",
        server.kind,
        key_of(&server.host)?,
        server.port
    ))
}

pub(crate) async fn checked(server: &Server) -> Result<(String, Vec<IpAddr>)> {
    let host = host_of(&server.host)?;
    let addresses = resolve(&host, server.port).await?;
    refuse_forbidden(&host, &addresses)?;
    if server.tls == Tls::Off {
        refuse_public(&host, &addresses)?;
    }
    Ok((host, addresses))
}

pub(crate) async fn targets(server: &Server) -> Result<Vec<String>> {
    let (host, addresses) = checked(server).await?;
    match &server.tls {
        Tls::Verify { .. } => Ok(vec![host]),
        Tls::Off => Ok(addresses.into_iter().map(|ip| ip.to_string()).collect()),
    }
}

async fn resolve(host: &str, port: u16) -> Result<Vec<IpAddr>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let found = tokio::time::timeout(RESOLVE, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| error::failure(CONNECT, format!("{host} did not resolve in time")))?
        .map_err(|source| {
            error::failure(
                CONNECT,
                format!(
                    "{host} did not resolve: {}",
                    error::clip(&source.to_string())
                ),
            )
        })?;
    let mut addresses: Vec<IpAddr> = Vec::new();
    for address in found {
        if !addresses.contains(&address.ip()) {
            addresses.push(address.ip());
        }
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Password, ServerKind};

    fn ip(value: &str) -> IpAddr {
        value.parse().unwrap()
    }

    fn server(host: &str, tls: Tls) -> Server {
        Server {
            kind: ServerKind::Postgresql,
            host: host.to_owned(),
            port: 5432,
            socket: None,
            login: "panel".to_owned(),
            password: Password::new("x"),
            maintenance_db: "postgres".to_owned(),
            tls,
        }
    }

    #[test]
    fn private_and_loopback_addresses_are_local_and_everything_else_is_public() {
        for value in [
            "10.20.0.5",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "127.0.0.1",
            "127.8.8.8",
            "::1",
            "fd00::1",
            "fc00::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
        ] {
            assert!(local(ip(value)), "{value}");
        }
        for value in [
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "169.254.1.1",
            "fe80::1",
            "2001:db8::1",
            "2a00:1450::1",
            "::ffff:8.8.8.8",
            "::10.0.0.1",
            "64:ff9b::a00:1",
            "fec0::1",
        ] {
            assert!(!local(ip(value)), "{value}");
        }
    }

    #[test]
    fn link_local_unspecified_multicast_and_broadcast_addresses_are_never_reached() {
        for (value, class) in [
            ("169.254.1.1", "link-local"),
            ("fe80::1", "link-local"),
            ("::ffff:169.254.169.254", "link-local"),
            ("0.0.0.0", "unspecified"),
            ("0.1.2.3", "unspecified"),
            ("::", "unspecified"),
            ("224.0.0.1", "multicast"),
            ("ff02::1", "multicast"),
            ("255.255.255.255", "broadcast"),
        ] {
            assert_eq!(forbidden(ip(value)), Some(class), "{value}");
        }
        for value in ["127.0.0.1", "::1", "10.0.0.1", "8.8.8.8", "2001:db8::1"] {
            assert_eq!(forbidden(ip(value)), None, "{value}");
        }
        let refused = refuse_forbidden("db", &[ip("10.0.0.1"), ip("169.254.0.9")]).unwrap_err();
        assert_eq!(refused.key(), HOST);
        assert!(refused.to_string().contains("169.254.0.9"), "{refused}");
        assert_eq!(refuse_forbidden("db", &[]).unwrap_err().key(), CONNECT);
    }

    #[test]
    fn one_server_has_one_key_whatever_the_spelling_of_its_address() {
        for (spelling, key) in [
            ("0:0:0:0:0:0:0:1", "::1"),
            ("::0:1", "::1"),
            ("::ffff:10.0.0.1", "10.0.0.1"),
            ("10.0.0.1", "10.0.0.1"),
            ("DB.Example.org", "db.example.org"),
        ] {
            assert_eq!(key_of(spelling).unwrap(), key, "{spelling}");
        }
        assert_eq!(key_of("db host").unwrap_err().key(), HOST);
    }

    #[test]
    fn without_tls_every_resolved_address_must_be_local() {
        assert!(refuse_public("db", &[ip("10.0.0.1"), ip("fd00::1")]).is_ok());
        let mixed = refuse_public("db", &[ip("10.0.0.1"), ip("203.0.113.9")]).unwrap_err();
        assert_eq!(mixed.key(), PUBLIC_ADDRESS);
        assert!(mixed.to_string().contains("203.0.113.9"), "{mixed}");
        assert!(!mixed.to_string().contains("10.0.0.1"), "{mixed}");
        let mapped = refuse_public("db", &[ip("::ffff:203.0.113.9")]).unwrap_err();
        assert_eq!(mapped.key(), PUBLIC_ADDRESS);
        assert_eq!(refuse_public("db", &[]).unwrap_err().key(), CONNECT);
    }

    #[tokio::test]
    async fn without_tls_the_connection_goes_to_the_checked_addresses_and_not_to_the_name() {
        let checked = targets(&server("LocalHost", Tls::Off)).await.unwrap();
        assert!(!checked.is_empty());
        for target in &checked {
            assert!(local(ip(target)), "{target}");
        }
        let public = targets(&server("203.0.113.9", Tls::Off)).await.unwrap_err();
        assert_eq!(public.key(), PUBLIC_ADDRESS);
        let mapped = targets(&server("::ffff:198.51.100.1", Tls::Off))
            .await
            .unwrap_err();
        assert_eq!(mapped.key(), PUBLIC_ADDRESS);
        let verified = targets(&server("LocalHost", Tls::Verify { ca: None }))
            .await
            .unwrap();
        assert_eq!(verified, ["localhost"]);
        for (host, tls) in [
            ("169.254.169.254", Tls::Verify { ca: None }),
            ("fe80::1", Tls::Verify { ca: None }),
            ("0.0.0.0", Tls::Off),
            ("169.254.1.1", Tls::Off),
        ] {
            assert_eq!(
                targets(&server(host, tls)).await.unwrap_err().key(),
                HOST,
                "{host}"
            );
        }
        for bad in [
            "/var/run/postgresql",
            "db host",
            "db;x",
            "",
            "[::1]",
            "db_1.local",
        ] {
            assert_eq!(
                targets(&server(bad, Tls::Off)).await.unwrap_err().key(),
                HOST,
                "{bad}"
            );
        }
    }
}
