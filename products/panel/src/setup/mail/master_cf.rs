use std::ops::Range;

use keel_hosting_mail::wiring::Entry;

const FIELDS: usize = 8;

pub(super) type Edit<'a> = (Range<usize>, &'a str);

pub(super) fn placing<'a>(before: &[u8], ours: &[&Entry], mut text: &'a str) -> Vec<Edit<'a>> {
    let mut edits = Vec::new();
    for entry in ours {
        edits.push((entry.place.clone(), text));
        text = "";
    }
    if !text.is_empty() {
        edits.push((before.len()..before.len(), text));
    }
    edits
}

pub(super) fn edited(before: &[u8], mut edits: Vec<Edit<'_>>) -> Vec<u8> {
    edits.sort_by_key(|(place, _)| place.start);
    let (mut after, mut at) = (Vec::new(), 0);
    for (place, text) in edits {
        after.extend_from_slice(&before[at..place.start]);
        if !matches!(after.last(), None | Some(b'\n')) {
            after.push(b'\n');
        }
        after.extend_from_slice(text.as_bytes());
        at = place.end;
    }
    after.extend_from_slice(&before[at..]);
    after
}

pub(super) fn entries_of(text: &[u8]) -> Vec<Entry> {
    let mut whole: Vec<(Range<usize>, String)> = Vec::new();
    let mut end = 0;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        let start = end;
        end += line.len();
        if matches!(line.trim_ascii_start().first(), None | Some(b'#')) {
            continue;
        }
        let words = String::from_utf8_lossy(line);
        match whole.last_mut() {
            Some((place, said)) if line[0].is_ascii_whitespace() => {
                place.end = end;
                said.push_str(&words);
            }
            _ => whole.push((start..end, words.into_owned())),
        }
    }
    whole
        .into_iter()
        .map(|(place, said)| {
            let words = words_of(&said);
            let word = |at: usize| words.get(at).copied().unwrap_or_default().to_owned();
            Entry {
                name: word(0),
                kind: word(1),
                options: options_of(words.get(FIELDS..).unwrap_or_default()),
                place,
            }
        })
        .collect()
}

pub(super) fn words_of(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = match rest.starts_with('{') {
            true => end_of_braces(rest),
            false => rest.find(char::is_whitespace),
        };
        let (word, left) = rest.split_at(end.unwrap_or(rest.len()));
        words.push(word);
        rest = left.trim_start();
    }
    words
}

fn end_of_braces(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(at + c.len_utf8());
        }
    }
    None
}

fn options_of(words: &[&str]) -> Vec<(String, String)> {
    let mut options = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let setting = match word.strip_prefix("-o") {
            Some("") => words.next().copied(),
            joined => joined,
        };
        let Some(setting) = setting else {
            continue;
        };
        let bare = setting
            .strip_prefix('{')
            .and_then(|inside| inside.strip_suffix('}'))
            .unwrap_or(setting);
        let (name, value) = bare.split_once('=').unwrap_or((bare, ""));
        options.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    options
}
