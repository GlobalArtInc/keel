use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::Map;
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel::types::ErrorCode;
use keel_containers_servers::api::{Cause, Fault, FaultKind, Seen, Site};
use keel_host::api::{Host, SystemInfo, Ticks};

use crate::clean::{self, INNER, Losses, MOST, Sieve};
use crate::ops;
use crate::reach::{Fate, NO_ANSWER, fate_of};
use crate::wire::{
    Addresses, Container, EngineInfo, Image, Listing, Network, Problem, Sample, Told, Usage, Volume,
};

const ENGINES: [&str; 2] = ["docker", "podman"];
const SAMPLES_AT_ONCE: usize = 256;
const BROKEN_TOLD: usize = 10;
const MOST_LOAD: f32 = 10_000_000.0;
const MACHINE: &str = "host.system.info";
const OUTDATED: &str = "host.error.outdated";
const BAD_ANSWER: &str = "containers.server.error.answer";
const NO_SECTION: &str = "containers.server.error.policy";

pub(crate) struct Reading {
    pub(crate) engine: EngineInfo,
    pub(crate) listing: Listing,
    pub(crate) images: Option<Vec<Image>>,
    pub(crate) volumes: Option<Vec<Volume>>,
    pub(crate) networks: Option<Vec<Network>>,
    pub(crate) usage: Option<Usage>,
    pub(crate) problems: Option<Vec<Problem>>,
    pub(crate) load: HashMap<String, Load>,
    pub(crate) seen: Seen,
    pub(crate) losses: Losses,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Load {
    pub(crate) cpu: Option<f32>,
    pub(crate) memory: Option<i64>,
    pub(crate) limit: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Former {
    samples: BTreeMap<String, Sample>,
    ticks: Option<Ticks>,
    problems: Vec<Told>,
}

impl Former {
    fn follow(
        &mut self,
        running: &[&str],
        samples: BTreeMap<String, Sample>,
        ticks: Option<Ticks>,
    ) {
        let running: HashSet<&str> = running.iter().copied().collect();
        self.samples.retain(|id, _| running.contains(id.as_str()));
        self.samples.extend(samples);
        self.ticks = ticks.or(self.ticks);
    }
}

pub(crate) struct Basis<'a> {
    engine: EngineInfo,
    listing: Listing,
    sieve: Sieve<'a>,
}

pub(crate) async fn begin<'a>(
    host: &Host<'_>,
    former: &mut Former,
    texts: &'a dyn Texts,
) -> std::result::Result<Basis<'a>, Fault> {
    let mut sieve = Sieve::new(texts);
    let mut engine: EngineInfo = ask(host, ops::ENGINE_INFO, json!({}))
        .await
        .map_err(|error| fault(&error, texts))?;
    if !ENGINES.contains(&engine.kind.as_str()) {
        return Err(plain(FaultKind::Broken, BAD_ANSWER));
    }
    sieve.engine(&mut engine);
    if former.problems != engine.problems {
        for problem in &engine.problems {
            let params = Value::Object(problem.params.clone());
            tracing::warn!(key = problem.key, %params, "the engine of containers has a problem");
        }
        former.problems.clone_from(&engine.problems);
    }
    let mut listing: Listing = ask(host, ops::LIST, json!({}))
        .await
        .map_err(|error| fault(&error, texts))?;
    sieve.listing(&mut listing);
    for broken in listing.broken.iter().take(BROKEN_TOLD) {
        tracing::warn!(
            file = broken.file,
            reason = broken.reason,
            "a record of a container is not read"
        );
    }
    let untold = listing.broken.len().saturating_sub(BROKEN_TOLD);
    if untold > 0 {
        tracing::warn!(count = untold, "more records of containers are not read");
    }
    Ok(Basis {
        engine,
        listing,
        sieve,
    })
}

impl Basis<'_> {
    pub(crate) async fn complete(
        self,
        host: &Host<'_>,
        former: &mut Former,
        server: &str,
        until: Instant,
    ) -> Reading {
        let Self {
            engine,
            listing,
            mut sieve,
        } = self;
        let mut rest = Rest {
            host,
            until,
            is_lost: false,
            late: BTreeSet::new(),
        };
        let machine = rest.machine().await;
        let addresses: Option<Addresses> = rest.ask(ops::ADDRESSES, json!({})).await;
        let mut problems: Option<Vec<Problem>> = rest.ask(ops::PROBLEMS, json!({})).await;
        let mut networks: Option<Vec<Network>> = rest.ask(ops::NETWORK_LIST, json!({})).await;
        let mut volumes: Option<Vec<Volume>> = rest.ask(ops::VOLUME_LIST, json!({})).await;
        let mut images: Option<Vec<Image>> = rest.ask(ops::IMAGE_LIST, json!({})).await;
        let running = running_in(&listing.containers);
        let samples = rest.samples(&running).await;
        let mut usage: Option<Usage> = rest.ask(ops::USAGE, json!({})).await;
        if !rest.late.is_empty() {
            tracing::warn!(
                server,
                late = ?rest.late,
                "the time for a server ran out before these parts were read; their former rows stay"
            );
        }
        images.iter_mut().for_each(|found| sieve.images(found));
        volumes.iter_mut().for_each(|found| sieve.volumes(found));
        networks.iter_mut().for_each(|found| sieve.networks(found));
        usage.iter_mut().for_each(|found| sieve.usage(found));
        problems.iter_mut().for_each(|found| sieve.problems(found));
        let load = samples
            .iter()
            .map(|(id, sample)| (id.clone(), load_of(former.samples.get(id), sample)))
            .collect();
        let seen = seen(
            &engine,
            &listing,
            usage.as_ref(),
            machine.as_ref(),
            former.ticks.as_ref(),
            problems.as_deref(),
            addresses.as_ref(),
        );
        former.follow(&running, samples, machine.and_then(|machine| machine.ticks));
        Reading {
            engine,
            listing,
            images,
            volumes,
            networks,
            usage,
            problems,
            load,
            seen,
            losses: sieve.losses(),
        }
    }
}

pub(crate) async fn ask<R: DeserializeOwned>(host: &Host<'_>, op: &str, args: Value) -> Result<R> {
    host.op(op, &args).await
}

struct Rest<'a> {
    host: &'a Host<'a>,
    until: Instant,
    is_lost: bool,
    late: BTreeSet<&'static str>,
}

impl Rest<'_> {
    async fn ask<R: DeserializeOwned>(&mut self, op: &'static str, args: Value) -> Option<R> {
        let host = self.host;
        self.in_time(op, ask(host, op, args)).await
    }

    async fn machine(&mut self) -> Option<SystemInfo> {
        let host = self.host;
        self.in_time(MACHINE, host.system_info()).await
    }

    async fn in_time<R>(
        &mut self,
        op: &'static str,
        answer: impl Future<Output = Result<R>>,
    ) -> Option<R> {
        if self.is_lost {
            return None;
        }
        if self.late.is_empty()
            && let Ok(answer) = timeout_at(self.until, answer).await
        {
            return self.kept(op, answer);
        }
        self.late.insert(op);
        None
    }

    async fn samples(&mut self, running: &[&str]) -> BTreeMap<String, Sample> {
        let mut samples = BTreeMap::new();
        for ids in running.chunks(SAMPLES_AT_ONCE) {
            let answer: Option<BTreeMap<String, Sample>> =
                self.ask(ops::SAMPLES, json!({ "ids": ids })).await;
            samples.extend(asked_for(answer.unwrap_or_default(), ids));
        }
        samples
    }

    fn kept<R>(&mut self, op: &str, answer: Result<R>) -> Option<R> {
        answer
            .inspect_err(|error| {
                self.is_lost |= error.code() == ErrorCode::Unavailable && error.key() != OUTDATED;
                tracing::warn!(
                    op,
                    error = %error,
                    "a part of the containers was not read; the former rows stay"
                );
            })
            .ok()
    }
}

fn running_in(containers: &[Container]) -> Vec<&str> {
    containers
        .iter()
        .filter(|one| one.running && !one.is_previous)
        .map(|one| one.id.as_str())
        .collect()
}

fn asked_for(
    mut samples: BTreeMap<String, Sample>,
    ids: &[&str],
) -> impl Iterator<Item = (String, Sample)> {
    ids.iter().filter_map(move |id| samples.remove_entry(*id))
}

pub(crate) fn fault(error: &KeelError, texts: &dyn Texts) -> Fault {
    let Some(mut told) = Told::by_the_agent(error) else {
        return match error.key() {
            "host.error.policy" => plain(FaultKind::NoPolicy, NO_SECTION),
            _ if error.code() == ErrorCode::Unavailable || fate_of(error) == Fate::Unsent => {
                no_answer()
            }
            _ => plain(FaultKind::Broken, BAD_ANSWER),
        };
    };
    clean::weighed(&mut told.key, &mut told.params, texts);
    let kind = match told.key.as_str() {
        "containers.failed.no_engine" => FaultKind::NoEngine,
        "containers.failed.two_engines"
        | "containers.failed.other_engine"
        | "containers.failed.engine_old"
        | "containers.failed.no_site_users"
        | "containers.failed.policy" => FaultKind::Misconfigured,
        _ => FaultKind::Broken,
    };
    Fault {
        kind,
        key: told.key,
        params: told.params,
    }
}

pub(crate) fn no_answer() -> Fault {
    plain(FaultKind::Silent, NO_ANSWER)
}

fn plain(kind: FaultKind, key: &str) -> Fault {
    Fault {
        kind,
        key: key.to_owned(),
        params: Map::new(),
    }
}

fn load_of(former: Option<&Sample>, sample: &Sample) -> Load {
    Load {
        cpu: former.and_then(|former| {
            let busy = sample.cpu_total.checked_sub(former.cpu_total)?;
            let whole = sample.cpu_system.checked_sub(former.cpu_system)?;
            (whole > 0)
                .then(|| (busy as f64 / whole as f64 * sample.online_cpus as f64 * 100.0) as f32)
                .map(|load| load.min(MOST_LOAD))
        }),
        memory: Some(whole(
            sample
                .memory_usage
                .saturating_sub(sample.memory_inactive_file),
        )),
        limit: (sample.memory_limit > 0).then(|| whole(sample.memory_limit)),
    }
}

fn seen(
    engine: &EngineInfo,
    listing: &Listing,
    usage: Option<&Usage>,
    machine: Option<&SystemInfo>,
    former: Option<&Ticks>,
    problems: Option<&[Problem]>,
    addresses: Option<&Addresses>,
) -> Seen {
    let counted = |running: bool| {
        let found = listing
            .containers
            .iter()
            .filter(|one| !one.is_previous && (one.running || !running))
            .count();
        i32::try_from(found).unwrap_or(i32::MAX)
    };
    let memory = machine.and_then(|machine| machine.memory);
    let disk = machine.and_then(|machine| {
        machine
            .disks
            .iter()
            .filter(|disk| is_inside(&engine.root_dir, &disk.mount))
            .max_by_key(|disk| disk.mount.len())
    });
    Seen {
        engine: engine.kind.clone(),
        engine_version: engine.version.clone(),
        shared_ids: engine.shares_ids && !engine.accepts_shared_ids,
        cores: machine
            .and_then(|machine| machine.cpu.cores)
            .and_then(|cores| i32::try_from(cores).ok()),
        cpu: machine
            .and_then(|machine| machine.ticks)
            .zip(former)
            .and_then(|(now, former)| {
                let busy = now.busy.checked_sub(former.busy)?;
                let total = now.total.checked_sub(former.total)?;
                (total > 0 && busy <= total).then(|| (busy as f64 * 100.0 / total as f64) as f32)
            }),
        memory_total: memory.map(|memory| whole(memory.total)),
        memory_used: memory.map(|memory| whole(memory.used)),
        disk_total: disk.map(|disk| whole(disk.total)),
        disk_used: disk.map(|disk| whole(disk.used)),
        images_size: usage.map(|usage| usage.layers),
        containers_total: counted(false),
        containers_running: counted(true),
        problems: problems.map(|problems| of_the_server(&engine.problems, problems)),
        site: addresses.map(|addresses| Site {
            address: addresses.site,
            panel_known: addresses.panel_known,
        }),
    }
}

fn of_the_server(engine: &[Told], service: &[Problem]) -> Vec<Cause> {
    let service = service
        .iter()
        .filter(|problem| problem.container.is_none())
        .map(|problem| &problem.failure);
    let mut met = HashSet::new();
    engine
        .iter()
        .chain(service)
        .filter(|told| met.insert((&told.key, &told.params)))
        .take(INNER)
        .map(|told| Cause {
            key: told.key.clone(),
            params: told.params.clone(),
        })
        .collect()
}

fn is_inside(path: &str, mount: &str) -> bool {
    let mount = mount.trim_end_matches('/');
    path.strip_prefix(mount)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn whole(bytes: u64) -> i64 {
    i64::try_from(bytes).map_or(MOST, |bytes| bytes.min(MOST))
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::time::Duration;

    use keel::sdk::serde_json;
    use keel_containers_agent::{ContainerView, Listed, PortView, RecordView, Want};
    use keel_containers_rules::kind::Kind;
    use keel_containers_rules::names::{AdoptedName, Digest, ImageRef};
    use keel_host::api::{HostExecutor, Origin};

    use super::*;

    const MOST_FOR_ONE_ANSWER: usize = 3 * 1024 * 1024;

    fn ordinary(number: u16) -> ContainerView {
        let name = format!("shop-production-backend-{number:03}");
        let image = format!("registry.example.com/shop/production/backend-{number:03}:1.24.3");
        let labels = [
            ("com.docker.compose.project", "shop-production"),
            ("com.docker.compose.service", "backend"),
            ("org.opencontainers.image.created", "2026-01-02T03:04:05Z"),
            (
                "org.opencontainers.image.description",
                "The backend of the shop with its queue and its scheduled jobs",
            ),
            (
                "org.opencontainers.image.revision",
                "0123456789abcdef0123456789abcdef01234567",
            ),
            (
                "org.opencontainers.image.source",
                "https://git.example.com/shop/production/backend",
            ),
            ("org.opencontainers.image.title", "backend"),
            ("org.opencontainers.image.version", "1.24.3"),
        ];
        ContainerView {
            id: format!("{number:064x}"),
            name: name.clone(),
            kind: Kind::Own,
            reasons: Vec::new(),
            shares_ids: false,
            drifted: false,
            is_previous: false,
            status: "running".to_owned(),
            running: true,
            health: Some("healthy".to_owned()),
            exit_code: 0,
            created: "2026-01-02T03:04:05.123456789Z".to_owned(),
            started_at: "2026-01-02T03:04:06.123456789Z".to_owned(),
            finished_at: "0001-01-01T00:00:00Z".to_owned(),
            restarts: 0,
            image: image.clone(),
            labels: labels
                .map(|(label, value)| (label.to_owned(), value.to_owned()))
                .into(),
            volumes: vec![format!("{name}-data"), format!("{name}-cache")],
            networks: vec!["shop-production_default".to_owned()],
            ports: (0..5)
                .map(|port| PortView {
                    address: "192.168.100.100".to_owned(),
                    server_port: 20_000 + number * 5 + port,
                    container_port: format!("{}/tcp", 8080 + port),
                })
                .collect(),
            record: Some(RecordView {
                number: serde_json::from_value(json!(number)).expect("a number"),
                stack: AdoptedName::new("shop-production").ok(),
                service: AdoptedName::new("backend").ok(),
                name,
                want: Want::Running,
                reference: ImageRef::new(image).expect("an image"),
                image: Digest::new(format!("sha256:{number:064x}")).expect("a digest"),
                has_previous: true,
                operation: None,
            }),
        }
    }

    struct Mute;

    impl Texts for Mute {
        fn text(&self, _: &str, _: &str, _: &Value) -> Option<String> {
            None
        }
    }

    struct Slow;

    #[async_trait]
    impl HostExecutor for Slow {
        async fn execute(&self, _: &Origin, op: &str, args: Value) -> Result<Value> {
            Ok(match op {
                ops::ENGINE_INFO => json!({
                    "kind": "docker", "version": "29.1.3", "root_dir": "/var/lib/docker",
                    "shares_ids": true, "accepts_shared_ids": true,
                }),
                ops::LIST => json!({ "containers": [ordinary(1)], "missing": [], "broken": [] }),
                ops::ADDRESSES => json!({ "addresses": [] }),
                ops::SAMPLES => {
                    let id = args["ids"][0].as_str().expect("a container");
                    json!({ id: {
                        "cpu_total": 1, "cpu_system": 10, "online_cpus": 2, "memory_usage": 9,
                        "memory_inactive_file": 0, "memory_limit": 0,
                    } })
                }
                ops::USAGE => pending().await,
                MACHINE => json!({ "cpu": { "cores": 4 } }),
                _ => json!([]),
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_that_is_late_is_left_out_and_everything_else_is_taken() {
        let executor: &dyn HostExecutor = &Slow;
        let host = executor.on(Origin::installation("containers", "r"));
        let mut former = Former::default();
        let started = Instant::now();
        let until = started + Duration::from_secs(40);
        let basis = begin(&host, &mut former, &Mute).await.ok();
        let basis = basis.expect("the engine and the containers");
        let reading = basis.complete(&host, &mut former, "s", until).await;
        assert_eq!(started.elapsed().as_secs(), 40);
        assert!(reading.usage.is_none() && reading.seen.images_size.is_none());
        assert!(reading.images.is_some() && reading.volumes.is_some());
        assert!(reading.networks.is_some() && reading.problems.is_some());
        assert_eq!((reading.load.len(), reading.seen.cores), (1, Some(4)));
        assert!(reading.seen.site.is_some());
    }

    #[test]
    fn five_hundred_ordinary_containers_fit_into_one_answer_of_a_server() {
        let listed = Listed {
            containers: (1..=500).map(ordinary).collect(),
            missing: Vec::new(),
            broken: Vec::new(),
        };
        let size = serde_json::to_vec(&listed).expect("the listing").len();
        assert!(size < MOST_FOR_ONE_ANSWER, "{size} bytes");
    }

    #[test]
    fn the_load_is_counted_between_two_samples_and_without_the_file_cache() {
        let sample = |cpu_total, cpu_system| Sample {
            cpu_total,
            cpu_system,
            online_cpus: 4,
            memory_usage: 500,
            memory_inactive_file: 100,
            memory_limit: 0,
        };
        let first = load_of(None, &sample(100, 1000));
        assert_eq!(
            (first.cpu, first.memory, first.limit),
            (None, Some(400), None)
        );
        let second = load_of(Some(&sample(100, 1000)), &sample(150, 1400));
        assert_eq!(second.cpu, Some(50.0));
        let answer = ["a", "b"].map(|id| (id.to_owned(), sample(1, 1)));
        let kept = asked_for(BTreeMap::from(answer), &["b", "c"]);
        assert_eq!(kept.map(|(id, _)| id).collect::<Vec<_>>(), ["b"]);
        assert_eq!(
            load_of(Some(&sample(200, 1000)), &sample(1, 2000)).cpu,
            None
        );
    }

    #[test]
    fn a_missed_sample_leaves_the_former_one_while_its_container_runs() {
        let samples = |of: &[(&str, u64)]| -> BTreeMap<String, Sample> {
            let samples = of.iter().map(|(id, cpu_total)| {
                let sample = Sample {
                    cpu_total: *cpu_total,
                    cpu_system: 1,
                    online_cpus: 1,
                    memory_usage: 0,
                    memory_inactive_file: 0,
                    memory_limit: 0,
                };
                ((*id).to_owned(), sample)
            });
            samples.collect()
        };
        let ticks = Some(Ticks { busy: 1, total: 2 });
        let mut former = Former::default();
        former.follow(
            &["a", "b", "gone"],
            samples(&[("a", 1), ("b", 1), ("gone", 1)]),
            ticks,
        );
        former.follow(&["a", "b"], samples(&[("a", 2)]), None);
        let kept = former.samples.iter();
        let kept: Vec<(&str, u64)> = kept.map(|(id, one)| (id.as_str(), one.cpu_total)).collect();
        assert_eq!(kept, [("a", 2), ("b", 1)]);
        assert_eq!(former.ticks, ticks);
    }

    #[test]
    fn a_problem_of_the_server_is_told_once_in_the_order_it_was_met() {
        let told = |params: Value| Told {
            params: params.as_object().expect("the parameters").clone(),
            ..Told::plain("containers.failed.policy")
        };
        let of = |container, params| Problem {
            container,
            failure: told(params),
        };
        let engine = [told(json!({ "a": 2, "b": 1 })), told(json!({ "a": 1 }))];
        let mut service = vec![
            of(None, json!({ "b": 1, "a": 2 })),
            of(Some(1), json!({ "a": 3 })),
            of(None, json!({ "a": "1" })),
            of(None, json!({ "a": 1 })),
        ];
        let params = |causes: Vec<Cause>| -> Vec<Value> {
            let params = causes.into_iter().map(|cause| cause.params);
            params.map(Value::Object).collect()
        };
        assert_eq!(
            params(of_the_server(&engine, &service)),
            [
                json!({ "a": 2, "b": 1 }),
                json!({ "a": 1 }),
                json!({ "a": "1" })
            ]
        );
        service.extend((0..INNER).map(|number| of(None, json!({ "n": number }))));
        let causes = params(of_the_server(&engine, &service));
        assert_eq!(causes.len(), INNER);
        assert_eq!(causes[INNER - 1], json!({ "n": INNER - 4 }));
    }

    #[test]
    fn a_load_no_server_can_have_is_held_at_what_the_panel_can_add_up() {
        let sample = |cpu_total, cpu_system| Sample {
            cpu_total,
            cpu_system,
            online_cpus: u64::MAX,
            memory_usage: u64::MAX,
            memory_inactive_file: 0,
            memory_limit: u64::MAX,
        };
        let load = load_of(Some(&sample(0, 0)), &sample(u64::MAX, 1));
        assert_eq!(
            (load.cpu, load.memory, load.limit),
            (Some(MOST_LOAD), Some(MOST), Some(MOST))
        );
    }

    #[test]
    fn the_folder_of_the_engine_belongs_to_the_longest_mount_by_whole_segments() {
        assert!(is_inside("/var/lib/docker", "/"));
        assert!(is_inside("/var/lib/docker", "/var/lib"));
        assert!(is_inside("/var/lib/docker", "/var/lib/docker"));
        assert!(!is_inside("/var/lib/docker", "/var/li"));
    }
}
