use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::policy::Policy;
use crate::protocol::Failure;

const CPUINFO: &str = "/proc/cpuinfo";
const MEMINFO: &str = "/proc/meminfo";
const STAT: &str = "/proc/stat";
const LOADAVG: &str = "/proc/loadavg";
const UPTIME: &str = "/proc/uptime";
const PROC: &str = "/proc";
const HOSTNAME: &str = "/proc/sys/kernel/hostname";
const OSRELEASE: &str = "/proc/sys/kernel/osrelease";
const OS_RELEASE: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];
const ROOT: &str = "/";
const KIB: u64 = 1024;
const COUNTED_TICKS: usize = 8;
const IDLE: usize = 3;
const IOWAIT: usize = 4;
const DISK_WAIT: Duration = Duration::from_secs(2);
const DISK_THREAD: &str = "keel-disks";

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Usage {
    total: u64,
    used: u64,
}

#[derive(Debug, PartialEq, Serialize)]
struct Load {
    one: f64,
    five: f64,
    fifteen: f64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Ticks {
    busy: u64,
    total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Disk {
    mount: String,
    total: u64,
    used: u64,
}

#[derive(Default)]
pub(super) struct Gauge {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Measured>,
    finished: Condvar,
}

#[derive(Default)]
struct Measured {
    busy: bool,
    finished: u64,
    last: Option<Vec<Disk>>,
}

struct Finish {
    shared: Arc<Shared>,
    disks: Option<Vec<Disk>>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.busy = false;
        state.finished = state.finished.wrapping_add(1);
        if let Some(disks) = self.disks.take() {
            state.last = Some(disks);
        }
        self.shared.finished.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Measured> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Gauge {
    fn disks(
        &self,
        measure: impl FnOnce() -> Vec<Disk> + Send + 'static,
        wait: Duration,
    ) -> Vec<Disk> {
        let mut state = self.shared.lock();
        let seen = state.finished;
        if !state.busy {
            let worker = Arc::clone(&self.shared);
            let spawned = thread::Builder::new()
                .name(DISK_THREAD.to_owned())
                .spawn(move || {
                    let mut finish = Finish {
                        shared: worker,
                        disks: None,
                    };
                    finish.disks = Some(measure());
                });
            match spawned {
                Ok(_) => state.busy = true,
                Err(error) => {
                    tracing::warn!(%error, "the thread that measures the disks did not start");
                    return state.last.clone().unwrap_or_default();
                }
            }
        }
        let (state, timeout) = self
            .shared
            .finished
            .wait_timeout_while(state, wait, |state| state.finished == seen)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if timeout.timed_out() {
            tracing::warn!(
                "the disks did not answer in time; the system information carries the last measure"
            );
        }
        state.last.clone().unwrap_or_default()
    }
}

pub(super) fn info(policy: &Policy, gauge: &Gauge, (): ()) -> Result<Value, Failure> {
    let cpuinfo = read(CPUINFO);
    let meminfo = read(MEMINFO);
    Ok(json!({
        "cpu": {
            "model": cpuinfo.as_deref().and_then(cpu_model),
            "cores": cpuinfo.as_deref().and_then(cpu_cores),
        },
        "memory": meminfo.as_deref().and_then(memory),
        "swap": meminfo.as_deref().and_then(swap),
        "disks": gauge.disks(measure(policy), DISK_WAIT),
        "load": read(LOADAVG).as_deref().and_then(load),
        "uptime": read(UPTIME).as_deref().and_then(uptime),
        "processes": processes(),
        "node": read(HOSTNAME).as_deref().and_then(line),
        "os": OS_RELEASE.iter().find_map(|path| read(path).as_deref().and_then(pretty_name)),
        "kernel": read(OSRELEASE).as_deref().and_then(line),
        "arch": std::env::consts::ARCH,
        "ticks": read(STAT).as_deref().and_then(ticks),
    }))
}

fn read(path: &str) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) => {
            tracing::debug!(path, %error, "a source of the system information is not readable");
            None
        }
    }
}

fn fields(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim(), value.trim()))
}

fn cpu_model(cpuinfo: &str) -> Option<String> {
    fields(cpuinfo)
        .find(|(key, _)| *key == "model name")
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn cpu_cores(cpuinfo: &str) -> Option<u64> {
    let cores = fields(cpuinfo)
        .filter(|(key, value)| *key == "processor" && value.parse::<u64>().is_ok())
        .count();
    u64::try_from(cores).ok().filter(|cores| *cores > 0)
}

fn kib(meminfo: &str, wanted: &str) -> Option<u64> {
    let (_, value) = fields(meminfo).find(|(key, _)| *key == wanted)?;
    let number = match value.split_once(' ') {
        Some((number, "kB")) => number,
        Some(_) => return None,
        None => value,
    };
    number.parse::<u64>().ok()?.checked_mul(KIB)
}

fn memory(meminfo: &str) -> Option<Usage> {
    let total = kib(meminfo, "MemTotal")?;
    let available = kib(meminfo, "MemAvailable")?;
    Some(Usage {
        total,
        used: total.saturating_sub(available),
    })
}

fn swap(meminfo: &str) -> Option<Usage> {
    let total = kib(meminfo, "SwapTotal")?;
    let free = kib(meminfo, "SwapFree")?;
    Some(Usage {
        total,
        used: total.saturating_sub(free),
    })
}

fn load(loadavg: &str) -> Option<Load> {
    let mut averages = loadavg.split_whitespace().map(|field| {
        field
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
    });
    Some(Load {
        one: averages.next()??,
        five: averages.next()??,
        fifteen: averages.next()??,
    })
}

fn uptime(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    let (whole, fraction) = first.split_once('.').unwrap_or((first, ""));
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    whole.parse::<u64>().ok()
}

fn ticks(stat: &str) -> Option<Ticks> {
    let line = stat.lines().find(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("cpu")
    })?;
    let counted: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(COUNTED_TICKS)
        .map(str::parse::<u64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if counted.len() <= IDLE {
        return None;
    }
    let total = counted
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))?;
    let idle = counted[IDLE].checked_add(counted.get(IOWAIT).copied().unwrap_or(0))?;
    Some(Ticks {
        busy: total.checked_sub(idle)?,
        total,
    })
}

fn line(text: &str) -> Option<String> {
    let value = text.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn pretty_name(os_release: &str) -> Option<String> {
    let value = os_release
        .lines()
        .filter_map(|line| line.trim().strip_prefix("PRETTY_NAME="))
        .next_back()?;
    let unquoted = unquote(value.trim())?;
    (!unquoted.is_empty()).then_some(unquoted)
}

fn unquote(value: &str) -> Option<String> {
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Some(inner.to_owned());
    }
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return (!value.contains(['"', '\'', '\\', '$', '`'])).then(|| value.to_owned());
    };
    let mut unescaped = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped @ ('"' | '\\' | '$' | '`')) => unescaped.push(escaped),
                _ => return None,
            },
            '"' | '$' | '`' => return None,
            other => unescaped.push(other),
        }
    }
    Some(unescaped)
}

fn processes() -> Option<u64> {
    match fs::read_dir(PROC) {
        Ok(entries) => count_processes(
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned()),
        ),
        Err(error) => {
            tracing::debug!(path = PROC, %error, "the process table is not readable");
            None
        }
    }
}

fn count_processes(names: impl Iterator<Item = String>) -> Option<u64> {
    let count = names
        .filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
        .count();
    u64::try_from(count).ok().filter(|count| *count > 0)
}

fn measure(policy: &Policy) -> impl FnOnce() -> Vec<Disk> + Send + 'static {
    let paths: Vec<PathBuf> = std::iter::once(Path::new(ROOT))
        .chain(policy.roots())
        .map(Path::to_path_buf)
        .collect();
    move || distinct(paths.iter().filter_map(|path| disk(path)))
}

fn distinct<D: PartialEq>(found: impl Iterator<Item = (D, Disk)>) -> Vec<Disk> {
    let mut seen: Vec<D> = Vec::new();
    let mut disks = Vec::new();
    for (device, disk) in found {
        if !seen.contains(&device) {
            seen.push(device);
            disks.push(disk);
        }
    }
    disks
}

fn disk(path: &Path) -> Option<(rustix::fs::Dev, Disk)> {
    let measured = path.canonicalize().and_then(|canonical| {
        let stat = rustix::fs::stat(&canonical)?;
        let vfs = rustix::fs::statvfs(&canonical)?;
        Ok((canonical, stat, vfs))
    });
    let (canonical, stat, vfs) = match measured {
        Ok(measured) => measured,
        Err(error) => {
            tracing::debug!(path = %path.display(), %error, "a disk of the system information is not measurable");
            return None;
        }
    };
    let mount = mount_point(&canonical, stat.st_dev);
    let (total, used) = space(vfs.f_blocks, vfs.f_bfree, vfs.f_bavail, vfs.f_frsize);
    Some((
        stat.st_dev,
        Disk {
            mount: mount.to_string_lossy().into_owned(),
            total,
            used,
        },
    ))
}

fn space(blocks: u64, free: u64, available: u64, unit: u64) -> (u64, u64) {
    let used = blocks.saturating_sub(free);
    (
        used.saturating_add(available).saturating_mul(unit),
        used.saturating_mul(unit),
    )
}

fn mount_point(canonical: &Path, device: rustix::fs::Dev) -> PathBuf {
    let mut current = canonical;
    while let Some(parent) = current.parent() {
        match rustix::fs::stat(parent) {
            Ok(stat) if stat.st_dev == device => current = parent,
            _ => break,
        }
    }
    current.to_path_buf()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::ops::{Context, answered};
    use crate::protocol::{Actor, Request};

    const STAT_SAMPLE: &str = "cpu  665107 6 672195 104244545 30908 119695 151029 0 0 0\n\
        cpu0 152796 1 166910 26078075 6638 29814 36969 0 0 0\n\
        intr 102775826 0 30148745 0\nctxt 189447823\nbtime 1766300000\nprocesses 402017\n";

    const MEMINFO_SAMPLE: &str = "MemTotal:        6035596 kB\nMemFree:          533948 kB\n\
        MemAvailable:    4802404 kB\nBuffers:             140 kB\nCached:          4489220 kB\n\
        SwapCached:            0 kB\nSwapTotal:       2097148 kB\nSwapFree:        1572860 kB\n\
        HugePages_Total:       0\nHugepagesize:       2048 kB\n";

    const CPUINFO_X86_64: &str = "processor\t: 0\nvendor_id\t: GenuineIntel\ncpu family\t: 6\n\
        model\t\t: 85\nmodel name\t: Intel(R) Xeon(R) Gold 6230 CPU @ 2.10GHz\nstepping\t: 7\n\
        cpu MHz\t\t: 2095.078\ncache size\t: 28160 KB\nphysical id\t: 0\nsiblings\t: 2\n\
        core id\t\t: 0\ncpu cores\t: 2\nflags\t\t: fpu vme de pse tsc msr pae\n\n\
        processor\t: 1\nvendor_id\t: GenuineIntel\ncpu family\t: 6\nmodel\t\t: 85\n\
        model name\t: Intel(R) Xeon(R) Gold 6230 CPU @ 2.10GHz\nstepping\t: 7\ncpu cores\t: 2\n\n";

    const CPUINFO_ARM64: &str = "processor\t: 0\nBogoMIPS\t: 48.00\n\
        Features\t: fp asimd evtstrm aes pmull sha1 sha2 crc32 atomics\nCPU implementer\t: 0x61\n\
        CPU architecture: 8\nCPU variant\t: 0x0\nCPU part\t: 0x000\nCPU revision\t: 0\n\n\
        processor\t: 1\nBogoMIPS\t: 48.00\nCPU implementer\t: 0x61\nCPU architecture: 8\n\n\
        processor\t: 2\nBogoMIPS\t: 48.00\n\nprocessor\t: 3\nBogoMIPS\t: 48.00\n";

    const OS_RELEASE_SAMPLE: &str = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\n\
        NAME=\"Debian GNU/Linux\"\nVERSION_ID=\"13\"\nVERSION=\"13 (trixie)\"\n\
        VERSION_CODENAME=trixie\nDEBIAN_VERSION_FULL=13.8\nID=debian\n\
        HOME_URL=\"https://www.debian.org/\"\n";

    #[test]
    fn the_counters_of_the_processor_add_every_state_but_the_guests_and_idle_counts_iowait() {
        let total = 665_107 + 6 + 672_195 + 104_244_545 + 30_908 + 119_695 + 151_029;
        assert_eq!(
            ticks(STAT_SAMPLE),
            Some(Ticks {
                busy: total - 104_244_545 - 30_908,
                total,
            })
        );
        assert_eq!(
            ticks("cpu  10 0 5 85\n"),
            Some(Ticks {
                busy: 15,
                total: 100
            })
        );
        for broken in [
            "",
            "cpu0 1 2 3 4\n",
            "cpu  1 2 3\n",
            "cpu  1 x 3 4\n",
            "cpux 1 2 3 4\n",
        ] {
            assert_eq!(ticks(broken), None, "{broken:?}");
        }
        assert_eq!(ticks(&format!("cpu  {} 1 0 0\n", u64::MAX)), None);
    }

    #[test]
    fn memory_is_used_as_total_less_available_and_swap_as_total_less_free_in_bytes() {
        assert_eq!(
            memory(MEMINFO_SAMPLE),
            Some(Usage {
                total: 6_035_596 * 1024,
                used: (6_035_596 - 4_802_404) * 1024,
            })
        );
        assert_eq!(
            swap(MEMINFO_SAMPLE),
            Some(Usage {
                total: 2_097_148 * 1024,
                used: (2_097_148 - 1_572_860) * 1024,
            })
        );
        assert_eq!(memory("MemTotal: 6035596 kB\nMemFree: 533948 kB\n"), None);
        assert_eq!(memory("MemTotal: many kB\nMemAvailable: 1 kB\n"), None);
        assert_eq!(memory("MemTotal: 10 MB\nMemAvailable: 1 kB\n"), None);
        assert_eq!(memory(""), None);
        assert_eq!(
            swap("SwapTotal: 0 kB\nSwapFree: 0 kB\n"),
            Some(Usage { total: 0, used: 0 })
        );
    }

    #[test]
    fn the_processor_model_and_cores_come_from_cpuinfo_and_arm64_names_no_model() {
        assert_eq!(
            cpu_model(CPUINFO_X86_64).as_deref(),
            Some("Intel(R) Xeon(R) Gold 6230 CPU @ 2.10GHz")
        );
        assert_eq!(cpu_cores(CPUINFO_X86_64), Some(2));
        assert_eq!(cpu_model(CPUINFO_ARM64), None);
        assert_eq!(cpu_cores(CPUINFO_ARM64), Some(4));
        assert_eq!(cpu_model(""), None);
        assert_eq!(cpu_cores(""), None);
        assert_eq!(cpu_cores("processor\t: x\n"), None);
        assert_eq!(cpu_model("model name\t:\n"), None);
    }

    #[test]
    fn load_and_uptime_read_their_first_fields_and_refuse_what_is_not_a_number() {
        assert_eq!(
            load("0.62 0.68 0.94 2/295 6\n"),
            Some(Load {
                one: 0.62,
                five: 0.68,
                fifteen: 0.94
            })
        );
        for broken in [
            "",
            "0.62 0.68\n",
            "0.62 x 0.94 2/295 6\n",
            "NaN 1 1\n",
            "-1 1 1\n",
        ] {
            assert_eq!(load(broken), None, "{broken:?}");
        }
        assert_eq!(uptime("264906.94 1042445.46\n"), Some(264_906));
        assert_eq!(uptime("17\n"), Some(17));
        for broken in ["", "-3.5 1\n", "abc 1\n", "12.x 1\n", "inf 1\n"] {
            assert_eq!(uptime(broken), None, "{broken:?}");
        }
    }

    #[test]
    fn the_system_is_the_pretty_name_of_os_release_unquoted() {
        assert_eq!(
            pretty_name(OS_RELEASE_SAMPLE).as_deref(),
            Some("Debian GNU/Linux 13 (trixie)")
        );
        assert_eq!(
            pretty_name("PRETTY_NAME='Debian 13'\n").as_deref(),
            Some("Debian 13")
        );
        assert_eq!(pretty_name("PRETTY_NAME=Plain\n").as_deref(), Some("Plain"));
        assert_eq!(
            pretty_name("PRETTY_NAME=\"A \\\"quoted\\\" name\"\n").as_deref(),
            Some("A \"quoted\" name")
        );
        for broken in [
            "",
            "NAME=\"Debian\"\n",
            "PRETTY_NAME=\"\"\n",
            "PRETTY_NAME=\"open\n",
            "PRETTY_NAME=\"a $(id)\"\n",
            "PRETTY_NAME=\"a \\n b\"\n",
        ] {
            assert_eq!(pretty_name(broken), None, "{broken:?}");
        }
        assert_eq!(line("trixie\n").as_deref(), Some("trixie"));
        assert_eq!(line(" \n"), None);
    }

    #[test]
    fn the_processes_are_the_numeric_entries_of_proc() {
        let names = ["1", "42", "self", "sys", "1234", "", "12a", "thread-self"];
        assert_eq!(
            count_processes(names.iter().map(|name| (*name).to_owned())),
            Some(3)
        );
        assert_eq!(count_processes(std::iter::empty()), None);
    }

    #[test]
    fn a_disk_is_listed_once_by_its_device_in_the_order_it_was_first_met() {
        let disk = |mount: &str| Disk {
            mount: mount.to_owned(),
            total: 100,
            used: 40,
        };
        let disks = distinct(
            [
                (1, disk("/")),
                (2, disk("/srv")),
                (1, disk("/var/www")),
                (2, disk("/srv")),
            ]
            .into_iter(),
        );
        assert_eq!(disks, [disk("/"), disk("/srv")]);
    }

    #[test]
    fn a_disk_counts_as_used_what_is_not_free_and_as_its_size_what_a_user_can_reach() {
        assert_eq!(space(1000, 300, 250, 4096), (950 * 4096, 700 * 4096));
        assert_eq!(space(1000, 1000, 1000, 512), (1000 * 512, 0));
        assert_eq!(space(10, 20, 0, 512), (0, 0));
        assert_eq!(space(u64::MAX, 0, 1, 4096), (u64::MAX, u64::MAX));
    }

    #[test]
    fn a_hung_disk_holds_one_thread_and_the_answer_carries_the_last_measure() {
        fn disk(mount: &str) -> Disk {
            Disk {
                mount: mount.to_owned(),
                total: 100,
                used: 40,
            }
        }
        let short = Duration::from_millis(50);
        let gauge = Gauge::default();
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let counted = Arc::clone(&started);
        assert!(
            gauge
                .disks(
                    move || {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        hold.recv().ok();
                        vec![disk("/slow")]
                    },
                    short,
                )
                .is_empty()
        );
        let counted = Arc::clone(&started);
        assert!(
            gauge
                .disks(
                    move || {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        vec![disk("/never")]
                    },
                    short,
                )
                .is_empty()
        );
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
        release.send(()).unwrap();
        assert_eq!(
            gauge.disks(|| vec![disk("/slow")], Duration::from_secs(10)),
            [disk("/slow")]
        );
        let (_kept, hung) = std::sync::mpsc::channel::<()>();
        assert_eq!(
            gauge.disks(
                move || {
                    hung.recv().ok();
                    Vec::new()
                },
                short,
            ),
            [disk("/slow")]
        );
        let counted = Arc::clone(&started);
        assert_eq!(
            gauge.disks(
                move || {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Vec::new()
                },
                short,
            ),
            [disk("/slow")]
        );
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_operation_measures_the_root_and_each_file_root_once_whatever_the_product() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("zones");
        let second = dir.path().join("vhosts");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let missing = dir.path().join("missing");
        let policy = Policy::parse(&format!(
            "policy:\n  file_roots: {{ zones: {}, vhosts: {}, gone: {} }}\n",
            first.display(),
            second.display(),
            missing.display()
        ))
        .unwrap();
        let context = Arc::new(Context::new(policy, 0, PathBuf::from("/nonexistent")));
        let request = Request {
            id: 1,
            op: "host.system.info".to_owned(),
            actor: Actor {
                login: "keel".to_owned(),
                level: "service".to_owned(),
            },
            request_id: "req-1".to_owned(),
            product: "host".to_owned(),
            node: None,
            args: Value::Null,
        };
        let answer = answered(&context, &request).unwrap().data;
        let disks = answer["disks"].as_array().unwrap();
        assert_eq!(disks[0]["mount"], "/", "{answer}");
        let mut expected: Vec<_> = [Path::new(ROOT), &first, &second]
            .iter()
            .map(|path| rustix::fs::stat(*path).unwrap().st_dev)
            .collect();
        expected.sort_unstable();
        expected.dedup();
        assert_eq!(disks.len(), expected.len(), "{answer}");
        for disk in disks {
            assert!(disk["total"].as_u64().unwrap() >= disk["used"].as_u64().unwrap());
        }
        assert_eq!(answer["arch"], std::env::consts::ARCH);
        let refused = answered(
            &context,
            &Request {
                args: json!({ "extra": true }),
                ..request
            },
        )
        .unwrap_err();
        assert_eq!(refused.key, crate::protocol::ERROR_ARGS);
    }
}
