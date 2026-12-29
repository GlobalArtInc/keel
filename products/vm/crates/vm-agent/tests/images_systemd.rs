use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_host_agent::{Access, Agent, Failure, Operation, OperationCall, Policy};
use keel_vm_agent::images::{WorkEnd, WorkState};
use keel_vm_agent::{Parts, names, operations};
use sha2::{Digest, Sha256, Sha512};

const PATIENCE: Duration = Duration::from_secs(120);
const DROP_INS: &str = "/run/systemd/system/keel-job-.service.d";
const ROOT: &str = "KEEL_IMAGES_TEST_ROOT";
const VOLUME: &str = "KEEL_VM_XFS";
const HOST: &str = "images.keel.test";
const FOREIGN: &str = "other.keel.test";
const NOBODY: &str = "65534";
const SHADOW: &str = "/etc/shadow";

static ALONE: Mutex<()> = Mutex::new(());

struct Host {
    root: tempfile::TempDir,
    storage: tempfile::TempDir,
    address: IpAddr,
    agent: Child,
    server: Option<JoinHandle<()>>,
    _alone: MutexGuard<'static, ()>,
}

struct Volume(PathBuf);

struct Scope<'a, 'b>(&'a OperationCall<'b>);

impl AgentScope for Scope<'_, '_> {
    fn product(&self) -> &str {
        self.0.product()
    }

    fn policy(&self) -> &Value {
        self.0.policy()
    }

    fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
        self.0.resolve(root, name).map_err(failed)
    }

    fn caller_uid(&self) -> u32 {
        self.0.caller_uid()
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self
    }
}

impl AgentJobs for Scope<'_, '_> {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        self.0.jobs().start(job).map_err(failed)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().state(id).map_err(failed)
    }

    fn log(&self, id: &str, lines: usize) -> Result<String, AgentOpError> {
        self.0.jobs().log(id, lines).map_err(failed)
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().cancel(id).map_err(failed)
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        self.0.jobs().forget(id).map_err(failed)
    }
}

impl Host {
    fn new(size_mib: u64) -> Self {
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            !Path::new(DROP_INS).exists(),
            "{DROP_INS} is there: Keel runs jobs on this host, and these tests would lose their ends"
        );
        let volume = std::env::var_os(VOLUME);
        let volume = volume.unwrap_or_else(|| panic!("{VOLUME} names an XFS volume"));
        let root = directory(Path::new("/var/lib"));
        let storage = directory(Path::new(&volume));
        fs::create_dir(root.path().join("served")).unwrap();
        fs::write(
            root.path().join("systemd-run"),
            format!(
                "#!/bin/sh\nrm {root}/kill 2>/dev/null && kill -KILL $PPID && exit 1\nexec /usr/bin/systemd-run \"$@\"\n",
                root = root.path().display()
            ),
        )
        .unwrap();
        let runs = Permissions::from_mode(0o755);
        fs::set_permissions(root.path().join("systemd-run"), runs).unwrap();
        let address = own_address();
        fs::write(
            root.path().join("agent.yaml"),
            format!(
                "policy:\n  tools: {{ jobs: {root}/jobs, credentials: {root}/credentials, systemd_run: {root}/systemd-run }}\n  products:\n    vm:\n      classes:\n        vm:\n          state: {root}/vm\n          storages: {{ local: {storage} }}\n          images: {{ size_mib: {size_mib}, networks: [\"{address}/32\"] }}\n",
                root = root.path().display(),
                storage = storage.path().display(),
            ),
        )
        .unwrap();
        let server = Some(serve(address, root.path()));
        let agent = agent(root.path());
        let host = Self {
            root,
            storage,
            address,
            agent,
            server,
            _alone: alone,
        };
        host.call(names::STORAGE_PREPARE, json!({ "storage": "local" }))
            .unwrap();
        host
    }

    fn kill_the_agent_and_start_it_again(&mut self) {
        self.agent.kill().unwrap();
        self.agent.wait().unwrap();
        self.agent = agent(self.root.path());
    }

    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let mut stream = connected(self.root.path());
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "keel", "level": "service" },
            "request_id": "r",
            "product": "vm",
            "args": args,
        });
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        if answer.is_empty() {
            return Err(AgentOpError::new("host.error.unreachable", "no answer"));
        }
        let mut answer: Value = serde_json::from_str(&answer).unwrap();
        if answer["ok"] == true {
            Ok(answer["data"].take())
        } else {
            let part = |name: &str| answer["error"][name].as_str().unwrap_or_default();
            Err(AgentOpError::new(part("key"), part("detail")))
        }
    }

    fn start(&self, number: Id, job: &Value) -> Result<(), AgentOpError> {
        self.call(names::JOB_START, json!({ "operation": number, "job": job }))
            .map(drop)
    }

    fn fetching(&self, host: &str, path: &str, digest: &str, format: &str) -> Value {
        json!({
            "image-fetch": {
                "storage": "local",
                "url": format!("https://{host}/{path}?signature=hunter2"),
                "addresses": [self.address],
                "digest": digest,
                "format": format,
            },
        })
    }

    fn fetch(&self, host: &str, path: &str, digest: &str, format: &str) -> Id {
        let work = Id::generate();
        self.start(work, &self.fetching(host, path, digest, format))
            .unwrap();
        work
    }

    fn step(&self, step: &str, work: Id) -> Result<(), AgentOpError> {
        self.start(Id::generate(), &json!({ step: { "work": work } }))
    }

    fn state(&self, work: Id) -> WorkState {
        let state = self
            .call(names::JOB_STATUS, json!({ "work": work }))
            .unwrap();
        serde_json::from_value(state).unwrap()
    }

    fn ended(&self, work: Id) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let state = self.state(work);
            match &state.job {
                Some(job) if job.phase == JobPhase::Running => {}
                _ => return,
            }
            assert!(Instant::now() < deadline, "{state:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn publish(&self, number: Id, work: Id) -> Result<Value, AgentOpError> {
        self.call(
            names::IMAGE_PUBLISH,
            json!({ "operation": number, "work": work }),
        )
    }

    fn delivered(
        &self,
        host: &str,
        name: &str,
        digest: &str,
        format: &str,
    ) -> Result<(), AgentOpError> {
        let work = self.fetch(host, name, digest, format);
        for step in ["image-digest", "image-inspect", "image-convert"] {
            self.ended(work);
            self.step(step, work)?;
        }
        self.ended(work);
        self.publish(Id::generate(), work).map(drop)
    }

    fn disk_of(&self, digest: &str, size_mib: u64) -> PathBuf {
        let [machine, disk, number] = [(); 3].map(|()| Id::generate());
        let machine_put = json!({
            "operation": Id::generate(), "machine": machine, "epoch": 1, "specRev": 1,
            "spec": {
                "name": "web", "vcpus": 1, "memoryMib": 512, "cpuLevel": "x86-64-v2",
                "firmware": "uefi", "interfaces": [],
                "disks": [{ "id": disk, "storage": "local", "sizeMib": size_mib }],
            },
        });
        self.call(names::MACHINE_PUT, machine_put).unwrap();
        let args = json!({
            "operation": number, "machine": machine, "epoch": 1, "disk": disk,
            "from": { "image": { "digest": digest } }, "sizeMib": size_mib,
        });
        let deadline = Instant::now() + PATIENCE;
        while let Err(error) = self.call(names::DISK_CREATE, args.clone()) {
            assert_eq!(error.key(), "host.error.busy", "{error}");
            assert!(Instant::now() < deadline);
        }
        self.storage
            .path()
            .join(format!("machines/{machine}/{disk}.qcow2"))
    }

    fn served(&self, name: &str) -> PathBuf {
        self.root.path().join("served").join(name)
    }

    fn entries(&self, part: &str) -> usize {
        fs::read_dir(self.storage.path().join(part))
            .unwrap()
            .count()
    }

    fn published(&self, digest: &str) -> PathBuf {
        self.storage
            .path()
            .join("images")
            .join(format!("{digest}.qcow2"))
    }

    fn nobody_reads_the_work(&self, work: Id) {
        let folder = self.storage.path().join("work").join(work.to_string());
        let mut seen = 0;
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let read = Command::new("setpriv")
                .args(["--reuid", NOBODY, "--regid", NOBODY, "--clear-groups"])
                .arg("cat")
                .arg(&path)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&read.stderr).into_owned();
            assert!(said.contains("Permission denied"), "{path:?}: {said}");
            assert!(read.stdout.is_empty(), "{path:?}");
            seen += 1;
        }
        assert!(seen > 0);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.agent.kill();
        let _ = self.agent.wait();
        systemctl(&["stop", "keel-job-vm-*-image-*.service"]);
        if nobody_else_runs_jobs() {
            let _ = fs::remove_dir_all(DROP_INS);
            systemctl(&["daemon-reload"]);
        }
        let _ = fs::remove_dir_all(self.root.path().join("served"));
        drop(TcpStream::connect((self.address, 443)));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        if thread::panicking() {
            let log = fs::read_to_string(self.root.path().join("agent.log"));
            eprintln!("{}", log.unwrap_or_default());
        }
    }
}

impl Volume {
    fn over(host: &Host, mib: u64) -> Self {
        let path = host.storage.path().to_owned();
        let mounted = Command::new("mount")
            .args(["-t", "tmpfs", "-o", &format!("size={mib}m,mode=755")])
            .arg("tmpfs")
            .arg(&path)
            .status()
            .unwrap();
        assert!(mounted.success());
        prepared(&path);
        Self(path)
    }

    fn fill(&self) {
        let mut filler = File::create(self.0.join("filler")).unwrap();
        let error = std::io::copy(&mut std::io::repeat(7), &mut filler).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
    }

    fn empty(&self) {
        fs::remove_file(self.0.join("filler")).unwrap();
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg("--lazy").arg(&self.0).status();
    }
}

fn prepared(storage: &Path) {
    for (part, mode) in [("images", 0o711), ("work", 0o700)] {
        fs::create_dir(storage.join(part)).unwrap();
        fs::set_permissions(storage.join(part), Permissions::from_mode(mode)).unwrap();
    }
    fs::write(storage.join(".keel-storage"), "local").unwrap();
}

fn failed(failure: Failure) -> AgentOpError {
    AgentOpError::new(failure.key(), failure.detail())
}

fn directory(above: &Path) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("keel-imagetest-")
        .permissions(Permissions::from_mode(0o755))
        .tempdir_in(above)
        .unwrap()
}

fn systemctl(args: &[&str]) -> bool {
    let status = Command::new("systemctl").args(args).status();
    status.is_ok_and(|status| status.success())
}

fn nobody_else_runs_jobs() -> bool {
    let units = Command::new("systemctl")
        .args(["list-units", "--no-legend", "keel-job-*"])
        .output();
    units.is_ok_and(|units| units.status.success() && units.stdout.is_empty())
}

fn own_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip()
}

fn agent(root: &Path) -> Child {
    let log = File::options()
        .create(true)
        .append(true)
        .open(root.join("agent.log"))
        .unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "the_agent_the_other_tests_start"])
        .arg("--nocapture")
        .env(ROOT, root)
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    drop(connected(root));
    child
}

fn connected(root: &Path) -> UnixStream {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match UnixStream::connect(root.join("agent.sock")) {
            Ok(stream) => return stream,
            Err(error) => assert!(Instant::now() < deadline, "{error}"),
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn operation(op: AgentOp) -> Operation {
    let limit = op.answer_limit().unwrap_or(PATIENCE);
    let named = op.clone();
    Operation::new(op.name(), op.class(), move |call, args| {
        named.run(&Scope(call), args).map_err(refused)
    })
    .access(move |args| match op.access(args).map_err(refused)? {
        AgentAccess::Read => Ok(Access::Read),
        AgentAccess::Host => Ok(Access::Host),
        AgentAccess::Object(key) => Ok(Access::Object(key)),
        AgentAccess::Home(home) => Err(Failure::new("host.error.policy", home.root())),
    })
    .answers_within(limit)
}

fn refused(error: AgentOpError) -> Failure {
    Failure::new(error.key(), error.detail())
}

fn serve(address: IpAddr, root: &Path) -> JoinHandle<()> {
    let own = rcgen::generate_simple_self_signed(vec![HOST.to_owned()]).unwrap();
    fs::write(root.join("authorities.pem"), own.cert.pem()).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(own.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![own.cert.der().clone()], key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind((address, 443)).unwrap();
    let served = root.join("served");
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            if !served.exists() {
                return;
            }
            let (config, served) = (Arc::clone(&config), served.clone());
            thread::spawn(move || {
                let session = rustls::ServerConnection::new(config).unwrap();
                let _ = reply(rustls::StreamOwned::new(session, stream), &served);
            });
        }
    })
}

fn reply(
    mut stream: rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    served: &Path,
) -> std::io::Result<()> {
    let mut asked = Vec::new();
    let mut byte = [0];
    while !asked.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        asked.push(byte[0]);
    }
    let asked = String::from_utf8_lossy(&asked).into_owned();
    let name = asked
        .split(['/', '?'])
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    match name.as_str() {
        "moved" => stream.write_all(
            format!(
                "HTTP/1.1 302 Found\r\nLocation: https://{HOST}/good\r\nContent-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        )?,
        "missing" => {
            stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\ngone")?;
        }
        "short" => stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\nshort")?,
        "huge" => {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 109951162777600\r\n\r\nhuge")?;
        }
        "endless" => {
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
            loop {
                stream.write_all(&[7; 65_536])?;
            }
        }
        "stalled" => {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4194304\r\n\r\n")?;
            stream.write_all(&[7; 1 << 20])?;
            stream.flush()?;
            stream.read_exact(&mut byte)?;
        }
        name => {
            let mut file = File::open(served.join(name))?;
            let length = file.metadata()?.len();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            stream.write_all(head.as_bytes())?;
            std::io::copy(&mut file, &mut stream)?;
        }
    }
    stream.conn.send_close_notify();
    stream.flush()
}

fn sum<D: Digest>(path: &Path) -> String {
    let mut file = File::open(path).unwrap();
    let mut sum = D::new();
    let mut part = vec![0; 1 << 20];
    loop {
        match file.read(&mut part).unwrap() {
            0 => break,
            read => sum.update(&part[..read]),
        }
    }
    sum.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn random(path: &Path, mib: u64) {
    let mut source = File::open("/dev/urandom").unwrap().take(mib << 20);
    std::io::copy(&mut source, &mut File::create(path).unwrap()).unwrap();
}

fn qemu_img(at: &Path, args: &[&str]) {
    let done = Command::new("qemu-img")
        .args(args)
        .current_dir(at)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{args:?}: {said}");
}

#[test]
#[ignore = "the other tests start it as a process of its own, and it does nothing alone"]
fn the_agent_the_other_tests_start() {
    let Some(root) = std::env::var_os(ROOT).map(PathBuf::from) else {
        return;
    };
    let mut parts = Parts::of_host();
    parts.image.authorities = Some(root.join("authorities.pem"));
    let operations = operations(parts).into_iter().map(operation).collect();
    let policy = Policy::load(&root.join("agent.yaml")).unwrap();
    let agent = Agent::new(policy, 0, root.join("templates"))
        .extend(operations, Vec::new())
        .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let bound = agent.bind(&root.join("agent.sock")).await.unwrap();
        bound.serve(std::future::pending()).await;
    });
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn an_agent_killed_during_the_conversion_finds_the_job_again_and_publishes_the_image_once() {
    let mut host = Host::new(1024);
    let served = host.root.path().join("served");
    random(&served.join("disk.raw"), 384);
    let convert = ["convert", "-f", "raw", "-O", "qcow2", "disk.raw", "good"];
    qemu_img(&served, &convert);
    let digest = sum::<Sha256>(&host.served("good"));
    let work = host.fetch(HOST, "good", &digest, "qcow2");
    for step in ["image-digest", "image-inspect", "image-convert"] {
        host.ended(work);
        host.nobody_reads_the_work(work);
        host.step(step, work).unwrap();
    }
    let unit = format!("keel-job-vm-{work}-image-convert.service").to_ascii_lowercase();
    let frozen = systemctl(&["freeze", &unit]);
    host.nobody_reads_the_work(work);
    host.kill_the_agent_and_start_it_again();
    if frozen {
        assert_eq!(host.state(work).job.unwrap().phase, JobPhase::Running);
        let early = host.publish(Id::generate(), work).unwrap_err();
        assert_eq!(early.key(), "host.error.busy");
        assert!(systemctl(&["thaw", &unit]));
    } else {
        eprintln!("the conversion was over before it could be held");
    }
    host.ended(work);
    let number = Id::generate();
    let published = host.publish(number, work).unwrap();
    host.kill_the_agent_and_start_it_again();
    for again in [number, Id::generate()] {
        assert_eq!(host.publish(again, work).unwrap(), published);
    }
    assert_eq!(published["diskMib"], 384);
    assert_eq!((host.entries("images"), host.entries("work")), (1, 0));
    assert_eq!(host.state(work).end, Some(WorkEnd::Published));
    let image = host.published(&digest);
    let mode = fs::metadata(&image).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o444);
    let image = image.to_str().unwrap();
    let compare = [
        "compare", "-f", "raw", "-F", "qcow2", "-s", "disk.raw", image,
    ];
    qemu_img(&served, &compare);
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn an_image_the_agent_fetched_and_published_becomes_a_disk_under_either_of_its_sums() {
    let host = Host::new(1024);
    let served = host.root.path().join("served");
    random(&served.join("disk.raw"), 64);
    let convert = ["convert", "-f", "raw", "-O", "qcow2", "disk.raw", "good"];
    qemu_img(&served, &convert);
    let good = host.served("good");
    for digest in [sum::<Sha256>(&good), sum::<Sha512>(&good)] {
        let other = "0".repeat(digest.len());
        let refused = host.delivered(HOST, "good", &other, "qcow2").unwrap_err();
        assert_eq!(refused.key(), "vm.image.error.digest", "{refused}");
        host.delivered(HOST, "good", &digest, "qcow2").unwrap();
        let disk = host.disk_of(&digest, 128);
        let mode = fs::metadata(&disk).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
        let disk = disk.to_str().unwrap();
        qemu_img(&served, &["check", "-q", "-f", "qcow2", disk]);
        let compare = ["compare", "-f", "raw", "-F", "qcow2", "disk.raw", disk];
        qemu_img(&served, &compare);
        assert_eq!(host.entries("work"), 0);
    }
    assert_eq!((host.entries("images"), host.entries("machines")), (2, 2));
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn an_image_that_leans_on_another_file_or_is_not_what_it_is_said_to_be_is_refused_by_its_own_key() {
    let host = Host::new(16);
    let served = host.root.path().join("served");
    let make = |args: &[&str]| qemu_img(&served, &[&["create", "-q"], args].concat());
    make(&["-f", "qcow2", "whole", "8M"]);
    make(&["-f", "qcow2", "-b", "whole", "-F", "qcow2", "child"]);
    make(&[
        "-f",
        "qcow2",
        "-o",
        "data_file=etc_shadow1",
        "leaning",
        "8M",
    ]);
    make(&["-f", "qcow2", "vast", "100T"]);
    make(&[
        "-f",
        "qcow2",
        "--object",
        "secret,id=key,data=hunter2",
        "-o",
        "encrypt.format=luks,encrypt.key-secret=key,encrypt.iter-time=10",
        "locked",
        "8M",
    ]);
    let leaning = fs::read(host.served("leaning")).unwrap();
    let at = leaning
        .windows(SHADOW.len())
        .position(|part| part == b"etc_shadow1")
        .unwrap();
    let shadow = [
        &leaning[..at],
        SHADOW.as_bytes(),
        &leaning[at + SHADOW.len()..],
    ];
    fs::write(host.served("leaning"), shadow.concat()).unwrap();
    random(&host.served("noise"), 1);
    fs::write(host.served("torn"), b"QFI\xfb\0\0\0\x03torn").unwrap();
    for (name, format, expected) in [
        ("child", "qcow2", "vm.image.error.parent"),
        ("leaning", "qcow2", "vm.image.error.data_file"),
        ("locked", "qcow2", "vm.image.error.encrypted"),
        ("vast", "qcow2", "vm.image.error.size"),
        ("noise", "qcow2", "vm.image.error.format"),
        ("whole", "raw", "vm.image.error.format"),
        ("torn", "qcow2", "vm.image.error.damaged"),
    ] {
        let digest = sum::<Sha256>(&host.served(name));
        let refused = host.delivered(HOST, name, &digest, format).unwrap_err();
        assert_eq!(refused.key(), expected, "{name}: {refused}");
        assert_eq!((host.entries("images"), host.entries("work")), (0, 0));
    }
    for (name, format) in [("whole", "qcow2"), ("noise", "raw")] {
        let digest = sum::<Sha256>(&host.served(name));
        host.delivered(HOST, name, &digest, format).unwrap();
        let image = host.published(&digest);
        let image = image.to_str().unwrap();
        qemu_img(
            &served,
            &["compare", "-f", format, "-F", "qcow2", name, image],
        );
    }
    assert_eq!((host.entries("images"), host.entries("work")), (2, 0));
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_server_that_sends_elsewhere_lies_or_never_ends_leaves_nothing_behind() {
    let host = Host::new(16);
    random(&host.served("good"), 1);
    let digest = sum::<Sha256>(&host.served("good"));
    for (server, name, expected) in [
        (HOST, "moved", "vm.image.error.fetch"),
        (HOST, "missing", "vm.image.error.fetch"),
        (HOST, "short", "vm.image.error.fetch"),
        (FOREIGN, "good", "vm.image.error.fetch"),
        (HOST, "huge", "vm.image.error.size"),
        (HOST, "endless", "vm.image.error.size"),
    ] {
        let refused = host.delivered(server, name, &digest, "raw").unwrap_err();
        assert_eq!(refused.key(), expected, "{name}: {refused}");
        assert!(!refused.detail().contains("hunter2"), "{refused}");
        assert_eq!(host.entries("work"), 0, "{name}");
    }
    let other = "0".repeat(64);
    let refused = host.delivered(HOST, "good", &other, "raw").unwrap_err();
    assert_eq!(refused.key(), "vm.image.error.digest", "{refused}");
    assert_eq!((host.entries("images"), host.entries("work")), (0, 0));
    let journal = Command::new("journalctl")
        .args(["--boot", "--no-pager", "--output=export"])
        .args(["--since", "-1hour", "--unit", "keel-job-vm-*"])
        .output()
        .unwrap();
    assert!(!journal.stdout.is_empty());
    for told in [
        journal.stdout,
        fs::read(host.root.path().join("agent.log")).unwrap(),
    ] {
        assert!(!String::from_utf8_lossy(&told).contains("hunter2"));
    }
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_download_that_stands_still_is_cancelled_with_everything_it_wrote() {
    let host = Host::new(16);
    let work = host.fetch(HOST, "stalled", &"0".repeat(64), "raw");
    let deadline = Instant::now() + PATIENCE;
    while host
        .state(work)
        .written_bytes
        .is_none_or(|written| written == 0)
    {
        assert!(Instant::now() < deadline, "{:?}", host.state(work));
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(host.state(work).job.unwrap().phase, JobPhase::Running);
    let args = json!({ "operation": Id::generate(), "work": work });
    while let Err(error) = host.call(names::JOB_CANCEL, args.clone()) {
        assert_eq!(error.key(), "host.error.busy");
        assert!(Instant::now() < deadline);
    }
    assert_eq!(host.state(work).end, Some(WorkEnd::Cancelled));
    assert_eq!(host.entries("work"), 0);
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn an_agent_killed_before_its_job_began_begins_it_when_the_number_comes_again() {
    let mut host = Host::new(16);
    random(&host.served("good"), 1);
    let digest = sum::<Sha256>(&host.served("good"));
    let work = Id::generate();
    for step in [
        "image-fetch",
        "image-digest",
        "image-inspect",
        "image-convert",
    ] {
        let (number, job) = match step {
            "image-fetch" => (work, host.fetching(HOST, "good", &digest, "raw")),
            step => (Id::generate(), json!({ step: { "work": work } })),
        };
        fs::write(host.root.path().join("kill"), "").unwrap();
        let unanswered = host.start(number, &job).unwrap_err();
        assert_eq!(unanswered.key(), "host.error.unreachable", "{step}");
        host.kill_the_agent_and_start_it_again();
        let phase = host.state(work).job.unwrap().phase;
        assert_eq!(phase, JobPhase::Lost, "{step}");
        host.start(number, &job).unwrap();
        host.ended(work);
    }
    host.publish(Id::generate(), work).unwrap();
    assert_eq!((host.entries("images"), host.entries("work")), (1, 0));
}

#[test]
#[ignore = "needs root, systemd, qemu-img and an XFS volume named by KEEL_VM_XFS: a node for tests"]
fn a_storage_that_fills_up_between_two_steps_is_not_taken_for_a_bad_image() {
    let host = Host::new(16);
    let volume = Volume::over(&host, 16);
    random(&host.served("good"), 1);
    let digest = sum::<Sha256>(&host.served("good"));
    for full in ["image-digest", "image-inspect"] {
        let work = host.fetch(HOST, "good", &digest, "raw");
        let mut refused = None;
        for step in ["image-digest", "image-inspect", "image-convert"] {
            host.ended(work);
            if step == full {
                volume.fill();
            }
            if let Err(error) = host.step(step, work) {
                refused = Some(error);
                break;
            }
        }
        let refused = refused.unwrap();
        assert_eq!(refused.key(), "vm.image.error.room", "{full}: {refused}");
        assert_eq!(host.state(work).job, None);
        volume.empty();
        assert_eq!(host.entries("work"), 0, "{full}");
    }
}
