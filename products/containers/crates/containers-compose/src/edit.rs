use std::collections::BTreeSet;

use crate::TEXT_LIMIT;
use crate::image::Image;
use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::tree::{self, Body, Node};

pub fn replace_image(text: &str, line: usize, new: &str) -> Result<String, Refusal> {
    let at = Place { line, column: 1 };
    if Image::parse(new).is_none() {
        return Err(Refusal::new(at, Why::BadImage)
            .with("field", "image")
            .with("value", new));
    }
    let mut refusals = Refusals::default();
    let mut budget = TEXT_LIMIT;
    let Some(root) = tree::build(text, &mut refusals, &mut budget) else {
        return Err(refusals
            .finish()
            .into_iter()
            .next()
            .unwrap_or_else(|| Refusal::new(at, Why::NoImageHere)));
    };
    let uses = uses(&root);
    let asked: Vec<(&str, &Node)> = uses
        .iter()
        .filter_map(|found| Some((found.service, found.image?)))
        .filter(|(_, node)| node.at.line == line)
        .collect();
    let nowhere = || Refusal::new(at, Why::NoImageHere);
    let Some((service, node)) = asked.first().copied() else {
        return Err(nowhere());
    };
    if asked.iter().any(|(_, other)| other.span != node.span) {
        return Err(nowhere());
    }
    let Body::Scalar { text: old, .. } = &node.body else {
        return Err(nowhere());
    };
    if old.contains('$') {
        return Err(Refusal::new(node.at, Why::ImageFromVariable).with("value", old));
    }
    let sharing: Vec<&str> = uses
        .iter()
        .filter(|found| found.span == node.span)
        .map(|found| found.service)
        .collect();
    if sharing.len() > 1 {
        let mut names: BTreeSet<&str> = sharing.into_iter().filter(|s| !s.is_empty()).collect();
        if asked.len() == 1 && names.len() > 1 {
            names.remove(service);
        }
        let names: Vec<&str> = names.into_iter().collect();
        return Err(Refusal::new(node.at, Why::ImageShared).with("services", names.join(", ")));
    }
    let byte = |index: usize| {
        text.char_indices()
            .nth(index)
            .map_or(text.len(), |(at, _)| at)
    };
    let (start, end) = (byte(node.span.0), byte(node.span.1));
    let written = text.get(start..end).unwrap_or_default();
    let Some(inside) = written.rfind(&**old).filter(|inside| {
        let after = written[inside + old.len()..].trim_end();
        let before = &written[..*inside];
        !old.is_empty()
            && match after {
                "" => before.is_empty() || before.ends_with(char::is_whitespace),
                "\"" | "'" => before.ends_with(after),
                _ => false,
            }
    }) else {
        return Err(nowhere());
    };
    let start = start + inside;
    Ok(format!(
        "{}{new}{}",
        &text[..start],
        &text[start + old.len()..]
    ))
}

struct Use<'n> {
    service: &'n str,
    image: Option<&'n Node>,
    span: (usize, usize),
}

fn uses(root: &Node) -> Vec<Use<'_>> {
    let mut out = Vec::new();
    let Body::Map(sections) = &root.body else {
        return out;
    };
    for (key, section) in sections {
        if key.name.starts_with("x-") {
            continue;
        }
        let Body::Map(services) = &section.body else {
            walk(section, "", false, &mut out);
            continue;
        };
        for (name, node) in services {
            let service = if &*key.name == "services" {
                &*name.name
            } else {
                ""
            };
            out.push(Use {
                service,
                image: None,
                span: name.span,
            });
            let Body::Map(entries) = &node.body else {
                walk(node, service, false, &mut out);
                continue;
            };
            for (key, value) in entries {
                out.push(Use {
                    service,
                    image: None,
                    span: key.span,
                });
                let image = !service.is_empty() && &*key.name == "image";
                walk(value, service, image, &mut out);
            }
        }
    }
    out
}

fn walk<'n>(node: &'n Node, service: &'n str, image: bool, out: &mut Vec<Use<'n>>) {
    match &node.body {
        Body::Scalar { .. } => out.push(Use {
            service,
            image: image.then_some(node),
            span: node.span,
        }),
        Body::List(items) => {
            for item in items {
                walk(item, service, false, out);
            }
        }
        Body::Map(entries) => {
            for (key, value) in entries {
                out.push(Use {
                    service,
                    image: None,
                    span: key.span,
                });
                walk(value, service, false, out);
            }
        }
    }
}
