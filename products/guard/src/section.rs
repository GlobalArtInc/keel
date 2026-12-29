use saphyr_parser::{Event, Marker, Parser, ScanError, Span};

const POLICY: &str = "policy";
const PRODUCTS: &str = "products";
pub(crate) const OWN: &str = "guard";
const SECTION: [(usize, &str); 6] = [
    (0, "guard:"),
    (2, "drop_in_prefix: keel-guard-"),
    (2, "classes:"),
    (4, "guard:"),
    (6, "firewall: manage"),
    (6, "always_from: []"),
];

#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error("the policy of the host agent is not read at line {}: {}", .0.marker().line(), .0.info())]
    Broken(#[from] ScanError),
    #[error("the policy of the host agent ends too early")]
    Short,
    #[error("the policy already has a section of guard, but not the class guard in it")]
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

fn section(indent: usize) -> String {
    SECTION
        .iter()
        .map(|(deeper, line)| format!("{:1$}{line}\n", "", indent + deeper))
        .collect()
}

pub(crate) fn added(policy: &str) -> Result<String, Fault> {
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

    #[test]
    fn the_section_goes_before_the_others_and_leaves_every_byte_of_them() {
        let shipped = include_str!("../../../deploy/agent.yaml");
        let whole = added(shipped).unwrap();
        assert_eq!(whole.replacen(&section(4), "", 1), shipped);
        assert!(whole.contains(&format!("  products:\n{}", section(4))));

        let foreign = "# caf\u{e9}\npolicy:   # the root\n   products:\n\n      # of dns\n      dns: {drop_in_prefix: x-}  # keep\r\n";
        let whole = added(foreign).unwrap();
        assert_eq!(whole.replacen(&section(6), "", 1), foreign);
        assert!(whole.contains(&format!("# of dns\n{}      dns:", section(6))));

        assert_eq!(
            added("policy:\n  services: [named]\n").unwrap(),
            format!("policy:\n  products:\n{}  services: [named]\n", section(4))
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
            let refused = added(policy);
            assert!(matches!(refused, Err(Fault::Layout(_))), "{policy:?}");
        }
        let half = "policy:\n  products:\n    guard: {}\n";
        assert!(matches!(added(half), Err(Fault::Half)));
        assert!(matches!(added("policy: [\n"), Err(Fault::Broken(_))));
    }
}
