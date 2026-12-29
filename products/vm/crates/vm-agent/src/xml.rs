use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::MachineId;
use crate::firewall::InterfaceRules;
use crate::hypervisor::Confinement;
use crate::seen::{children, document, root};
use crate::spec::{Firmware, MachineSpec, OPTIONAL_FEATURES};

const NAMESPACE: &str = "https://github.com/GlobalArtInc/keel";
const DIGEST_BYTES: usize = 8;
const LETTERS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Board {
    Q35,
    Virt,
}

pub(crate) struct OnNode<'a> {
    pub(crate) machine: MachineId,
    pub(crate) epoch: i64,
    pub(crate) spec_rev: i64,
    pub(crate) board: Board,
    pub(crate) machine_type: &'a str,
    pub(crate) confinement: Confinement,
    pub(crate) disks: &'a [String],
    pub(crate) seed: Option<&'a str>,
    pub(crate) variables: &'a str,
    pub(crate) interfaces: &'a [InterfaceRules],
}

impl Board {
    pub(crate) fn of(arch: &str) -> Option<Self> {
        match arch {
            "x86_64" => Some(Board::Q35),
            "aarch64" => Some(Board::Virt),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Board::Q35 => "q35",
            Board::Virt => "virt",
        }
    }

    pub(crate) fn boots(self, firmware: Firmware) -> bool {
        self == Board::Q35 || firmware == Firmware::Uefi
    }

    fn arch(self) -> &'static str {
        match self {
            Board::Q35 => "x86_64",
            Board::Virt => "aarch64",
        }
    }

    fn features(self) -> &'static str {
        match self {
            Board::Q35 => {
                r#"  <features>
    <acpi/>
    <apic/>
    <vmport state="off"/>
  </features>
"#
            }
            Board::Virt => {
                r"  <features>
    <acpi/>
  </features>
"
            }
        }
    }

    fn clock(self) -> &'static str {
        match self {
            Board::Q35 => {
                r#"  <clock offset="utc">
    <timer name="rtc" tickpolicy="catchup"/>
    <timer name="pit" tickpolicy="delay"/>
    <timer name="hpet" present="no"/>
  </clock>
"#
            }
            Board::Virt => {
                r#"  <clock offset="utc"/>
"#
            }
        }
    }

    fn sleep(self) -> &'static str {
        match self {
            Board::Q35 => {
                r#"  <pm>
    <suspend-to-mem enabled="no"/>
    <suspend-to-disk enabled="no"/>
  </pm>
"#
            }
            Board::Virt => "",
        }
    }

    fn watchdog(self) -> &'static str {
        match self {
            Board::Q35 => "itco",
            Board::Virt => "i6300esb",
        }
    }
}

pub(crate) fn name(machine: MachineId) -> String {
    format!("keel-{}", machine.id())
}

pub(crate) fn describe(spec: &MachineSpec, node: &OnNode<'_>) -> String {
    let (head, rest) = (head(spec, node), rest(spec, node));
    let digest: String = Sha256::digest(format!("{head}{rest}").as_bytes())
        .iter()
        .take(DIGEST_BYTES)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        r#"{head}  <metadata>
    <keel:machine xmlns:keel="{NAMESPACE}" version="{}.{}.{digest}"/>
  </metadata>
{rest}"#,
        node.epoch, node.spec_rev
    )
}

pub(crate) fn version(description: &str) -> Option<String> {
    let document = document(description)?;
    children(root(&document, "domain")?, "metadata")
        .flat_map(|metadata| metadata.children())
        .find(|node| node.has_tag_name((NAMESPACE, "machine")))
        .and_then(|machine| machine.attribute("version"))
        .map(str::to_owned)
}

pub(crate) fn template(description: &str) -> Option<PathBuf> {
    let document = document(description)?;
    let nvram = children(root(&document, "domain")?, "os")
        .flat_map(|os| children(os, "nvram"))
        .next()?;
    nvram.attribute("template").map(PathBuf::from)
}

fn head(spec: &MachineSpec, node: &OnNode<'_>) -> String {
    format!(
        r#"<domain type="kvm">
  <name>{}</name>
  <uuid>{}</uuid>
  <title>{}</title>
"#,
        name(node.machine),
        node.machine.uuid(),
        escaped(&spec.name),
    )
}

fn rest(spec: &MachineSpec, node: &OnNode<'_>) -> String {
    let board = node.board;
    let mut devices: String = (node.disks.iter().enumerate())
        .map(|(place, path)| disk(place, path))
        .collect();
    devices.extend(node.seed.map(|path| seed(node.disks.len(), path)));
    devices.extend(node.interfaces.iter().map(interface));
    format!(
        r#"  <memory unit="MiB">{memory}</memory>
  <vcpu placement="static">{vcpus}</vcpu>
{firmware}{features}{processor}{clock}  <on_poweroff>destroy</on_poweroff>
  <on_reboot>restart</on_reboot>
  <on_crash>destroy</on_crash>
{sleep}  <devices>
{devices}    <controller type="usb" model="qemu-xhci"/>
    <input type="tablet" bus="usb"/>
    <input type="keyboard" bus="usb"/>
    <graphics type="vnc">
      <listen type="none"/>
    </graphics>
    <video>
      <model type="virtio"/>
    </video>
    <serial type="pty"/>
    <console type="pty">
      <target type="serial"/>
    </console>
    <channel type="unix">
      <target type="virtio" name="org.qemu.guest_agent.0"/>
    </channel>
    <rng model="virtio">
      <backend model="random">/dev/urandom</backend>
    </rng>
    <memballoon model="virtio"/>
    <watchdog model="{watchdog}" action="reset"/>
  </devices>
  <seclabel type="dynamic" model="{model}" relabel="yes"/>
</domain>
"#,
        memory = spec.memory_mib,
        vcpus = spec.vcpus,
        firmware = firmware(spec.firmware, node),
        features = board.features(),
        processor = processor(spec, board),
        clock = board.clock(),
        sleep = board.sleep(),
        watchdog = board.watchdog(),
        model = node.confinement.model(),
    )
}

fn firmware(firmware: Firmware, node: &OnNode<'_>) -> String {
    let machine = format!(
        r#"    <type arch="{}" machine="{}">hvm</type>
"#,
        node.board.arch(),
        escaped(node.machine_type)
    );
    match firmware {
        Firmware::Bios => format!("  <os>\n{machine}  </os>\n"),
        Firmware::Uefi => format!(
            r#"  <os firmware="efi">
{machine}    <firmware>
      <feature enabled="no" name="secure-boot"/>
    </firmware>
    <loader format="raw"/>
    <nvram format="raw">{}</nvram>
  </os>
"#,
            escaped(node.variables)
        ),
    }
}

fn processor(spec: &MachineSpec, board: Board) -> String {
    let topology = format!(
        r#"    <topology sockets="1" cores="{}" threads="1"/>
"#,
        spec.vcpus
    );
    if board == Board::Virt {
        return format!("  <cpu mode=\"host-passthrough\">\n{topology}  </cpu>\n");
    }
    let required = features("require", &spec.cpu_level.features());
    let optional = features("optional", &OPTIONAL_FEATURES);
    format!(
        r#"  <cpu mode="custom" match="exact" check="partial">
    <model fallback="forbid">kvm64</model>
{topology}{required}{optional}  </cpu>
"#
    )
}

fn features(policy: &str, names: &[&str]) -> String {
    let feature = |name| {
        format!(
            r#"    <feature policy="{policy}" name="{name}"/>
"#
        )
    };
    names.iter().map(feature).collect()
}

fn disk(place: usize, path: &str) -> String {
    let boot = match place {
        0 => "      <boot order=\"1\"/>\n",
        _ => "",
    };
    format!(
        r#"    <disk type="file" device="disk">
      <driver name="qemu" type="qcow2" cache="none" discard="unmap" error_policy="enospace"/>
      <source file="{}"/>
      <backingStore/>
      <target dev="{}" bus="virtio"/>
{boot}    </disk>
"#,
        escaped(path),
        target(place),
    )
}

fn seed(place: usize, path: &str) -> String {
    format!(
        r#"    <disk type="file" device="disk">
      <driver name="qemu" type="raw"/>
      <source file="{}"/>
      <backingStore/>
      <target dev="{}" bus="virtio"/>
      <readonly/>
    </disk>
"#,
        escaped(path),
        target(place),
    )
}

fn target(place: usize) -> String {
    let letter = |place: usize| char::from(LETTERS[place % LETTERS.len()]);
    match place / LETTERS.len() {
        0 => format!("vd{}", letter(place)),
        round => format!("vd{}{}", letter(round - 1), letter(place)),
    }
}

fn interface(card: &InterfaceRules) -> String {
    let vlan = card.vlan().map_or(String::new(), |vlan| {
        format!(
            r#"      <vlan>
        <tag id="{vlan}"/>
      </vlan>
"#
        )
    });
    format!(
        r#"    <interface type="bridge">
      <mac address="{}"/>
      <source bridge="{}"/>
{vlan}      <target dev="{}"/>
      <model type="virtio"/>
    </interface>
"#,
        card.mac(),
        escaped(card.bridge()),
        escaped(card.name()),
    )
}

fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(all(test, feature = "testing"))]
mod tests;
