use std::fs::File;
use std::io::Read;

use serde_json::{Value, json};

use super::verifier::{SALT, verifier};
use super::{CLOSE, Cluster, HOST};
use crate::policy::Policy;
use crate::protocol::Failure;

pub(super) const LOGIN: &str = "keel";
const RANDOM: &str = "/dev/urandom";
const PASSWORD: usize = 32;
const HIDDEN: &str = "[hidden]";

pub(crate) fn login(policy: &Policy) -> Result<Value, Failure> {
    let cluster = Cluster::new(policy);
    cluster.ours()?;
    cluster.awake()?;
    cluster.guarded()?;
    let port = cluster.port()?;
    let password: String = random::<PASSWORD>()?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let verifier = verifier(&password, &random::<SALT>()?)?;
    cluster
        .ask(port, &statements(&verifier))
        .map_err(|failure| hidden(failure, &[&password, &verifier]))?;
    Ok(json!({
        "host": HOST,
        "port": port,
        "socket": cluster.run_dir().display().to_string(),
        "user": LOGIN,
        "password": password,
    }))
}

fn random<const LENGTH: usize>() -> Result<[u8; LENGTH], Failure> {
    let mut bytes = [0_u8; LENGTH];
    File::open(RANDOM)
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| Failure::io(RANDOM, &error))?;
    Ok(bytes)
}

fn statements(verifier: &str) -> String {
    format!(
        "SET log_statement = 'none';
SET log_min_duration_statement = -1;
SET log_min_error_statement = 'panic';
BEGIN;
DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = '{LOGIN}') THEN CREATE ROLE {LOGIN}; END IF; END $$;
ALTER ROLE {LOGIN} WITH LOGIN NOSUPERUSER CREATEDB CREATEROLE INHERIT NOREPLICATION NOBYPASSRLS VALID UNTIL 'infinity' PASSWORD '{verifier}';
GRANT pg_read_all_stats, pg_signal_backend TO {LOGIN} WITH INHERIT TRUE;
{CLOSE}GRANT CONNECT ON DATABASE postgres TO {LOGIN};
COMMIT;
"
    )
}

fn hidden(failure: Failure, secrets: &[&str]) -> Failure {
    let detail = secrets.iter().fold(failure.detail, |detail, secret| {
        detail.replace(*secret, HIDDEN)
    });
    Failure::new(&failure.key, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ERROR_EXEC_FAILED;

    #[test]
    fn the_statements_give_the_rights_of_the_panel_and_no_superuser() {
        let text = statements("SCRAM-SHA-256$4096:c2FsdA==$a:b");
        assert!(text.contains("PASSWORD 'SCRAM-SHA-256$4096:c2FsdA==$a:b';"));
        assert!(text.contains("LOGIN NOSUPERUSER CREATEDB CREATEROLE INHERIT"));
        assert!(text.contains("GRANT pg_read_all_stats, pg_signal_backend TO keel"));
        assert!(text.contains(
            "REVOKE ALL ON DATABASE postgres, template1 FROM PUBLIC;\nGRANT CONNECT ON DATABASE postgres TO keel;"
        ));
    }

    #[test]
    fn a_failure_never_repeats_what_was_set_as_the_password() {
        let failure = Failure::new(ERROR_EXEC_FAILED, "near \"one\" and two");
        let failure = hidden(failure, &["one", "two"]);
        assert_eq!(failure.key, ERROR_EXEC_FAILED);
        assert_eq!(failure.detail, "near \"[hidden]\" and [hidden]");
    }
}
