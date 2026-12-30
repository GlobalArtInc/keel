use keel::prelude::*;
use keel::sdk::serde_json;

use super::*;
use crate::firewall::{MachineRules, interface_name};
use crate::records::MachineRecord;
use crate::scope::{Site, spec};

const GOLDEN: [(&str, &str); 3] = [
    ("q35-uefi", include_str!("q35-uefi.xml")),
    ("q35-bios", include_str!("q35-bios.xml")),
    ("virt-uefi", include_str!("virt-uefi.xml")),
];

struct Asked {
    spec: Value,
    board: Board,
    machine_type: &'static str,
    confinement: Confinement,
    epoch: i64,
    seed: Option<&'static str>,
}

fn machine() -> MachineId {
    MachineId::from("01ARZ3NDEKTSV4RRFFQ69G5FA1".parse::<Id>().unwrap())
}

fn asked() -> Asked {
    let mut spec = spec();
    let interfaces = spec["interfaces"].as_array_mut().unwrap();
    interfaces.push(json!({
        "mac": "52:54:00:aa:00:02", "bridge": "br0", "vlan": null, "addresses": [],
    }));
    let disks = spec["disks"].as_array_mut().unwrap();
    disks.push(json!({
        "id": "01ARZ3NDEKTSV4RRFFQ69G5FD2", "storage": "local", "sizeMib": 1024,
    }));
    Asked {
        spec,
        board: Board::Q35,
        machine_type: "pc-q35-11.1",
        confinement: Confinement::AppArmor,
        epoch: 10,
        seed: Some("/srv/vm/machines/01ARZ3NDEKTSV4RRFFQ69G5FA1/seed.iso"),
    }
}

fn bios() -> Asked {
    let mut asked = Asked {
        seed: None,
        confinement: Confinement::SeLinux,
        ..asked()
    };
    asked.spec["name"] = json!("web </name><x> & \"'");
    asked.spec["cpuLevel"] = json!("x86-64-v4");
    asked.spec["firmware"] = json!("bios");
    asked.spec["interfaces"] = json!([]);
    asked
}

fn virt() -> Asked {
    Asked {
        board: Board::Virt,
        machine_type: "virt-11.1",
        spec: spec(),
        ..asked()
    }
}

fn described(asked: &Asked) -> String {
    let spec: MachineSpec = serde_json::from_value(asked.spec.clone()).unwrap();
    let folder = "/srv/vm/machines/01ARZ3NDEKTSV4RRFFQ69G5FA1";
    let disks: Vec<String> = (spec.disks.iter())
        .map(|disk| format!("{folder}/{}.qcow2", disk.id))
        .collect();
    let mut named = asked.spec.clone();
    named["name"] = json!("web");
    let record: MachineRecord = serde_json::from_value(json!({
        "version": 1, "id": machine().id(), "epoch": asked.epoch, "specRev": 3,
        "ownership": "owned", "spec": named, "bootId": null, "set": machine().id(), "retired": [],
    }))
    .unwrap();
    let rules = MachineRules::of(&record, &Site::new().policy()).unwrap();
    describe(
        &spec,
        &OnNode {
            machine: machine(),
            epoch: record.epoch,
            spec_rev: record.spec_rev,
            board: asked.board,
            machine_type: asked.machine_type,
            confinement: asked.confinement,
            disks: &disks,
            seed: asked.seed,
            variables: &format!("{folder}/nvram.fd"),
            interfaces: rules.interfaces(),
        },
    )
}

#[test]
fn a_machine_is_described_as_the_golden_files_say() {
    let differing: Vec<String> = GOLDEN
        .iter()
        .zip([asked(), bios(), virt()])
        .map(|((name, golden), asked)| (name, golden, described(&asked)))
        .filter(|(_, golden, described)| described != *golden)
        .map(|(name, _, described)| format!("--- {name}.xml\n{described}"))
        .collect();
    assert!(differing.is_empty(), "{}", differing.concat());
}

#[test]
fn every_level_requires_aes_and_takes_the_protections_of_a_node_that_has_them() {
    for level in ["x86-64-v2", "x86-64-v3", "x86-64-v4"] {
        let mut asked = asked();
        asked.spec["cpuLevel"] = json!(level);
        let described = described(&asked);
        let document = document(&described).unwrap();
        let mut required = Vec::new();
        let mut optional = Vec::new();
        for feature in children(document.root_element(), "cpu")
            .flat_map(|processor| children(processor, "feature"))
        {
            let name = feature.attribute("name").unwrap();
            match feature.attribute("policy") {
                Some("require") if optional.is_empty() => required.push(name),
                Some("optional") => optional.push(name),
                other => panic!("{level}: {name} is {other:?}"),
            }
        }
        for needed in ["aes", "pclmuldq"] {
            assert!(required.contains(&needed), "{level}: {needed}");
        }
        assert_eq!(
            optional,
            [
                "amd-ssbd",
                "amd-stibp",
                "fsgsbase",
                "ibpb",
                "invpcid",
                "md-clear",
                "pcid",
                "rdrand",
                "rdseed",
                "smap",
                "smep",
                "spec-ctrl",
                "ssbd",
                "stibp",
                "umip",
                "virt-ssbd",
            ],
            "{level}"
        );
        assert!(!required.iter().any(|name| optional.contains(name)));
    }
}

#[test]
fn no_disk_leads_to_another_file_and_only_the_seed_is_read_only() {
    for (name, golden) in GOLDEN {
        let document = document(golden).unwrap();
        let devices = children(document.root_element(), "devices").next().unwrap();
        let disks: Vec<_> = children(devices, "disk").collect();
        assert!(!disks.is_empty(), "{name}");
        for disk in disks {
            let below: Vec<_> = children(disk, "backingStore").collect();
            assert_eq!(below.len(), 1, "{name}");
            assert!(!below[0].has_children() && below[0].attributes().len() == 0);
            let source = children(disk, "source").next().unwrap();
            assert_eq!(source.attributes().len(), 1, "{name}");
            let file = source.attribute("file").unwrap();
            let read_only = children(disk, "readonly").count() == 1;
            assert_eq!(read_only, file.ends_with("/seed.iso"), "{file}");
        }
        assert!(!golden.contains("commandline") && !golden.contains("hostdev"));
    }
}

#[test]
fn the_ports_of_a_machine_carry_the_names_the_firewall_knows() {
    let described = described(&asked());
    let document = document(&described).unwrap();
    let ports: Vec<String> = document
        .descendants()
        .filter(|node| node.has_tag_name("interface"))
        .flat_map(|card| children(card, "target"))
        .map(|target| target.attribute("dev").unwrap().to_owned())
        .collect();
    assert_eq!(ports, [0, 1].map(|place| interface_name(machine(), place)));
}

#[test]
fn a_value_that_looks_like_markup_stays_a_value() {
    let mut asked = bios();
    asked.seed = Some("/srv/a&b/<x>'\"/seed.iso");
    let described = described(&asked);
    let document = document(&described).unwrap();
    let title = children(document.root_element(), "title").next().unwrap();
    assert_eq!(title.text(), asked.spec["name"].as_str());
    assert!(!document.descendants().any(|node| node.has_tag_name("x")));
    let mut sources = document
        .descendants()
        .filter_map(|node| node.attribute("file"));
    assert_eq!(sources.next_back(), asked.seed);
}

#[test]
fn the_version_of_a_description_survives_libvirt_and_changes_with_whatever_it_describes() {
    let one = described(&asked());
    let version = version(&one).unwrap();
    assert!(version.starts_with("10.3."), "{version}");
    let completed = one
        .replace(
            "  <devices>",
            "  <devices>\n    <emulator>/usr/bin/qemu</emulator>",
        )
        .replace("xmlns:keel", "xmlns:of")
        .replace("<keel:machine", "<of:machine");
    assert_eq!(super::version(&completed), Some(version.clone()));
    let mut newer = asked();
    newer.epoch = 11;
    let mut larger = asked();
    larger.spec["memoryMib"] = json!(4096);
    for other in [newer, larger, virt()] {
        assert_ne!(super::version(&described(&other)), Some(version.clone()));
    }
    for foreign in ["<domain><metadata/></domain>", "<domain/>", "no xml"] {
        assert_eq!(super::version(foreign), None, "{foreign}");
    }
}

#[test]
fn the_template_of_the_variables_is_read_where_libvirt_puts_it() {
    let named = "<domain><os firmware='efi'><nvram template='/usr/share/VARS.fd' \
                 templateFormat='raw' format='raw'>/srv/nvram.fd</nvram></os></domain>";
    assert_eq!(template(named), Some(PathBuf::from("/usr/share/VARS.fd")));
    assert_eq!(template(&described(&asked())), None);
    assert_eq!(template("<domain><os/></domain>"), None);
}
