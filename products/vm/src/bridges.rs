use std::time::Duration;

use keel::sdk::serde_json::{self, Value};
use keel::setup::{Fault, Setup};

const INTERFACES: &str = "/sys/class/net";
const LOWER: &str = "lower_";
const MOST_LAYERS: usize = 4;
const OF_LIBVIRT: &str = "virbr";
const OF_OTHERS: [&str; 4] = ["docker", "podman", "cni-podman", OF_LIBVIRT];
const OF_DOCKER: &str = "br-";
const DIGITS_OF_DOCKER: usize = 12;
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
    addresses: Vec<String>,
    gateways: Vec<String>,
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
        uplink.for_ifupdown(&bridge)
    } else {
        IN_WORDS.to_owned()
    };
    let first = written_again(setup)?;
    let last = format!(
        "keep the console of the server at hand, a mistake here cuts its network off; afterwards: keel vm setup --bridge {bridge}:untagged"
    );
    let lines = first.iter().chain([&text]).flat_map(|text| text.lines());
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
    let routes = [
        asked(&["-json", "-4", "route", "show", "default"])?,
        asked(&["-json", "-6", "route", "show", "default"])?,
    ];
    let Some(port) = routes.iter().find_map(|found| found[0]["dev"].as_str()) else {
        return Ok(None);
    };
    if !is_there(setup, port, "device")? {
        return Ok(None);
    }
    let link = asked(&["-json", "address", "show", "dev", port])?;
    Ok(Uplink::of(port, &link[0], &routes))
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
                continue;
            }
            let local = address["local"].as_str()?;
            uplink
                .addresses
                .push(format!("{local}/{}", address["prefixlen"]));
        }
        let gateways = routes.iter().filter_map(|found| {
            let is_ours = found[0]["dev"] == port && found[0]["protocol"] != "ra";
            found[0]["gateway"].as_str().filter(|_| is_ours)
        });
        uplink.gateways = gateways
            .filter(|gateway| gateway.contains(':') || !uplink.is_dynamic)
            .map(str::to_owned)
            .collect();
        Some(uplink)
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
            "this server takes its network from /etc/netplan; take the addresses, the routes and the DNS servers of {port} out of the files there, write /etc/netplan/90-{bridge}.yaml, then run netplan apply:
  network:
    version: 2
    ethernets:
      {port}: {{ dhcp4: false, dhcp6: false }}
    bridges:
      {bridge}:
        interfaces: [{port}]
        macaddress: \"{mac}\"
        dhcp4: {}
        addresses: {addresses}
        routes: [{}]
        parameters: {{ stp: false, forward-delay: 0 }}
the DNS servers of {port}, when it named any, go to {bridge}",
            self.is_dynamic,
            routes.join(", ")
        )
    }

    fn for_networkd(&self, bridge: &str) -> String {
        let Self { port, mac, .. } = self;
        let dhcp = match self.is_dynamic {
            true => "ipv4",
            false => "no",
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
        format!(
            "this server takes its network from /etc/network/interfaces; run apt-get install bridge-utils, take the lines of {port} out of that file and of the files in /etc/network/interfaces.d, put this into /etc/network/interfaces, then restart the server:
  iface {port} inet manual
  auto {bridge}
  iface {bridge} inet {v4}    bridge_ports {port}
    bridge_hw {mac}
    bridge_stp off
    bridge_fd 0
{v6}the lines dns-nameservers of {port}, when it had any, go to {bridge}"
        )
    }
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::json;

    use super::*;

    fn uplink(addresses: Value) -> Uplink {
        let link = json!({ "address": "02:00:00:00:00:01", "addr_info": addresses });
        let route = |gateway: &str| json!([{ "dev": "eth0", "gateway": gateway }]);
        Uplink::of("eth0", &link, &[route("192.0.2.1"), route("fe80::1")]).unwrap()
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
}
