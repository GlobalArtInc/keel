use std::collections::HashMap;
use std::rc::Rc;

use saphyr_parser::{Event, Marker, Parser, ScalarStyle, Tag};

use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::{DEPTH_LIMIT, EXPANSION_LIMIT, FILE_LIMIT, TEXT_LIMIT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Plain,
    Quoted,
    Literal,
}

#[derive(Debug)]
pub(crate) enum Body {
    Scalar { text: Rc<str>, style: Style },
    List(Vec<Rc<Node>>),
    Map(Vec<(Key, Rc<Node>)>),
}

#[derive(Debug, Clone)]
pub(crate) struct Key {
    pub name: Rc<str>,
    pub at: Place,
    pub span: (usize, usize),
    pub repeated: bool,
    merge: bool,
}

#[derive(Debug)]
pub(crate) struct Node {
    pub at: Place,
    pub body: Body,
    pub span: (usize, usize),
    pub aliased: bool,
    pub flawed: bool,
    size: usize,
    bytes: usize,
    height: usize,
}

impl Node {
    fn scalar(at: Place, span: (usize, usize), text: Rc<str>, style: Style) -> Self {
        Self {
            at,
            bytes: text.len(),
            body: Body::Scalar { text, style },
            span,
            aliased: false,
            flawed: false,
            size: 1,
            height: 0,
        }
    }

    fn list(at: Place, items: Vec<Rc<Node>>, flawed: bool) -> Self {
        let (size, bytes, height) = measure(items.iter());
        let flawed = flawed || items.iter().any(|node| node.flawed);
        Self {
            at,
            body: Body::List(items),
            span: (0, 0),
            aliased: false,
            flawed,
            size,
            bytes,
            height,
        }
    }

    fn map(at: Place, entries: Vec<(Key, Rc<Node>)>, flawed: bool) -> Self {
        let flawed = flawed || entries.iter().any(|(_, node)| node.flawed);
        let (size, bytes, height) = measure(entries.iter().map(|(_, node)| node));
        let names: usize = entries.iter().map(|(key, _)| key.name.len()).sum();
        Self {
            at,
            size: size.saturating_add(entries.len()),
            bytes: bytes.saturating_add(names),
            height,
            body: Body::Map(entries),
            span: (0, 0),
            aliased: false,
            flawed,
        }
    }

    pub fn is_null(&self) -> bool {
        match &self.body {
            Body::Scalar {
                text,
                style: Style::Plain,
            } => matches!(&**text, "" | "~" | "null" | "Null" | "NULL"),
            _ => false,
        }
    }
}

fn measure<'n>(children: impl Iterator<Item = &'n Rc<Node>>) -> (usize, usize, usize) {
    children.fold((1, 0, 1), |(size, bytes, height), child| {
        (
            size.saturating_add(child.size),
            bytes.saturating_add(child.bytes),
            height.max(child.height + 1),
        )
    })
}

type Seen = HashMap<Rc<str>, (usize, usize)>;

enum Frame {
    List {
        at: Place,
        anchor: usize,
        flawed: bool,
        items: Vec<Rc<Node>>,
    },
    Map {
        at: Place,
        anchor: usize,
        flawed: bool,
        entries: Vec<(Key, Rc<Node>)>,
        seen: Seen,
        key: Option<Option<Key>>,
    },
}

struct Builder<'r> {
    frames: Vec<Frame>,
    anchors: HashMap<usize, Rc<Node>>,
    root: Option<Rc<Node>>,
    expanded: usize,
    budget: &'r mut usize,
    refusals: &'r mut Refusals,
}

fn place(marker: Marker) -> Place {
    Place {
        line: marker.line().max(1),
        column: marker.col() + 1,
    }
}

pub(crate) fn build(text: &str, refusals: &mut Refusals, budget: &mut usize) -> Option<Rc<Node>> {
    if text.len() > FILE_LIMIT {
        refusals
            .push(Refusal::new(Place::START, Why::TooLarge).with("limit", FILE_LIMIT.to_string()));
        return None;
    }
    if let Some(at) = forbidden_character(text) {
        refusals.push(Refusal::new(at, Why::ControlCharacter));
        return None;
    }
    let mut builder = Builder {
        frames: Vec::new(),
        anchors: HashMap::new(),
        root: None,
        expanded: 0,
        budget,
        refusals,
    };
    let mut documents = 0;
    for event in Parser::new_from_str(text) {
        let (event, span) = match event {
            Ok(event) => event,
            Err(error) => {
                let at = place(*error.marker());
                let why = if indented_with_tab(text, at.line) {
                    Why::Tab
                } else {
                    Why::Syntax
                };
                builder.refusals.push(Refusal::new(at, why));
                return None;
            }
        };
        let at = place(span.start);
        let range = (span.start.index(), span.end.index());
        let taken = match event {
            Event::DocumentStart(_) => {
                documents += 1;
                if documents > 1 {
                    builder.refusals.push(Refusal::new(at, Why::SecondDocument));
                    return None;
                }
                Some(())
            }
            Event::Scalar(text, style, anchor, tag) => {
                builder.scalar(at, range, &text, style, anchor, tag.as_deref())
            }
            Event::SequenceStart(anchor, tag) => {
                let flawed = !builder.check_tag(at, tag.as_deref(), "seq");
                builder.open(
                    at,
                    Frame::List {
                        at,
                        anchor,
                        flawed,
                        items: Vec::new(),
                    },
                )
            }
            Event::MappingStart(anchor, tag) => {
                let flawed = !builder.check_tag(at, tag.as_deref(), "map");
                builder.open(
                    at,
                    Frame::Map {
                        at,
                        anchor,
                        flawed,
                        entries: Vec::new(),
                        seen: HashMap::new(),
                        key: None,
                    },
                )
            }
            Event::SequenceEnd | Event::MappingEnd => builder.close(),
            Event::Alias(id) => builder.alias(at, id),
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => Some(()),
        };
        taken?;
    }
    builder.root
}

pub(crate) fn forbidden_character(text: &str) -> Option<Place> {
    let mut at = Place::START;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let allowed = match c {
            '\n' | '\t' => true,
            '\r' => chars.peek() == Some(&'\n'),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => false,
            _ => !c.is_control(),
        };
        if !allowed {
            return Some(at);
        }
        if c == '\n' {
            at = Place {
                line: at.line + 1,
                column: 1,
            };
        } else {
            at.column += 1;
        }
    }
    None
}

fn indented_with_tab(text: &str, line: usize) -> bool {
    text.split('\n')
        .nth(line - 1)
        .is_some_and(|line| line.trim_start_matches(' ').starts_with('\t'))
}

impl Builder<'_> {
    fn check_tag(&mut self, at: Place, tag: Option<&Tag>, expected: &str) -> bool {
        let Some(tag) = tag else { return true };
        let known = tag.is_yaml_core_schema() && tag.suffix == expected;
        if !known {
            self.refusals
                .push(Refusal::new(at, Why::Tag).with("tag", tag.to_string()));
        }
        known
    }

    fn scalar(
        &mut self,
        at: Place,
        span: (usize, usize),
        text: &str,
        style: ScalarStyle,
        anchor: usize,
        tag: Option<&Tag>,
    ) -> Option<()> {
        let flawed = !self.check_tag(at, tag, "str");
        let style = match style {
            ScalarStyle::Plain if tag.is_none() => Style::Plain,
            ScalarStyle::Literal => Style::Literal,
            _ => Style::Quoted,
        };
        let node = Node {
            flawed,
            ..Node::scalar(at, span, Rc::from(text), style)
        };
        self.finish(Rc::new(node), anchor)
    }

    fn open(&mut self, at: Place, frame: Frame) -> Option<()> {
        if self.frames.len() == DEPTH_LIMIT {
            return self.too_deep(at);
        }
        self.frames.push(frame);
        Some(())
    }

    fn too_deep(&mut self, at: Place) -> Option<()> {
        self.refusals
            .push(Refusal::new(at, Why::TooDeep).with("limit", DEPTH_LIMIT.to_string()));
        None
    }

    fn close(&mut self) -> Option<()> {
        let (node, anchor) = match self.frames.pop()? {
            Frame::List {
                at,
                anchor,
                flawed,
                items,
            } => (Node::list(at, items, flawed), anchor),
            Frame::Map {
                at,
                anchor,
                mut flawed,
                entries,
                ..
            } => {
                let entries = self.merged(entries, &mut flawed);
                (Node::map(at, entries, flawed), anchor)
            }
        };
        self.finish(Rc::new(node), anchor)
    }

    fn finish(&mut self, node: Rc<Node>, anchor: usize) -> Option<()> {
        if anchor > 0 {
            self.anchors.insert(anchor, Rc::clone(&node));
        }
        self.attach(node);
        Some(())
    }

    fn alias(&mut self, at: Place, id: usize) -> Option<()> {
        let Some(node) = self.anchors.get(&id).cloned() else {
            self.refusals.push(Refusal::new(at, Why::AliasLoop));
            return None;
        };
        self.expanded = self.expanded.saturating_add(node.size);
        if self.expanded > EXPANSION_LIMIT {
            self.refusals.push(
                Refusal::new(at, Why::TooManyNodes).with("limit", EXPANSION_LIMIT.to_string()),
            );
            return None;
        }
        if self.frames.len() + node.height > DEPTH_LIMIT {
            return self.too_deep(at);
        }
        let Some(left) = self.budget.checked_sub(node.bytes) else {
            self.refusals
                .push(Refusal::new(at, Why::TooMuchText).with("limit", TEXT_LIMIT.to_string()));
            return None;
        };
        *self.budget = left;
        self.attach(match &node.body {
            Body::Scalar { text, style } => Rc::new(Node {
                aliased: true,
                flawed: node.flawed,
                ..Node::scalar(at, node.span, Rc::clone(text), *style)
            }),
            _ => node,
        });
        Some(())
    }

    fn attach(&mut self, node: Rc<Node>) {
        match self.frames.last_mut() {
            None => self.root = Some(node),
            Some(Frame::List { items, .. }) => items.push(node),
            Some(Frame::Map {
                entries,
                seen,
                key,
                flawed,
                ..
            }) => match key.take() {
                None => {
                    let taken = take_key(&node, seen, entries, self.refusals);
                    *flawed |= node.flawed || taken.is_none();
                    *key = Some(taken);
                }
                Some(None) => {}
                Some(Some(key)) => {
                    let node = if node.is_null() {
                        Rc::new(Node {
                            flawed: node.flawed,
                            ..Node::scalar(key.at, node.span, Rc::from(""), Style::Plain)
                        })
                    } else {
                        node
                    };
                    entries.push((key, node));
                }
            },
        }
    }

    fn merged(&mut self, entries: Vec<(Key, Rc<Node>)>, flawed: &mut bool) -> Vec<(Key, Rc<Node>)> {
        let (merges, mut own): (Vec<_>, Vec<_>) =
            entries.into_iter().partition(|(key, _)| key.merge);
        if merges.is_empty() {
            return own;
        }
        let mut names: std::collections::HashSet<Rc<str>> =
            own.iter().map(|(key, _)| Rc::clone(&key.name)).collect();
        for (key, node) in &merges {
            *flawed |= node.flawed;
            let sources = match &node.body {
                Body::List(items) => items.iter().collect(),
                _ => vec![node],
            };
            for source in sources {
                let Body::Map(entries) = &source.body else {
                    self.refusals.push(Refusal::new(key.at, Why::BadMerge));
                    *flawed = true;
                    continue;
                };
                for (key, node) in entries {
                    if names.insert(Rc::clone(&key.name)) {
                        own.push((key.clone(), Rc::clone(node)));
                    }
                }
            }
        }
        own
    }
}

fn take_key(
    node: &Node,
    seen: &mut Seen,
    entries: &mut [(Key, Rc<Node>)],
    refusals: &mut Refusals,
) -> Option<Key> {
    let Body::Scalar { text, style } = &node.body else {
        refusals.push(Refusal::new(node.at, Why::BadKey));
        return None;
    };
    if node.is_null() || text.chars().any(char::is_control) {
        refusals.push(Refusal::new(node.at, Why::BadKey));
        return None;
    }
    if let Some((first, index)) = seen.get(text) {
        refusals.push(
            Refusal::new(node.at, Why::RepeatedKey)
                .with("key", text)
                .with("first", first.to_string()),
        );
        if let Some((key, _)) = entries.get_mut(*index) {
            key.repeated = true;
        }
        return None;
    }
    seen.insert(Rc::clone(text), (node.at.line, entries.len()));
    Some(Key {
        name: Rc::clone(text),
        at: node.at,
        span: node.span,
        repeated: false,
        merge: *style == Style::Plain && &**text == "<<",
    })
}
