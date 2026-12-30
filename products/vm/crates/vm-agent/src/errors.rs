pub(crate) const ADDRESS_BUSY: &str = "vm.address.error.busy";
pub(crate) const ARGS: &str = "host.error.args";
pub(crate) const BUSY: &str = "host.error.busy";
pub(crate) const CLONES: &str = "vm.disk.error.clones";
pub(crate) const DAMAGED: &str = "vm.machine.error.damaged";
pub(crate) const EPOCH: &str = "vm.machine.error.epoch";
#[cfg(feature = "testing")]
pub(crate) const EXEC_FAILED: &str = "host.error.exec_failed";
pub(crate) const EXISTS: &str = "host.error.exists";
pub(crate) const FILES: &str = "vm.machine.error.files";
pub(crate) const FRAME: &str = "host.error.frame";
pub(crate) const IMAGE_DAMAGED: &str = "vm.image.error.damaged";
pub(crate) const IMAGE_DATA_FILE: &str = "vm.image.error.data_file";
pub(crate) const IMAGE_DIGEST: &str = "vm.image.error.digest";
pub(crate) const IMAGE_ENCRYPTED: &str = "vm.image.error.encrypted";
pub(crate) const IMAGE_FETCH: &str = "vm.image.error.fetch";
pub(crate) const IMAGE_FORMAT: &str = "vm.image.error.format";
pub(crate) const IMAGE_INTERRUPTED: &str = "vm.image.error.interrupted";
pub(crate) const IMAGE_PARENT: &str = "vm.image.error.parent";
pub(crate) const IMAGE_ROOM: &str = "vm.image.error.room";
pub(crate) const IMAGE_SIZE: &str = "vm.image.error.size";
pub(crate) const IO: &str = "host.error.io";
pub(crate) const NOT_FOUND: &str = "host.error.not_found";
pub(crate) const POLICY: &str = "host.error.policy";
pub(crate) const REFUSED: &str = "vm.machine.error.refused";
pub(crate) const REVISION: &str = "vm.machine.error.revision";
pub(crate) const SET: &str = "vm.machine.error.set";
pub(crate) const SET_GONE: &str = "vm.set.error.gone";
pub(crate) const SHRINK: &str = "vm.disk.error.shrink";
pub(crate) const TIMEOUT: &str = "host.error.timeout";
pub(crate) const UNAVAILABLE: &str = "host.error.unavailable";
pub(crate) const UNREACHABLE: &str = "host.error.unreachable";

pub fn passing(key: &str) -> bool {
    matches!(key, UNREACHABLE | TIMEOUT | BUSY | FRAME)
}

pub(crate) fn of_a_job(key: &str) -> &str {
    if passing(key) || key == UNAVAILABLE {
        key
    } else {
        IO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_error_that_says_nothing_about_the_request_passes_by_itself() {
        let keys = [
            "host.error.args",
            "host.error.busy",
            "host.error.exec_failed",
            "host.error.exists",
            "host.error.frame",
            "host.error.io",
            "host.error.not_found",
            "host.error.policy",
            "host.error.reload_failed",
            "host.error.render_failed",
            "host.error.timeout",
            "host.error.unavailable",
            "host.error.unknown_op",
            "host.error.unreachable",
            "host.error.validate_failed",
            "vm.address.error.busy",
            "vm.disk.error.clones",
            "vm.disk.error.shrink",
            "vm.image.error.damaged",
            "vm.image.error.data_file",
            "vm.image.error.digest",
            "vm.image.error.encrypted",
            "vm.image.error.fetch",
            "vm.image.error.format",
            "vm.image.error.interrupted",
            "vm.image.error.parent",
            "vm.image.error.room",
            "vm.image.error.size",
            "vm.machine.error.damaged",
            "vm.machine.error.epoch",
            "vm.machine.error.files",
            "vm.machine.error.refused",
            "vm.machine.error.revision",
            "vm.machine.error.set",
            "vm.set.error.gone",
        ];
        let passes: Vec<&str> = keys.into_iter().filter(|key| passing(key)).collect();
        assert_eq!(
            passes,
            [
                "host.error.busy",
                "host.error.frame",
                "host.error.timeout",
                "host.error.unreachable",
            ]
        );
    }

    #[test]
    fn a_job_that_did_not_run_passes_by_itself_waits_for_the_node_to_be_mended_or_is_a_failure() {
        for (key, told) in [
            ("host.error.busy", "host.error.busy"),
            ("host.error.frame", "host.error.frame"),
            ("host.error.timeout", "host.error.timeout"),
            ("host.error.unreachable", "host.error.unreachable"),
            ("host.error.unavailable", "host.error.unavailable"),
            ("host.error.io", "host.error.io"),
            ("host.error.exists", "host.error.io"),
            ("host.error.exec_failed", "host.error.io"),
        ] {
            assert_eq!(of_a_job(key), told, "{key}");
        }
    }
}
