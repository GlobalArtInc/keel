use saphyr_parser::{Event, Marker, Parser, ScanError, Span};

const POLICY: &str = "policy";
const PRODUCTS: &str = "products";
const CLASSES: &str = "classes";

#[derive(Debug, thiserror::Error)]
pub enum Unread {
    #[error("the policy of the host agent is not read at line {}: {}", .0.marker().line(), .0.info())]
    Broken(#[from] ScanError),
    #[error("the policy of the host agent ends too early")]
    Short,
}

#[derive(Debug, thiserror::Error)]
pub enum Unfit {
    #[error(transparent)]
    Unread(#[from] Unread),
    #[error("the policy of the host agent already names {0} there")]
    Taken(String),
    #[error("the policy of the host agent is not laid out the way a setup can add to")]
    Layout,
}

#[derive(Debug)]
pub struct Map {
    at: Marker,
    entries: Vec<Entry>,
}

#[derive(Debug)]
pub struct Entry {
    name: String,
    at: Marker,
    inside: Option<Map>,
}

impl Map {
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub fn within(&self, path: &[&str]) -> Option<&Map> {
        path.iter()
            .try_fold(self, |map, name| map.get(name)?.inside())
    }
}

impl Entry {
    pub fn inside(&self) -> Option<&Map> {
        self.inside.as_ref()
    }

    pub fn column(&self) -> usize {
        self.at.col()
    }

    pub fn line<'t>(&self, text: &'t str) -> Option<(usize, &'t str)> {
        line_at(text, self.at)
    }
}

pub fn with_product(
    policy: &str,
    product: &str,
    section: impl Fn(usize) -> String,
) -> Result<String, Unfit> {
    let root = root(policy)?.ok_or(Unfit::Layout)?;
    let whole = root.within(&[POLICY]).ok_or(Unfit::Layout)?;
    let (place, inserted) = match whole.get(PRODUCTS) {
        Some(products) => {
            let products = products.inside().ok_or(Unfit::Layout)?;
            if products.get(product).is_some() {
                return Err(Unfit::Taken(product.to_owned()));
            }
            let (place, indent) = first_line(policy, products).ok_or(Unfit::Layout)?;
            (place, section(indent))
        }
        None => {
            let (place, indent) = first_line(policy, whole).ok_or(Unfit::Layout)?;
            let head = format!("{:indent$}{PRODUCTS}:\n", "");
            (place, head + &section(indent + 2))
        }
    };
    let (before, after) = policy.split_at(place);
    Ok([before, &inserted, after].concat())
}

pub fn with_class(policy: &str, product: &str, class: &str, inside: &str) -> Result<String, Unfit> {
    let root = root(policy)?.ok_or(Unfit::Layout)?;
    let section = root.within(&[POLICY, PRODUCTS, product]);
    let section = section.ok_or(Unfit::Layout)?;
    let (map, entry) = match section.get(CLASSES) {
        Some(classes) => {
            let classes = classes.inside().ok_or(Unfit::Layout)?;
            if classes.get(class).is_some() {
                return Err(Unfit::Taken(class.to_owned()));
            }
            (classes, format!("{class}: {inside}"))
        }
        None => (section, format!("{CLASSES}: {{ {class}: {inside} }}")),
    };
    with_first(policy, map, &entry).ok_or(Unfit::Layout)
}

fn with_first(text: &str, map: &Map, entry: &str) -> Option<String> {
    if let Some((place, indent)) = first_line(text, map) {
        let (before, after) = text.split_at(place);
        return Some(format!("{before}{:indent$}{entry}\n{after}", ""));
    }
    let (start, opening) = line_at(text, map.at)?;
    let (column, brace) = opening.char_indices().nth(map.at.col())?;
    if brace != '{' {
        return None;
    }
    let (before, after) = text.split_at(start + column + brace.len_utf8());
    let comma = match map.entries.is_empty() {
        true => "",
        false => ",",
    };
    Some(format!("{before} {entry}{comma}{after}"))
}

fn line_at(text: &str, marker: Marker) -> Option<(usize, &str)> {
    let start = text
        .split_inclusive('\n')
        .take(marker.line().checked_sub(1)?)
        .map(str::len)
        .sum::<usize>();
    Some((start, text.get(start..)?))
}

pub fn first_line(text: &str, map: &Map) -> Option<(usize, usize)> {
    let (_, opening) = line_at(text, map.at)?;
    if opening.chars().nth(map.at.col()) == Some('{') {
        return None;
    }
    let first = map.entries.first()?.at;
    let (start, line) = line_at(text, first)?;
    let is_indent = line.chars().take(first.col()).all(|c| c == ' ');
    is_indent.then_some((start, first.col()))
}

pub fn root(text: &str) -> Result<Option<Map>, Unread> {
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
) -> Result<(Event<'t>, Span), Unread> {
    Ok(events.next().ok_or(Unread::Short)??)
}

fn value<'t, I>(event: &Event<'t>, span: Span, events: &mut I) -> Result<Option<Map>, Unread>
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

    fn panel(section: &str) -> String {
        format!("# déjà\npolicy:\n  products:\n    panel:{section}\n    dns: {{ a: b }}  # é\n")
    }

    fn signing(section: &str) -> Result<String, Unfit> {
        with_class(&panel(section), "panel", "mail_signing", "{}")
    }

    #[test]
    fn a_class_is_put_first_in_every_layout_and_leaves_every_other_byte() {
        for (before, after) in [
            (
                " { names: bare, classes: { backup: { a: b } }, z: y }  # é",
                " { names: bare, classes: { mail_signing: {}, backup: { a: b } }, z: y }  # é",
            ),
            (
                " { names: bare }",
                " { classes: { mail_signing: {} }, names: bare }",
            ),
            (" { classes: {} }", " { classes: { mail_signing: {}} }"),
            (" {}", " { classes: { mail_signing: {} }}"),
            (
                "\n      names: bare  # é\n      classes: {backup: {}}",
                "\n      names: bare  # é\n      classes: { mail_signing: {},backup: {}}",
            ),
            (
                "\n      classes: {\n        backup: {} }",
                "\n      classes: { mail_signing: {},\n        backup: {} }",
            ),
            (
                "\n      classes:   # é\n\n        # é\n        backup:\n          a: b",
                "\n      classes:   # é\n\n        # é\n        mail_signing: {}\n        backup:\n          a: b",
            ),
            (
                "\n      # é\n      names: bare",
                "\n      # é\n      classes: { mail_signing: {} }\n      names: bare",
            ),
        ] {
            assert_eq!(signing(before).unwrap(), panel(after), "{before:?}");
        }
    }

    #[test]
    fn the_class_of_the_shipped_policy_is_the_one_a_setup_adds() {
        let shipped = include_str!("../../../deploy/agent.yaml");
        let older = shipped.replacen(" mail_signing: {},", "", 1);
        assert_ne!(older, shipped);
        let updated = with_class(&older, "panel", "mail_signing", "{}").unwrap();
        assert_eq!(updated, shipped);
    }

    #[test]
    fn a_class_that_is_there_and_a_layout_it_cannot_add_to_are_left_alone() {
        for there in [
            " { classes: { mail_signing: { a: b } } }",
            "\n      classes:\n        mail_signing: {}",
        ] {
            let refused = signing(there);
            assert!(matches!(refused, Err(Unfit::Taken(_))), "{there:?}");
        }
        for layout in [
            "",
            " name",
            "\n      classes:",
            "\n      classes: &a { backup: {} }",
            " &a { names: bare }",
        ] {
            let refused = signing(layout);
            assert!(
                matches!(refused, Err(Unfit::Layout)),
                "{layout:?} {refused:?}"
            );
        }
        for policy in ["", "policy:\n", "policy: { products: { dns: {} } }\n"] {
            let refused = with_class(policy, "panel", "mail_signing", "{}");
            assert!(matches!(refused, Err(Unfit::Layout)), "{policy:?}");
        }
        let broken = with_class("policy: [\n", "panel", "mail_signing", "{}");
        assert!(matches!(broken, Err(Unfit::Unread(_))), "{broken:?}");
    }
}
