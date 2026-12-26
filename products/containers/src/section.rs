use keel_containers_engine::Kind;
use keel_containers_rules::policy::{SITE_USERS, Span as Ids};
use saphyr_parser::{Event, Marker, Parser, ScanError, Span};

const POLICY: &str = "policy";
const PRODUCTS: &str = "products";
const OWN: &str = "containers";
const CLASSES: &str = "classes";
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

fn range(users: Ids) -> String {
    let (from, to) = (users.from(), users.to());
    format!("{{ from: {from}, to: {to} }}")
}

pub(crate) fn text(kind: Kind, accepts_shared_ids: bool, users: Ids, indent: usize) -> String {
    let (engine, shared_ids) = (engine(kind), shared_ids(accepts_shared_ids));
    let users = range(users);
    let lines = [
        (0, format!("{OWN}:")),
        (2, "drop_in_prefix: keel-containers-".to_owned()),
        (2, format!("{CLASSES}:")),
        (4, format!("{OWN}:")),
        (6, format!("engine: {engine}")),
        (6, format!("{SHARED_IDS}: {shared_ids}")),
        (6, format!("{SITE_USERS}: {users}")),
    ];
    lines
        .into_iter()
        .map(|(deeper, line)| format!("{:1$}{line}\n", "", indent + deeper))
        .collect()
}

pub(crate) fn with_site_users(policy: &str, users: Ids) -> Result<String, Fault> {
    with_field(policy, SITE_USERS, &range(users), range_length)
}

pub(crate) fn with_shared_ids(policy: &str, are_accepted: bool) -> Result<String, Fault> {
    with_field(policy, SHARED_IDS, shared_ids(are_accepted), word_length)
}

fn with_field(
    policy: &str,
    key: &str,
    value: &str,
    length_of: fn(&str) -> Option<usize>,
) -> Result<String, Fault> {
    let wanted = format!("{key}: {value}");
    let by_hand = || Fault::Field(wanted.clone());
    let root = root(policy)?.ok_or_else(by_hand)?;
    let class = [POLICY, PRODUCTS, OWN, CLASSES, OWN]
        .into_iter()
        .try_fold(&root, |map, name| map.get(name)?.inside.as_ref())
        .ok_or_else(by_hand)?;
    let Some(entry) = class.get(key) else {
        let (place, indent) = first_line(policy, class).ok_or_else(by_hand)?;
        let (before, after) = policy.split_at(place);
        return Ok(format!("{before}{:indent$}{wanted}\n{after}", ""));
    };
    let (start, rest) = line_at(policy, entry.at).ok_or_else(by_hand)?;
    let line = rest.lines().next().unwrap_or_default();
    let earlier = value_after(line, entry.at.col(), key).ok_or_else(by_hand)?;
    let length = length_of(earlier).ok_or_else(by_hand)?;
    let from = start + line.len() - earlier.len();
    Ok([&policy[..from], value, &policy[from + length..]].concat())
}

fn value_after<'l>(line: &'l str, column: usize, key: &str) -> Option<&'l str> {
    let (place, _) = line.char_indices().nth(column)?;
    let rest = line[place..].strip_prefix(key)?.trim_start();
    Some(rest.strip_prefix(':')?.trim_start())
}

fn range_length(value: &str) -> Option<usize> {
    let inside = value.strip_prefix('{')?;
    let end = inside.find(['{', '}', '#'])?;
    let rest = inside[end..].strip_prefix('}')?;
    Some(value.len() - rest.len())
}

fn word_length(value: &str) -> Option<usize> {
    let rest = value.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let ends = |c: char| c.is_whitespace() || matches!(c, ',' | '}');
    let is_whole = rest.len() < value.len() && rest.chars().next().is_none_or(ends);
    is_whole.then_some(value.len() - rest.len())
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
                "\n          engine: docker\n          shared_ids:  accept  # т",
            ),
            (
                "{ shared_ids: refuse, engine: docker }",
                "{ shared_ids: accept, engine: docker }",
            ),
            ("{shared_ids: refuse}", "{shared_ids: accept}"),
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
            "\n          shared_ids: \"refuse\"",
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
