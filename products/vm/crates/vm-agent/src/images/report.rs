use keel::prelude::*;
use keel::sdk::serde_json;

use super::ImageFormat;
use super::refusal::Refusal;
use crate::errors::{
    IMAGE_DAMAGED, IMAGE_DATA_FILE, IMAGE_ENCRYPTED, IMAGE_FORMAT, IMAGE_PARENT, IMAGE_SIZE,
};

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
struct Report {
    format: String,
    virtual_size: u64,
    #[serde(default)]
    encrypted: bool,
    backing_filename: Option<Value>,
    full_backing_filename: Option<Value>,
    format_specific: Option<Specific>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Specific {
    #[serde(default)]
    data: Value,
}

pub(super) fn judged(
    report: &[u8],
    format: ImageFormat,
    most_disk_mib: u64,
) -> Result<(), Refusal> {
    let report: Report = serde_json::from_slice(report).map_err(|_| {
        Refusal::new(
            IMAGE_DAMAGED,
            "qemu-img describes the image in a way the node does not read",
        )
    })?;
    let detail = |name: &str| {
        let data = report
            .format_specific
            .as_ref()
            .map(|specific| &specific.data);
        data.and_then(|data| data.get(name))
    };
    let refused = |key, why: &str| Err(Refusal::new(key, why));
    if report.format != format.name() {
        return refused(IMAGE_FORMAT, "the image is of another format than named");
    }
    if report.backing_filename.is_some() || report.full_backing_filename.is_some() {
        return refused(
            IMAGE_PARENT,
            "the image is a part of a chain and needs another file as its parent",
        );
    }
    if detail("data-file").is_some() || detail("data-file-raw").is_some() {
        return refused(
            IMAGE_DATA_FILE,
            "the image keeps its data in another file, which it names",
        );
    }
    if report.encrypted || detail("encrypt").is_some() {
        return refused(IMAGE_ENCRYPTED, "the image is encrypted");
    }
    if detail("corrupt") == Some(&Value::Bool(true)) || report.virtual_size == 0 {
        return refused(IMAGE_DAMAGED, "the image is marked as damaged or is empty");
    }
    if report.virtual_size.div_ceil(1 << 20) > most_disk_mib {
        return refused(
            IMAGE_SIZE,
            &format!(
                "limits.disk_mib: the disk of the image is bigger than the {most_disk_mib} MiB the node allows"
            ),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: u64 = 1024;

    fn report() -> Value {
        json!({
            "children": [{ "name": "file", "info": { "virtual-size": 197120, "filename": "/proc/self/fd/3", "format": "file" } }],
            "virtual-size": LIMIT << 20,
            "filename": "/proc/self/fd/3",
            "format": "qcow2",
            "actual-size": 200_704,
            "format-specific": { "type": "qcow2", "data": { "compat": "1.1", "corrupt": false } },
            "dirty-flag": false,
        })
    }

    fn key(change: impl FnOnce(&mut Value)) -> Option<&'static str> {
        let mut report = report();
        change(&mut report);
        let judged = judged(report.to_string().as_bytes(), ImageFormat::Qcow2, LIMIT);
        judged.err().map(|refusal| refusal.key)
    }

    #[test]
    fn each_thing_an_image_may_not_have_is_refused_under_a_key_of_its_own() {
        assert_eq!(key(|_| {}), None);
        let data = |name: &'static str, value: Value| {
            key(move |report| report["format-specific"]["data"][name] = value)
        };
        assert_eq!(
            key(|report| report["format"] = json!("raw")),
            Some(IMAGE_FORMAT)
        );
        assert_eq!(
            key(|report| report["backing-filename"] = json!("/etc/shadow")),
            Some(IMAGE_PARENT)
        );
        assert_eq!(
            data("data-file", json!("/etc/shadow")),
            Some(IMAGE_DATA_FILE)
        );
        assert_eq!(
            data("encrypt", json!({ "format": "luks" })),
            Some(IMAGE_ENCRYPTED)
        );
        assert_eq!(
            key(|report| report["encrypted"] = json!(true)),
            Some(IMAGE_ENCRYPTED)
        );
        assert_eq!(data("corrupt", json!(true)), Some(IMAGE_DAMAGED));
        assert_eq!(
            key(|report| report["virtual-size"] = json!(0)),
            Some(IMAGE_DAMAGED)
        );
        for size in [(LIMIT << 20) + 1, 100 << 40, u64::MAX] {
            assert_eq!(
                key(|report| report["virtual-size"] = json!(size)),
                Some(IMAGE_SIZE)
            );
        }
    }

    #[test]
    fn a_report_that_is_no_report_is_refused_and_a_raw_image_has_a_shorter_one() {
        for report in [
            "",
            "{}",
            "[]",
            r#"{"format":"qcow2","virtual-size":-1}"#,
            r#"{"format":"qcow2","virtual-size":1,"virtual-size":2}"#,
            &"[".repeat(60_000),
        ] {
            let refused = judged(report.as_bytes(), ImageFormat::Qcow2, LIMIT).unwrap_err();
            assert_eq!(refused.key, IMAGE_DAMAGED, "{report:.40}");
        }
        let raw = br#"{"virtual-size":1000448,"filename":"/proc/self/fd/3","format":"raw"}"#;
        assert!(judged(raw, ImageFormat::Raw, LIMIT).is_ok());
    }
}
