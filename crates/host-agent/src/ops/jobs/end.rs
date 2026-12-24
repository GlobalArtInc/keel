use std::path::Path;

use super::record::{DIR_MODE, made, read, removed};
use crate::ops::files::place;
use crate::protocol::Failure;

const SCRIPT: &str = "finish.sh";
const PENDING: &str = "reload.pending";
const DROP_IN_DIR: &str = "keel-job-.service.d";
const DROP_IN: &str = "end.conf";
const SCRIPT_MODE: u32 = 0o600;
const DROP_IN_MODE: u32 = 0o644;
const UNITS_DIR_MODE: u32 = 0o755;
const SCRIPT_TEXT: &str = r#"name=${2#keel-job-}
name=${name%.service}
cd "$1/${name%%-*}/${name#*-}" || exit 1
PATH=/usr/sbin:/usr/bin:/sbin:/bin
env -i PATH="$PATH" systemctl show --property=StatusText,ExecStartPre "$2" > report
echo "$SERVICE_RESULT $EXIT_CODE $EXIT_STATUS" > ended.new && mv -f ended.new ended
"#;

pub(super) fn nameable(jobs: &Path) -> bool {
    jobs.to_str().is_some_and(|text| {
        !text.contains(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '\'' | '"' | '\\' | '%' | '$')
        })
    })
}

pub(super) fn ensure(
    jobs: &Path,
    units: &Path,
    reload: impl FnOnce() -> Result<(), Failure>,
) -> Result<(), Failure> {
    if let Some(parent) = jobs.parent() {
        made(parent, DIR_MODE)?;
    }
    made(jobs, DIR_MODE)?;
    let dir = units.join(DROP_IN_DIR);
    made(units, UNITS_DIR_MODE)?;
    made(&dir, UNITS_DIR_MODE)?;
    let script = jobs.join(SCRIPT);
    let drop_in = dir.join(DROP_IN);
    let drop_in_text = format!(
        "[Service]\nExecStopPost=+/bin/sh \"{}\" \"{}\" \"%n\"\n",
        script.display(),
        jobs.display()
    );
    let pending = jobs.join(PENDING);
    if holds(&script, SCRIPT_TEXT)? && holds(&drop_in, &drop_in_text)? && read(&pending)?.is_none()
    {
        return Ok(());
    }
    place(&pending, &[], SCRIPT_MODE, None)?;
    place(&script, SCRIPT_TEXT.as_bytes(), SCRIPT_MODE, None)?;
    place(&drop_in, drop_in_text.as_bytes(), DROP_IN_MODE, None)?;
    reload()?;
    removed(&pending)
}

fn holds(path: &Path, text: &str) -> Result<bool, Failure> {
    Ok(read(path)?.is_some_and(|(found, _)| found == text))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;
    use crate::protocol::ERROR_TIMEOUT;

    #[test]
    fn systemd_is_reloaded_when_the_step_at_the_end_changed_and_again_after_a_reload_that_failed() {
        let dir = tempfile::tempdir().unwrap();
        let (jobs, units) = (dir.path().join("state/jobs"), dir.path().join("units"));
        let drop_in = units.join("keel-job-.service.d/end.conf");
        let mut reloads = 0;
        let mut ensured = |answer: Result<(), Failure>| {
            let ensured = ensure(&jobs, &units, || {
                reloads += 1;
                answer
            });
            (ensured.is_ok(), reloads)
        };
        assert_eq!(
            ensured(Err(Failure::new(ERROR_TIMEOUT, "slow"))),
            (false, 1)
        );
        assert_eq!(ensured(Ok(())), (true, 2));
        assert_eq!(ensured(Ok(())), (true, 2));
        fs::write(&drop_in, "[Service]\n").unwrap();
        assert_eq!(ensured(Ok(())), (true, 3));
        assert_eq!(
            fs::read_to_string(&drop_in).unwrap(),
            format!(
                "[Service]\nExecStopPost=+/bin/sh \"{jobs}/finish.sh\" \"{jobs}\" \"%n\"\n",
                jobs = jobs.display()
            )
        );
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&drop_in), 0o644);
        assert_eq!(mode(drop_in.parent().unwrap()), 0o755);
        assert_eq!(mode(&jobs.join(SCRIPT)), 0o600);
    }

    #[test]
    fn the_step_at_the_end_finds_the_record_by_the_name_of_the_service() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join(SCRIPT);
        fs::write(&script, SCRIPT_TEXT).unwrap();
        let record = dir.path().join("vm_1/copy-1");
        fs::create_dir_all(&record).unwrap();
        let ran = Command::new("/bin/sh")
            .arg(&script)
            .arg(dir.path())
            .arg("keel-job-vm_1-copy-1.service")
            .env("SERVICE_RESULT", "exit-code")
            .env("EXIT_CODE", "exited")
            .env("EXIT_STATUS", "7")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        assert_eq!(
            fs::read_to_string(record.join("ended")).unwrap(),
            "exit-code exited 7\n"
        );
        assert!(record.join("report").exists());
    }
}
