use keel_sdk::prelude::*;
use keel_sdk::{ProgramOffer, ProgramPresence, ProgramSetup, TaskHandle};

use super::{
    Host, HostExecutor, Origin, Patience, Software, SoftwareAction, SoftwarePhase,
    SoftwarePresence, follow_software,
};
use crate::frame::{ERROR_BUSY, ERROR_NOT_FOUND, failure};

const ORIGIN: &str = "host";

pub(crate) struct Setup {
    host: Arc<dyn HostExecutor>,
}

impl Setup {
    pub(crate) fn new(host: Arc<dyn HostExecutor>) -> Self {
        Self { host }
    }

    fn on(&self, call: &Call<()>) -> Host<'_> {
        let origin = Origin::new(ORIGIN, call.principal(), call.request_id());
        self.host.on(origin)
    }
}

async fn installing(
    software: &Software<'_>,
    job: Option<String>,
    program: &str,
) -> Result<Option<String>> {
    let Some(job) = job else {
        return Ok(None);
    };
    let progress = software.progress(&job, 0).await?;
    let same = progress.program == program
        && progress.action == SoftwareAction::Install
        && progress.state == SoftwarePhase::Running;
    Ok(same.then_some(job))
}

async fn already_installing(software: &Software<'_>, program: &str) -> Result<Option<String>> {
    let mut patience = Patience::default();
    loop {
        let found = match software.list().await {
            Ok(list) => installing(software, list.job, program).await,
            Err(error) => Err(error),
        };
        match found {
            Err(error) if Patience::covers_a_read(&error) => patience.wait(error).await?,
            found => return found,
        }
    }
}

#[async_trait]
impl ProgramSetup for Setup {
    async fn preview(&self, call: &Call<()>, program: &str) -> Result<ProgramOffer> {
        self.on(call).software().preview(program).await
    }

    async fn start(&self, call: &Call<()>, program: &str) -> Result<String> {
        let host = self.on(call);
        let software = host.software();
        match software.install(program, &[]).await {
            Err(busy) if busy.key() == ERROR_BUSY => {
                already_installing(&software, program).await?.ok_or(busy)
            }
            started => started,
        }
    }

    async fn follow(&self, call: &Call<()>, task: &TaskHandle, job: &str) -> Result<()> {
        follow_software(task, &self.on(call), job).await
    }

    async fn presence(&self, call: &Call<()>, program: &str) -> Result<ProgramPresence> {
        let host = self.on(call);
        let software = host.software();
        let list = software.list().await?;
        let Some(found) = list.programs.iter().find(|known| known.id == program) else {
            let detail = format!("the agent lists no program {program}");
            return Err(failure(ERROR_NOT_FOUND, detail));
        };
        let state = match found.state {
            SoftwarePresence::Installed => ProgramPresence::Installed,
            SoftwarePresence::Partial => ProgramPresence::Partial,
            SoftwarePresence::Foreign => ProgramPresence::Foreign,
            SoftwarePresence::Absent => ProgramPresence::Absent,
        };
        if state == ProgramPresence::Installed
            && installing(&software, list.job, program).await?.is_some()
        {
            return Ok(ProgramPresence::Partial);
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::path::PathBuf;
    use std::sync::Mutex;

    use keel_sdk::ProgramPolicy;
    use keel_sdk::runtime::CallBuilder;
    use keel_sdk::sea_orm::DatabaseConnection;
    use keel_sdk::system::TaskSink;
    use keel_sdk::types::{DownloadFile, ErrorCode, Scope, Via};

    use super::*;
    use crate::frame::{ERROR_EXEC_FAILED, ERROR_UNREACHABLE};

    const JOB: &str = "00676c0f2a1b2c3d";

    struct Agent {
        answers: Mutex<VecDeque<Result<Value>>>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl Agent {
        fn answering(answers: Vec<Result<Value>>) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(answers.into()),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn ops(&self) -> Vec<String> {
            let calls = self.calls.lock().unwrap();
            calls.iter().map(|(op, _)| op.clone()).collect()
        }
    }

    #[async_trait]
    impl HostExecutor for Agent {
        async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
            assert_eq!(origin.product, ORIGIN);
            self.calls.lock().unwrap().push((op.to_owned(), args));
            let answer = self.answers.lock().unwrap().pop_front();
            answer.expect("an answer is left for the call")
        }
    }

    #[derive(Default)]
    struct Sink {
        seen: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl TaskSink for Sink {
        fn id(&self) -> Id {
            Id::ROOT_ACCOUNT
        }

        async fn progress(&self, done: u64, total: Option<u64>, _: Option<&str>) -> Result<()> {
            let total = total.unwrap_or_default();
            self.seen.lock().unwrap().push(format!("{done}/{total}"));
            Ok(())
        }

        async fn log(&self, line: &str) -> Result<()> {
            self.seen.lock().unwrap().push(line.to_owned());
            Ok(())
        }

        async fn checkpoint(&self, _: Value) -> Result<()> {
            Ok(())
        }

        fn resume_from(&self) -> Option<Value> {
            None
        }

        fn stop(&self) -> Option<keel_sdk::TaskStop> {
            None
        }

        fn output_path(&self) -> PathBuf {
            PathBuf::new()
        }

        fn stored(&self, _: DownloadFile) {}
    }

    fn asking() -> Call<()> {
        let admin = Principal {
            id: Id::ROOT_ACCOUNT,
            login: "alice".to_owned(),
            level: Level::Admin,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".to_owned(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Internal,
            external_id: None,
            origin: None,
            lang: "en".to_owned(),
            grants: BTreeMap::new(),
        };
        CallBuilder::new(admin, "req-1")
            .read(DatabaseConnection::Disconnected)
            .call(())
    }

    fn refused(key: &str) -> Result<Value> {
        Err(failure(key, "words"))
    }

    fn listed(job: Option<&str>, state: &str) -> Result<Value> {
        Ok(json!({ "job": job, "programs": [{
            "id": "containers", "title": "Containers", "release": "5.4", "state": state,
            "version": null, "packages": [], "services": [], "installable": true,
            "removable": false, "allowed": true, "missing": null, "modules": [],
        }] }))
    }

    fn progress(program: &str, state: &str) -> Result<Value> {
        Ok(json!({
            "job": JOB, "action": "install", "program": program, "modules": [], "state": state,
            "started": 1_790_000_000, "elapsed": 4,
            "steps": [{ "step": "check", "state": "done" }],
            "waiting": null, "space": null, "error": null,
            "log": { "lines": ["one"], "next": 4, "more": false },
        }))
    }

    #[tokio::test]
    async fn a_preview_is_the_offer_of_the_agent_also_when_the_policy_denies_the_program() {
        let agent = Agent::answering(vec![Ok(json!({
            "program": "containers", "state": "absent", "allowed": false,
            "missing": { "key": "software.deny", "add": [], "remove": ["containers"] },
            "system": { "id": "debian", "version": "13", "fits": true },
            "packages": [], "download": null, "disk": null, "facts": null, "refusal": null,
        }))]);
        let offer = Setup::new(agent.clone())
            .preview(&asking(), "containers")
            .await
            .unwrap();
        assert_eq!(offer.state, ProgramPresence::Absent);
        let denied = ProgramPolicy {
            key: "software.deny".to_owned(),
            add: Vec::new(),
            remove: vec!["containers".to_owned()],
        };
        assert_eq!(offer.missing, Some(denied));
        assert_eq!(
            *agent.calls.lock().unwrap(),
            [(
                "host.software.preview".to_owned(),
                json!({ "program": "containers" })
            )]
        );
    }

    #[tokio::test]
    async fn a_start_answers_the_running_job_of_the_same_program_and_busy_for_any_other() {
        let agent = Agent::answering(vec![
            Ok(json!({ "job": JOB })),
            refused(ERROR_BUSY),
            listed(Some(JOB), "partial"),
            progress("containers", "running"),
            refused(ERROR_BUSY),
            listed(Some(JOB), "absent"),
            progress("php", "running"),
            refused(ERROR_BUSY),
            listed(None, "absent"),
        ]);
        let setup = Setup::new(agent.clone());
        let call = asking();
        for _ in 0..2 {
            assert_eq!(setup.start(&call, "containers").await.unwrap(), JOB);
        }
        for _ in 0..2 {
            let busy = setup.start(&call, "containers").await.unwrap_err();
            assert_eq!(busy.key(), ERROR_BUSY);
        }
        assert_eq!(
            agent.ops()[..4],
            [
                "host.software.install",
                "host.software.install",
                "host.software.list",
                "host.software.progress",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_follow_writes_into_the_given_task_and_waits_out_a_minute_of_silence() {
        let mut answers: Vec<Result<Value>> = (0..59).map(|_| refused(ERROR_UNREACHABLE)).collect();
        answers.push(progress("containers", "done"));
        answers.push(refused(ERROR_NOT_FOUND));
        answers.extend((0..90).map(|_| refused(ERROR_UNREACHABLE)));
        let setup = Setup::new(Agent::answering(answers));
        let call = asking();
        let sink = Arc::new(Sink::default());
        let task = TaskHandle::new(sink.clone());
        setup.follow(&call, &task, JOB).await.unwrap();
        assert_eq!(*sink.seen.lock().unwrap(), ["one", "1/1"]);
        let unknown = setup.follow(&call, &task, JOB).await.unwrap_err();
        assert_eq!(unknown.code(), ErrorCode::NotFound);
        let silent = setup.follow(&call, &task, JOB).await.unwrap_err();
        assert_eq!(silent.key(), ERROR_UNREACHABLE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_cut_off_by_a_restart_of_the_agent_is_repeated_and_a_failed_job_is_not() {
        let mut failed = progress("containers", "failed").unwrap();
        failed["error"] = json!({ "key": ERROR_EXEC_FAILED, "detail": "of the job" });
        let mut answers = vec![
            refused(ERROR_BUSY),
            refused(ERROR_EXEC_FAILED),
            listed(Some(JOB), "partial"),
            refused(ERROR_EXEC_FAILED),
            refused(ERROR_UNREACHABLE),
            listed(Some(JOB), "partial"),
            progress("containers", "running"),
            refused(ERROR_EXEC_FAILED),
            refused(ERROR_UNREACHABLE),
            progress("containers", "done"),
            Ok(failed),
        ];
        answers.extend((0..61).map(|_| refused(ERROR_EXEC_FAILED)));
        let agent = Agent::answering(answers);
        let setup = Setup::new(agent.clone());
        let call = asking();
        let task = TaskHandle::new(Arc::new(Sink::default()));
        assert_eq!(setup.start(&call, "containers").await.unwrap(), JOB);
        setup.follow(&call, &task, JOB).await.unwrap();
        for detail in ["of the job", "words"] {
            let error = setup.follow(&call, &task, JOB).await.unwrap_err();
            assert_eq!(error.key(), ERROR_EXEC_FAILED);
            assert_eq!(error.params()["detail"], detail);
        }
        assert!(agent.answers.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_presence_is_read_from_the_list_and_a_running_installation_is_not_installed_yet() {
        let agent = Agent::answering(vec![
            listed(None, "installed"),
            listed(Some(JOB), "installed"),
            progress("containers", "running"),
            listed(Some(JOB), "installed"),
            progress("php", "running"),
            listed(None, "absent"),
            listed(None, "installed"),
        ]);
        let setup = Setup::new(agent);
        let call = asking();
        for expected in [
            ProgramPresence::Installed,
            ProgramPresence::Partial,
            ProgramPresence::Installed,
            ProgramPresence::Absent,
        ] {
            assert_eq!(setup.presence(&call, "containers").await.unwrap(), expected);
        }
        let unlisted = setup.presence(&call, "nginx").await.unwrap_err();
        assert_eq!(unlisted.code(), ErrorCode::NotFound);
    }
}
