use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use keel::prelude::*;

pub(crate) const FIELD: &str = "target";
pub(crate) const TARGET_MAX: usize = 64;

const REFUSED: &str = "hosting.site.error.target";
const SCHEME: &str = "http://";
const PORT_MIN: u16 = 1024;
const PORTS_REFUSED: [u16; 7] = [1500, 1501, 1502, 2375, 2376, 3306, 5432];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    address: IpAddr,
    port: u16,
}

impl Target {
    pub(crate) fn parse(value: &str) -> Result<Self> {
        value
            .strip_prefix(SCHEME)
            .and_then(|rest| rest.parse::<SocketAddr>().ok())
            .map(|socket| Self {
                address: socket.ip(),
                port: socket.port(),
            })
            .filter(|target| target.to_string() == value && target.admitted())
            .ok_or_else(|| {
                KeelError::validation(REFUSED)
                    .field(FIELD)
                    .param("target", value)
            })
    }

    pub(crate) fn vars(self, own_body: bool) -> Value {
        json!({ "address": self.address.to_string(), "port": self.port, "own_body": own_body })
    }

    fn admitted(self) -> bool {
        let near = match self.address {
            IpAddr::V4(address) => {
                address == Ipv4Addr::LOCALHOST || address.is_private() || is_shared(address)
            }
            IpAddr::V6(address) => address.is_unique_local(),
        };
        near && self.port >= PORT_MIN && !PORTS_REFUSED.contains(&self.port)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SCHEME}{}", SocketAddr::new(self.address, self.port))
    }
}

fn is_shared(address: Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    first == 100 && (64..128).contains(&second)
}

#[cfg(test)]
mod tests {
    use minijinja::{Environment, ErrorKind, UndefinedBehavior};

    use super::*;

    const TEMPLATE: &str = include_str!("../templates/panel/nginx-site.conf.j2");

    const ADMITTED: [(&str, u16); 12] = [
        ("127.0.0.1", 1024),
        ("127.0.0.1", 65535),
        ("10.0.0.0", 3000),
        ("10.255.255.255", 3000),
        ("172.16.0.1", 3000),
        ("172.31.255.254", 3000),
        ("192.168.1.10", 1499),
        ("192.168.1.10", 1503),
        ("100.64.0.1", 8080),
        ("100.127.255.254", 8080),
        ("fc00::1", 3000),
        ("fdff:ffff::9", 3000),
    ];
    const FOREIGN: [&str; 21] = [
        "0.0.0.0",
        "8.8.8.8",
        "9.255.255.255",
        "11.0.0.1",
        "100.63.255.255",
        "100.128.0.1",
        "127.0.0.2",
        "169.254.169.254",
        "172.15.255.255",
        "172.32.0.1",
        "192.167.1.1",
        "192.169.1.1",
        "224.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "::ffff:127.0.0.1",
        "fb00::1",
        "fe80::1",
        "fc::1",
        "2001:db8::1",
    ];
    const MALFORMED: [&str; 17] = [
        "",
        "localhost",
        "db.internal",
        "10.0.0",
        "10.0.0.1.2",
        "10.0.0.256",
        "10.0.0.01",
        "010.0.0.1",
        "+10.0.0.1",
        "10.0.0.1 ",
        "10.0.0.1\n",
        "10.0.0.1; proxy_pass http://8.8.8.8",
        "10.0.0.1@8.8.8.8",
        "0x0a000001",
        "FD00::1",
        "fd00::1%1",
        "fd00::1]:80/;x[",
    ];
    const PORTS: [u16; 11] = [0, 22, 80, 1023, 1500, 1501, 1502, 2375, 2376, 3306, 5432];

    fn address_of(address: &str, port: &str) -> String {
        if address.contains(':') {
            format!("http://[{address}]:{port}")
        } else {
            format!("http://{address}:{port}")
        }
    }

    fn rendered(vars: Value) -> std::result::Result<String, ErrorKind> {
        let mut env = Environment::new();
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        env.set_keep_trailing_newline(true);
        env.render_named_str("panel/nginx-site.conf.j2", TEMPLATE, vars)
            .map_err(|error| error.kind())
    }

    fn vars(target: Value) -> Value {
        json!({
            "domain": "app.example",
            "aliases": [],
            "home": "/var/www/alice",
            "root": "/var/www/alice/app.example",
            "socket": null,
            "suspended": false,
            "acme": null,
            "tls": null,
            "target": target,
            "custom": [],
            "refused": "",
            "refused_address": "",
            "refused_port": "",
        })
    }

    fn served(target: Value) -> std::result::Result<String, ErrorKind> {
        rendered(vars(target))
    }

    #[test]
    fn only_a_block_with_a_certificate_sends_http_to_https_and_reads_its_own_lines_first() {
        let target = json!({ "address": "127.0.0.1", "port": 3000, "own_body": false });
        let plain = served(target.clone()).expect("a block without a certificate");
        assert!(!plain.contains("keel_to_https"), "{plain}");

        let mut vars = vars(target);
        vars["tls"] = json!({ "certificate": "/etc/ssl/a.crt", "key": "/etc/ssl/a.key" });
        vars["custom"] = json!(["set $keel_to_https off;"]);
        let block = rendered(vars).expect("a block with a certificate");
        let at = |line: &str| {
            block
                .find(&format!("\n    {line}\n"))
                .unwrap_or_else(|| panic!("{line} in {block}"))
        };
        let own = at("set $keel_to_https off;");
        assert!(at("set $keel_to_https on;") < own, "{block}");
        assert!(own < at("if ($scheme = https) {"), "{block}");
        assert!(own < at("if ($keel_to_https = on) {"), "{block}");
    }

    #[test]
    fn the_module_and_the_template_admit_the_near_networks_and_the_free_ports() {
        for (address, port) in ADMITTED {
            let text = address_of(address, &port.to_string());
            let target = Target::parse(&text).unwrap_or_else(|_| panic!("{text}"));
            assert_eq!(target.to_string(), text);
            let block = served(target.vars(false)).unwrap_or_else(|kind| panic!("{text}: {kind}"));
            assert!(
                block.contains(&format!("        proxy_pass {text};\n")),
                "{block}"
            );
        }
    }

    #[test]
    fn the_module_and_the_template_both_refuse_any_other_address() {
        for address in FOREIGN.iter().chain(&MALFORMED) {
            let error = Target::parse(&address_of(address, "3000")).expect_err(address);
            assert_eq!(error.key(), REFUSED, "{address}");
            assert_eq!(error.field_path(), Some(FIELD), "{address}");
            let refused = served(json!({ "address": address, "port": 3000 }));
            assert_eq!(refused, Err(ErrorKind::UnknownFilter), "{address:?}");
        }
    }

    #[test]
    fn the_module_and_the_template_both_refuse_a_reserved_port() {
        for port in PORTS {
            assert!(
                Target::parse(&address_of("127.0.0.1", &port.to_string())).is_err(),
                "{port}"
            );
            let refused = served(json!({ "address": "127.0.0.1", "port": port }));
            assert_eq!(refused, Err(ErrorKind::UnknownFilter), "{port}");
        }
    }

    #[test]
    fn a_target_is_an_http_address_and_a_port_and_nothing_else() {
        for text in [
            "",
            "127.0.0.1:3000",
            "https://127.0.0.1:3000",
            "HTTP://127.0.0.1:3000",
            "http://127.0.0.1",
            "http://127.0.0.1:",
            "http://127.0.0.1:03000",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:3000/",
            "http://127.0.0.1:3000/admin",
            "http://user@127.0.0.1:3000",
            "http://fd00::1:3000",
            "http://unix:/run/keel/core.sock",
        ] {
            assert!(Target::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn the_template_refuses_a_target_of_another_shape_whatever_else_it_was_sent() {
        for target in [
            json!("http://127.0.0.1:3000"),
            json!({ "port": 3000 }),
            json!({ "address": "127.0.0.1" }),
            json!({ "address": "127.0.0.1", "port": "3000" }),
            json!({ "address": "127.0.0.1", "port": 3000.5 }),
            json!({ "address": "127.0.0.1", "port": 65536 }),
            json!({ "address": "127.0.0.1", "port": -1 }),
            json!({ "address": ["fd00", ":"], "port": 3000 }),
            json!({ "address": { "127.0.0.1": 1 }, "port": 3000 }),
            json!({ "address": "8.8.8.8", "port": 3000, "refused": "", "refused_address": "" }),
        ] {
            assert!(served(target.clone()).is_err(), "{target}");
        }
    }
}
