use std::time::{Duration, Instant};

use proptest::prelude::*;
use serde_json::{Value, json};

use crate::yaml::{
    BRACKETS_CAP, DEPTH_CAP, Defect, Flaw, TEXT_CAP, VALUES_CAP, read, read_many, write,
};

#[test]
fn an_object_is_written_in_the_order_of_kubectl_and_read_back_whole() {
    let value = json!({
        "spec": {
            "replicas": 3, "ratio": 0.5, "paused": false, "none": null,
            "list": [], "map": {},
            "words": ["yes", "true", "12", "0644", "1e3", "~", "", " a ", "a: b", "# c", "- d", "*e", "&f"],
            "lines": "one\r\ntwo\n\n", "signs": "tab\t bell\u{7} nel\u{85} ls\u{2028} \u{1f6a2}",
        },
        "metadata": { "name": "checkout", "annotations": { "b": "2", "a": "1" } },
        "kind": "Deployment",
        "apiVersion": "apps/v1",
    });
    let text = write(&value).unwrap();
    let start = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  annotations:\n    a: '1'\n";
    assert!(text.starts_with(start), "{text}");
    assert_eq!(read(&text).unwrap(), value);
    assert_eq!(read(&format!("\u{feff}{text}")).unwrap(), value);
    assert_eq!(
        write(&json!({ "a": "x".repeat(TEXT_CAP) })),
        Err(Defect::TooLarge)
    );
}

#[test]
fn words_that_older_yaml_takes_for_switches_and_numbers_are_quoted() {
    for word in [
        "yes", "No", "ON", "off", "y", "N", "0777", "-0777", "1_000", "1_0.5", "0x1_F", "0b1_0",
        "12:30:45", "8080:80",
    ] {
        let value = json!({ "list": [word], word: word });
        let text = write(&value).unwrap();
        assert!(text.contains(&format!("- '{word}'\n")), "{text}");
        assert!(text.contains(&format!("'{word}': '{word}'\n")), "{text}");
        assert_eq!(read(&text).unwrap(), value);
    }
    for word in [
        "yesterday",
        "3.8.1",
        "256Mi",
        "100m",
        "10.0.0.1",
        "10:latest",
        "_",
        "a_1",
        "u1",
        "0xyz",
    ] {
        let text = write(&json!({ "a": word })).unwrap();
        assert_eq!(text, format!("a: {word}\n"));
    }
}

#[test]
fn links_are_followed_while_they_stay_small() {
    assert_eq!(
        read("a: &x { b: 1 }\nc: *x\n").unwrap(),
        json!({ "a": { "b": 1 }, "c": { "b": 1 } })
    );
    for script in [
        "echo a &b; c &b; ls *x",
        "say: a &b; c &b; ls *x",
        "a, &b, &b, *x",
        "run &b\n&b\n*x\n- *x\nk: *x\n",
    ] {
        let value = json!({ "args": [script] });
        let text = write(&value).unwrap();
        assert_eq!(read(&text).unwrap(), value, "{text}");
    }
}

#[test]
fn what_is_not_one_plain_object_is_refused_at_its_line() {
    let bomb = (0..12).fold("a0: &a0 [x, x]\n".to_owned(), |text, level| {
        let links = vec![format!("*a{level}"); 10].join(", ");
        format!("{text}a{}: &a{} [{links}]\n", level + 1, level + 1)
    });
    let deep = (0..=DEPTH_CAP).fold(String::new(), |text, level| {
        format!("{text}{}a:\n", " ".repeat(level))
    });
    for (text, defect, line) in [
        ("a: 1\nb:\n  c: 1\n  d: 2\n  c: 3\n", Defect::Twice, Some(5)),
        ("a: 1\n---\nb: 2\n", Defect::Documents, Some(2)),
        ("---\na: 1\n...\n# c\nb: 2\n", Defect::Documents, Some(5)),
        ("a: 1\n5: 2\n", Defect::Key, Some(2)),
        ("a: 1\ntrue: 2\n", Defect::Key, Some(2)),
        ("a: 1\n? [b]\n: 2\n", Defect::Key, Some(2)),
        ("a: 1\nb: .inf\n", Defect::Number, Some(2)),
        ("a: .nan\n", Defect::Number, Some(1)),
        ("a: 1\nb: 99999999999999999999\n", Defect::Number, Some(2)),
        (
            "a: 1\nb: 07777777777777777777777777\n",
            Defect::Number,
            Some(2),
        ),
        ("a: 1\nb: !secret c\n", Defect::Unreadable, Some(2)),
        ("a: 1\nb: \"c\n", Defect::Unreadable, None),
        ("a: 1\nb: c\u{1}\n", Defect::Unreadable, Some(2)),
        ("a: 1\n%TAG ! b:\n", Defect::Unreadable, Some(2)),
        (
            "a: &x 1\nb: &x 2\nc: &y 3\nd: *x\n",
            Defect::Unfolds,
            Some(2),
        ),
        (
            "a: &x 1\nb: {?&x q: 2}\nc: &y 3\nd: *x\n",
            Defect::Unfolds,
            Some(2),
        ),
        (bomb.as_str(), Defect::Unfolds, None),
        (deep.as_str(), Defect::Deep, None),
        ("- a\n", Defect::Shape, Some(1)),
        ("", Defect::Shape, Some(1)),
    ] {
        let flaw = read(text).unwrap_err();
        assert_eq!(flaw.defect, defect, "{text:.60} {flaw:?}");
        if let Some(line) = line {
            assert_eq!(flaw.line, line, "{text:.60}");
        }
    }
}

#[test]
fn a_bare_number_with_a_leading_zero_is_read_as_octal() {
    for (written, expected) in [
        ("0644", json!(420)),
        ("+0644", json!(420)),
        ("-0644", json!(-420)),
        ("00", json!(0)),
        ("0644 # '", json!(420)),
        ("# of !b\n  &x 0644", json!(420)),
        ("[0644, '0644',0644]", json!([420, "0644", 420])),
        ("{!!str b: 0644}", json!({ "b": 420 })),
        ("[&x 0644, *x]", json!([420, 420])),
        ("0o644", json!(420)),
        ("644", json!(644)),
        ("0", json!(0)),
        ("0.5", json!(0.5)),
        ("0648", json!("0648")),
        ("a 0644", json!("a 0644")),
        ("'0644'", json!("0644")),
        ("\"0644\"", json!("0644")),
        ("\"\\x30644\"", json!("0644")),
        ("|-\n  0644", json!("0644")),
        ("!!str 0644", json!("0644")),
        ("!!str &x # c\n\n  0644", json!("0644")),
        ("{0644: 1}", json!({ "0644": 1 })),
    ] {
        let text = format!("# 0644 \u{f1}\na: {written}\n");
        let value = json!({ "a": expected });
        assert_eq!(read(&text), Ok(value.clone()), "{text}");
        let many = read_many(&format!("b: 1\n---\n{text}")).unwrap();
        assert_eq!(json!(many[1].root), value, "{text}");
        assert_eq!(read(&write(&value).unwrap()), Ok(value));
    }
}

#[test]
fn many_objects_are_cut_apart_at_their_marks() {
    let text = "# head
---
---
a: |
  ---
  ...
--- # second

# about b
b: 2
...
c: 3
---
# nothing
---
d: |
  x

---
--- {e: 5}
";
    let expected: [(usize, usize, Value); 5] = [
        (4, 6, json!({ "a": "---\n...\n" })),
        (9, 10, json!({ "b": 2 })),
        (12, 12, json!({ "c": 3 })),
        (16, 18, json!({ "d": "x\n" })),
        (20, 20, json!({ "e": 5 })),
    ];
    for text in [text.to_owned(), text.replace('\n', "\r\n")] {
        let found = read_many(&text).unwrap();
        assert_eq!(found.len(), expected.len());
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for (found, (line, end_line, value)) in found.iter().zip(&expected) {
            assert_eq!((found.line, found.end_line), (*line, *end_line));
            assert_eq!(json!(found.root), *value);
            let own = lines[line - 1..*end_line].concat();
            assert_eq!(read(&own).unwrap(), *value);
            let shown = format!("Document(lines {line}-{end_line})");
            assert_eq!(format!("{found:?}"), shown);
        }
    }
    for text in ["", "\n \n", "# a\n---  \n...\n--- # b\n"] {
        assert!(read_many(text).unwrap().is_empty(), "{text:?}");
    }
    let hidden = read_many("# a\u{85}b: 1\n").unwrap();
    assert_eq!(json!(hidden[0].root), json!({ "b": 1 }));
}

#[test]
fn a_flaw_among_many_objects_is_told_by_the_line_of_the_whole_text() {
    let half = format!("a:\n{}", "- 1\n".repeat(VALUES_CAP / 2));
    assert!(read(&half).is_ok());
    let halves = format!("{half}---\n{half}");
    let long = "# a\n---\n".repeat(TEXT_CAP / 8 + 1);
    for (text, defect, line) in [
        (
            "a: 1\n---\nb: 2\n--- # c\n\nc: 1\nc: 2\n",
            Defect::Twice,
            Some(7),
        ),
        ("a: 1\n---\n- b\n", Defect::Shape, Some(3)),
        (
            "a: 1\n---\nb: \"c\n---\nd: 1\n",
            Defect::Unreadable,
            Some(3),
        ),
        ("a: 1\n... b\n", Defect::Unreadable, Some(2)),
        ("a: 1\n---\nb: \u{1}\n", Defect::Unreadable, Some(3)),
        (
            "a: 1\n...\n%YAML 1.2\n---\nb: 1\n",
            Defect::Unreadable,
            Some(3),
        ),
        ("a: 1\n---\nb: 1\r---\rc: 1\n", Defect::Documents, Some(3)),
        (halves.as_str(), Defect::Many, None),
        (long.as_str(), Defect::TooLarge, Some(1)),
    ] {
        let flaw = read_many(text).unwrap_err();
        assert_eq!(flaw.defect, defect, "{text:.60} {flaw:?}");
        if let Some(line) = line {
            assert_eq!(flaw.line, line, "{text:.60}");
        }
    }
}

#[test]
fn a_text_beyond_the_limits_is_refused_quickly() {
    let many = format!("a:\n{}", "- 1\n".repeat(VALUES_CAP));
    let open = "{a: ".repeat(BRACKETS_CAP);
    let nested = format!("{open}{}", "a,".repeat((TEXT_CAP - open.len()) / 2));
    for (text, defect) in [
        ("x".repeat(TEXT_CAP + 1), Defect::TooLarge),
        (many, Defect::Many),
        ("[".repeat(TEXT_CAP), Defect::Brackets),
        ("[".repeat(BRACKETS_CAP), Defect::Deep),
        (nested, Defect::Deep),
        ("- ".repeat(TEXT_CAP / 2), Defect::Deep),
    ] {
        let started = Instant::now();
        assert_eq!(read(&text).map_err(|flaw| flaw.defect), Err(defect));
        let spent = started.elapsed();
        assert!(spent < Duration::from_secs(30), "{spent:?} {defect:?}");
    }
}

fn values() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "\\PC{0,12}".prop_map(Value::from),
        "[ -~\t\r\n]{0,12}".prop_map(Value::from),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map("[ -~]{0,6}", inner, 0..4)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn no_text_breaks_the_reader(text in "[-:&*?!|>'\"{}\\[\\],#%. \na-c0-9]{0,60}") {
        if let Err(Flaw { line, .. }) = read(&text) {
            prop_assert!(line >= 1);
        }
        if let Err(Flaw { line, .. }) = read_many(&text) {
            prop_assert!(line >= 1);
        }
        if let Ok(value) = read(&text) {
            let found = read_many(&text).unwrap();
            prop_assert_eq!(found.len(), 1);
            prop_assert_eq!(json!(found[0].root), value);
        }
    }

    #[test]
    fn what_is_written_is_never_another_object(value in values()) {
        let value = json!({ "spec": value });
        let text = write(&value).unwrap();
        prop_assert_eq!(read(&text).unwrap(), value);
    }
}
