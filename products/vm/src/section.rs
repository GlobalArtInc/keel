use keel::policy_text::{Entry, Unfit, first_line, root, with_class, with_product};

const TO_THE_CLASSES: [&str; 4] = ["policy", "products", OWN, "classes"];
pub(crate) const OWN: &str = "vm";
pub(crate) const STORAGES: &str = "storages";
pub(crate) const BRIDGES: &str = "bridges";
const EMPTY: &str = "{ storages: {}, bridges: {} }";

#[derive(Debug, thiserror::Error)]
#[error(
    "the policy is not laid out the way this command can add to; put this under policy, products, vm, classes, vm by hand and run it again:\n\n{0}"
)]
pub(crate) struct Layout(String);

pub(crate) fn with(
    policy: &str,
    has_class: bool,
    entries: &[(&str, String)],
) -> Result<String, Layout> {
    let layout = || {
        let of = |wanted: &str| {
            let own = entries.iter().filter(|(map, _)| *map == wanted);
            let own: Vec<&str> = own.map(|(_, entry)| entry.as_str()).collect();
            format!("{wanted}: {{ {} }}", own.join(", "))
        };
        Layout([of(STORAGES), of(BRIDGES)].join("\n"))
    };
    let mut text = match has_class {
        true => policy.to_owned(),
        false => with_section(policy).map_err(|_| layout())?,
    };
    for (map, entry) in entries.iter().rev() {
        text = with_entry(&text, map, entry).ok_or_else(layout)?;
    }
    Ok(text)
}

fn with_section(policy: &str) -> Result<String, Unfit> {
    let section = |indent: usize| {
        format!(
            "{:indent$}{OWN}:\n{:indent$}  classes: {{ {OWN}: {EMPTY} }}\n{:indent$}  drop_in_prefix: keel-vm-\n",
            "", "", ""
        )
    };
    match with_product(policy, OWN, section) {
        Err(Unfit::Taken(_)) => with_class(policy, OWN, OWN, EMPTY),
        whole => whole,
    }
}

fn with_entry(text: &str, map: &str, entry: &str) -> Option<String> {
    let root = root(text).ok()??;
    let class = root.within(&TO_THE_CLASSES)?.get(OWN)?;
    match class.inside()?.get(map) {
        Some(found) => with_first(text, map, found, entry),
        None => with_first(text, OWN, class, &format!("{map}: {{ {entry} }}")),
    }
}

fn with_first(text: &str, key: &str, holder: &Entry, entry: &str) -> Option<String> {
    if let Some((place, indent)) = first_line(text, holder.inside()?) {
        let (before, after) = text.split_at(place);
        return Some(format!("{before}{:indent$}{entry}\n{after}", ""));
    }
    let (_, line) = holder.line(text)?;
    let (start, _) = line.char_indices().nth(holder.column())?;
    let value = line[start..].strip_prefix(key)?.trim_start();
    let inside = value.strip_prefix(':')?.trim_start().strip_prefix('{')?;
    let before = &text[..text.len() - inside.len()];
    let end = match inside.trim_start().starts_with('}') {
        true if inside.starts_with('}') => " ",
        true => "",
        false => ",",
    };
    Some(format!("{before} {entry}{end}{inside}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = include_str!("../../../deploy/agent.yaml");
    const LOCAL: &str = "\"local\": \"/srv/vm\"";
    const BR0: &str = "\"br0\": { untagged: true, vlans: [] }";

    fn both() -> [(&'static str, String); 2] {
        [(STORAGES, LOCAL.to_owned()), (BRIDGES, BR0.to_owned())]
    }

    fn class(inside: &str) -> String {
        format!(
            "# é\npolicy:\n  products:\n    dns: {{ a: b }}  # é\n    vm:\n      classes:\n        vm:{inside}\n      drop_in_prefix: keel-vm-\n"
        )
    }

    #[test]
    fn a_storage_and_a_bridge_go_into_every_layout_and_leave_every_other_byte() {
        let whole = with(SHIPPED, true, &both()).unwrap();
        let empty = "{ storages: {}, bridges: {} }";
        let full = format!("{{ storages: {{ {LOCAL} }}, bridges: {{ {BR0} }} }}");
        assert_eq!(whole, SHIPPED.replacen(empty, &full, 1));
        let at = "\n          ";
        for (before, after) in [
            (
                format!(
                    "{at}# é{at}bridges:  # é{at}  # é{at}  lan: {{}}{at}storages: {{ a: /a }}"
                ),
                format!(
                    "{at}# é{at}bridges:  # é{at}  # é{at}  {BR0}{at}  lan: {{}}{at}storages: {{ {LOCAL}, a: /a }}"
                ),
            ),
            (
                format!("{at}starts: {{ at_once: 2 }}  # é"),
                format!(
                    "{at}storages: {{ {LOCAL} }}{at}bridges: {{ {BR0} }}{at}starts: {{ at_once: 2 }}  # é"
                ),
            ),
            (
                " {}".to_owned(),
                format!(" {{ storages: {{ {LOCAL} }}, bridges: {{ {BR0} }} }}"),
            ),
        ] {
            let changed = with(&class(&before), true, &both()).unwrap();
            assert_eq!(changed, class(&after));
        }
        assert_eq!(with(SHIPPED, true, &[]).unwrap(), SHIPPED);
    }

    #[test]
    fn a_policy_without_the_section_or_its_class_gets_it() {
        let node = "policy:\n  uid_range: { from: 100000, to: 165535 }\n";
        assert_eq!(
            with(node, false, &both()).unwrap(),
            format!(
                "policy:\n  products:\n    vm:\n      classes: {{ vm: {{ storages: {{ {LOCAL} }}, bridges: {{ {BR0} }} }} }}\n      drop_in_prefix: keel-vm-\n  uid_range: {{ from: 100000, to: 165535 }}\n"
            )
        );
        let half = "policy:\n  products:\n    vm: { drop_in_prefix: keel-vm- }\n";
        assert_eq!(
            with(half, false, &[]).unwrap(),
            "policy:\n  products:\n    vm: { classes: { vm: { storages: {}, bridges: {} } }, drop_in_prefix: keel-vm- }\n"
        );
    }

    #[test]
    fn a_layout_it_cannot_add_to_is_left_to_the_person_with_the_lines_to_add() {
        for inside in [
            " &class { storages: {} }",
            " { \"storages\": {} }",
            " { storages: &all {} }",
            "",
        ] {
            let refused = with(&class(inside), true, &both()).unwrap_err();
            let told = refused.to_string();
            assert!(told.contains(LOCAL) && told.contains(BR0), "{inside:?}");
        }
        assert!(with("policy:\n", false, &both()).is_err());
    }
}
