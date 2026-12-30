use std::time::Duration;

use keel::sdk::serde_json::{self, Value};
use keel::setup::{Fault, Setup};

const INTERFACES: &str = "/sys/class/net";
const OF_V6: &str = "/proc/net/if_inet6";
const LOWER: &str = "lower_";
const MOST_LAYERS: usize = 4;
const OF_LIBVIRT: &str = "virbr";
const OF_OTHERS: [&str; 4] = ["docker", "podman", "cni-podman", OF_LIBVIRT];
const OF_DOCKER: &str = "br-";
const DIGITS_OF_DOCKER: usize = 12;
const NAMED: usize = 3;
const LEASED_V6: u64 = 128;
const FOR_AN_ANSWER: Duration = Duration::from_secs(10);
const SETTINGS: [&str; 3] = [
    "/etc/netplan",
    "/etc/network/interfaces.d",
    "/etc/systemd/network",
];
const OF_CLOUD_INIT: &str = "cloud-init";
const CLOUD: &str = "/etc/cloud/cloud.cfg.d";
const LEFT_ALONE: &str = "/etc/cloud/cloud.cfg.d/99-keel-network.cfg";
const IN_WORDS: &str = "make a bridge over the interface that carries the address of this server, be it a network card, a bond or a VLAN, leave the settings of that interface as they are, move the address and the default route from it to the bridge, give the bridge its MAC address and turn STP off";

#[derive(Debug, Default)]
struct Uplink {
    port: String,
    mac: String,
    is_dynamic: bool,
    is_dynamic_v6: bool,
    addresses: Vec<String>,
    gateways: Vec<String>,
    left: Vec<String>,
}

pub(crate) fn with_a_card(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    let mut found = Vec::new();
    for name in setup.names(INTERFACES)? {
        if is_of_others(&name) || !is_there(setup, &name, "bridge")? {
            continue;
        }
        for port in setup.names(&format!("{INTERFACES}/{name}/brif"))? {
            if is_physical(setup, &port, MOST_LAYERS)? {
                found.push(name);
                break;
            }
        }
    }
    Ok(found)
}

pub(crate) fn of_libvirt(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    let mut found = Vec::new();
    for name in setup.names(INTERFACES)? {
        if name.starts_with(OF_LIBVIRT) && is_there(setup, &name, "bridge")? {
            found.push(name);
        }
    }
    Ok(found)
}

fn is_there(setup: &Setup<'_>, name: &str, inside: &str) -> Result<bool, Fault> {
    let path = format!("{INTERFACES}/{name}/{inside}");
    Ok(setup.look(&path)?.is_some())
}

fn is_of_others(name: &str) -> bool {
    let is_of_docker = |rest: &str| {
        rest.len() == DIGITS_OF_DOCKER && rest.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    OF_OTHERS.iter().any(|start| name.starts_with(start))
        || name.strip_prefix(OF_DOCKER).is_some_and(is_of_docker)
}

fn is_physical(setup: &Setup<'_>, name: &str, layers: usize) -> Result<bool, Fault> {
    if is_there(setup, name, "device")? {
        return Ok(true);
    }
    if layers == 0 {
        return Ok(false);
    }
    for entry in setup.names(&format!("{INTERFACES}/{name}"))? {
        if let Some(lower) = entry.strip_prefix(LOWER)
            && is_physical(setup, lower, layers - 1)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn advice(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    let Some(uplink) = uplink(setup)? else {
        return Ok(vec![IN_WORDS.to_owned()]);
    };
    if !uplink.left.is_empty() {
        return Ok(vec![uplink.in_words("routes", &uplink.left)]);
    }
    let mut names = (0..=u8::MAX).map(|number| format!("br{number}"));
    let is_free = |name: &String| matches!(is_there(setup, name, ""), Ok(false));
    let Some(bridge) = names.find(|name| is_free(name)) else {
        return Ok(vec![IN_WORDS.to_owned()]);
    };
    let of_netplan = setup.names(SETTINGS[0])?;
    let networkd = ["is-active", "systemd-networkd.service"];
    let text = if of_netplan.iter().any(|name| name.ends_with(".yaml")) {
        uplink.for_netplan(&bridge)
    } else if setup.ask("systemctl", &networkd, FOR_AN_ANSWER)?.out.trim() == "active" {
        uplink.for_networkd(&bridge)
    } else if setup.look("/etc/network/interfaces")?.is_some() {
        let lost = uplink.lost_by_ifupdown();
        if !lost.is_empty() {
            return Ok(vec![uplink.in_words("settings", &lost)]);
        }
        uplink.for_ifupdown(&bridge)
    } else {
        IN_WORDS.to_owned()
    };
    let first = [written_again(setup)?, uplink.warning(&bridge)];
    let last = format!(
        "keep the console of the server at hand, a mistake here cuts its network off; afterwards: keel vm setup --bridge {bridge}:untagged"
    );
    let lines = first
        .iter()
        .flatten()
        .chain([&text])
        .flat_map(|text| text.lines());
    Ok(lines.map(str::to_owned).chain([last]).collect())
}

fn written_again(setup: &Setup<'_>) -> Result<Option<String>, Fault> {
    if setup.look(CLOUD)?.is_none() || setup.look(LEFT_ALONE)?.is_some() {
        return Ok(None);
    }
    for folder in SETTINGS {
        let names = setup.names(folder)?;
        if let Some(name) = names.iter().find(|name| name.contains(OF_CLOUD_INIT)) {
            return Ok(Some(format!(
                "cloud-init has written {folder}/{name}, and some clouds make it write that file again whenever the server starts; first tell it to leave the network to you:
  echo 'network: {{ config: disabled }}' >{LEFT_ALONE}"
            )));
        }
    }
    Ok(None)
}

fn uplink(setup: &Setup<'_>) -> Result<Option<Uplink>, Fault> {
    if !setup.has("ip") {
        return Ok(None);
    }
    let asked = |args: &[&str]| {
        let answer = setup.ask("ip", args, FOR_AN_ANSWER)?;
        Ok::<Value, Fault>(match answer.status.success() {
            true => serde_json::from_str(&answer.out).unwrap_or_default(),
            false => Value::Null,
        })
    };
    let mut routes = vec![asked(&["-json", "-4", "route", "show", "table", "all"])?];
    if setup.look(OF_V6)?.is_some() {
        routes.push(asked(&["-json", "-6", "route", "show", "table", "all"])?);
    }
    let first = |found: &Value| found.as_array()?.iter().find(is_default).cloned();
    let defaults: Vec<Value> = routes.iter().filter_map(first).collect();
    let Some(port) = defaults.iter().find_map(|route| route["dev"].as_str()) else {
        return Ok(None);
    };
    if !is_there(setup, port, "device")? {
        return Ok(None);
    }
    let link = asked(&["-json", "address", "show", "dev", port])?;
    Ok(Uplink::of(port, &link[0], &routes))
}

fn is_default(route: &&Value) -> bool {
    route["dst"] == "default" && route["table"].is_null() && route["type"].is_null()
}

fn is_over(route: &Value, port: &str) -> bool {
    let mut hops = route["nexthops"].as_array().into_iter().flatten();
    route["dev"] == port || hops.any(|hop| hop["dev"] == port)
}

fn told(route: &Value) -> String {
    let to = route["dst"].as_str().unwrap_or("one without a destination");
    match route["gateway"].as_str() {
        Some(via) => format!("{to} via {via}"),
        None => to.to_owned(),
    }
}

impl Uplink {
    fn of(port: &str, link: &Value, routes: &[Value]) -> Option<Self> {
        let mut uplink = Self {
            port: port.to_owned(),
            mac: link["address"].as_str()?.to_owned(),
            ..Self::default()
        };
        for address in link["addr_info"].as_array()? {
            if address["scope"] != "global" {
                continue;
            }
            if address["dynamic"] == true {
                uplink.is_dynamic |= address["family"] == "inet";
                uplink.is_dynamic_v6 |=
                    address["family"] == "inet6" && address["prefixlen"] == LEASED_V6;
                continue;
            }
            let local = address["local"].as_str()?;
            uplink
                .addresses
                .push(format!("{local}/{}", address["prefixlen"]));
        }
        let families = [(true, uplink.is_dynamic), (false, uplink.is_dynamic_v6)];
        for (found, (is_v4, is_leased)) in routes.iter().zip(families) {
            let mut is_first = true;
            for route in found.as_array()? {
                let is_here = is_over(route, port);
                let protocol = route["protocol"].as_str();
                let comes_back = match protocol {
                    Some("kernel" | "ra") => true,
                    Some("dhcp") => is_leased,
                    _ => false,
                };
                if is_here && comes_back {
                    continue;
                }
                let is_best = is_first && is_default(&route);
                is_first &= !is_default(&route);
                let is_of_the_lease = is_v4 && is_leased;
                if !is_here || is_best && is_of_the_lease && protocol.is_none() {
                    continue;
                }
                match route["gateway"].as_str() {
                    Some(via) if is_best && !is_of_the_lease => {
                        uplink.gateways.push(via.to_owned());
                    }
                    _ => uplink.left.push(told(route)),
                }
            }
        }
        Some(uplink)
    }

    fn in_words(&self, what: &str, lost: &[String]) -> String {
        let Self { port, .. } = self;
        let named: Vec<&str> = lost.iter().take(NAMED).map(String::as_str).collect();
        format!(
            "{port} has {what} that ready lines would lose, {} in all, such as {}, so there are no ready lines for this server: {IN_WORDS}, and move these {what} to the bridge as well",
            lost.len(),
            named.join(", ")
        )
    }

    fn warning(&self, bridge: &str) -> Option<String> {
        let Self { port, .. } = self;
        (self.is_dynamic || self.is_dynamic_v6).then(|| {
            format!(
                "{port} has its address from DHCP, and {bridge} asks for one with the same MAC address but under a new identifier: some DHCP servers then give another address, and the console of the server shows which one"
            )
        })
    }

    fn for_netplan(&self, bridge: &str) -> String {
        let Self { port, mac, .. } = self;
        let addresses = Value::from(self.addresses.clone());
        let routes: Vec<String> = self
            .gateways
            .iter()
            .map(|via| format!("{{ to: default, via: \"{via}\", on-link: true }}"))
            .collect();
        format!(
            "this server takes its network from /etc/netplan; take the addresses, the routes and the DNS servers of {port} out of the files there; when an entry of another name there describes {port}, by match and set-name, set dhcp4 and dhcp6 to false in that entry, put its name into interfaces below and leave ethernets out; write /etc/netplan/90-{bridge}.yaml, then run netplan apply:
  network:
    version: 2
    ethernets:
      {port}: {{ dhcp4: false, dhcp6: false }}
    bridges:
      {bridge}:
        interfaces: [{port}]
        macaddress: \"{mac}\"
        dhcp4: {}
        dhcp6: {}
        addresses: {addresses}
        routes: [{}]
        parameters: {{ stp: false, forward-delay: 0 }}
the DNS servers of {port}, when it named any, go to {bridge}",
            self.is_dynamic,
            self.is_dynamic_v6,
            routes.join(", ")
        )
    }

    fn for_networkd(&self, bridge: &str) -> String {
        let Self { port, mac, .. } = self;
        let dhcp = match (self.is_dynamic, self.is_dynamic_v6) {
            (true, true) => "yes",
            (true, false) => "ipv4",
            (false, true) => "ipv6",
            (false, false) => "no",
        };
        let addresses = self.addresses.iter().map(|at| format!("  Address={at}\n"));
        let addresses: String = addresses.collect();
        let routes = self
            .gateways
            .iter()
            .map(|via| format!("  [Route]\n  Gateway={via}\n  GatewayOnLink=yes\n"));
        let routes: String = routes.collect();
        format!(
            "this server takes its network from systemd-networkd; write three files, then run networkctl reload:
/etc/systemd/network/05-{bridge}.netdev
  [NetDev]
  Name={bridge}
  Kind=bridge
  MACAddress={mac}
  [Bridge]
  STP=no
  ForwardDelaySec=0
/etc/systemd/network/05-{port}.network
  [Match]
  Name={port}
  [Network]
  Bridge={bridge}
/etc/systemd/network/05-{bridge}.network
  [Match]
  Name={bridge}
  [Network]
  DHCP={dhcp}
{addresses}{routes}the lines DNS= of {port}, when it had any, go to [Network] of {bridge}"
        )
    }

    fn lost_by_ifupdown(&self) -> Vec<String> {
        let mut lost = Vec::new();
        for (is_v6, kept) in [(false, usize::from(!self.is_dynamic)), (true, 1)] {
            let of_it = |text: &&String| text.contains(':') == is_v6;
            let addresses = self.addresses.iter().filter(of_it);
            lost.extend(addresses.skip(kept).map(|at| format!("the address {at}")));
            if !self.addresses.iter().any(|text| of_it(&text)) {
                let gateways = self.gateways.iter().filter(of_it);
                lost.extend(gateways.map(|via| format!("the gateway {via}")));
            }
        }
        lost
    }

    fn for_ifupdown(&self, bridge: &str) -> String {
        let Self { port, mac, .. } = self;
        let family = |is_v6: bool| {
            let of_it = |text: &&String| text.contains(':') == is_v6;
            let address = self.addresses.iter().find(of_it)?;
            let gateway = self.gateways.iter().find(of_it);
            let gateway = gateway.map(|via| match address.ends_with("/32") {
                true => format!("    gateway {via}\n    pointopoint {via}\n"),
                false => format!("    gateway {via}\n"),
            });
            Some(format!(
                "    address {address}\n{}",
                gateway.unwrap_or_default()
            ))
        };
        let v4 = match family(false) {
            Some(lines) if !self.is_dynamic => format!("static\n{lines}"),
            _ => "dhcp\n".to_owned(),
        };
        let v6 = family(true)
            .map(|lines| format!("  iface {bridge} inet6 static\n{lines}"))
            .unwrap_or_default();
        let leased_v6 = match self.is_dynamic_v6 {
            true => format!("  iface {bridge} inet6 dhcp\n"),
            false => String::new(),
        };
        format!(
            "this server takes its network from /etc/network/interfaces; run apt-get install bridge-utils, take the lines of {port} out of that file and of the files in /etc/network/interfaces.d, put this into /etc/network/interfaces, then restart the server:
  iface {port} inet manual
  auto {bridge}
  iface {bridge} inet {v4}    bridge_ports {port}
    bridge_hw {mac}
    bridge_stp off
    bridge_fd 0
{v6}{leased_v6}the lines dns-nameservers of {port}, when it had any, go to {bridge}"
        )
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::json;

    use super::*;

    fn uplink(addresses: Value) -> Uplink {
        let link = json!({ "address": "02:00:00:00:00:01", "addr_info": addresses });
        let route = |gateway: &str| json!([default(gateway)]);
        Uplink::of("eth0", &link, &[route("192.0.2.1"), route("fe80::1")]).unwrap()
    }

    fn default(gateway: &str) -> Value {
        json!({ "dst": "default", "gateway": gateway, "dev": "eth0", "flags": [] })
    }

    fn left(is_dynamic: bool, v4: Value, v6: Value) -> Vec<String> {
        let addresses = [address("192.0.2.10", 24, is_dynamic)];
        let link = json!({ "address": "02:00:00:00:00:01", "addr_info": addresses });
        Uplink::of("eth0", &link, &[v4, v6]).unwrap().left
    }

    fn address(local: &str, length: u8, is_dynamic: bool) -> Value {
        json!({ "family": if local.contains(':') { "inet6" } else { "inet" }, "local": local, "prefixlen": length, "scope": "global", "dynamic": is_dynamic })
    }

    #[test]
    fn bridges_of_containers_and_of_libvirt_are_told_by_their_names() {
        for name in ["docker0", "br-0a1b2c3d4e5f", "podman1", "virbr0"] {
            assert!(is_of_others(name), "{name}");
        }
        for name in ["br0", "br-lan", "vmbr0", "br-0a1b2c3d4e5"] {
            assert!(!is_of_others(name), "{name}");
        }
    }

    #[test]
    fn the_lines_carry_the_address_the_routes_and_the_mac_to_the_bridge() {
        let fixed = uplink(json!([
            address("192.0.2.10", 24, false),
            address("2001:db8::10", 64, false)
        ]));
        let netplan = fixed.for_netplan("br0");
        assert!(netplan.contains("then run netplan apply:\n"), "{netplan}");
        for line in [
            "        addresses: [\"192.0.2.10/24\",\"2001:db8::10/64\"]\n",
            "        routes: [{ to: default, via: \"192.0.2.1\", on-link: true }, { to: default, via: \"fe80::1\", on-link: true }]\n",
            "        dhcp4: false\n",
            "        macaddress: \"02:00:00:00:00:01\"\n",
        ] {
            assert!(netplan.contains(line), "{line}{netplan}");
        }
        assert!(fixed.for_networkd("br0").contains(
            "  DHCP=no\n  Address=192.0.2.10/24\n  Address=2001:db8::10/64\n  [Route]\n  Gateway=192.0.2.1\n"
        ));
        assert!(fixed.for_ifupdown("br0").contains(
            "  iface br0 inet static\n    address 192.0.2.10/24\n    gateway 192.0.2.1\n    bridge_ports eth0\n"
        ));
        let single = uplink(json!([address("192.0.2.10", 32, false)]));
        let ifupdown = single.for_ifupdown("br0");
        assert!(ifupdown.contains("    pointopoint 192.0.2.1\n"));
        let leased = uplink(json!([address("192.0.2.10", 24, true)]));
        assert_eq!(leased.gateways, ["fe80::1"]);
        assert!(leased.for_ifupdown("br0").contains("inet dhcp\n"));
        assert!(leased.for_networkd("br0").contains("  DHCP=ipv4\n"));
    }

    #[test]
    fn a_lease_of_dhcpv6_is_asked_for_by_the_bridge_and_an_address_of_ra_is_not() {
        let v6 = address("2001:db8::a1", 128, true);
        for (addresses, netplan, networkd) in [
            (json!([v6]), "dhcp4: false\n        dhcp6: true\n", "ipv6"),
            (
                json!([v6, address("192.0.2.10", 24, true)]),
                "dhcp4: true\n        dhcp6: true\n",
                "yes",
            ),
        ] {
            let leased = uplink(addresses);
            assert_eq!(leased.addresses, [""; 0]);
            assert!(leased.for_netplan("br0").contains(netplan));
            let line = format!("  DHCP={networkd}\n");
            assert!(leased.for_networkd("br0").contains(&line), "{line}");
            assert!(
                leased
                    .for_ifupdown("br0")
                    .contains("  iface br0 inet6 dhcp\n")
            );
            assert!(leased.warning("br0").unwrap().contains("another address"));
        }
        let announced = uplink(json!([
            address("192.0.2.10", 24, false),
            address("2001:db8::a1", 64, true)
        ]));
        assert!(announced.for_netplan("br0").contains("dhcp6: false\n"));
        assert!(announced.for_networkd("br0").contains("  DHCP=no\n"));
        assert!(!announced.for_ifupdown("br0").contains("inet6 dhcp"));
        assert_eq!(announced.warning("br0"), None);
    }

    #[test]
    fn a_route_that_neither_the_lines_nor_the_network_bring_back_is_left() {
        const TOLD: &str = "198.51.100.0/24 via 192.0.2.254";
        let route = |protocol: &str| json!({ "dst": "198.51.100.0/24", "gateway": "192.0.2.254", "dev": "eth0", "protocol": protocol });
        let of_kernel =
            json!({ "dst": "192.0.2.0/24", "dev": "eth0", "protocol": "kernel", "scope": "link" });
        let of_ra =
            json!({ "dst": "default", "gateway": "fe80::1", "dev": "eth0", "protocol": "ra" });
        let v4 = json!([default("192.0.2.1"), of_kernel]);
        assert_eq!(
            left(false, v4.clone(), json!([of_ra, default("fe80::1")])),
            [""; 0]
        );
        assert_eq!(left(true, json!([route("dhcp")]), json!([])), [""; 0]);

        let mut by_hand = route("");
        by_hand.as_object_mut().unwrap().remove("protocol");
        let mut in_a_table = route("static");
        in_a_table["table"] = json!("100");
        let mut of_another = route("static");
        of_another["dev"] = json!("eth1");
        for (is_dynamic, route, lost) in [
            (false, route("static"), Some(TOLD)),
            (true, route("static"), Some(TOLD)),
            (true, by_hand, Some(TOLD)),
            (false, route("dhcp"), Some(TOLD)),
            (false, in_a_table, Some(TOLD)),
            (false, of_another, None),
            (false, default("192.0.2.2"), Some("default via 192.0.2.2")),
            (
                false,
                json!({ "dst": "203.0.113.0/24", "protocol": "static", "nexthops": [{ "dev": "eth1" }, { "dev": "eth0" }] }),
                Some("203.0.113.0/24"),
            ),
        ] {
            let found = left(is_dynamic, json!([default("192.0.2.1"), route]), json!([]));
            assert_eq!(found, Vec::from_iter(lost), "{is_dynamic} {route}");
        }
        let v6 = json!([default("fe80::1"), { "dst": "2001:db8:1::/48", "gateway": "fe80::2", "dev": "eth0", "protocol": "static" }]);
        assert_eq!(left(false, v4, v6), ["2001:db8:1::/48 via fe80::2"]);
    }

    #[test]
    fn routes_that_are_not_read_give_no_lines() {
        let link = json!({ "address": "02:00:00:00:00:01", "addr_info": [] });
        let v4 = json!([default("192.0.2.1")]);
        assert!(Uplink::of("eth0", &link, &[v4, Value::Null]).is_none());
    }
}
