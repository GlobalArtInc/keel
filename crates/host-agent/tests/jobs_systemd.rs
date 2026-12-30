use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keel_host_agent::{Agent, Jobs, Operation, Policy};
use keel_types::{AgentJob, JobFileMode, JobLimits, JobNetwork, JobPhase, JobState, JobUser};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const PATIENCE: Duration = Duration::from_secs(60);
const MIB: u64 = 1024 * 1024;
const DROP_INS: &str = "/run/systemd/system/keel-job-.service.d";
const OPEN_FILE_SINCE: u32 = 253;
const KEEL: u32 = 65534;
const SHARED: u32 = 1;
const FIRST: u32 = 210_000;
const GAMES: u32 = 60;
const ALICE: &str = "jobalice";
const BOB: &str = "jobbob";
const JOURNAL: &str = "keel-jobtest";
const POSTDROP: &str = "/usr/sbin/postdrop";
const OF_SYSTEMD: [&str; 8] = [
    "CREDENTIALS_DIRECTORY",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LOG_NAMESPACE",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "NOTIFY_SOCKET",
    "SYSTEMD_EXEC_PID",
];

type Ask = Box<dyn FnOnce(&Jobs<'_>) -> Result<Value, keel_host_agent::Failure> + Send>;

struct Host {
    dir: tempfile::TempDir,
}

struct Running {
    socket: PathBuf,
    asked: Arc<Mutex<Option<Ask>>>,
    stop: Option<oneshot::Sender<()>>,
    runtime: tokio::runtime::Runtime,
}

impl Host {
    fn new() -> Self {
        assert!(
            !Path::new(DROP_INS).exists(),
            "{DROP_INS} is there: Keel runs jobs on this host, and these tests would lose their ends"
        );
        let dir = tempfile::Builder::new()
            .prefix("keel-jobtest-")
            .tempdir_in("/var/lib")
            .expect("a directory of the test");
        let homes = dir.path().join("homes");
        fs::create_dir(&homes).expect("the home root");
        mode(&homes, 0o755);
        Self { dir }
    }

    fn with_an_account(&self, agent: &Running, name: &str) -> u32 {
        mode(self.root(), 0o711);
        let made = agent
            .call(
                "host.user.create",
                json!({ "name": name, "home": { "root": "homes", "name": name } }),
            )
            .expect("the account is made");
        assert_eq!(made["shell"], "/usr/sbin/nologin");
        u32::try_from(made["uid"].as_u64().expect("a uid")).expect("a uid")
    }

    fn home(&self, name: &str) -> PathBuf {
        self.root().join("homes").join(name)
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn agent(&self) -> Running {
        self.agent_admitting(0, Path::new("systemd-run"))
    }

    fn agent_admitting(&self, admitted: u32, systemd_run: &Path) -> Running {
        let policy = self.root().join("agent.yaml");
        fs::write(
            &policy,
            format!(
                "policy:\n  uid_range: {{ from: {FIRST}, to: {last} }}\n  file_roots: {{ homes: {root}/homes }}\n  tools: {{ jobs: {root}/state/jobs, credentials: {root}/credentials, systemd_run: {systemd_run}, job_sockets: [{root}, {root}/run, {root}/of-root, {root}/of-keel] }}\n  products:\n    jobtest: {{ names: bare, home_roots: [homes], classes: {{ jobtest: {{}} }} }}\n",
                last = FIRST + 9,
                root = self.root().display(),
                systemd_run = systemd_run.display()
            ),
        )
        .expect("the policy is written");
        let asked: Arc<Mutex<Option<Ask>>> = Arc::default();
        let queue = Arc::clone(&asked);
        let operation = Operation::new("jobtest.ask", "jobtest", move |call, _| {
            let ask = queue.lock().expect("the queue").take().expect("a question");
            ask(&call.jobs())
        });
        let operation = if admitted == 0 {
            operation
        } else {
            operation.at_console()
        };
        let socket = self.root().join("agent.sock");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let bound = runtime
            .block_on(
                Agent::new(
                    Policy::load(&policy).expect("the policy parses"),
                    admitted,
                    self.root().join("templates"),
                )
                .kept_in(self.root().join("opt"), &self.root().join("agent"))
                .extend(vec![operation], Vec::new())
                .expect("the operation extends the agent")
                .bind(&socket),
            )
            .expect("the agent binds");
        let (stop, stopped) = oneshot::channel();
        runtime.spawn(bound.serve(async {
            let _ = stopped.await;
        }));
        Running {
            socket,
            asked,
            stop: Some(stop),
            runtime,
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["stop", "keel-job-jobtest-*.service"])
            .arg(format!("systemd-journald@{JOURNAL}.*"))
            .status();
        for name in [ALICE, BOB] {
            let _ = Command::new("userdel").args(["--force", name]).output();
        }
        let _ = fs::remove_dir_all(DROP_INS);
        reload();
    }
}

impl Running {
    fn ask(
        &self,
        ask: impl FnOnce(&Jobs<'_>) -> Result<Value, keel_host_agent::Failure> + Send + 'static,
    ) -> Result<Value, String> {
        *self.asked.lock().expect("the queue") = Some(Box::new(ask));
        self.call("jobtest.ask", Value::Null)
    }

    fn call(&self, op: &str, args: Value) -> Result<Value, String> {
        let mut stream = UnixStream::connect(&self.socket).expect("a connection");
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "keel", "level": "service" },
            "request_id": "r",
            "product": "jobtest",
            "args": args,
        });
        stream
            .write_all(format!("{request}\n").as_bytes())
            .expect("the request is sent");
        let mut answer = String::new();
        BufReader::new(stream)
            .read_line(&mut answer)
            .expect("the answer is read");
        let mut answer: Value = serde_json::from_str(&answer).expect("the answer is JSON");
        if answer["ok"] == true {
            Ok(answer["data"].take())
        } else {
            Err(format!(
                "{}: {}",
                answer["error"]["key"].as_str().unwrap_or_default(),
                answer["error"]["detail"].as_str().unwrap_or_default()
            ))
        }
    }

    fn start(&self, job: AgentJob) -> Result<JobState, String> {
        self.ask(move |jobs| jobs.start(&job).map(|state| json!(state)))
            .map(state)
    }

    fn state(&self, id: &'static str) -> Result<JobState, String> {
        self.ask(move |jobs| jobs.state(id).map(|state| json!(state)))
            .map(state)
    }

    fn cancel(&self, id: &'static str) -> JobState {
        self.ask(move |jobs| jobs.cancel(id).map(|state| json!(state)))
            .map(state)
            .expect("the job is cancelled")
    }

    fn log(&self, id: &'static str) -> String {
        let log = self
            .ask(move |jobs| jobs.log(id, 100).map(Value::from))
            .expect("the log is read");
        log.as_str().unwrap_or_default().to_owned()
    }

    fn until(&self, id: &'static str, wanted: impl Fn(&JobState) -> bool) -> JobState {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let state = self.state(id).expect("the state is read");
            if wanted(&state) {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "{id} stays {state:?}: {}",
                self.log(id)
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn end(&self, id: &'static str) -> JobState {
        self.until(id, |state| state.phase != JobPhase::Running)
    }

    fn run(&self, id: &'static str, job: AgentJob) -> (JobPhase, Option<String>, String) {
        self.start(job).expect("the job starts");
        let state = self.end(id);
        (state.phase, state.reason, self.log(id))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let deadline = Instant::now() + PATIENCE;
        while self.socket.exists() && Instant::now() < deadline {
            self.runtime
                .block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
        }
    }
}

fn reload() {
    let status = Command::new("systemctl").arg("daemon-reload").status();
    assert!(status.is_ok_and(|status| status.success()));
}

fn systemd() -> u32 {
    let output = Command::new("systemctl")
        .arg("--version")
        .output()
        .expect("the version of systemd");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.split_whitespace()
        .nth(1)
        .and_then(|version| version.split(['.', '~', '-']).next())
        .and_then(|version| version.parse().ok())
        .unwrap_or_else(|| panic!("no version in {text}"))
}

fn private(path: &Path, text: &str) {
    fs::write(path, text).expect("the file is written");
    mode(path, 0o600);
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("the mode is set");
}

fn state(value: Value) -> JobState {
    serde_json::from_value(value).expect("a state")
}

fn job(id: &str, program: &str) -> AgentJob {
    AgentJob::new(id, program, JobLimits::new(64 * MIB, PATIENCE))
}

fn of(name: &str, job: AgentJob) -> AgentJob {
    let mut job = job
        .user(JobUser::Account {
            name: name.to_owned(),
        })
        .network(JobNetwork::Full)
        .journal(JOURNAL);
    job.limits = job.limits.tasks(16);
    job
}

fn shell(id: &str, script: &str) -> AgentJob {
    of(ALICE, job(id, "/bin/sh").args(["-c", &one_line(script)]))
}

fn one_line(script: &str) -> String {
    script.trim().replace('\n', "; ")
}

fn wait_for(what: &str, holds: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn number(path: &Path) -> u32 {
    let said = || {
        fs::read_to_string(path)
            .ok()?
            .strip_suffix('\n')?
            .parse()
            .ok()
    };
    wait_for("a number is written", || said().is_some());
    said().expect("a number")
}

fn runs(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

fn said(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().expect(program);
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "needs root and systemd"]
fn a_temporary_user_reads_its_credential_and_its_arguments_and_reaches_no_network() {
    let host = Host::new();
    let agent = host.agent();
    let script = r#"
[ "$(id -u)" -ne 0 ] || exit 10
[ "$(cat "$CREDENTIALS_DIRECTORY/token")" = hunter2 ] || exit 11
[ "$(grep -c : /proc/net/dev)" = 1 ] || exit 12
[ "$1|$2|$3" = '$HOME|%n ${X}$$|a  b' ] || exit 13
[ "$STEP" = '$HOME %n "x"' ] || exit 14
"#
    .replace('\n', ";")
    .replacen(';', "", 1);
    let ended = agent.run(
        "temporary",
        job("temporary", "/bin/sh")
            .args(["-c", script.as_str(), "job", "$HOME", "%n ${X}$$", "a  b"])
            .env("STEP", "$HOME %n \"x\"")
            .credential("token", "hunter2"),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    assert_eq!(
        fs::read_dir(host.root().join("credentials"))
            .expect("the directory of credentials")
            .count(),
        0
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn a_temporary_user_reads_and_writes_the_files_of_root_it_is_handed_as_far_as_their_mode_goes() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let agent = host.agent();
    let (disk, copy) = (host.root().join("disk"), host.root().join("copy"));
    private(&disk, "a disk");
    private(&copy, "");
    let script = r#"[ "$(id -u)" -ne 0 ] || exit 10; [ "$(cat <&3)" = "a disk" ] || exit 11; echo a copy >&4 || exit 12; if echo x >&3; then exit 13; fi; if cat "$1"; then exit 14; fi"#;
    let ended = agent.run(
        "files",
        job("files", "/bin/sh")
            .args(["-c", script, "job", &disk.display().to_string()])
            .file("disk", &disk, JobFileMode::ReadOnly)
            .file("copy", &copy, JobFileMode::ReadWrite),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    let read = |path: &Path| fs::read_to_string(path).expect("the file is read");
    assert_eq!(
        (read(&disk), read(&copy)),
        ("a disk".into(), "a copy\n".into())
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn a_temporary_user_opens_a_handed_file_again_by_its_mode_alone_and_never_by_its_path() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let agent = host.agent();
    mode(host.root(), 0o700);
    let [disk, copy, secret] = ["disk", "copy", "secret"].map(|name| host.root().join(name));
    for (path, text, bits) in [
        (&disk, "a disk", 0o444),
        (&copy, "", 0o666),
        (&secret, "a secret", 0o600),
    ] {
        private(path, text);
        mode(path, bits);
    }
    let script = r#"
denied() { case "$("$@" 2>&1)" in *": Permission denied") ;; *) return 1 ;; esac; }
[ "$(id -u)" -ne 0 ] || exit 10
[ "$(cat /proc/self/fd/3)" = "a disk" ] || exit 11
echo a copy > /proc/self/fd/4 || exit 12
denied cat "$1" || exit 13
denied tee "$2" || exit 14
denied cat /proc/self/fd/5 || exit 15
[ "$(cat <&5)" = "a secret" ] || exit 16
"#
    .replace('\n', ";")
    .replacen(';', "", 1);
    let ended = agent.run(
        "reopened",
        job("reopened", "/bin/sh")
            .args([
                "-c",
                &script,
                "job",
                &disk.display().to_string(),
                &copy.display().to_string(),
            ])
            .env("LC_ALL", "C")
            .file("disk", &disk, JobFileMode::ReadOnly)
            .file("copy", &copy, JobFileMode::ReadWrite)
            .file("secret", &secret, JobFileMode::ReadOnly),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    assert_eq!(
        fs::read_to_string(&copy).expect("the file is read"),
        "a copy\n"
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn a_tool_of_a_temporary_user_talks_through_a_socket_of_root_and_reads_the_file_behind_it() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let agent = host.agent();
    mode(host.root(), 0o711);
    let [run, opt] = ["run", "opt"].map(|name| host.root().join(name));
    let binary = opt.join("versions/0.0.1/keel");
    for dir in [&run, &opt.join("bin"), &opt.join("versions/0.0.1")] {
        fs::create_dir_all(dir).expect("a directory");
        mode(dir, 0o755);
    }
    let script = r#"#!/bin/bash
[ "$(id -u)" -ne 0 ] || exit 10
[ "$1|$2|$3" = "agent-tool|jobtest.talk|send" ] || exit 11
[ "$LISTEN_FDNAMES" = peer:disk ] || exit 12
{ cat "$CREDENTIALS_DIRECTORY/ticket"; echo; cat <&4; echo; } >&3 || exit 13
read -r answer <&3 || exit 14
[ "$answer" = done ] || exit 15
"#;
    fs::write(&binary, script).expect("the binary is written");
    mode(&binary, 0o755);
    symlink(&binary, opt.join("bin/current")).expect("the link of the version");
    let (peer, disk) = (run.join("peer.sock"), host.root().join("disk"));
    private(&disk, "a disk");
    let entered = agent.runtime.enter();
    let listener = tokio::net::UnixListener::bind(&peer).expect("a listener");
    drop(entered);
    mode(&peer, 0o600);
    let served = agent.runtime.spawn(async move {
        let (stream, _) = listener.accept().await.expect("a connection");
        let uid = stream.peer_cred().expect("the credentials").uid();
        let mut stream = tokio::io::BufReader::new(stream);
        let mut said = [(); 2].map(|()| String::new());
        for line in &mut said {
            stream.read_line(line).await.expect("a line");
        }
        stream
            .write_all(b"done\n")
            .await
            .expect("the answer is sent");
        (uid, said)
    });
    let limits = JobLimits::new(64 * MIB, PATIENCE);
    let talk = |id: &str| {
        AgentJob::tool(id, "jobtest.talk", limits)
            .args(["send"])
            .credential("ticket", "a ticket")
    };
    let ended = agent.run(
        "talk",
        talk("talk")
            .socket("peer", &peer)
            .file("disk", &disk, JobFileMode::ReadOnly),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    assert_eq!(
        agent.runtime.block_on(served).expect("the listener"),
        (0, ["a ticket\n", "a disk\n"].map(str::to_owned))
    );
    let link = run.join("link.sock");
    symlink(&peer, &link).expect("a link");
    let foreign = run.join("foreign.sock");
    let _foreign = UnixListener::bind(&foreign).expect("a listener");
    chown(&foreign, Some(65534), None).expect("another owner");
    for path in [&link, &foreign, &disk] {
        let refused = agent
            .start(talk("refused").socket("peer", path))
            .expect_err("the job does not start");
        assert!(refused.starts_with("host.error.args: "), "{refused}");
    }
}

fn speaking(path: &Path, owner: u32, word: &'static str) {
    let listener = UnixListener::bind(path).expect("a listener");
    chown(path, Some(owner), None).expect("the owner is set");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let _ = writeln!(stream.expect("a connection"), "{word}");
        }
    });
}

fn hears(id: &str, word: &str, path: &Path) -> AgentJob {
    let script = r#"read -r said <&3 && [ "$said" = "$1" ] || { echo "said $said"; exit 10; }"#;
    job(id, "/bin/bash")
        .args(["-c", script, "job", word])
        .socket("peer", path)
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_talks_to_a_socket_of_root_or_of_the_admitted_account_in_a_directory_of_the_same_owner() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let agent = host.agent_admitting(KEEL, Path::new("systemd-run"));
    let [of_root, of_keel] = [("of-root", 0), ("of-keel", KEEL)].map(|(name, owner)| {
        let dir = host.root().join(name);
        fs::create_dir(&dir).expect("a directory");
        mode(&dir, 0o755);
        chown(&dir, Some(owner), None).expect("the owner is set");
        speaking(&dir.join("root.sock"), 0, "root");
        speaking(&dir.join("keel.sock"), KEEL, "keel");
        dir
    });
    for (id, word, path) in [
        ("root", "root", of_root.join("root.sock")),
        ("keel", "keel", of_keel.join("keel.sock")),
    ] {
        let ended = agent.run(id, hears(id, word, &path));
        assert_eq!(
            (ended.0, ended.1),
            (JobPhase::Succeeded, None),
            "{id}: {}",
            ended.2
        );
    }
    let refused = |path: PathBuf| {
        let refused = agent
            .start(hears("refused", "", &path))
            .expect_err("the job does not start");
        assert!(refused.starts_with("host.error.args: "), "{refused}");
    };
    refused(of_root.join("keel.sock"));
    refused(of_keel.join("root.sock"));
    fs::hard_link(of_keel.join("keel.sock"), of_keel.join("again.sock")).expect("a hard link");
    refused(of_keel.join("keel.sock"));
    mode(&of_root, 0o775);
    refused(of_root.join("root.sock"));
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_talks_to_the_socket_the_agent_checked_though_its_name_leads_to_another_since() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let run = host.root().join("run");
    fs::create_dir(&run).expect("a directory");
    mode(&run, 0o755);
    let [peer, other] = ["peer.sock", "other.sock"].map(|name| run.join(name));
    speaking(&peer, 0, "checked");
    speaking(&other, 0, "another");
    let swap = host.root().join("swap");
    let text = format!(
        "#!/bin/sh\nset -e\nmv {run}/peer.sock {run}/first.sock\nln -s {run}/other.sock {run}/peer.sock\nexec systemd-run \"$@\"\n",
        run = run.display()
    );
    fs::write(&swap, text).expect("the script is written");
    mode(&swap, 0o700);
    let agent = host.agent_admitting(KEEL, &swap);
    let ended = agent.run("swapped", hears("swapped", "checked", &peer));
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    assert_eq!(fs::read_link(&peer).expect("the name is a link"), other);
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_holds_as_many_files_as_a_machine_has_disks_and_reads_the_last() {
    if systemd() < OPEN_FILE_SINCE {
        eprintln!("skipped: systemd is older than {OPEN_FILE_SINCE} and knows no OpenFile");
        return;
    }
    let host = Host::new();
    let agent = host.agent();
    let mut job = job("many", "/bin/bash").args([
        "-c",
        r#"[ "$LISTEN_FDS" = 32 ] || exit 10; [ "$(cat <&34)" = 31 ] || exit 11"#,
    ]);
    job.limits = job.limits.tasks(48);
    for number in 0..32 {
        let path = host.root().join(format!("disk-{number}"));
        private(&path, &number.to_string());
        job = job.file(format!("disk-{number}"), path, JobFileMode::ReadOnly);
    }
    let ended = agent.run("many", job);
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn a_temporary_user_writes_in_the_folder_it_is_given_and_not_in_the_one_beside_it() {
    let host = Host::new();
    let agent = host.agent();
    mode(host.root(), 0o711);
    let [given, beside] = ["given", "beside"].map(|name| {
        let dir = host.root().join(name);
        fs::create_dir(&dir).expect("a directory");
        chown(&dir, Some(0), Some(SHARED)).expect("the group is set");
        mode(&dir, 0o2770);
        dir
    });
    let script = r#"
[ "$(id -u)" -ne 0 ] || exit 10
mkdir "$1/copies" || exit 11
echo a copy > "$1/copies/one" || exit 12
case "$(touch "$2/two" 2>&1)" in *": Read-only file system") ;; *) exit 13 ;; esac
"#
    .replace('\n', ";")
    .replacen(';', "", 1);
    let places = [&given, &beside].map(|dir| dir.display().to_string());
    let ended = agent.run(
        "folder",
        job("folder", "/bin/sh")
            .args(["-c", script.as_str(), "job"])
            .args(places)
            .env("LC_ALL", "C")
            .folder(&given),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    let copy = fs::metadata(given.join("copies/one")).expect("the copy");
    assert_eq!((copy.gid(), copy.mode() & 0o777), (SHARED, 0o660));
    let link = host.root().join("link");
    symlink(&given, &link).expect("a link");
    mode(&beside, 0o2777);
    for folder in [&link, &beside, host.root(), &host.root().join("absent")] {
        let refused = agent
            .start(job("refused", "/bin/true").folder(folder))
            .expect_err("the job does not start");
        assert!(refused.starts_with("host.error.args: "), "{refused}");
    }
}

#[test]
#[ignore = "needs root and systemd"]
fn a_name_given_to_a_job_leads_where_it_was_told_though_no_name_server_is_within_reach() {
    let host = Host::new();
    let agent = host.agent();
    let near = "192.0.2.1".parse().expect("an address");
    let script = r#"
[ "$(getent hosts s3.keel.invalid | cut -d" " -f1)" = 192.0.2.1 ] || exit 10
getent hosts localhost || exit 11
[ "$(cat /etc/hosts | wc -l)" = 3 ] || exit 12
if echo x >> /etc/hosts; then exit 13; fi
"#
    .replace('\n', ";")
    .replacen(';', "", 1);
    let before = fs::read("/etc/hosts").expect("the names of the host");
    let ended = agent.run(
        "hosts",
        job("hosts", "/bin/sh")
            .args(["-c", script.as_str()])
            .network(JobNetwork::Only(vec![near]))
            .hosts(vec![("s3.keel.invalid".to_owned(), near)]),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    assert_eq!(fs::read("/etc/hosts").expect("the names"), before);
    let record = host.root().join("state/jobs/jobtest/hosts");
    assert!(record.join("hosts").exists());
    agent
        .ask(|jobs| jobs.forget("hosts").map(|()| Value::Null))
        .expect("the job is forgotten");
    assert!(!record.exists());
}

#[test]
#[ignore = "needs root and systemd"]
fn the_lowest_limits_leave_room_to_run_and_to_record_the_end() {
    let host = Host::new();
    let agent = host.agent();
    let ended = agent.run(
        "lowest",
        AgentJob::new(
            "lowest",
            "/bin/true",
            JobLimits::new(16 * MIB, PATIENCE).tasks(16),
        ),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_with_a_list_of_addresses_reaches_them_and_no_other() {
    let host = Host::new();
    let agent = host.agent();
    let script = "echo x > /dev/udp/192.0.2.1/9 || exit 10; if echo x > /dev/udp/192.0.2.2/9; then exit 11; fi; if echo x > /dev/udp/127.0.0.1/9; then exit 12; fi";
    let ended = agent.run(
        "addresses",
        job("addresses", "/bin/bash")
            .args(["-c", script])
            .network(JobNetwork::Only(vec![
                "192.0.2.1".parse().expect("an address"),
            ])),
    );
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
}

#[test]
#[ignore = "needs root and systemd"]
fn an_exit_code_the_memory_limit_and_the_run_time_are_reported_and_a_failed_start_leaves_nothing() {
    let host = Host::new();
    let agent = host.agent();
    for (id, job, reason) in [
        (
            "exit",
            job("exit", "/bin/sh").args(["-c", "exit 7"]),
            "exit 7",
        ),
        (
            "memory",
            job("memory", "/usr/bin/tail").args(["/dev/zero"]),
            "memory",
        ),
        (
            "run-time",
            AgentJob::new(
                "run-time",
                "/bin/sleep",
                JobLimits::new(64 * MIB, Duration::from_secs(1)),
            )
            .args(["300"]),
            "run_time",
        ),
    ] {
        let ended = agent.run(id, job);
        assert_eq!(
            (ended.0, ended.1.as_deref()),
            (JobPhase::Failed, Some(reason)),
            "{}",
            ended.2
        );
    }
    let elsewhere = host.root().join("elsewhere");
    symlink(host.root(), &elsewhere).expect("a link");
    private(&host.root().join("disk"), "a disk");
    for (unstarted, key) in [
        (job("unstarted", "/bin/absent"), "host.error.exec_failed: "),
        (
            job("unstarted", "/bin/true").file(
                "disk",
                elsewhere.join("disk"),
                JobFileMode::ReadOnly,
            ),
            "host.error.args: ",
        ),
    ] {
        let failed = agent.start(unstarted).expect_err("the job does not start");
        assert!(failed.starts_with(key), "{failed}");
        let absent = agent.state("unstarted").expect_err("there is no record");
        assert!(absent.starts_with("host.error.not_found: "), "{absent}");
    }
}

#[test]
#[ignore = "needs root and systemd"]
fn a_cancelled_job_ends_cancelled() {
    let host = Host::new();
    let agent = host.agent();
    agent
        .start(job("cancelled", "/bin/sleep").args(["300"]))
        .expect("the job starts");
    agent.cancel("cancelled");
    let state = agent.end("cancelled");
    assert_eq!((state.phase, state.reason), (JobPhase::Cancelled, None));
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_outlives_its_agent_and_a_reload_of_systemd_and_a_new_agent_sees_its_status_its_end_and_its_log()
 {
    let host = Host::new();
    let first = host.agent();
    let out = host.root().join("out");
    fs::create_dir(&out).expect("a writable directory");
    let script = "echo the first step; systemd-notify --status='copying 40%'; echo x > \"$1/copy\" || exit 10; if echo x > \"$2\"; then exit 11; fi; while [ ! -e \"$1/go\" ]; do sleep 0.1; done";
    let started = first
        .start(
            job("outlives", "/bin/sh")
                .args([
                    "-c",
                    script,
                    "job",
                    &out.display().to_string(),
                    &host.root().join("elsewhere").display().to_string(),
                ])
                .user(JobUser::Root {
                    writable: vec![out.clone()],
                }),
        )
        .expect("the job starts");
    drop(first);
    let second = host.agent();
    let running = second.until("outlives", |state| state.status.is_some());
    assert_eq!(running.phase, JobPhase::Running);
    assert_eq!(running.status.as_deref(), Some("copying 40%"));
    assert_eq!(running.started_at, started.started_at);
    let log = second.log("outlives");
    assert!(!log.contains("systemd-notify"), "{log}");
    reload();
    fs::write(out.join("go"), "").expect("the job is let go");
    let state = second.end("outlives");
    let log = second.log("outlives");
    assert_eq!(
        (state.phase, state.reason, state.status.as_deref()),
        (JobPhase::Succeeded, None, Some("copying 40%")),
        "{log}"
    );
    assert!(state.ended_at.expect("an end") > state.started_at);
    assert!(log.contains("the first step\n"), "{log}");
    second
        .ask(|jobs| jobs.forget("outlives").map(|()| Value::Null))
        .expect("the job is forgotten");
    assert!(!host.root().join("state/jobs/jobtest/outlives").exists());
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_of_an_account_without_a_shell_is_that_account_in_its_home_and_nothing_of_the_agent() {
    let host = Host::new();
    let agent = host.agent();
    let uid = host.with_an_account(&agent, ALICE);
    let joined = Command::new("usermod")
        .args(["--append", "--groups", &GAMES.to_string(), ALICE])
        .status();
    assert!(joined.is_ok_and(|status| status.success()));
    let gives = host.root().join("gives-its-group");
    fs::copy("/usr/bin/id", &gives).expect("a program");
    chown(&gives, Some(0), Some(SHARED)).expect("the group is set");
    mode(&gives, 0o2755);
    let home = host.home(ALICE).display().to_string();
    let script = format!(
        r#"
[ "$(id -u) $(id -g) $(id -G)" = "{uid} {uid} {uid} {GAMES}" ] || exit 10
[ "$(pwd -P)" = "{home}" ] || exit 11
[ "$(umask)" = 0022 ] || exit 12
grep -q "^NoNewPrivs:.0$" /proc/self/status || exit 13
grep -q "^CapBnd:.0000000000000000$" /proc/self/status || exit 14
grep -q "/keel-jobtest-{uid}.slice/keel-job-jobtest-identity.service$" /proc/self/cgroup || exit 15
[ "$({gives} -g)" = {SHARED} ] || exit 16
[ ! -e /proc/{agent} ] || exit 17
[ ! -e /proc/1 ] || exit 18
"#,
        gives = gives.display(),
        agent = std::process::id(),
    );
    let ended = agent.run("identity", shell("identity", &script));
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    let ended = agent.run(
        "environment",
        of(ALICE, job("environment", "/usr/bin/env").env("STEP", "one")),
    );
    assert_eq!(ended.0, JobPhase::Succeeded);
    let wanted = [
        format!("HOME={home}"),
        "LANG=C.UTF-8".to_owned(),
        format!("LOGNAME={ALICE}"),
        "PATH=/usr/local/bin:/usr/bin:/bin".to_owned(),
        "SHELL=/bin/sh".to_owned(),
        "STEP=one".to_owned(),
        format!("USER={ALICE}"),
    ];
    let every_service_has = said("systemctl", &["show-environment"]);
    let mut set: Vec<&str> = ended
        .2
        .lines()
        .filter(|line| {
            let name = line.split_once('=').map_or(*line, |(name, _)| name);
            wanted.iter().any(|wanted| wanted == line)
                || !OF_SYSTEMD.contains(&name)
                    && every_service_has.lines().all(|given| given != *line)
        })
        .collect();
    set.sort_unstable();
    assert_eq!(set, wanted);
}

#[test]
#[ignore = "needs root and systemd"]
fn a_closed_a_foreign_and_an_absent_account_run_nothing() {
    let host = Host::new();
    let agent = host.agent();
    host.with_an_account(&agent, ALICE);
    let lock = |locked: bool| {
        agent
            .call(
                "host.user.modify",
                json!({ "name": ALICE, "locked": locked }),
            )
            .expect("the account is changed")
    };
    lock(true);
    for (name, key) in [
        (ALICE, "host.error.policy: "),
        (BOB, "host.error.not_found: "),
        ("root", "host.error.policy: "),
        ("nobody", "host.error.policy: "),
        ("daemon", "host.error.policy: "),
    ] {
        let refused = agent
            .start(of(name, job("refused", "/bin/true")))
            .expect_err("the job does not start");
        assert!(refused.starts_with(key), "{name}: {refused}");
    }
    assert!(!host.root().join("state/jobs/jobtest").exists());
    lock(false);
    let ended = agent.run("opened", of(ALICE, job("opened", "/bin/true")));
    assert_eq!(ended.0, JobPhase::Succeeded, "{}", ended.2);
}

#[test]
#[ignore = "needs root, systemd and Postfix"]
fn a_letter_an_account_sends_from_a_job_reaches_the_queue_of_postfix() {
    if !Path::new(POSTDROP).exists() {
        eprintln!("skipped: there is no {POSTDROP}");
        return;
    }
    let host = Host::new();
    let agent = host.agent();
    host.with_an_account(&agent, ALICE);
    let send =
        "printf 'Subject: a letter\\n\\nof a job\\n' | /usr/sbin/sendmail -i queue@jobtest.invalid";
    let ended = agent.run("letter", shell("letter", send));
    assert_eq!(
        (ended.0, ended.1),
        (JobPhase::Succeeded, None),
        "{}",
        ended.2
    );
    wait_for("the letter is in the queue", || {
        said("postqueue", &["-j"])
            .lines()
            .any(|letter| letter.contains(ALICE) && letter.contains("queue@jobtest.invalid"))
    });
}

#[test]
#[ignore = "needs root and systemd"]
fn what_a_credential_of_a_job_of_an_account_says_is_seen_by_no_other_account_and_in_no_list() {
    let host = Host::new();
    let agent = host.agent();
    let alice = host.with_an_account(&agent, ALICE);
    let bob = host.with_an_account(&agent, BOB);
    let home = host.home(ALICE);
    let command = "said=hunter2\necho $$ > pid\nwhile [ ! -e go ]; do sleep 0.1; done\n";
    agent
        .start(
            shell("secret", r#"exec /bin/sh "$CREDENTIALS_DIRECTORY/command""#)
                .credential("command", command),
        )
        .expect("the job starts");
    let pid = number(&home.join("pid"));
    let unit = "keel-job-jobtest-secret.service";
    let mut told = said("systemctl", &["show", unit]);
    told += &said("systemctl", &["cat", unit]);
    assert!(told.contains("command"), "{told}");
    for entry in fs::read_dir("/proc").expect("the processes").flatten() {
        for name in ["cmdline", "environ"] {
            let text = fs::read(entry.path().join(name)).unwrap_or_default();
            told += &String::from_utf8_lossy(&text);
        }
    }
    assert!(!told.contains("hunter2"));
    let kept = Path::new("/run/credentials").join(unit).join("command");
    assert_eq!(fs::read_to_string(&kept).expect("the credential"), command);
    let read_as = |uid: u32| {
        Command::new("cat")
            .arg(&kept)
            .uid(uid)
            .gid(uid)
            .output()
            .expect("cat runs")
            .status
            .success()
    };
    assert!(!read_as(bob));
    assert!(read_as(alice));
    let look = of(
        BOB,
        job("neighbour", "/usr/bin/test").args(["!", "-e", &format!("/proc/{pid}")]),
    );
    let ended = agent.run("neighbour", look);
    assert_eq!(ended.0, JobPhase::Succeeded, "{}", ended.2);
    assert!(runs(pid));
    fs::write(home.join("go"), "").expect("the job is let go");
    assert_eq!(agent.end("secret").phase, JobPhase::Succeeded);
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_of_an_account_keeps_its_limits_and_takes_with_it_what_it_left_in_the_background() {
    let host = Host::new();
    let agent = host.agent();
    host.with_an_account(&agent, ALICE);
    let left = host.home(ALICE).join("left");
    let mut short = shell("run-time", "nohup sleep 300 & echo $! > left; wait");
    short.limits = JobLimits::new(64 * MIB, Duration::from_secs(2)).tasks(16);
    for (id, job, end) in [
        (
            "background",
            shell("background", "nohup setsid sleep 300 & echo $! > left"),
            (JobPhase::Succeeded, None),
        ),
        ("run-time", short, (JobPhase::Failed, Some("run_time"))),
    ] {
        let _ = fs::remove_file(&left);
        let ended = agent.run(id, job);
        assert_eq!((ended.0, ended.1.as_deref()), end, "{id}: {}", ended.2);
        let pid = number(&left);
        wait_for("the process in the background is gone", || !runs(pid));
    }
    let ended = agent.run(
        "memory",
        of(ALICE, job("memory", "/usr/bin/tail").args(["/dev/zero"])),
    );
    assert_eq!(ended.1.as_deref(), Some("memory"), "{}", ended.2);
    let forks = "for one in $(seq 40); do sleep 2 & done; wait";
    let ended = agent.run("tasks", shell("tasks", forks));
    assert_eq!(ended.0, JobPhase::Failed, "{}", ended.2);
    assert!(ended.2.contains("fork"), "{}", ended.2);
}

#[test]
#[ignore = "needs root and systemd"]
fn a_new_agent_finds_a_job_of_an_account_with_its_own_journal_and_cancels_it() {
    let host = Host::new();
    let first = host.agent();
    host.with_an_account(&first, ALICE);
    let started = first
        .start(shell("journaled", "echo the first step; sleep 300"))
        .expect("the job starts");
    drop(first);
    let second = host.agent();
    let state = second.state("journaled").expect("the job is known");
    assert_eq!(
        (state.phase, state.started_at),
        (JobPhase::Running, started.started_at)
    );
    wait_for("the journal of the job is read", || {
        second.log("journaled") == "the first step\n"
    });
    second.run("long", shell("long", "seq 300"));
    let last: String = (201..=300).map(|line| format!("{line}\n")).collect();
    wait_for("the log is the last lines of the job", || {
        second.log("long") == last
    });
    let unit = "--unit=keel-job-jobtest-journaled.service";
    let of_the_host = said("journalctl", &["--no-pager", "--output=cat", unit]);
    assert!(!of_the_host.contains("the first step"), "{of_the_host}");
    second.cancel("journaled");
    let state = second.end("journaled");
    assert_eq!((state.phase, state.reason), (JobPhase::Cancelled, None));
    for id in ["next-1", "next-2", "next-3", "next-4", "next-5"] {
        let ended = second.run(id, shell(id, "echo a step"));
        assert_eq!(ended.0, JobPhase::Succeeded, "{id}: {}", ended.2);
    }
}

#[test]
#[ignore = "needs root and systemd"]
fn a_deletion_ends_the_jobs_of_its_account_and_the_next_account_of_the_name_gets_none_of_them() {
    let host = Host::new();
    let agent = host.agent();
    let uid = host.with_an_account(&agent, ALICE);
    agent
        .start(shell("kept", "echo $$ > pid; sleep 300"))
        .expect("the job starts");
    let pid = number(&host.home(ALICE).join("pid"));
    let deleted = agent
        .call(
            "host.user.delete",
            json!({ "name": ALICE, "remove_home": true }),
        )
        .expect("the account is deleted");
    assert_eq!(deleted, json!({ "removed": true, "home_removed": true }));
    assert!(!runs(pid));
    let refused = agent
        .start(shell("next", "true"))
        .expect_err("the job does not start");
    assert!(refused.starts_with("host.error.not_found: "), "{refused}");
    assert_eq!(host.with_an_account(&agent, ALICE), uid);
    let state = agent.end("kept");
    assert_ne!(state.phase, JobPhase::Succeeded);
    let events = format!(
        "/sys/fs/cgroup/keel.slice/keel-jobtest.slice/keel-jobtest-{uid}.slice/cgroup.events"
    );
    wait_for("nothing runs as the new account", || {
        fs::read_to_string(&events).map_or(true, |events| events.contains("populated 0"))
    });
    let ended = agent.run("next", shell("next", "[ ! -e pid ]"));
    assert_eq!(ended.0, JobPhase::Succeeded, "{}", ended.2);
}

#[test]
#[ignore = "needs root and systemd"]
fn a_start_systemd_gets_to_after_the_agent_gave_it_up_runs_nothing() {
    let host = Host::new();
    let answer = host.root().join("late");
    let slow = host.root().join("slow");
    let text = format!(
        "#!/bin/sh\nif [ -e {late} ]; then exec systemd-run \"$@\"; fi\nsetsid sh -c 'sleep 2; systemd-run \"$@\"; echo $? > {late}' late \"$@\" >/dev/null 2>&1 &\necho 'gave up' >&2\nexit 1\n",
        late = answer.display()
    );
    fs::write(&slow, text).expect("the script is written");
    mode(&slow, 0o700);
    let agent = host.agent_admitting(0, &slow);
    host.with_an_account(&agent, ALICE);
    let refused = agent
        .start(shell("late", "echo ran > ran"))
        .expect_err("the job does not start");
    assert!(refused.ends_with("gave up"), "{refused}");
    let stopped = Command::new("systemctl")
        .args(["stop", "keel-job-jobtest-late.service"])
        .status();
    assert_eq!(stopped.expect("systemctl runs").code(), Some(5));
    assert_ne!(number(&answer), 0);
    assert!(!host.home(ALICE).join("ran").exists());
    let ended = agent.run("late", shell("late", "echo ran > ran"));
    assert_eq!(ended.0, JobPhase::Succeeded, "{}", ended.2);
    assert!(host.home(ALICE).join("ran").exists());
}

#[test]
#[ignore = "needs root and systemd"]
fn a_job_of_an_account_that_ran_though_its_start_failed_is_stopped_and_never_runs_again() {
    let host = Host::new();
    let fails = host.root().join("fails");
    let text = "#!/bin/sh\nsystemd-run \"$@\"\nsleep 1\nexit 1\n";
    fs::write(&fails, text).expect("the script is written");
    mode(&fails, 0o700);
    let agent = host.agent_admitting(0, &fails);
    host.with_an_account(&agent, ALICE);
    let ran = host.home(ALICE).join("ran");
    for (id, script, phase) in [
        ("there", "echo $$ >> ran; sleep 300", JobPhase::Failed),
        ("over", "echo $$ >> ran", JobPhase::Succeeded),
    ] {
        let _ = fs::remove_file(&ran);
        agent
            .start(shell(id, script))
            .expect_err("the start does not end well");
        let state = agent.start(shell(id, script)).expect("the job is known");
        assert_eq!(state.phase, phase, "{id}: {:?}", state.reason);
        assert!(!runs(number(&ran)), "{id}");
    }
}
