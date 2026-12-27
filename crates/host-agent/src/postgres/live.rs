use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Cluster, HBA, HOST, HOST_V6, LOGIN, OWN_CONF, OWNER, PSQL, access};
use crate::policy::Policy;
use crate::stub::write_tool;

const BINARIES: &str = "KEEL_TEST_POSTGRESQL_BIN";
const PASSWORD: &str = "known";

fn ran(program: &Path, args: &[&str], password: &str) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .env("PGPASSWORD", password)
        .output()
        .unwrap();
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

struct Stopped(PathBuf, String);

impl Drop for Stopped {
    fn drop(&mut self) {
        if let Err(error) = ran(&self.0, &[&self.1, "--mode=immediate", "stop"], "") {
            eprintln!("the test cluster was not stopped: {error}");
        }
    }
}

#[test]
#[ignore = "needs KEEL_TEST_POSTGRESQL_BIN, the user keel-panel-pg and sudo"]
fn a_live_cluster_lets_in_only_whom_the_files_of_the_agent_name() {
    let bin = PathBuf::from(std::env::var_os(BINARIES).unwrap());
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let root = dir.path().to_str().unwrap();
    write_tool(&dir.path().join("as"), "#!/bin/sh\nexec sudo \"$@\"\n");
    let policy = Policy::parse(&format!(
        "policy:\n  tools: {{ runuser: {root}/as, postgresql_bin: {}, postgresql_socket: {root} }}\n",
        bin.display()
    ))
    .unwrap();
    let cluster = Cluster::new(&policy);
    let address = TcpListener::bind((HOST, 0)).unwrap().local_addr().unwrap();
    let port = address.port();
    let data = format!("--pgdata={root}/data");
    let owner = format!("--username={OWNER}");
    ran(&bin.join("initdb"), &[&data, &owner], "").unwrap();
    let conf = dir.path().join("data");
    let base = format!("port = {port}\nunix_socket_directories = '{root}'\ninclude '{OWN_CONF}'\n");
    fs::write(conf.join("postgresql.conf"), base).unwrap();
    fs::write(conf.join(OWN_CONF), cluster.settings()).unwrap();
    fs::write(conf.join(HBA), access()).unwrap();
    let pg_ctl = bin.join("pg_ctl");
    let log = format!("--log={root}/log");
    let _stopped = Stopped(pg_ctl.clone(), data.clone());
    ran(&pg_ctl, &[&data, "--wait", &log, "start"], "").unwrap();
    for role in [LOGIN, "shop"] {
        let made = format!("CREATE ROLE {role} LOGIN PASSWORD '{PASSWORD}';\n");
        cluster.ask(port, &made).unwrap();
    }

    let rejected = Err("pg_hba.conf rejects connection");
    let unknown = Err("password authentication failed");
    for (host, user, password, answer) in [
        (root, LOGIN, PASSWORD, Ok(())),
        (HOST, LOGIN, PASSWORD, rejected),
        (HOST_V6, LOGIN, PASSWORD, rejected),
        (root, "shop", PASSWORD, Ok(())),
        (HOST, "shop", PASSWORD, Ok(())),
        (HOST_V6, "shop", PASSWORD, Ok(())),
        (root, "shop", "wrong", unknown),
        (HOST, "shop", "wrong", unknown),
        (root, OWNER, PASSWORD, Err("Peer authentication failed")),
        (HOST, OWNER, PASSWORD, unknown),
        (HOST_V6, OWNER, PASSWORD, unknown),
    ] {
        let required = answer.map_or("", |()| " require_auth=scram-sha-256");
        let session =
            format!("--dbname=host={host} port={port} user={user} dbname=postgres{required}");
        let asked = [
            "--no-psqlrc",
            "--no-password",
            "--command=SELECT 1",
            &session,
        ];
        let said = ran(&bin.join(PSQL), &asked, password);
        let fits = match (&said, answer) {
            (Ok(()), Ok(())) => true,
            (Err(said), Err(why)) => said.contains(why),
            _ => false,
        };
        assert!(fits, "{user} at {host}: {said:?}");
    }
}
