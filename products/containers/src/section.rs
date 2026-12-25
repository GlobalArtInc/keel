use keel_containers_engine::Kind;
use saphyr_parser::{Event, Marker, Parser, ScanError, Span};

const POLICY: &str = "policy";
const PRODUCTS: &str = "products";
const OWN: &str = "containers";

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

pub(crate) fn text(kind: Kind, accepts_shared_ids: bool, indent: usize) -> String {
    let (engine, shared_ids) = (engine(kind), shared_ids(accepts_shared_ids));
    let lines = [
        (0, format!("{OWN}:")),
        (2, "drop_in_prefix: keel-containers-".to_owned()),
        (2, "classes:".to_owned()),
        (4, format!("{OWN}:")),
        (6, format!("engine: {engine}")),
        (6, format!("shared_ids: {shared_ids}")),
    ];
    lines
        .into_iter()
        .map(|(deeper, line)| format!("{:1$}{line}\n", "", indent + deeper))
        .collect()
}

pub(crate) fn added(policy: &str, kind: Kind, accepts_shared_ids: bool) -> Result<String, Fault> {
    let section = |indent| text(kind, accepts_shared_ids, indent);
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

fn first_line(text: &str, map: &Map) -> Option<(usize, usize)> {
    let line_at = |marker: Marker| {
        let start = text
            .split_inclusive('\n')
            .take(marker.line().checked_sub(1)?)
            .map(str::len)
            .sum::<usize>();
        Some((start, text.get(start..)?))
    };
    let (_, opening) = line_at(map.at)?;
    if opening.chars().nth(map.at.col()) == Some('{') {
        return None;
    }
    let first = map.entries.first()?.at;
    let (start, line) = line_at(first)?;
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

    fn podman(policy: &str) -> Result<String, Fault> {
        added(policy, Kind::Podman, false)
    }

    #[test]
    fn the_section_goes_before_the_others_and_leaves_every_byte_of_them() {
        let shipped = include_str!("../../../deploy/agent.yaml");
        let whole = podman(shipped).unwrap();
        let section = text(Kind::Podman, false, 4);
        assert_eq!(whole.replacen(&section, "", 1), shipped);
        assert!(whole.contains(&format!("  products:\n{section}    bill:")));

        let foreign = "# тест\npolicy:   # the root\n   products:\n\n      # of dns\n      dns: {drop_in_prefix: x-}  # keep\r\n";
        let whole = podman(foreign).unwrap();
        let section = text(Kind::Podman, false, 6);
        assert_eq!(whole.replacen(&section, "", 1), foreign);
        assert!(whole.contains(&format!("# of dns\n{section}      dns:")));

        let none = podman("policy:\n  services: [named]\n").unwrap();
        let section = text(Kind::Podman, false, 4);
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
