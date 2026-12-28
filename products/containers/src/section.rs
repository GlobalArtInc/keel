use std::collections::BTreeSet;
use std::net::IpAddr;

use keel_containers_engine::Kind;
use keel_containers_rules::policy::{SITE_USERS, Span as Ids};
use saphyr_parser::{Event, Marker, Parser, ScanError, Span};

const POLICY: &str = "policy";
const PRODUCTS: &str = "products";
const OWN: &str = "containers";
const CLASSES: &str = "classes";
pub(crate) const SITE_ADDRESS: &str = "site_address";
pub(crate) const PANEL_ADDRESSES: &str = "panel_addresses";
pub(crate) const SHARED_IDS: &str = "shared_ids";

#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error("the policy of the host agent is not read at line {}: {}", .0.marker().line(), .0.info())]
    Broken(#[from] ScanError),
    #[error("the policy of the host agent ends too early")]
    Short,
    #[error("the policy already has a section of containers, but not the class containers in it")]
    Half,
    #[error(
        "the policy is not laid out the way this command can add to; put this under policy, products by hand and run it again:\n\n{0}"
    )]
    Layout(String),
    #[error(
        "the policy is not laid out the way this command can change; write this into the class containers by hand and run it again:\n\n{0}"
    )]
    Field(String),
    #[error(
        "the policy is not laid out the way this command can change; write this into the class containers by hand and then run systemctl try-restart keel-containers.service keel-privileged.service:\n\n{0}"
    )]
    Addresses(String),
}

pub(crate) struct Field {
    name: &'static str,
    line: String,
    after_value: fn(&str) -> Option<&str>,
}

impl Field {
    fn site_users(users: Ids) -> Self {
        Self {
            name: SITE_USERS,
            line: site_users(users),
            after_value: after_range,
        }
    }

    fn shared_ids(are_accepted: bool) -> Self {
        Self {
            name: SHARED_IDS,
            line: format!("{SHARED_IDS}: {}", shared_ids(are_accepted)),
            after_value: after_word,
        }
    }

    pub(crate) fn site_address(address: IpAddr) -> Self {
        Self {
            name: SITE_ADDRESS,
            line: format!("{SITE_ADDRESS}: {}", scalar(address)),
            after_value: after_address,
        }
    }

    pub(crate) fn panel_addresses(addresses: &BTreeSet<IpAddr>) -> Self {
        let addresses: Vec<_> = addresses.iter().copied().map(scalar).collect();
        Self {
            name: PANEL_ADDRESSES,
            line: format!("{PANEL_ADDRESSES}: [{}]", addresses.join(", ")),
            after_value: after_addresses,
        }
    }

    pub(crate) fn line(&self) -> &str {
        &self.line
    }
}

fn scalar(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("\"{address}\""),
    }
}

struct Map {
    at: Marker,
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    at: Marker,
    inside: Option<Map>,
}

impl Map {
    fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

pub(crate) fn engine(kind: Kind) -> &'static str {
    match kind {
        Kind::Docker => "docker",
        Kind::Podman => "podman",
    }
}

pub(crate) fn shared_ids(are_accepted: bool) -> &'static str {
    match are_accepted {
        true => "accept",
        false => "refuse",
    }
}

fn site_users(users: Ids) -> String {
    let (from, to) = (users.from(), users.to());
    format!("{SITE_USERS}: {{ from: {from}, to: {to} }}")
}

pub(crate) fn text(kind: Kind, accepts_shared_ids: bool, users: Ids, indent: usize) -> String {
    let (engine, shared_ids) = (engine(kind), shared_ids(accepts_shared_ids));
    let lines = [
        (0, format!("{OWN}:")),
        (2, "drop_in_prefix: keel-containers-".to_owned()),
        (2, format!("{CLASSES}:")),
        (4, format!("{OWN}:")),
        (6, format!("engine: {engine}")),
        (6, format!("{SHARED_IDS}: {shared_ids}")),
        (6, site_users(users)),
    ];
    lines
        .into_iter()
        .map(|(deeper, line)| format!("{:1$}{line}\n", "", indent + deeper))
        .collect()
}

pub(crate) fn with_site_users(policy: &str, users: Ids) -> Result<String, Fault> {
    with_one(policy, Field::site_users(users))
}

pub(crate) fn with_shared_ids(policy: &str, are_accepted: bool) -> Result<String, Fault> {
    with_one(policy, Field::shared_ids(are_accepted))
}

fn with_one(policy: &str, field: Field) -> Result<String, Fault> {
    let root = root(policy)?;
    let changed = class_of(root.as_ref()).and_then(|class| with_field(policy, class, &field));
    changed.ok_or(Fault::Field(field.line))
}

pub(crate) fn with_addresses(policy: &str, fields: &[Field]) -> Result<String, Fault> {
    let lines: Vec<_> = fields.iter().map(Field::line).collect();
    let mut text = policy.to_owned();
    for field in fields.iter().rev() {
        let root = root(&text)?;
        let changed = class_of(root.as_ref()).and_then(|class| {
            first_line(&text, class)?;
            with_field(&text, class, field)
        });
        text = changed.ok_or_else(|| Fault::Addresses(lines.join("\n")))?;
    }
    Ok(text)
}

fn class_of(root: Option<&Map>) -> Option<&Map> {
    [POLICY, PRODUCTS, OWN, CLASSES, OWN]
        .into_iter()
        .try_fold(root?, |map, name| map.get(name)?.inside.as_ref())
}

fn with_field(policy: &str, class: &Map, field: &Field) -> Option<String> {
    let wanted = field.line();
    let Some(entry) = class.get(field.name) else {
        let (place, indent) = first_line(policy, class)?;
        let (before, after) = policy.split_at(place);
        return Some(format!("{before}{:indent$}{wanted}\n{after}", ""));
    };
    let (start, rest) = line_at(policy, entry.at)?;
    let line = rest.lines().next().unwrap_or_default();
    let (key, _) = line.char_indices().nth(entry.at.col())?;
    let value = line[key..].strip_prefix(field.name)?.trim_start();
    let left = (field.after_value)(value.strip_prefix(':')?.trim_start())?;
    let (from, to) = (start + key, start + line.len() - left.len());
    Some([&policy[..from], wanted, &policy[to..]].concat())
}

fn after_range(value: &str) -> Option<&str> {
    let inside = value.strip_prefix('{')?;
    let end = inside.find(['{', '}', '#'])?;
    inside[end..].strip_prefix('}')
}

fn after_word(value: &str) -> Option<&str> {
    let left = after_scalar(value, |one| one.is_ascii_alphabetic())?;
    let ends = |one: char| one.is_whitespace() || matches!(one, ',' | '}');
    left.chars().next().is_none_or(ends).then_some(left)
}

fn after_address(value: &str) -> Option<&str> {
    after_scalar(value, is_of_address)
}

fn after_scalar(value: &str, is_inside: fn(char) -> bool) -> Option<&str> {
    let quote = value.chars().next().filter(|first| "\"'".contains(*first));
    let inside = quote.map_or(Some(value), |quote| value.strip_prefix(quote))?;
    let left = inside.trim_start_matches(is_inside);
    if left.len() == inside.len() {
        return None;
    }
    quote.map_or(Some(left), |quote| left.strip_prefix(quote))
}

fn after_addresses(value: &str) -> Option<&str> {
    let is_inside = |one: char| is_of_address(one) || " \t,\"'".contains(one);
    let left = value.strip_prefix('[')?.trim_start_matches(is_inside);
    left.strip_prefix(']')
}

fn is_of_address(one: char) -> bool {
    one.is_ascii_hexdigit() || matches!(one, '.' | ':')
}

pub(crate) fn added(
    policy: &str,
    kind: Kind,
    accepts_shared_ids: bool,
    users: Ids,
) -> Result<String, Fault> {
    let section = |indent| text(kind, accepts_shared_ids, users, indent);
    let layout = || Fault::Layout(section(0));
    let root = root(policy)?.ok_or_else(layout)?;
    let whole = root.get(POLICY).and_then(|entry| entry.inside.as_ref());
    let whole = whole.ok_or_else(layout)?;
    let (place, inserted) = match whole.get(PRODUCTS) {
        Some(products) => {
            let products = products.inside.as_ref().ok_or_else(layout)?;
            if products.get(OWN).is_some() {
                return Err(Fault::Half);
            }
            let (place, indent) = first_line(policy, products).ok_or_else(layout)?;
            (place, section(indent))
        }
        None => {
            let (place, indent) = first_line(policy, whole).ok_or_else(layout)?;
            let head = format!("{:indent$}{PRODUCTS}:\n", "");
            (place, head + &section(indent + 2))
        }
    };
    let (before, after) = policy.split_at(place);
    Ok([before, &inserted, after].concat())
}

fn line_at(text: &str, marker: Marker) -> Option<(usize, &str)> {
    let start = text
        .split_inclusive('\n')
        .take(marker.line().checked_sub(1)?)
        .map(str::len)
        .sum::<usize>();
    Some((start, text.get(start..)?))
}

fn first_line(text: &str, map: &Map) -> Option<(usize, usize)> {
    let (_, opening) = line_at(text, map.at)?;
    if opening.chars().nth(map.at.col()) == Some('{') {
        return None;
    }
    let first = map.entries.first()?.at;
    let (start, line) = line_at(text, first)?;
    let is_indent = line.chars().take(first.col()).all(|c| c == ' ');
    is_indent.then_some((start, first.col()))
}

fn root(text: &str) -> Result<Option<Map>, Fault> {
    let mut events = Parser::new_from_str(text);
    loop {
        match next(&mut events)? {
            (Event::StreamStart | Event::DocumentStart(_), _) => {}
            (Event::StreamEnd, _) => return Ok(None),
            (event, span) => return value(&event, span, &mut events),
        }
    }
}

fn next<'t>(
    events: &mut impl Iterator<Item = Result<(Event<'t>, Span), ScanError>>,
) -> Result<(Event<'t>, Span), Fault> {
    Ok(events.next().ok_or(Fault::Short)??)
}

fn value<'t, I>(event: &Event<'t>, span: Span, events: &mut I) -> Result<Option<Map>, Fault>
where
    I: Iterator<Item = Result<(Event<'t>, Span), ScanError>>,
{
    match event {
        Event::MappingStart(..) => {
            let mut entries = Vec::new();
            loop {
                let (key, at) = next(events)?;
                let name = match &key {
                    Event::MappingEnd => {
                        return Ok(Some(Map {
                            at: span.start,
                            entries,
                        }));
                    }
                    Event::Scalar(name, ..) => Some(name.to_string()),
                    _ => {
                        value(&key, at, events)?;
                        None
                    }
                };
                let (event, inside) = next(events)?;
                let inside = value(&event, inside, events)?;
                if let Some(name) = name {
                    entries.push(Entry {
                        name,
                        at: at.start,
                        inside,
                    });
                }
            }
        }
        Event::SequenceStart(..) => loop {
            let (item, at) = next(events)?;
            if matches!(item, Event::SequenceEnd) {
                return Ok(None);
            }
            value(&item, at, events)?;
        },
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> Ids {
        Ids::new(100_000, 165_535).unwrap()
    }

    fn podman(policy: &str) -> Result<String, Fault> {
        added(policy, Kind::Podman, false, users())
    }

    fn podman_section(indent: usize) -> String {
        text(Kind::Podman, false, users(), indent)
    }

    fn class(inside: &str) -> String {
        format!(
            "# тест\npolicy:\n  products:\n    containers:\n      classes:\n        containers: {inside}\n"
        )
    }

    #[test]
    fn the_answer_about_shared_user_numbers_is_changed_in_its_place_or_added() {
        for (before, after) in [
            (
                "\n          engine: docker\n          shared_ids:  refuse  # т",
                "\n          engine: docker\n          shared_ids: accept  # т",
            ),
            (
                "{ shared_ids: refuse, engine: docker }",
                "{ shared_ids: accept, engine: docker }",
            ),
            ("{shared_ids: refuse}", "{shared_ids: accept}"),
            (
                "\n          shared_ids: \"refuse\"  # т",
                "\n          shared_ids: accept  # т",
            ),
            ("{shared_ids: 'refuse'}", "{shared_ids: accept}"),
            (
                "\n          engine: docker",
                "\n          shared_ids: accept\n          engine: docker",
            ),
        ] {
            let changed = with_shared_ids(&class(before), true).unwrap();
            assert_eq!(changed, class(after));
        }
        for inside in [
            "{ engine: docker }",
            "\n          shared_ids: &a refuse",
            "\n          shared_ids:\n            refuse",
        ] {
            let refused = with_shared_ids(&class(inside), true);
            assert!(matches!(refused, Err(Fault::Field(_))), "{inside:?}");
        }
    }

    #[test]
    fn the_user_numbers_of_the_sites_are_changed_or_added_and_nothing_else_is() {
        let old = "site_users: { from: 1, to: 2 }";
        let new = "site_users: { from: 100000, to: 165535 }";
        for (before, after) in [
            (
                format!("\n          engine: auto\n          {old}  # {{}}"),
                None,
            ),
            (format!("{{ engine: auto, {old}, allow: [] }}"), None),
            (
                "\n          engine: auto # т".to_owned(),
                Some(format!("\n          {new}\n          engine: auto # т")),
            ),
        ] {
            let after = after.unwrap_or_else(|| before.replace(old, new));
            let changed = with_site_users(&class(&before), users()).unwrap();
            assert_eq!(changed, class(&after));
        }
        for inside in [
            "{ engine: auto }",
            "{}",
            "\n          site_users:\n            from: 1\n            to: 2",
            "\n          \"site_users\": { from: 1, to: 2 }",
        ] {
            let refused = with_site_users(&class(inside), users());
            assert!(matches!(refused, Err(Fault::Field(_))), "{inside:?}");
        }
    }

    #[test]
    fn the_addresses_are_changed_or_added_and_nothing_else_is() {
        let class = |inside: &str| {
            format!(
                "# тест\npolicy:\n  products:\n    containers:\n      classes:\n        containers:{inside}\n"
            )
        };
        let address = |text: &str| text.parse::<IpAddr>().unwrap();
        let panels = BTreeSet::from(["fd00::1", "10.20.0.2", "10.20.0.1"].map(address));
        let fields = [
            Field::site_address(address("10.20.0.5")),
            Field::panel_addresses(&panels),
        ];
        let site = "site_address: 10.20.0.5";
        let list = "panel_addresses: [10.20.0.1, 10.20.0.2, \"fd00::1\"]";
        let at = "\n          ";
        for (before, after) in [
            (
                format!("{at}# т{at}engine: auto # т"),
                format!("{at}# т{at}{site}{at}{list}{at}engine: auto # т"),
            ),
            (
                format!("{at}panel_addresses: []   # т{at}allow: []{at}site_address: '::1' # т"),
                format!("{at}{list}   # т{at}allow: []{at}{site} # т"),
            ),
            (
                format!(
                    "{at}site_address:  127.0.0.1{at}panel_addresses: [ \"fd00::1\",10.0.0.1 ]"
                ),
                format!("{at}{site}{at}{list}"),
            ),
        ] {
            let changed = with_addresses(&class(&before), &fields).unwrap();
            assert_eq!(changed, class(&after));
        }
        for inside in [
            " { site_address: 127.0.0.1, panel_addresses: [] }".to_owned(),
            format!("{at}panel_addresses: [10.0.0.1,{at}  10.0.0.2]"),
            format!("{at}panel_addresses:{at}  - 10.0.0.1"),
            format!("{at}panel_addresses: &panel [10.0.0.1]"),
            format!("{at}site_address: &site 127.0.0.1"),
            format!("{at}engine: &site auto{at}site_address: *site"),
        ] {
            let refused = with_addresses(&class(&inside), &fields);
            let Err(Fault::Addresses(lines)) = &refused else {
                panic!("{inside:?} {refused:?}");
            };
            assert_eq!(*lines, format!("{site}\n{list}"));
        }
    }

    #[test]
    fn the_section_goes_before_the_others_and_leaves_every_byte_of_them() {
        let shipped = include_str!("../../../deploy/agent.yaml");
        let whole = podman(shipped).unwrap();
        let section = podman_section(4);
        assert_eq!(whole.replacen(&section, "", 1), shipped);
        assert!(whole.contains(&format!("  products:\n{section}    bill:")));

        let foreign = "# тест\npolicy:   # the root\n   products:\n\n      # of dns\n      dns: {drop_in_prefix: x-}  # keep\r\n";
        let whole = podman(foreign).unwrap();
        let section = podman_section(6);
        assert_eq!(whole.replacen(&section, "", 1), foreign);
        assert!(whole.contains(&format!("# of dns\n{section}      dns:")));

        let none = podman("policy:\n  services: [named]\n").unwrap();
        let section = podman_section(4);
        assert_eq!(
            none,
            format!("policy:\n  products:\n{section}  services: [named]\n")
        );
    }

    #[test]
    fn a_layout_it_cannot_add_to_is_left_to_the_person() {
        for policy in [
            "",
            "policy:\n",
            "policy: { products: { dns: {} } }\n",
            "policy:\n  products: {\n    dns: {} }\n",
            "policy:\n  products:\n",
            "policy:\n  products: {}\n",
        ] {
            let refused = podman(policy);
            assert!(
                matches!(refused, Err(Fault::Layout(_))),
                "{policy:?} {refused:?}"
            );
        }
        let half = "policy:\n  products:\n    containers: {}\n";
        assert!(matches!(podman(half), Err(Fault::Half)));
        assert!(matches!(podman("policy: [\n"), Err(Fault::Broken(_))));
    }
}
