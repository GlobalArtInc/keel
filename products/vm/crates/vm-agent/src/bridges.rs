use std::fs;
use std::io;
use std::path::PathBuf;

use keel::prelude::*;

use crate::errors::UNAVAILABLE;
use crate::ops::net::Bridges;

const INTERFACES: &str = "sys/class/net";
const FORWARDED: &str = "group_fwd_mask";
const NEAREST_BRIDGE: u16 = 1 << 0x0e;
const SPANNING_TREE: &str = "stp_state";

pub(crate) struct LinuxBridges {
    root: PathBuf,
}

impl LinuxBridges {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn option(&self, bridge: &str, name: &str) -> PathBuf {
        self.root
            .join(format!("{INTERFACES}/{bridge}/bridge/{name}"))
    }

    fn read(&self, bridge: &str, name: &str) -> io::Result<String> {
        let value = fs::read_to_string(self.option(bridge, name))?;
        Ok(value.trim().to_owned())
    }

    fn mask(&self, bridge: &str) -> io::Result<u16> {
        let mask = self.read(bridge, FORWARDED)?;
        let digits = mask.strip_prefix("0x").unwrap_or(&mask);
        u16::from_str_radix(digits, 16).map_err(io::Error::other)
    }

    fn forward_the_nearest_bridge(&self, bridge: &str) -> io::Result<()> {
        let before = self.mask(bridge)?;
        if before & NEAREST_BRIDGE != 0 {
            return Ok(());
        }
        let after = format!("{:#x}", before | NEAREST_BRIDGE);
        fs::write(self.option(bridge, FORWARDED), &after)?;
        if self.mask(bridge)? & NEAREST_BRIDGE == 0 {
            return Err(io::Error::other("the option stays as it was"));
        }
        tracing::info!(
            bridge,
            before = format!("{before:#x}"),
            after,
            "the frames to 01:80:c2:00:00:0e go through the rules of the bridge now"
        );
        Ok(())
    }
}

impl Bridges for LinuxBridges {
    fn close(&self, bridge: &str) -> Result<(), AgentOpError> {
        let refused = |what: String, option: &str, value: &str| {
            AgentOpError::new(
                UNAVAILABLE,
                format!("{what}: ip link set dev {bridge} type bridge {option} {value}"),
            )
        };
        let tree = self.read(bridge, SPANNING_TREE).map_err(|error| {
            let what = format!("the spanning tree of the bridge {bridge} is not known ({error})");
            refused(what, SPANNING_TREE, "0")
        })?;
        if tree != "0" {
            let what = format!(
                "the bridge {bridge} runs a spanning tree, and a machine could take part in it"
            );
            return Err(refused(what, SPANNING_TREE, "0"));
        }
        self.forward_the_nearest_bridge(bridge).map_err(|error| {
            let what = format!(
                "the bridge {bridge} gives the node what a machine sends to 01:80:c2:00:00:0e, and the agent could not stop it ({error})"
            );
            let others = self.mask(bridge).unwrap_or_default();
            refused(what, FORWARDED, &format!("{:#x}", others | NEAREST_BRIDGE))
        })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    fn bridge(tree: &str, mask: Option<&str>) -> (tempfile::TempDir, LinuxBridges) {
        let root = tempfile::tempdir().unwrap();
        let bridges = LinuxBridges::new(root.path());
        fs::create_dir_all(bridges.option("br0", "")).unwrap();
        fs::write(bridges.option("br0", SPANNING_TREE), tree).unwrap();
        if let Some(mask) = mask {
            fs::write(bridges.option("br0", FORWARDED), mask).unwrap();
        }
        (root, bridges)
    }

    #[test]
    fn a_bridge_gets_one_bit_more_and_one_with_a_spanning_tree_is_refused() {
        for (before, after) in [
            ("0\n", "0x4000"),
            ("0x4008\n", "0x4008"),
            ("0x8\n", "0x4008"),
        ] {
            let (_root, bridges) = bridge("0\n", Some(before));
            bridges.close("br0").unwrap();
            assert_eq!(bridges.read("br0", FORWARDED).unwrap(), after);
        }
        for tree in ["1\n", "2\n"] {
            let (_root, bridges) = bridge(tree, Some("0\n"));
            let refused = bridges.close("br0").unwrap_err();
            assert_eq!(refused.key(), UNAVAILABLE);
            assert!(refused.detail().ends_with("type bridge stp_state 0"));
            assert_eq!(bridges.read("br0", FORWARDED).unwrap(), "0");
        }
        for mask in [None, Some("many\n")] {
            let (_root, bridges) = bridge("0\n", mask);
            let refused = bridges.close("br0").unwrap_err();
            assert_eq!(refused.key(), UNAVAILABLE);
            assert!(refused.detail().ends_with("group_fwd_mask 0x4000"));
            assert_eq!(bridges.close("br1").unwrap_err().key(), UNAVAILABLE);
        }
    }
}
