use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::Arc;

use keel::sdk::serde_json;

use super::*;
use crate::errors::{
    ARGS, IMAGE_DAMAGED, IMAGE_DIGEST, IMAGE_FETCH, IMAGE_PARENT, IMAGE_ROOM, IMAGE_SIZE,
};
use crate::files::power;
use crate::names::{
    DISK_CREATE, DISK_TRASH, IMAGE_DROP, IMAGE_LIST, IMAGE_PUBLISH, JOB_CANCEL, JOB_LIST,
    JOB_START, JOB_STATUS, MACHINE_FORGET, MACHINE_PUT,
};
use crate::scope::{Site, spec};
use crate::testing::{FakeFacts, FakeImage, FakeJobs, FakeVolumes, WithQemuImg};

const URL: &str = "https://images.example.net/13.qcow2?signature=hunter2";
const DISK_MIB: u64 = 3072;
const MOST_DISK_MIB: u64 = 10_240;
const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const DISK: &str = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
const GROWN_MIB: u64 = 5120;

struct Node {
    site: Site,
    jobs: FakeJobs,
    facts: FakeFacts,
    parts: Parts,
}

struct Scope<'a> {
    jobs: &'a dyn AgentJobs,
    policy: Value,
}

struct NoSystemd;

impl AgentJobs for NoSystemd {
    fn start(&self, _: &AgentJob) -> Result<JobState, AgentOpError> {
        Err(AgentOpError::new(UNAVAILABLE, "systemd does not run"))
    }

    fn state(&self, _: &str) -> Result<JobState, AgentOpError> {
        Err(AgentOpError::new(NOT_FOUND, "no job"))
    }

    fn log(&self, _: &str, _: usize) -> Result<String, AgentOpError> {
        Err(AgentOpError::new(NOT_FOUND, "no job"))
    }

    fn cancel(&self, _: &str) -> Result<JobState, AgentOpError> {
        Err(AgentOpError::new(NOT_FOUND, "no job"))
    }

    fn forget(&self, _: &str) -> Result<(), AgentOpError> {
        Err(AgentOpError::new(NOT_FOUND, "no job"))
    }
}

impl AgentScope for Scope<'_> {
    fn product(&self) -> &str {
        "vm"
    }

    fn policy(&self) -> &Value {
        &self.policy
    }

    fn resolve(&self, _: &str, _: &str) -> Result<PathBuf, AgentOpError> {
        Err(AgentOpError::new(POLICY, "the policy names no file root"))
    }

    fn caller_uid(&self) -> u32 {
        0
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self.jobs
    }
}

impl Node {
    fn new() -> Self {
        let site = Site::new();
        let facts = FakeFacts::default();
        let mut parts = Parts::new(
            Arc::new(|_| Box::new(crate::testing::FakeHypervisor::default())),
            Arc::new(facts.clone()),
        );
        parts.image.own_addresses = Arc::new(|| Ok(Vec::new()));
        parts.image.patience = Duration::ZERO;
        parts.disk.volumes = Arc::new(FakeVolumes::default());
        parts.disk.patience = Duration::ZERO;
        Self {
            site,
            jobs: FakeJobs::default(),
            facts,
            parts,
        }
    }

    fn run(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.run_on(&self.jobs, op, args)
    }

    fn run_on(&self, jobs: &dyn AgentJobs, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let known = ops::operations(&self.parts);
        let op = known.iter().find(|known| known.name() == op).unwrap();
        let policy = self.site.scope_with(json!({ "disk_mib": MOST_DISK_MIB })).0;
        op.run(&Scope { jobs, policy }, args)
    }

    fn fetch(&self, work: Id, image: &FakeImage) -> Result<(), AgentOpError> {
        self.start(work, fetch(&image.digest()))
    }

    fn start(&self, number: Id, job: Value) -> Result<(), AgentOpError> {
        self.run(JOB_START, json!({ "operation": number, "job": job }))
            .map(drop)
    }

    fn step(&self, step: &str, work: Id) -> Result<(), AgentOpError> {
        self.start(Id::generate(), json!({ step: { "work": work } }))
    }

    fn ready_for(&self, step: &str, image: &FakeImage) -> Id {
        let work = Id::generate();
        if step == "image-fetch" {
            return work;
        }
        self.fetch(work, image).unwrap();
        for next in ["image-digest", "image-inspect", "image-convert"] {
            assert_eq!(image.deliver(&self.jobs), 1);
            if next == step {
                return work;
            }
            self.step(next, work).unwrap();
        }
        assert_eq!(image.deliver(&self.jobs), 1);
        work
    }

    fn converted(&self, image: &FakeImage) -> Id {
        self.ready_for("publish", image)
    }

    fn begin(&self, step: &str, work: Id, image: &FakeImage) -> Result<(), AgentOpError> {
        match step {
            "image-fetch" => self.fetch(work, image),
            step => self.step(step, work),
        }
    }

    fn forget_the_numbers(&self) {
        fs::remove_dir_all(self.site.path("agent/vm/operations")).unwrap();
    }

    fn free(&self, mib: u64) {
        self.facts.change(|facts| facts.storage.free_mib = mib);
    }

    fn publish(&self, number: Id, work: Id) -> Result<Value, AgentOpError> {
        self.run(IMAGE_PUBLISH, json!({ "operation": number, "work": work }))
    }

    fn cancel(&self, number: Id, work: Id) -> Result<Value, AgentOpError> {
        self.run(JOB_CANCEL, json!({ "operation": number, "work": work }))
    }

    fn state(&self, work: Id) -> WorkState {
        let state = self.run(JOB_STATUS, json!({ "work": work })).unwrap();
        serde_json::from_value(state).unwrap()
    }

    fn found(&self) -> ImagesFound {
        let found = self.run(IMAGE_LIST, json!({ "storage": "local" })).unwrap();
        serde_json::from_value(found).unwrap()
    }

    fn work(&self, id: Id) -> PathBuf {
        self.site.path("local/work").join(id.to_string())
    }

    fn image(&self, image: &FakeImage) -> PathBuf {
        let name = format!("{}.qcow2", image.digest());
        self.site.path("local/images").join(name)
    }

    fn entries(&self, folder: &str) -> usize {
        fs::read_dir(self.site.path(folder)).unwrap().count()
    }

    fn files_of(&self, number: Id) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(self.work(number))
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    fn describe_a_machine(&self) {
        let mut spec = spec();
        spec["disks"][0]["sizeMib"] = json!(GROWN_MIB);
        let mut args = about_the_machine();
        args["specRev"] = json!(1);
        args["spec"] = spec;
        self.run(MACHINE_PUT, args).unwrap();
    }

    fn disk_of(
        &self,
        jobs: &dyn AgentJobs,
        number: Id,
        digest: &str,
    ) -> Result<Value, AgentOpError> {
        let args = json!({
            "operation": number, "machine": MACHINE, "epoch": 10, "disk": DISK,
            "from": { "image": { "digest": digest } }, "sizeMib": GROWN_MIB,
        });
        self.run_on(jobs, DISK_CREATE, args)
    }

    fn aged(&self, work: Id) {
        let path = self.record(work);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["at"] = json!(Utc::now() - TimeDelta::days(8));
        fs::write(&path, record.to_string()).unwrap();
    }

    fn record(&self, work: Id) -> PathBuf {
        let name = format!("{work}.json");
        self.site.path("agent/vm/works").join(name)
    }

    fn reboot(&self) {
        self.facts
            .change(|facts| facts.boot_id = Some(Id::generate().to_string()));
    }
}

fn fetch(digest: &str) -> Value {
    json!({
        "image-fetch": {
            "storage": "local",
            "url": URL,
            "addresses": ["151.101.2.132"],
            "digest": digest,
            "format": "qcow2",
        },
    })
}

fn about_the_machine() -> Value {
    json!({ "operation": Id::generate(), "machine": MACHINE, "epoch": 10 })
}

fn image(content: &str) -> FakeImage {
    FakeImage::new(content, DISK_MIB)
}

fn mode(path: PathBuf) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn key<T: std::fmt::Debug>(answer: Result<T, AgentOpError>) -> String {
    answer.unwrap_err().key().to_owned()
}

#[test]
fn an_image_is_fetched_summed_up_looked_at_converted_and_published_with_nothing_left_of_the_work() {
    let mut summing = Vec::new();
    for image in [image("debian"), image("debian").known_by_sha512()] {
        let node = Node::new();
        let work = Id::generate();
        node.fetch(work, &image).unwrap();
        assert_eq!(mode(node.work(work)), 0o700);
        assert_eq!(mode(node.work(work).join("source")), 0o600);
        let job = node.jobs.started().remove(0);
        let secret = &job.credentials[0];
        assert_eq!(job.id, format!("{work}-image-fetch").to_ascii_lowercase());
        assert_eq!(secret.name, "request");
        assert!(
            secret
                .bytes
                .starts_with(format!("url = \"{URL}\"\n").as_bytes())
        );
        assert!(matches!(job.user, JobUser::Temporary));
        assert!(matches!(&job.network, JobNetwork::Only(open) if open.len() == 1));
        image.deliver(&node.jobs);
        let state = node.state(work);
        assert_eq!(state.job.unwrap().phase, JobPhase::Succeeded);
        assert_eq!(state.written_bytes, Some(6));
        for (step, source, output) in [
            ("image-digest", 0o600, ("digest", 0o600)),
            ("image-inspect", 0o444, ("report", 0o600)),
            ("image-convert", 0o444, ("result", 0o666)),
        ] {
            node.step(step, work).unwrap();
            assert_eq!(mode(node.work(work).join("source")), source);
            assert_eq!(mode(node.work(work).join(output.0)), output.1);
            assert_eq!(image.deliver(&node.jobs), 1);
        }
        for job in node.jobs.started() {
            assert!(!format!("{:?}{:?}", job.args, job.env).contains("hunter2"));
            assert!(matches!(job.user, JobUser::Temporary));
            let offline = matches!(job.network, JobNetwork::None);
            assert_eq!(offline, !job.id.ends_with("image-fetch"), "{}", job.id);
            if job.id.ends_with("image-digest") {
                summing.push(job);
            }
        }
        let number = Id::generate();
        let published = node.publish(number, work).unwrap();
        assert_eq!(published["diskMib"], DISK_MIB);
        assert_eq!(published["digest"], image.digest());
        assert_eq!(mode(node.image(&image)), 0o444);
        assert_eq!(node.entries("local/work"), 0);
        assert!(node.jobs.started().is_empty());
        assert_eq!(node.state(work).end, Some(WorkEnd::Published));
        for again in [number, Id::generate()] {
            assert_eq!(node.publish(again, work).unwrap(), published);
        }
        assert_eq!(node.found().images.len(), 1);
        for folder in ["works", "operations"] {
            for (name, bytes) in node.site.files(folder) {
                assert!(
                    !String::from_utf8_lossy(&bytes).contains("hunter2"),
                    "{name}"
                );
            }
        }
    }
    let [short, long] = &mut summing[..] else {
        panic!("{summing:?}")
    };
    assert_eq!(short.args.pop().unwrap(), "/usr/bin/sha256sum");
    assert_eq!(long.args.pop().unwrap(), "/usr/bin/sha512sum");
    assert_eq!((&short.program, &short.args), (&long.program, &long.args));
    assert_eq!((&short.limits, &short.env), (&long.limits, &long.env));
}

#[test]
fn a_file_with_another_sum_is_refused_and_removed_and_the_work_answers_the_same_from_then_on() {
    let short = ["debian", "something else"].map(image);
    let long = ["debian", "something else"].map(|content| image(content).known_by_sha512());
    for ([asked, sent], name) in [(short, "SHA-256"), (long, "SHA-512")] {
        let node = Node::new();
        let work = Id::generate();
        node.fetch(work, &asked).unwrap();
        sent.deliver(&node.jobs);
        node.step("image-digest", work).unwrap();
        sent.deliver(&node.jobs);
        let refused = node.step("image-inspect", work).unwrap_err();
        assert_eq!(refused.key(), IMAGE_DIGEST);
        assert!(refused.detail().contains(name), "{refused}");
        assert_eq!(node.entries("local/work"), 0);
        assert!(node.jobs.started().is_empty());
        assert!(matches!(
            node.state(work).end,
            Some(WorkEnd::Refused { key, .. }) if key == IMAGE_DIGEST
        ));
        assert_eq!(key(node.step("image-inspect", work)), IMAGE_DIGEST);
        assert_eq!(key(node.publish(Id::generate(), work)), IMAGE_DIGEST);
    }
}

#[test]
fn an_image_the_report_or_the_header_of_the_result_speaks_against_is_not_published() {
    for (step, file, content, expected) in [
        (
            "image-convert",
            "report",
            json!({ "format": "qcow2", "virtual-size": 1 << 20, "backing-filename": "/etc/shadow" })
                .to_string()
                .into_bytes(),
            IMAGE_PARENT,
        ),
        ("image-convert", "report", vec![b' '; 65_537], IMAGE_DAMAGED),
        ("publish", "result", b"QFI\xfb".to_vec(), IMAGE_DAMAGED),
        ("publish", "result", qcow2::blank(100 << 40), IMAGE_SIZE),
    ] {
        let node = Node::new();
        let image = image("debian");
        let work = Id::generate();
        node.fetch(work, &image).unwrap();
        for before in ["image-digest", "image-inspect", "image-convert"] {
            image.deliver(&node.jobs);
            if before == step {
                break;
            }
            node.step(before, work).unwrap();
        }
        image.deliver(&node.jobs);
        fs::write(node.work(work).join(file), content).unwrap();
        let answer = match step {
            "publish" => node.publish(Id::generate(), work).map(drop),
            step => node.step(step, work),
        };
        assert_eq!(key(answer), expected, "{step} {file}");
        assert_eq!(node.entries("local/work"), 0);
        assert_eq!(node.entries("local/images"), 0);
    }
}

#[test]
fn a_step_waits_for_the_one_before_it_and_none_is_left_out() {
    let node = Node::new();
    let work = Id::generate();
    assert_eq!(key(node.step("image-digest", work)), NOT_FOUND);
    assert_eq!(key(node.publish(Id::generate(), work)), NOT_FOUND);
    node.fetch(work, &image("debian")).unwrap();
    assert_eq!(key(node.step("image-digest", work)), BUSY);
    assert_eq!(key(node.step("image-convert", work)), EXISTS);
    assert_eq!(key(node.publish(Id::generate(), work)), EXISTS);
    let id = node.jobs.started().remove(0).id;
    node.jobs.finish(&id, JobPhase::Failed);
    assert_eq!(key(node.step("image-digest", work)), IMAGE_FETCH);
    assert_eq!(node.entries("local/work"), 0);
}

#[test]
fn a_repeat_lands_in_the_same_job_and_a_number_with_other_arguments_is_refused() {
    let node = Node::new();
    let image = image("debian");
    let work = Id::generate();
    node.fetch(work, &image).unwrap();
    node.fetch(work, &image).unwrap();
    assert_eq!(node.jobs.started().len(), 1);
    assert_eq!(key(node.fetch(work, &self::image("another"))), EXISTS);
    image.deliver(&node.jobs);
    node.forget_the_numbers();
    node.fetch(work, &image).unwrap();
    assert_eq!(fs::read(node.work(work).join("source")).unwrap(), b"debian");
    node.forget_the_numbers();
    assert_eq!(key(node.fetch(work, &self::image("another"))), EXISTS);
    for _ in 0..2 {
        node.step("image-digest", work).unwrap();
    }
    assert_eq!(node.jobs.started().len(), 2);
}

#[test]
fn a_call_the_node_cannot_follow_is_refused_before_a_work_begins() {
    let node = Node::new();
    let changed = |field: &str, value: Value| {
        let mut job = fetch(&image("debian").digest());
        job["image-fetch"][field] = value;
        key(node.start(Id::generate(), job))
    };
    assert_eq!(changed("addresses", json!(["10.0.0.1"])), POLICY);
    assert_eq!(changed("storage", json!("other")), POLICY);
    assert_eq!(changed("url", json!("http://a.example/")), ARGS);
    for digest in ["", &"A".repeat(64), &"a".repeat(96), "../../../etc/passwd"] {
        assert_eq!(changed("digest", json!(digest)), ARGS);
    }
    for unknown in [json!({ "shell": {} }), json!("image-fetch"), json!({})] {
        assert_eq!(key(node.start(Id::generate(), unknown)), ARGS);
    }
    assert!(node.site.files("works").is_empty());
    assert!(node.jobs.started().is_empty());
}

#[test]
fn a_work_keeps_one_of_the_four_places_until_it_ends_whether_a_job_of_it_runs_or_not() {
    let node = Node::new();
    let image = image("debian");
    let works = [(); 4].map(|()| node.ready_for("image-digest", &image));
    let fifth = Id::generate();
    assert_eq!(key(node.fetch(fifth, &image)), BUSY);
    assert_eq!(node.entries("local/work"), 4);
    for work in works {
        node.step("image-digest", work).unwrap();
    }
    let digest = job_id(works[0], "image-digest");
    node.jobs.finish(&digest, JobPhase::Failed);
    assert_eq!(key(node.fetch(fifth, &image)), BUSY);
    assert_eq!(key(node.step("image-inspect", works[0])), IMAGE_INTERRUPTED);
    node.fetch(fifth, &image).unwrap();
    assert_eq!(node.entries("local/work"), 4);
}

#[test]
fn a_work_the_node_cannot_go_on_with_gives_its_place_up() {
    let node = Node::new();
    let image = image("debian");
    let work = Id::generate();
    let args = json!({ "operation": work, "job": fetch(&image.digest()) });
    let refused = node.run_on(&NoSystemd, JOB_START, args);
    assert_eq!(key(refused), UNAVAILABLE);
    assert!(matches!(
        node.state(work).end,
        Some(WorkEnd::Refused { key, .. }) if key == UNAVAILABLE
    ));
    let work = Id::generate();
    node.fetch(work, &image).unwrap();
    let job = job_id(work, "image-fetch");
    node.jobs.finish(&job, JobPhase::Lost);
    node.forget_the_numbers();
    node.free(4);
    assert_eq!(key(node.fetch(work, &image)), IMAGE_ROOM);
    assert!(matches!(
        node.state(work).end,
        Some(WorkEnd::Refused { key, .. }) if key == IMAGE_ROOM
    ));
    assert_eq!(node.entries("local/work"), 0);
}

#[test]
fn a_lost_job_is_started_anew_by_the_repeat_of_its_step_unless_the_node_was_too() {
    for step in ["image-fetch", "image-convert"] {
        let node = Node::new();
        let image = image("debian");
        let work = node.ready_for(step, &image);
        let job = job_id(work, step);
        for rebooted in [false, true] {
            node.begin(step, work, &image).unwrap();
            node.jobs.finish(&job, JobPhase::Lost);
            node.forget_the_numbers();
            if rebooted {
                node.reboot();
                assert_eq!(key(node.begin(step, work, &image)), IMAGE_INTERRUPTED);
                assert_eq!(node.entries("local/work"), 0, "{step}");
            } else {
                node.begin(step, work, &image).unwrap();
                let phase = node.state(work).job.unwrap().phase;
                assert_eq!(phase, JobPhase::Running, "{step}");
            }
        }
    }
}

#[test]
fn a_step_whose_job_never_began_is_not_begun_after_the_node_was_started_anew() {
    let node = Node::new();
    let image = image("debian");
    let work = node.ready_for("image-convert", &image);
    node.step("image-convert", work).unwrap();
    let job = job_id(work, "image-convert");
    node.jobs.finish(&job, JobPhase::Lost);
    node.jobs.forget(&job).unwrap();
    node.reboot();
    assert_eq!(key(node.step("image-convert", work)), IMAGE_INTERRUPTED);
    assert!(node.jobs.started().is_empty());
    assert_eq!(node.entries("local/work"), 0);
}

#[test]
fn a_cancelled_work_ends_when_its_job_does_and_one_cancelled_first_never_begins() {
    let node = Node::new();
    let image = image("debian");
    let [work, number] = [(); 2].map(|()| Id::generate());
    node.fetch(work, &image).unwrap();
    assert_eq!(key(node.cancel(number, work)), BUSY);
    assert_eq!(key(node.step("image-digest", work)), IMAGE_INTERRUPTED);
    let id = node.jobs.started().remove(0).id;
    node.jobs.finish(&id, JobPhase::Cancelled);
    node.cancel(number, work).unwrap();
    assert_eq!(node.entries("local/work"), 0);
    assert_eq!(node.state(work).end, Some(WorkEnd::Cancelled));
    let late = Id::generate();
    node.cancel(Id::generate(), late).unwrap();
    assert_eq!(key(node.fetch(late, &image)), IMAGE_INTERRUPTED);
    assert!(node.jobs.started().is_empty());
}

#[test]
fn cancelling_a_work_that_ended_leaves_its_end_and_its_image_as_they_are() {
    let node = Node::new();
    let image = image("debian");
    let published = node.converted(&image);
    node.publish(Id::generate(), published).unwrap();
    let refused = Id::generate();
    node.fetch(refused, &image).unwrap();
    let job = job_id(refused, "image-fetch");
    node.jobs.finish(&job, JobPhase::Failed);
    assert_eq!(key(node.step("image-digest", refused)), IMAGE_FETCH);
    for work in [published, refused] {
        node.cancel(Id::generate(), work).unwrap();
    }
    assert_eq!(node.state(published).end, Some(WorkEnd::Published));
    assert_eq!(node.found().images.len(), 1);
    assert_eq!(key(node.step("image-digest", refused)), IMAGE_FETCH);
}

#[test]
fn a_work_does_not_outlive_a_start_of_the_node_and_a_lost_job_ends_it() {
    let node = Node::new();
    let image = image("debian");
    let work = Id::generate();
    node.fetch(work, &image).unwrap();
    image.deliver(&node.jobs);
    node.reboot();
    assert_eq!(key(node.step("image-digest", work)), IMAGE_INTERRUPTED);
    let work = node.converted(&image);
    node.reboot();
    assert_eq!(key(node.publish(Id::generate(), work)), IMAGE_INTERRUPTED);
    let work = Id::generate();
    node.fetch(work, &image).unwrap();
    let id = node.jobs.started().remove(0).id;
    node.jobs.finish(&id, JobPhase::Lost);
    assert_eq!(key(node.step("image-digest", work)), IMAGE_INTERRUPTED);
    assert_eq!(node.entries("local/work"), 0);
    assert_eq!(node.entries("local/images"), 0);
    node.facts.change(|facts| facts.boot_id = None);
    assert_eq!(key(node.fetch(Id::generate(), &image)), IO);
}

#[test]
fn two_works_on_the_same_sum_publish_one_image_and_a_dropped_one_is_published_anew() {
    for image in [image("debian"), image("debian").known_by_sha512()] {
        let node = Node::new();
        let [one, other] = [(); 2].map(|()| node.converted(&image));
        let published = node.publish(Id::generate(), one).unwrap();
        assert_eq!(node.publish(Id::generate(), other).unwrap(), published);
        assert_eq!(node.entries("local/images"), 1);
        assert_eq!(node.entries("local/work"), 0);
        let drop = |digest: String| {
            let args = json!({ "operation": Id::generate(), "storage": "local", "digest": digest });
            node.run(IMAGE_DROP, args)
        };
        for _ in 0..2 {
            drop(image.digest()).unwrap();
            assert_eq!(node.entries("local/images"), 0);
        }
        assert_eq!(key(drop("../work".to_owned())), ARGS);
        assert_eq!(key(node.publish(Id::generate(), one)), NOT_FOUND);
        let again = node.converted(&image);
        node.publish(Id::generate(), again).unwrap();
        assert_eq!(node.entries("local/images"), 1);
    }
}

#[test]
fn an_image_that_is_there_ends_another_work_on_it_wherever_the_conversion_of_that_one_is() {
    for phase in [JobPhase::Running, JobPhase::Failed, JobPhase::Lost] {
        let node = Node::new();
        let image = image("debian");
        let first = node.converted(&image);
        let published = node.publish(Id::generate(), first).unwrap();
        let second = node.ready_for("image-convert", &image);
        node.step("image-convert", second).unwrap();
        let job = job_id(second, "image-convert");
        if phase != JobPhase::Running {
            node.jobs.finish(&job, phase);
        }
        let answer = node.publish(Id::generate(), second);
        assert_eq!(answer.unwrap(), published, "{phase:?}");
        assert_eq!(node.state(second).end, Some(WorkEnd::Published));
        if phase == JobPhase::Running {
            node.jobs.finish(&job, JobPhase::Cancelled);
            node.fetch(Id::generate(), &image).unwrap();
        }
        assert!(!node.work(second).exists(), "{phase:?}");
        assert_eq!(node.found().images.len(), 1);
    }
}

#[test]
fn one_image_takes_a_fifth_of_the_free_room_at_most_and_never_more_than_the_policy_allows() {
    let node = Node::new();
    let image = image("debian");
    let most = |free_mib: u64| {
        node.free(free_mib);
        let work = Id::generate();
        node.fetch(work, &image)?;
        let id = job_id(work, "image-fetch");
        let job = node.jobs.started().into_iter().find(|job| job.id == id);
        node.jobs.finish(&id, JobPhase::Failed);
        Ok(job.unwrap().limits.file_size.unwrap() >> 20)
    };
    assert_eq!(key(most(4)), IMAGE_ROOM);
    assert_eq!(most(5).unwrap(), 1);
    assert_eq!(most(1_000_000).unwrap(), 32_768);
}

#[test]
fn the_room_is_measured_again_before_the_conversion() {
    let node = Node::new();
    let image = image("debian");
    let [one, other] = [(); 2].map(|()| node.ready_for("image-convert", &image));
    node.free(100);
    node.step("image-convert", one).unwrap();
    let id = job_id(one, "image-convert");
    let job = node.jobs.started().into_iter().find(|job| job.id == id);
    assert_eq!(job.unwrap().limits.file_size, Some(20 << 20));
    node.free(4);
    assert_eq!(key(node.step("image-convert", other)), IMAGE_ROOM);
    assert!(!node.work(other).exists());
}

#[test]
fn a_link_or_a_second_name_where_a_file_belongs_stops_the_work_and_what_it_points_at_stays() {
    for spoilt in [
        "work", "images", "folder", "source", "result", "second", "image",
    ] {
        let node = Node::new();
        let image = image("debian");
        let work = node.converted(&image);
        let outside = node.site.path("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("kept"), "kept").unwrap();
        let (path, target) = match spoilt {
            "work" => (node.site.path("local/work"), outside.clone()),
            "images" => (node.site.path("local/images"), outside.clone()),
            "folder" => (node.work(work), outside.clone()),
            "image" => (node.image(&image), outside.join("kept")),
            "source" => (node.work(work).join("source"), outside.join("kept")),
            _ => (node.work(work).join("result"), outside.join("kept")),
        };
        if path.exists() {
            fs::rename(&path, node.site.path("aside")).unwrap();
        }
        match spoilt {
            "second" => fs::hard_link(&target, &path).unwrap(),
            _ => symlink(&target, &path).unwrap(),
        }
        let published = node.publish(Id::generate(), work);
        if spoilt == "source" {
            published.unwrap();
        } else {
            assert_eq!(key(published), IO, "{spoilt}");
        }
        assert_eq!(fs::read(outside.join("kept")).unwrap(), b"kept", "{spoilt}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "{spoilt}");
        assert_eq!(mode(outside.join("kept")) & 0o022, 0, "{spoilt}");
    }
}

#[test]
fn a_storage_without_its_mark_is_not_touched_and_the_same_number_goes_on_when_it_is_back() {
    let node = Node::new();
    let image = image("debian");
    let work = Id::generate();
    let mark = node.site.path("local/.keel-storage");
    for foreign in [None, Some("other")] {
        fs::remove_file(&mark).unwrap();
        if let Some(name) = foreign {
            fs::write(&mark, name).unwrap();
        }
        assert_eq!(key(node.fetch(work, &image)), IO);
        assert_eq!(node.entries("local/work"), 0);
        fs::write(&mark, "local").unwrap();
    }
    node.fetch(work, &image).unwrap();
    assert_eq!(node.entries("local/work"), 1);
}

#[test]
fn a_power_cut_at_any_step_leaves_a_whole_image_or_none_and_nothing_of_the_work_for_long() {
    for rebooted in [false, true] {
        let mut outcomes = [0, 0];
        for steps in 0.. {
            let node = Node::new();
            let image = image("debian");
            let work = node.converted(&image);
            let number = Id::generate();
            power::cut_after(steps);
            let first = node.publish(number, work);
            let (cut, _) = power::restored();
            if let Ok(entry) = fs::symlink_metadata(node.image(&image)) {
                assert_eq!(entry.mode() & 0o7777, 0o444, "{steps}");
            }
            if rebooted {
                node.reboot();
            }
            match node.publish(number, work) {
                Ok(published) => {
                    outcomes[0] += 1;
                    assert_eq!(published["diskMib"], DISK_MIB, "{steps}");
                    assert_eq!(node.entries("local/images"), 1, "{steps}");
                }
                Err(refused) => {
                    outcomes[1] += 1;
                    assert!(rebooted && first.is_err(), "{steps} {refused}");
                    assert_eq!(refused.key(), IMAGE_INTERRUPTED, "{steps}");
                    assert_eq!(node.entries("local/images"), 0, "{steps}");
                }
            }
            node.fetch(Id::generate(), &image).unwrap();
            assert_eq!(node.entries("local/work"), 1, "{steps}");
            if !cut {
                break;
            }
        }
        assert!(outcomes[0] > 10, "{outcomes:?}");
        assert_eq!(outcomes[1] > 0, rebooted, "{outcomes:?}");
    }
}

#[test]
fn a_power_cut_while_a_refused_work_is_cleared_away_does_not_change_why_it_was_refused() {
    let [asked, sent] = ["debian", "something else"].map(image);
    for steps in 0.. {
        let node = Node::new();
        let work = Id::generate();
        node.fetch(work, &asked).unwrap();
        sent.deliver(&node.jobs);
        node.step("image-digest", work).unwrap();
        sent.deliver(&node.jobs);
        power::cut_after(steps);
        let _ = node.step("image-inspect", work);
        let (cut, _) = power::restored();
        assert_eq!(
            key(node.step("image-inspect", work)),
            IMAGE_DIGEST,
            "{steps}"
        );
        if !cut {
            break;
        }
    }
}

#[test]
fn a_power_cut_while_a_job_is_started_leaves_a_work_the_same_number_goes_on_with() {
    for step in ["image-fetch", "image-convert"] {
        for steps in 0.. {
            let node = Node::new();
            let image = image("debian");
            let work = node.ready_for(step, &image);
            let number = if step == "image-fetch" {
                work
            } else {
                Id::generate()
            };
            let start = || match step {
                "image-fetch" => node.fetch(number, &image),
                step => node.start(number, json!({ step: { "work": work } })),
            };
            power::cut_after(steps);
            let _ = start();
            let (cut, _) = power::restored();
            start().unwrap_or_else(|error| panic!("{step} {steps}: {error}"));
            assert_eq!(image.deliver(&node.jobs), 1, "{step} {steps}");
            assert_eq!(node.entries("local/work"), 1, "{step} {steps}");
            if !cut {
                break;
            }
        }
    }
}

#[test]
fn what_an_ended_or_forgotten_work_left_goes_when_the_next_one_begins() {
    let node = Node::new();
    let image = image("debian");
    let begun = Id::generate();
    node.fetch(begun, &image).unwrap();
    image.deliver(&node.jobs);
    let ended = node.converted(&image);
    node.publish(Id::generate(), ended).unwrap();
    fs::create_dir(node.work(ended)).unwrap();
    fs::write(node.work(ended).join("source"), "left").unwrap();
    node.fetch(Id::generate(), &image).unwrap();
    assert!(!node.work(ended).exists());
    assert!(node.work(begun).exists());
    for work in [begun, ended] {
        node.aged(work);
    }
    node.fetch(Id::generate(), &image).unwrap();
    assert!(!node.work(begun).exists());
    assert_eq!(node.state(begun).end, Some(WorkEnd::Cancelled));
    let gone = node.run(JOB_STATUS, json!({ "work": ended }));
    assert_eq!(key(gone), NOT_FOUND);
}

#[test]
fn a_record_that_cannot_be_read_stops_its_work_alone_and_cancelling_removes_what_it_left() {
    let node = Node::new();
    let image = image("debian");
    let work = Id::generate();
    node.fetch(work, &image).unwrap();
    image.deliver(&node.jobs);
    fs::write(node.record(work), "{").unwrap();
    assert_eq!(key(node.step("image-digest", work)), IO);
    node.fetch(Id::generate(), &image).unwrap();
    assert_eq!(
        node.run(JOB_LIST, json!({})).unwrap()["works"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    node.cancel(Id::generate(), work).unwrap();
    assert!(!node.work(work).exists());
    assert_eq!(key(node.step("image-digest", work)), IMAGE_INTERRUPTED);
}

#[test]
fn the_list_names_the_images_of_the_node_and_those_it_does_not_take() {
    let node = Node::new();
    let whole = image("debian");
    let work = node.converted(&whole);
    node.publish(Id::generate(), work).unwrap();
    let broken = image("broken");
    let writable = image("writable").known_by_sha512();
    fs::write(node.image(&broken), "no image").unwrap();
    fs::write(node.image(&writable), qcow2::blank(1 << 30)).unwrap();
    fs::set_permissions(node.image(&writable), Permissions::from_mode(0o666)).unwrap();
    fs::write(node.site.path("local/images/notes.txt"), "mine").unwrap();
    let other = format!("local/images/{}.qcow2", "a".repeat(96));
    fs::write(node.site.path(&other), qcow2::blank(1 << 30)).unwrap();
    let found = node.found();
    let [image] = &found.images[..] else {
        panic!("{found:?}")
    };
    assert_eq!(image.digest, whole.digest());
    assert_eq!(image.disk_mib, DISK_MIB);
    let mut expected = [broken.digest(), writable.digest()];
    expected.sort_unstable();
    assert_eq!(found.broken, expected);
    assert!(found.whole);
}

#[test]
fn a_disk_is_made_of_the_image_the_node_published_whichever_sum_names_it() {
    for (image, other) in [
        (image("debian"), image("debian").known_by_sha512()),
        (image("debian").known_by_sha512(), image("debian")),
    ] {
        let node = Node::new();
        node.describe_a_machine();
        let work = node.converted(&image);
        node.publish(Id::generate(), work).unwrap();
        let jobs = WithQemuImg(node.jobs.clone());
        let unknown = node.disk_of(&jobs, Id::generate(), &other.digest());
        assert_eq!(key(unknown), IO);
        node.disk_of(&jobs, Id::generate(), &image.digest())
            .unwrap();
        let disk = format!("local/machines/{MACHINE}/{MACHINE}/{DISK}.qcow2");
        let disk = File::open(node.site.path(&disk)).unwrap();
        let bytes = crate::volumes::qcow2::size(&disk).unwrap();
        assert_eq!(bytes, GROWN_MIB << 20);
        assert_eq!(node.entries("local/work"), 0);
    }
}

#[test]
fn a_disk_is_made_while_works_on_images_have_all_four_places() {
    let node = Node::new();
    node.describe_a_machine();
    let image = image("debian");
    let published = node.converted(&image);
    node.publish(Id::generate(), published).unwrap();
    for _ in 0..4 {
        node.fetch(Id::generate(), &image).unwrap();
    }
    assert_eq!(key(node.fetch(Id::generate(), &image)), BUSY);
    let jobs = WithQemuImg(node.jobs.clone());
    node.disk_of(&jobs, Id::generate(), &image.digest())
        .unwrap();
    let disk = format!("local/machines/{MACHINE}/{MACHINE}/{DISK}.qcow2");
    assert!(node.site.path(&disk).exists());
    assert_eq!(node.entries("local/work"), 4);
}

#[test]
fn drafts_of_disks_and_works_on_images_lie_side_by_side_and_neither_cleaning_takes_the_other() {
    let node = Node::new();
    node.describe_a_machine();
    let image = image("debian");
    let published = node.converted(&image);
    node.publish(Id::generate(), published).unwrap();
    let draft = Id::generate();
    let making = || node.disk_of(&node.jobs, draft, &image.digest());
    assert_eq!(key(making()), BUSY);
    let drafted = node.files_of(draft);
    assert!(drafted.keys().eq(["disk.qcow2", "origin.json"]));

    let [cancelled, refused, old, unreadable] =
        [(); 4].map(|()| node.ready_for("image-digest", &image));
    assert_eq!(key(node.fetch(Id::generate(), &image)), BUSY);
    assert_eq!(key(making()), BUSY);
    for number in [cancelled, draft] {
        node.cancel(Id::generate(), number).unwrap();
    }
    node.step("image-digest", refused).unwrap();
    let digest = job_id(refused, "image-digest");
    node.jobs.finish(&digest, JobPhase::Failed);
    assert_eq!(key(node.step("image-inspect", refused)), IMAGE_INTERRUPTED);
    fs::write(node.record(unreadable), "{").unwrap();
    node.cancel(Id::generate(), unreadable).unwrap();
    node.aged(old);
    let going = Id::generate();
    node.fetch(going, &image).unwrap();
    assert_eq!(node.entries("local/work"), 2);
    assert_eq!(node.files_of(draft), drafted);
    assert_eq!(key(making()), BUSY);

    let fetched = node.files_of(going);
    let job = job_id(draft, "disk");
    let thrown = || node.run(DISK_TRASH, about_the_machine());
    assert_eq!(key(thrown()), BUSY);
    node.jobs.finish(&job, JobPhase::Cancelled);
    thrown().unwrap();
    node.run(MACHINE_FORGET, about_the_machine()).unwrap();
    assert_eq!(node.entries("local/work"), 1);
    assert_eq!(node.files_of(going), fetched);
    let phase = node.state(going).job.unwrap().phase;
    assert_eq!(phase, JobPhase::Running);
}
