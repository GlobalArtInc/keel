use roxmltree::{Document, Node, ParsingOptions};

use crate::Error;

const DEPTH_MAX: usize = 16;
const NODES_MAX: u32 = 100_000;
const ATTRIBUTES_MAX: usize = 8;
const NAMESPACES_MAX: usize = 4;
const ADDRESS_MAX: usize = 128;

pub(crate) fn document(text: &str) -> Result<Document<'_>, Error> {
    let options = ParsingOptions {
        nodes_limit: NODES_MAX,
        ..ParsingOptions::default()
    };
    if !is_plain(text) {
        return Err(unreadable());
    }
    Document::parse_with_options(text, options).map_err(|_| unreadable())
}

pub(crate) fn unreadable() -> Error {
    Error::other("unreadable_answer")
}

pub(crate) fn is(document: &Document<'_>, name: &str) -> bool {
    document.root_element().tag_name().name() == name
}

pub(crate) fn child<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|child| child.tag_name().name() == name)
        .and_then(|child| child.text())
}

pub(crate) fn named<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

pub(crate) fn has(node: Node<'_, '_>, name: &str) -> bool {
    named(node, name).next().is_some()
}

pub(crate) fn sole<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    let mut found = named(node, name);
    found.next().filter(|_| found.next().is_none())
}

pub(crate) fn consists(node: Node<'_, '_>, parts: &[&str]) -> bool {
    node.children().all(|child| {
        if child.is_element() {
            parts.contains(&child.tag_name().name())
        } else {
            child.text().is_none_or(|text| text.trim().is_empty())
        }
    })
}

pub(crate) fn within<'a>(document: &'a Document<'_>, name: &str) -> Option<&'a str> {
    document
        .descendants()
        .find(|node| node.tag_name().name() == name)
        .and_then(|node| node.text())
}

fn is_plain(text: &str) -> bool {
    let (mut depth, mut namespaces) = (0usize, 0usize);
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let end = if rest.starts_with('?') {
            rest.find("?>").map(|at| at + 1)
        } else {
            end_of_tag(rest)
        };
        let Some(end) = end else { return false };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if tag.starts_with('!') {
            return false;
        }
        if tag.starts_with('?') {
            continue;
        }
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
            continue;
        }
        depth += usize::from(!tag.ends_with('/'));
        for (_, address) in attributes(tag).filter(|(name, _)| name.contains("xmlns")) {
            namespaces += 1;
            if address.len() > ADDRESS_MAX {
                return false;
            }
        }
        if depth > DEPTH_MAX
            || namespaces > NAMESPACES_MAX
            || attributes(tag).count() > ATTRIBUTES_MAX
        {
            return false;
        }
    }
    true
}

fn attributes(tag: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = tag;
    std::iter::from_fn(move || {
        let (name, quoted) = rest.split_at(rest.find(['"', '\''])?);
        let (value, after) = quoted[1..].split_once(&quoted[..1])?;
        rest = after;
        Some((name, value))
    })
}

fn end_of_tag(text: &str) -> Option<usize> {
    let mut quote = None;
    text.bytes().position(|byte| {
        match quote {
            Some(open) if open == byte => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None => return byte == b'>',
        }
        false
    })
}

pub(crate) fn decode(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut plain = Vec::with_capacity(text.len());
    while let Some(byte) = bytes.next() {
        plain.push(match byte {
            b'+' => b' ',
            b'%' => {
                let pair = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&pair).ok()?, 16).ok()?
            }
            other => other,
        });
    }
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_nested_too_deep_is_refused_before_it_is_parsed() {
        let deep = "<a>".repeat(200_000);
        for answer in [
            deep.clone(),
            format!("<?x ' ?>{deep}<a>'>"),
            r#"<a b="/>">"#.repeat(200_000),
            r#"<a b='"' c="/>">"#.repeat(200_000),
            "<a><!--</a>-->".repeat(200_000),
            "<a><![CDATA[</a>]]>".repeat(200_000),
            "<a>/>".repeat(200_000),
            r#"<!DOCTYPE a [<!ENTITY b "b">]><a>&b;</a>"#.to_owned(),
            "<a".to_owned(),
        ] {
            assert_eq!(document(&answer).err(), Some(unreadable()));
        }
        let ordinary = r#"<?xml version="1.0"?><a x="1>2"><b/><c>1 &amp; 2</c></a>"#;
        assert_eq!(within(&document(ordinary).unwrap(), "c"), Some("1 & 2"));
    }

    #[test]
    fn attributes_and_namespaces_over_their_limits_are_refused_before_they_are_parsed() {
        let tag = |name: &str, count: usize| {
            let attributes = (0..count).map(|n| format!(" {name}{n}='>\"'"));
            format!("<a{}/>", attributes.collect::<String>())
        };
        let namespace = |length: usize| format!("<p:a b='1' xmlns:p=\"{}\"/>", "c".repeat(length));
        for (answer, admitted) in [
            (tag("b", 8), true),
            (tag("b", 9), false),
            (tag("xmlns:b", 4), true),
            (tag("xmlns:b", 5), false),
            (format!("<a>{}</a>", "<b xmlns='c'/>".repeat(4)), true),
            (format!("<a>{}</a>", "<b xmlns='c'/>".repeat(5)), false),
            (namespace(128), true),
            (namespace(129), false),
        ] {
            assert_eq!(document(&answer).is_ok(), admitted, "{answer}");
        }
    }

    #[test]
    fn a_name_written_in_percent_is_read_back_and_a_broken_one_is_not_guessed() {
        assert_eq!(decode("%D0%BA+a%2Bb/c").as_deref(), Some("\u{43a} a+b/c"));
        for broken in ["%", "%4", "%zz", "%FF"] {
            assert_eq!(decode(broken), None, "{broken}");
        }
    }
}
