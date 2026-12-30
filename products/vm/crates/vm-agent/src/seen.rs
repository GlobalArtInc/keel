use roxmltree::{Document, Node, ParsingOptions};

const NODES_LIMIT: u32 = 64 * 1024;
const MACS_LIMIT: usize = 16;
const MAC_LENGTH: usize = 17;
const TYPE_LIMIT: usize = 64;

pub(crate) fn macs(description: &str) -> Option<Vec<String>> {
    let document = document(description)?;
    let macs = children(root(&document, "domain")?, "devices")
        .flat_map(|devices| children(devices, "interface"))
        .flat_map(|interface| children(interface, "mac"))
        .filter_map(|node| node.attribute("address").and_then(mac))
        .take(MACS_LIMIT)
        .collect();
    Some(macs)
}

pub(crate) fn machine_type(capabilities: &str) -> Option<String> {
    let document = document(capabilities)?;
    let exact = children(root(&document, "domainCapabilities")?, "machine").next()?;
    let known = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    let exact = exact.text()?.trim();
    let valid = (1..=TYPE_LIMIT).contains(&exact.len()) && exact.bytes().all(known);
    valid.then(|| exact.to_owned())
}

pub(crate) fn security_models(capabilities: &str) -> Option<Vec<String>> {
    let document = document(capabilities)?;
    let models = children(root(&document, "capabilities")?, "host")
        .flat_map(|host| children(host, "secmodel"))
        .flat_map(|security| children(security, "model"))
        .filter_map(|model| model.text())
        .map(|model| model.trim().to_owned())
        .collect();
    Some(models)
}

pub(crate) fn mac(text: &str) -> Option<String> {
    let valid = text.len() == MAC_LENGTH
        && text
            .bytes()
            .enumerate()
            .all(|(at, byte)| match (at + 1) % 3 {
                0 => byte == b':',
                _ => byte.is_ascii_hexdigit(),
            });
    valid.then(|| text.to_ascii_lowercase())
}

pub(crate) fn document(text: &str) -> Option<Document<'_>> {
    let options = ParsingOptions {
        nodes_limit: NODES_LIMIT,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).ok()
}

pub(crate) fn root<'a, 'input>(
    document: &'a Document<'input>,
    name: &str,
) -> Option<Node<'a, 'input>> {
    Some(document.root_element()).filter(|root| root.has_tag_name(name))
}

pub(crate) fn children<'a, 'input: 'a>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.has_tag_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_names_the_macs_of_its_interfaces_or_none_and_a_broken_one_is_told_apart() {
        let described = "<domain><metadata><mac address='52:54:00:00:00:09'/></metadata><devices>\
             <interface type='bridge'><mac address='52:54:00:AA:00:01'/></interface>\
             <interface type='bridge'><mac address='no mac'/></interface>\
             <interface type='bridge'/>\
             <hostdev><mac address='52:54:00:00:00:08'/></hostdev>\
             <interface type='bridge'><mac address='52:54:00:aa:00:02'/></interface>\
             </devices></domain>";
        assert_eq!(
            macs(described).unwrap(),
            ["52:54:00:aa:00:01", "52:54:00:aa:00:02"]
        );
        assert_eq!(macs("<domain><devices/></domain>"), Some(Vec::new()));
        let many = format!(
            "<domain><devices>{}</devices></domain>",
            "<interface><mac address='52:54:00:aa:00:01'/></interface>".repeat(40)
        );
        assert_eq!(macs(&many).unwrap().len(), 16);
        for broken in [
            "",
            "<domain><devices>",
            "<network><devices/></network>",
            "<!DOCTYPE d [<!ENTITY e 'x'>]><domain><devices/></domain>",
        ] {
            assert_eq!(macs(broken), None, "{broken}");
        }
    }
}
