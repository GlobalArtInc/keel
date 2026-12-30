use std::path::Path;

use keel::prelude::AgentOpError;
use roxmltree::{Document, Node, ParsingOptions};

use crate::errors::BUSY;
use crate::hypervisor::HypervisorError;

const NODES_LIMIT: u32 = 64 * 1024;
const TARGET_LIMIT: usize = 16;

pub(super) fn target(description: &str, path: &Path) -> Option<String> {
    let options = ParsingOptions {
        nodes_limit: NODES_LIMIT,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(description, options).ok()?;
    let path = path.to_str()?;
    let root = Some(document.root_element()).filter(|root| root.has_tag_name("domain"))?;
    children(root, "devices")
        .flat_map(|devices| children(devices, "disk"))
        .find(|disk| children(*disk, "source").any(|source| source.attribute("file") == Some(path)))
        .and_then(|disk| children(disk, "target").next())
        .and_then(|target| target.attribute("dev"))
        .filter(|name| {
            (1..=TARGET_LIMIT).contains(&name.len())
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map(str::to_owned)
}

pub(super) fn settled(
    outcome: Result<(), HypervisorError>,
    reached: impl FnOnce() -> Result<bool, AgentOpError>,
) -> Result<(), AgentOpError> {
    match outcome {
        Ok(()) => Ok(()),
        Err(_) if reached()? => Ok(()),
        Err(error) => Err(refused(error)),
    }
}

pub(super) fn refused(error: HypervisorError) -> AgentOpError {
    match error {
        HypervisorError::WrongState | HypervisorError::Missing => {
            AgentOpError::new(BUSY, "the machine was powered off in the meantime")
        }
        error => error.into(),
    }
}

fn children<'a, 'input: 'a>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.has_tag_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::SHRINK;
    use crate::hypervisor::Sent;

    #[test]
    fn a_disk_is_known_by_its_own_file_and_not_by_that_of_its_neighbour_or_parent() {
        let described = "<domain><devices>\
             <disk type='file'><source file='/s/a.qcow2'/><backingStore><source file='/s/c.qcow2'/></backingStore><target dev='vda'/></disk>\
             <disk type='file'><target dev='vdb' bus='virtio'/><source file='/s/b.qcow2' index='1'/></disk>\
             <disk type='file'><source file='/s/d.qcow2'/><target dev='../etc'/></disk>\
             </devices></domain>";
        let named = |path| target(described, Path::new(path));
        assert_eq!(named("/s/a.qcow2").as_deref(), Some("vda"));
        assert_eq!(named("/s/b.qcow2").as_deref(), Some("vdb"));
        for unknown in ["/s/c.qcow2", "/s/d.qcow2", "/s"] {
            assert_eq!(named(unknown), None, "{unknown}");
        }
        assert_eq!(target("<domain>", Path::new("/s/a.qcow2")), None);
    }

    #[test]
    fn an_answer_that_was_lost_is_settled_by_the_size_of_the_disk() {
        let lost = || Err(HypervisorError::Timeout(Sent::Unknown));
        settled(lost(), || Ok(true)).unwrap();
        for (outcome, key) in [
            (lost(), "host.error.timeout"),
            (Err(HypervisorError::WrongState), "host.error.busy"),
            (Err(HypervisorError::Missing), "host.error.busy"),
            (
                Err(HypervisorError::Refused("no".to_owned())),
                "host.error.io",
            ),
        ] {
            let refused = settled(outcome, || Ok(false)).unwrap_err();
            assert_eq!(refused.key(), key);
        }
        let bigger = settled(lost(), || Err(AgentOpError::new(SHRINK, "bigger")));
        assert_eq!(bigger.unwrap_err().key(), "vm.disk.error.shrink");
        settled(Ok(()), || panic!("nothing is asked after a success")).unwrap();
    }
}
