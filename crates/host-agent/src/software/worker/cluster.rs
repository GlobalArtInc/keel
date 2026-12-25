use std::path::Path;
use std::thread;
use std::time::Duration;

use super::{Run, unit_file};
use crate::accounts::Accounts;
use crate::policy::tool;
use crate::postgres::{Cluster, NAME, OWNER, SERVICE, Start, State, TMPFILES, VERSION, foreign};
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};
use crate::software::apt::Action;
use crate::software::{FAILED, INACTIVE, standing};

const ANSWER_ROUNDS: u32 = 30;
const ANSWER_PAUSE: Duration = Duration::from_secs(1);
const SERVER_LOG: &str = "/var/log/postgresql/postgresql-17-clients.log";

impl Run<'_> {
    pub(super) fn check_cluster(&self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        match self.job.action {
            Action::Install => cluster.port_for(self.job.port).map(drop),
            Action::Remove => match cluster.state()? {
                State::Foreign(reason) => Err(foreign(&reason)),
                State::Ours => cluster.empty(),
                State::Absent | State::Unfinished => Ok(()),
            },
        }
    }

    pub(super) fn configure_cluster(&mut self) -> Result<(), Failure> {
        match self.job.action {
            Action::Install => self.create_cluster(),
            Action::Remove => self.remove_cluster(),
        }
    }

    fn create_cluster(&mut self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        let fresh = match cluster.state()? {
            State::Foreign(reason) => return Err(foreign(&reason)),
            State::Ours => false,
            State::Absent | State::Unfinished => true,
        };
        self.cluster_account(&cluster)?;
        if fresh {
            self.clear_cluster(&cluster)?;
        }
        cluster.write_unit_files()?;
        let tools = self.policy.tools();
        self.succeed(
            &tools.systemd_tmpfiles,
            &["--create", TMPFILES],
            tool::SYSTEMD_TMPFILES,
        )?;
        cluster.reload_units()?;
        if !fresh {
            self.log.say(&format!(
                "the PostgreSQL server {VERSION}/{NAME} is already there and keeps its data"
            ));
            return cluster.write_settings();
        }
        let port = cluster.port_for(self.job.port)?;
        self.succeed(
            &tools.pg_createcluster,
            &cluster.creation(port),
            tool::PG_CREATECLUSTER,
        )?;
        cluster.write_access()?;
        cluster.write_settings()?;
        cluster.finish(&self.store)
    }

    fn remove_cluster(&mut self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        match cluster.state()? {
            State::Foreign(reason) => return Err(foreign(&reason)),
            State::Ours => {
                cluster.empty()?;
                self.stop_cluster()?;
                if let Err(held) = cluster.disposable() {
                    self.control("start", SERVICE)?;
                    return Err(held);
                }
            }
            State::Absent | State::Unfinished => {}
        }
        self.clear_cluster(&cluster)?;
        cluster.remove_unit_files()?;
        cluster.reload_units()?;
        cluster.forget(&self.store)
    }

    fn clear_cluster(&mut self, cluster: &Cluster<'_>) -> Result<(), Failure> {
        self.stop_cluster()?;
        cluster.disposable()?;
        cluster.begin(&self.store)?;
        if cluster.seal()? {
            let tools = self.policy.tools();
            self.succeed(
                &tools.pg_dropcluster,
                &[VERSION, NAME],
                tool::PG_DROPCLUSTER,
            )?;
        }
        cluster.gone()
    }

    fn stop_cluster(&mut self) -> Result<(), Failure> {
        let state = standing(self.policy, &unit_file(SERVICE))?.state;
        if [INACTIVE, FAILED].contains(&state.as_str()) {
            return Ok(());
        }
        self.control("stop", SERVICE)
    }

    fn cluster_account(&mut self, cluster: &Cluster<'_>) -> Result<(), Failure> {
        let accounts = Accounts::new(self.policy);
        let tools = self.policy.tools();
        if accounts.group(OWNER)?.is_none() {
            self.succeed(&tools.groupadd, &["--system", OWNER], tool::GROUPADD)?;
        }
        if accounts.user(OWNER)?.is_none() {
            self.succeed(
                &tools.useradd,
                &[
                    "--system",
                    "--gid",
                    OWNER,
                    "--home-dir",
                    "/nonexistent",
                    "--no-create-home",
                    "--shell",
                    "/usr/sbin/nologin",
                    OWNER,
                ],
                tool::USERADD,
            )?;
        }
        let user = accounts.user(OWNER)?.ok_or_else(|| {
            Failure::new(
                ERROR_EXEC_FAILED,
                format!("{OWNER} is not a user of this host after it was added"),
            )
        })?;
        cluster.account_fits(&user)
    }

    pub(super) fn start_cluster(&mut self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        if cluster.start_mode()? == Some(Start::Disabled) {
            self.log
                .say(&format!("{SERVICE} is turned off and stays stopped"));
            return Ok(());
        }
        let port = cluster.port()?;
        self.forget_starts(SERVICE)?;
        self.control("start", SERVICE)?;
        let mut rounds = ANSWER_ROUNDS;
        while let Err(failure) = cluster.answers(port) {
            if rounds == 0 || failure.key != ERROR_EXEC_FAILED {
                return Err(Failure::new(
                    &failure.key,
                    format!(
                        "{SERVICE} does not answer on its socket, {SERVER_LOG} says why: {}",
                        failure.detail
                    ),
                ));
            }
            rounds -= 1;
            thread::sleep(ANSWER_PAUSE);
        }
        cluster.close(port)
    }

    fn succeed<S: AsRef<std::ffi::OsStr>>(
        &mut self,
        program: &Path,
        argv: &[S],
        name: &str,
    ) -> Result<(), Failure> {
        let output = self.attempt(program, argv, self.policy.timeout(name))?;
        process::checked(program, output).map(drop)
    }
}
