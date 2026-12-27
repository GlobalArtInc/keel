use reqwest::Response;
use roxmltree::{Document, Node, ParsingOptions};

use crate::fault::Fault;
use crate::tls;

pub(crate) const BODY_CAP: usize = 1 << 20;
const DEPTH: usize = 16;
const TAG_CAP: usize = 4 << 10;
const NODES: u32 = 1 << 16;

pub(crate) async fn text(mut answer: Response) -> Result<String, Fault> {
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|error| tls::fault(&error))? {
        if body.len() + chunk.len() > BODY_CAP {
            return Err(Fault::NotStorage);
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| Fault::NotStorage)
}

pub(crate) fn document(text: &str) -> Option<Document<'_>> {
    let text = text.trim_start();
    let options = ParsingOptions {
        nodes_limit: NODES,
        ..ParsingOptions::default()
    };
    is_shallow(text)
        .then(|| Document::parse_with_options(text, options).ok())
        .flatten()
}

fn is_shallow(text: &str) -> bool {
    let mut depth = 0usize;
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let end = if rest.starts_with("<!--") {
            rest.get(4..)
                .and_then(|text| text.find("-->"))
                .map(|end| end + 7)
        } else if rest.starts_with("<![CDATA[") {
            rest.find("]]>").map(|end| end + 3)
        } else if rest.starts_with("<!") {
            None
        } else if rest.starts_with("<?") {
            rest.find("?>").map(|end| end + 2)
        } else {
            tag(rest)
        };
        let Some(end) = end else {
            return false;
        };
        let found = &rest[..end];
        if found.starts_with("</") {
            depth = depth.saturating_sub(1);
        } else if !found.starts_with("<!") && !found.starts_with("<?") && !found.ends_with("/>") {
            depth += 1;
        }
        if depth > DEPTH {
            return false;
        }
        rest = &rest[end..];
    }
    true
}

fn tag(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in text.bytes().enumerate().take(TAG_CAP) {
        match quote {
            Some(open) if open == byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'>' => return Some(at + 1),
            None => {}
        }
    }
    None
}

pub(crate) fn children<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

pub(crate) fn value<'a>(node: Node<'a, '_>, name: &'static str) -> Option<&'a str> {
    children(node, name).next().and_then(|child| child.text())
}
