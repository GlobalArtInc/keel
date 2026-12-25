use std::rc::Rc;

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
    let Some(root) = tree::build(text, &mut refusals) else {
        return Err(refusals
            .finish()
            .into_iter()
            .next()
            .unwrap_or_else(|| Refusal::new(at, Why::NoImageHere)));
    };
    let mut found = Vec::new();
    collect(&root, line, &mut found);
    found.sort_by_key(|node| node.span);
    found.dedup_by_key(|node| node.span);
    let nowhere = || Refusal::new(at, Why::NoImageHere);
    let [node] = found[..] else {
        return Err(nowhere());
    };
    let Body::Scalar { text: old, .. } = &node.body else {
        return Err(nowhere());
    };
    if old.contains('$') {
        return Err(Refusal::new(node.at, Why::ImageFromVariable).with("value", old));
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

fn collect<'n>(node: &'n Rc<Node>, line: usize, found: &mut Vec<&'n Rc<Node>>) {
    match &node.body {
        Body::Scalar { .. } => {}
        Body::List(items) => items.iter().for_each(|item| collect(item, line, found)),
        Body::Map(entries) => {
            for (key, value) in entries {
                if &*key.name == "image"
                    && value.at.line == line
                    && matches!(value.body, Body::Scalar { .. })
                {
                    found.push(value);
                }
                collect(value, line, found);
            }
        }
    }
}
