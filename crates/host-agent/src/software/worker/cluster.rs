use std::path::Path;
use std::thread;
use std::time::Duration;

use super::{Run, unit_file};
use crate::accounts::Accounts;
use crate::ops::silence;
use crate::policy::tool;
use crate::postgres::{
    Cluster, NAME, OWNER, SERVICE, Start, State, TMPFILES, VERSION, foreign, loose,
};
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, Failure};
use crate::software::apt::Action;
use crate::software::{FAILED, INACTIVE, standing};

const ANSWER_ROUNDS: u32 = 30;
const ANSWER_PAUSE: Duration = Duration::from_secs(1);

impl Run<'_> {
    pub(super) fn check_cluster(&self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        match self.job.action {
            Action::Install => cluster.port_for(self.job.port).map(drop),
            Action::Remove => match cluster.state()? {
                State::Foreign(reason) => Err(foreign(&reason)),
                State::Loose => Err(loose()),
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
        let state = cluster.state()?;
        if let State::Foreign(reason) = &state {
            return Err(foreign(reason));
        }
        let group = self.cluster_account(&cluster)?;
        match state {
            State::Ours => {}
            State::Loose => self.quiet_cluster(&cluster)?,
            _ => self.clear_cluster(&cluster)?,
        }
        cluster.write_unit_files()?;
        let tools = self.policy.tools();
        self.succeed(
            &tools.systemd_tmpfiles,
            &["--create", TMPFILES],
            tool::SYSTEMD_TMPFILES,
        )?;
        cluster.guarded()?;
        cluster.reload_units()?;
        if state == State::Ours {
            self.log.say(&format!(
                "the PostgreSQL server {VERSION}/{NAME} is already there and keeps its data"
            ));
        } else {
            let port = cluster.port_for(self.job.port)?;
            if state == State::Loose {
                self.log.say(&format!(
                    "the configuration of the PostgreSQL server {VERSION}/{NAME} did not belong to root and is written anew, its data stays"
                ));
                self.log.say(
                    "its settings are those PostgreSQL starts with: the time zone is GMT, ssl is off, the limits of connections and memory are the built-in ones; set your own again",
                );
                cluster.rewrite(port)?;
            } else {
                self.succeed(
                    &tools.pg_createcluster,
                    &cluster.creation(port),
                    tool::PG_CREATECLUSTER,
                )?;
            }
        }
        cluster.write_access()?;
        cluster.write_settings()?;
        cluster.hand_over(group)?;
        if state == State::Ours && cluster.running()? {
            self.control("reload", SERVICE)?;
        }
        Ok(())
    }

    fn remove_cluster(&mut self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        match cluster.state()? {
            State::Foreign(reason) => return Err(foreign(&reason)),
            State::Loose => return Err(loose()),
            State::Ours => {
                cluster.empty()?;
                let quiet = self.quiet_cluster(&cluster);
                if let Err(failure) = quiet.and_then(|()| cluster.disposable()) {
                    return Err(self.started_again(failure));
                }
            }
            State::Absent | State::Unfinished => {}
        }
        self.clear_cluster(&cluster)?;
        cluster.remove_unit_files()?;
        cluster.reload_units()?;
        cluster.forget(&self.store)
    }

    fn started_again(&mut self, mut failure: Failure) -> Failure {
        if let Err(stays) = self.control("start", SERVICE) {
            failure.detail = format!(
                "{}; {SERVICE} was stopped for it and did not start again: {}",
                failure.detail, stays.detail
            );
        }
        failure
    }

    fn clear_cluster(&mut self, cluster: &Cluster<'_>) -> Result<(), Failure> {
        self.quiet_cluster(cluster)?;
        cluster.disposable()?;
        cluster.hold_down()?;
        cluster.begin(&self.store)?;
        cluster.erase()?;
        cluster.gone()
    }

    fn quiet_cluster(&mut self, cluster: &Cluster<'_>) -> Result<(), Failure> {
        self.stop_cluster(cluster)?;
        let Some(user) = Accounts::new(self.policy).user(OWNER)? else {
            return Ok(());
        };
        cluster.account_fits(&user)?;
        silence(self.policy, &cluster.proc_root(), user.uid, OWNER)
    }

    fn stop_cluster(&mut self, cluster: &Cluster<'_>) -> Result<(), Failure> {
        let state = standing(self.policy, &unit_file(SERVICE))?.state;
        if [INACTIVE, FAILED].contains(&state.as_str()) {
            return Ok(());
        }
        if !cluster.sealed()? {
            cluster.stop_without_scripts()?;
        }
        self.control("stop", SERVICE)
    }

    fn cluster_account(&mut self, cluster: &Cluster<'_>) -> Result<u32, Failure> {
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
        let (Some(user), Some(group)) = (accounts.user(OWNER)?, accounts.group(OWNER)?) else {
            return Err(Failure::new(
                ERROR_EXEC_FAILED,
                format!("{OWNER} is not a user and a group of this host after it was added"),
            ));
        };
        cluster.account_fits(&user)?;
        Ok(group.gid)
    }

    pub(super) fn start_cluster(&mut self) -> Result<(), Failure> {
        let cluster = Cluster::new(self.policy);
        let unfinished = cluster.unfinished(&self.store)?;
        if !unfinished && cluster.start_mode()? == Some(Start::Disabled) {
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
                        "{SERVICE} does not answer on its socket, {} says why: {}",
                        cluster.log().display(),
                        failure.detail
                    ),
                ));
            }
            rounds -= 1;
            thread::sleep(ANSWER_PAUSE);
        }
        cluster.close(port)?;
        if unfinished {
            cluster.set_start(Start::Auto)?;
            cluster.finish(&self.store)?;
        }
        Ok(())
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
