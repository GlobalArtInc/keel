use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use keel_host_agent::{Policy, PolicyError, software};
use serde_json::{Value, json};

const PHP: &str = "8.4";
const PHP_VERSION: &str = "8.4.29-1~deb13u1";
const UNIT: &str = "keel-software.service";
const JOB: &str = "job";
const CALLS: &str = "calls";
const PACKAGES: &str = "packages";
const FOREIGN: &str = "foreign";
const SIZES: &str = "sizes";
const BUSY: &str = "busy";
const REFUSED: &str = "refused";
const LEFT: &str = "left";
const LEFT_FILE: &str = "left-file";
const WRONG: &str = "wrong";
const POLICY: &str = "policy";
const UNITS: &str = "units";
const UNIT_FILES: &str = "files";
const JOBS: &str = "jobs";
const SYSTEM: &str = "system";
const PASSWD: &str = "passwd";
const GROUP: &str = "group";
const HELD: &str = "held";
const SQL: &str = "sql";
const CUT_SHORT: &str = "cut-short";
const SQL_FAILS: &str = "sql-fails";
const START_BREAKS: &str = "start-breaks";
const LISTING_FAILS: &str = "listing-fails";
const POSTGRES: &str = "postgres-release";
const POSTGRES_RELEASE: &str = "17";
const SPOOL: &str = "spool";
const PROCESSES: &str = "proc/self";
const LISTENERS: &str = "proc/net/tcp";
const NO_LISTENERS: &str = "  sl  local_address rem_address   st\n";
const MARIADB: &str = "mariadb";
const MARIADB_HOLDS: &str = "mariadb-holds";
const MARIADB_LISTENS: &str = "mariadb-listens";
const MARIADB_BREAKS: &str = "mariadb-breaks";
const MARIADB_WAKES: &str = "mariadb-wakes";
const MARIADB_SLEEPS: &str = "mariadb-sleeps";
const MENDED: &str = "mended";
const MARIADB_STARTED_WITH: &str = "mariadb-started-with";
const OS_RELEASE: &str = "etc/os-release";
const DEBIAN: &str = "ID=debian\nVERSION_ID=\"13\"\n";
const CONTAINERS_UNSET: &str = "containers-unset";
const CONTAINERS_DONE: &str = "containers-done";

const LOCKED: &str = r#"if [ -s ROOT/busy ]; then
  left=$(($(cat ROOT/busy) - 1))
  if [ $left -gt 0 ]; then echo $left > ROOT/busy; else rm ROOT/busy; fi
  echo "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4242 (unattended-upgr)" >&2
  exit 100
fi
"#;
const APT_GET: &str = r#"verb=$1; mode=real; names=; anew=
shift
while [ $# -gt 0 ]; do
  case $1 in
    -o) shift ;;
    --simulate) mode=plan ;;
    --print-uris) mode=size ;;
    --reinstall) anew=1 ;;
    -*) ;;
    *) names="$names $1" ;;
  esac
  shift
done
[ "$verb" = update ] && exit 0
if [ "$verb" = install ]; then
  for name in $names; do case $name in php-*) names="$names php8.4-${name#php-}" ;; postgresql) names="$names postgresql-$(cat ROOT/postgres-release)" ;; esac; done
fi
stands() {
  awk -F'\t' -v name="$1" -v state="$2" '$1 == name && $2 ~ state { found = 1 } END { exit !found }' ROOT/packages
}
skipped() {
  [ "$verb" = install ] && [ -z "$anew" ] && stands "$1" '^.H' && echo "$1 is already the newest version."
}
if [ $mode = plan ]; then
  for name in $names; do
    skipped "$name" && continue
    case $name in mariadb-*) version=1:11.8.9+ds-0+deb13u1 ;; *) version=1 ;; esac
    if [ "$verb" = remove ]; then echo "Remv $name [$version]"; else echo "Inst $name ($version Debian:13 [all])"; fi
  done
  [ -f ROOT/foreign ] && cat ROOT/foreign
  exit 0
fi
if [ $mode = size ]; then cat ROOT/sizes; exit 0; fi
if [ -f ROOT/mended ]; then
  awk -F'\t' -v OFS='\t' -v name="$(cat ROOT/mended)" '$1 == name { $2 = "ii " } { print }' ROOT/packages > ROOT/packages.new
  mv ROOT/packages.new ROOT/packages
  rm ROOT/mended
  echo "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4242 (unattended-upgr)" >&2
  exit 100
fi
LOCKED
cp ROOT/left ROOT/units/php8.4-fpm.service
cp ROOT/left-file ROOT/files/php8.4-fpm.service
if [ -f ROOT/refused ]; then cat ROOT/refused >&2; exit 100; fi
for name in $names; do
  skipped "$name" && continue
  if [ -n "$anew" ] && stands "$name" '^.[UF] '; then echo "E: Internal Error, No file name for $name" >&2; exit 100; fi
  echo "$verb $name"
  awk -F'\t' -v name="$name" '$1 != name' ROOT/packages > ROOT/packages.new
  [ "$verb" = install ] && printf '%s\tii \t%s\n' "$name" 8.4.29-1~deb13u1 >> ROOT/packages.new
  mv ROOT/packages.new ROOT/packages
  case "$verb $name" in
    'install mariadb-server')
      if [ -e ROOT/mariadb-breaks ]; then
        rm ROOT/mariadb-breaks
        awk -F'\t' '$1 != "mariadb-server"' ROOT/packages > ROOT/packages.new
        printf '%s\tiF \t%s\n' "$name" 8.4.29-1~deb13u1 >> ROOT/packages.new
        mv ROOT/packages.new ROOT/packages
        echo "E: Sub-process /usr/bin/dpkg returned an error code (1)" >&2
        exit 100
      fi
      mkdir -p ROOT/system/var/lib/mysql
      grep -q '^mysql:' ROOT/passwd || echo "mysql:x:$(id -u):$(id -g)::/nonexistent:/bin/false" >> ROOT/passwd
      cat ROOT/system/etc/mysql/mariadb.conf.d/*.cnf > ROOT/mariadb-started-with 2>/dev/null
      [ -e ROOT/mariadb-sleeps ] || echo active > ROOT/units/mariadb.service
      echo enabled > ROOT/files/mariadb.service
      ;;
    'remove mariadb-server') echo inactive > ROOT/units/mariadb.service ;;
  esac
done
exit 0
"#;
const DPKG: &str = r#"LOCKED
if [ -e ROOT/mariadb-wakes ]; then rm ROOT/mariadb-wakes; echo active > ROOT/units/mariadb.service; fi
exit 0
"#;
const DPKG_QUERY: &str = r#"shift 2
[ $# -eq 0 ] && exec cat ROOT/packages
missing=0
for name; do awk -F'\t' -v name="$name" '$1 == name { print; found = 1 } END { exit !found }' ROOT/packages || missing=1; done
exit $missing
"#;
const SYSTEMCTL: &str = r#"verb=$1
shift
case " $* " in *' --now '*) now=1 ;; *) now= ;; esac
for unit; do
  case $unit in -*) continue ;; esac
  case $unit in *.socket) file=$unit ;; *) file=${unit%.service}.service ;; esac
  state=inactive
  [ -f "ROOT/units/$file" ] && state=$(cat "ROOT/units/$file")
  case $verb in
    show) printf 'LoadState=loaded\nActiveState=%s\nUnitFileState=%s\n\n' "$state" "$(cat "ROOT/files/$file" 2>/dev/null)" ;;
    is-active) echo "$state" ;;
    start | restart)
      if [ $file = postgresql@17-clients.service ] && { [ -e ROOT/start-breaks ] || grep -qx disabled ROOT/system/etc/postgresql/17/clients/start.conf; }; then
        rm -f ROOT/start-breaks
        echo "Job for $file failed because the control process exited with error code." >&2
        exit 1
      fi
      echo active > "ROOT/units/$file"
      ;;
    stop) echo inactive > "ROOT/units/$file" ;;
    enable)
      echo enabled > "ROOT/files/$file"
      [ -z "$now" ] || echo active > "ROOT/units/$file"
      ;;
    disable)
      echo disabled > "ROOT/files/$file"
      [ -z "$now" ] || echo inactive > "ROOT/units/$file"
      ;;
    reset-failed) [ "$state" = failed ] && echo inactive > "ROOT/units/$file" ;;
  esac
done
exit 0
"#;
const GETENT: &str = r#"[ $# -lt 3 ] && exec cat "ROOT/$1"
awk -F: -v key="$3" '$1 == key || $3 == key { print; found = 1 } END { exit (found ? 0 : 2) }' "ROOT/$1"
"#;
const GROUPADD: &str = r#"for name; do :; done
echo "$name:x:$(id -g):" >> ROOT/group
"#;
const USERADD: &str = r#"for name; do :; done
echo "$name:x:$(id -u):$(id -g)::/nonexistent:/usr/sbin/nologin" >> ROOT/passwd
"#;
const SYSTEMD_TMPFILES: &str = r#"made=$(awk '{ print $2 }' "ROOT/system/etc/tmpfiles.d/$2")
mkdir -p "$made" && chmod 0755 "$made"
"#;
const PG_CREATECLUSTER: &str = r#"conf=ROOT/system/etc/postgresql/$1/$2
data=ROOT/system/var/lib/postgresql/$1/$2
log=ROOT/system/var/log/postgresql/postgresql-$1-$2.log
start=auto
while [ $# -gt 0 ]; do
  case $1 in
    -p) port=$2 ;;
    --start-conf) start=$2 ;;
  esac
  shift
done
if [ -e $conf/postgresql.conf ] || [ -e $data/PG_VERSION ]; then echo "Error: cluster configuration already exists" >&2; exit 1; fi
mkdir -p $conf/conf.d $data/base/1 $data/pg_tblspc $data/pg_wal "${log%/*}"
echo 17 > $data/PG_VERSION
if [ -e ROOT/cut-short ]; then rm ROOT/cut-short; echo "Error: initdb failed" >&2; exit 1; fi
printf "data_directory = '%s'\nport = %s\ninclude_dir 'conf.d'\n" "$data" "$port" > $conf/postgresql.conf
echo "local all all peer" > $conf/pg_hba.conf
echo $start > $conf/start.conf
: > $log
"#;
const PG_LSCLUSTERS: &str = r#"if [ "$3/$4" = 17/clients ]; then echo "Error: the files of the clients are read by root" >&2; exit 1; fi
if [ -s ROOT/listing-fails ]; then cat ROOT/listing-fails >&2; exit 1; fi
port=$(sed -n 's/^port = //p' "ROOT/system/etc/postgresql/$3/$4/postgresql.conf")
echo "$3 $4 ${port:-5432} down owner data log"
"#;
const RUNUSER: &str = r#"shift 3
exec "$@"
"#;
const PSQL: &str = r#"input=$(cat)
printf '%s\n' "$input" >> ROOT/sql
if ! grep -qx active ROOT/units/postgresql@17-clients.service; then echo "psql: error: connection refused" >&2; exit 2; fi
if [ -f ROOT/sql-fails ]; then rm ROOT/sql-fails; printf 'ERROR: near %s\n' "$input" >&2; exit 3; fi
case $input in
  *"'holdings'"*) echo holdings; cat ROOT/held ;;
  *) echo 1 ;;
esac
"#;
const MARIADB_CLIENT: &str = r#"input=$(cat)
if ! grep -qx active ROOT/units/mariadb.service; then echo "ERROR 2002 (HY000): Can't connect to local server through socket" >&2; exit 1; fi
case $input in
  *SCHEMATA*) cat ROOT/mariadb-holds ;;
  *bind_address*) cat ROOT/mariadb-listens ;;
esac
echo keel-end
"#;
const PHP_FPM: &str = r#"if [ -f ROOT/wrong ]; then cat ROOT/wrong >&2; exit 78; fi
"#;
const KEEL: &str = r#"case "$*" in
  "containers setup --check --json")
    if [ -e ROOT/containers-set ]; then cat ROOT/containers-done; else cat ROOT/containers-unset; fi ;;
  "containers setup") : > ROOT/containers-set ;;
  *) exit 64 ;;
esac
"#;
const SYSTEMD_RUN: &str = r#"if [ -f ROOT/job ]; then echo "Failed to start transient service unit: Unit keel-software.service was already loaded" >&2; exit 1; fi
while [ "$1" != -- ]; do shift; done
shift
echo active > ROOT/units/keel-software.service
printf '%s\n' "$@" > ROOT/job
"#;

#[derive(Debug, thiserror::Error)]
pub enum SoftwareError {
    #[error("the software host of the test: {0}")]
    Io(#[from] io::Error),
    #[error("no software job is started, so there is none to run")]
    NoJob,
    #[error("the agent started the worker with unexpected arguments: {0:?}")]
    Arguments(Vec<String>),
    #[error("the policy the worker reads is invalid: {0}")]
    Policy(#[from] PolicyError),
}

pub struct SoftwareHost {
    root: PathBuf,
}

impl SoftwareHost {
    pub fn new(root: &Path) -> io::Result<Self> {
        let host = Self {
            root: root.to_owned(),
        };
        for folder in [
            root.join(UNITS),
            root.join(UNIT_FILES),
            root.join(SPOOL),
            host.system(PROCESSES),
            host.system("proc/net"),
        ] {
            fs::create_dir_all(folder)?;
        }
        host.set(CALLS, "")?;
        host.set(POSTGRES, POSTGRES_RELEASE)?;
        for name in [PACKAGES, PASSWD, GROUP, HELD, SQL, MARIADB_HOLDS] {
            host.set(name, "")?;
        }
        host.listeners("")?;
        host.mariadb_listens("127.0.0.1")?;
        host.needs("1000 kB", "3000 kB")?;
        host.leaves_fpm("active", "enabled")?;
        for (name, body) in [
            ("apt-get", APT_GET),
            ("dpkg", DPKG),
            ("dpkg-query", DPKG_QUERY),
            ("systemctl", SYSTEMCTL),
            ("systemd-run", SYSTEMD_RUN),
            ("php-fpm", PHP_FPM),
            ("getent", GETENT),
            ("groupadd", GROUPADD),
            ("useradd", USERADD),
            ("systemd-tmpfiles", SYSTEMD_TMPFILES),
            ("pg_createcluster", PG_CREATECLUSTER),
            ("pg_lsclusters", PG_LSCLUSTERS),
            ("runuser", RUNUSER),
            ("psql", PSQL),
            (MARIADB, MARIADB_CLIENT),
        ] {
            host.tool(name, body)?;
        }
        host.package("php-fpm", "ii ", "2:8.4+96")?;
        host.package(&format!("php{PHP}-fpm"), "ii ", PHP_VERSION)?;
        host.package(&format!("php{PHP}-opcache"), "ii ", PHP_VERSION)?;
        host.unit(&format!("php{PHP}-fpm.service"), "active")?;
        host.unit_file(&format!("php{PHP}-fpm.service"), "enabled")?;
        Ok(host)
    }

    pub fn tools(&self) -> String {
        let root = self.root.display();
        format!(
            "apt_get: {root}/apt-get, dpkg: {root}/dpkg, dpkg_query: {root}/dpkg-query, systemctl: {root}/systemctl, systemd_run: {root}/systemd-run, software_dir: {root}/{JOBS}, getent: {root}/getent, groupadd: {root}/groupadd, useradd: {root}/useradd, systemd_tmpfiles: {root}/systemd-tmpfiles, pg_createcluster: {root}/pg_createcluster, pg_lsclusters: {root}/pg_lsclusters, runuser: {root}/runuser, postgresql_bin: {root}, postgresql_socket: {root}/{SYSTEM}/run/keel-panel-pg, cron_spool: {root}/{SPOOL}, system_root: {root}/{SYSTEM}"
        )
    }

    pub fn checks(&self) -> String {
        format!(
            "php{PHP}-fpm.test: [{}, -t]",
            self.root.join("php-fpm").display()
        )
    }

    pub fn containers(&self) -> io::Result<String> {
        fs::create_dir_all(self.system("etc"))?;
        fs::write(self.system(OS_RELEASE), DEBIAN)?;
        let unset = json!({
            "found": [],
            "packages": ["podman", "nftables"],
            "changes": ["install podman"],
            "refusal": null,
        });
        let done = json!({ "found": ["podman"], "packages": [], "changes": [], "refusal": null });
        self.set(CONTAINERS_UNSET, &unset.to_string())?;
        self.set(CONTAINERS_DONE, &done.to_string())?;
        self.tool("keel", KEEL)?;
        Ok(format!("keel: {}/keel", self.root.display()))
    }

    pub fn package(&self, name: &str, status: &str, version: &str) -> io::Result<()> {
        let mut lines: Vec<String> = self
            .get(PACKAGES)?
            .lines()
            .filter(|line| line.split('\t').next() != Some(name))
            .map(str::to_owned)
            .collect();
        lines.push(format!("{name}\t{status}\t{version}"));
        self.set(PACKAGES, &format!("{}\n", lines.join("\n")))
    }

    pub fn unit(&self, name: &str, state: &str) -> io::Result<()> {
        self.set(&format!("{UNITS}/{name}"), &format!("{state}\n"))
    }

    pub fn unit_file(&self, name: &str, state: &str) -> io::Result<()> {
        self.set(&format!("{UNIT_FILES}/{name}"), &format!("{state}\n"))
    }

    pub fn unit_state(&self, name: &str) -> io::Result<String> {
        self.get(&format!("{UNITS}/{name}"))
            .map(|state| state.trim_end().to_owned())
    }

    pub fn system(&self, path: &str) -> PathBuf {
        self.root.join(SYSTEM).join(path)
    }

    pub fn postgres_server(&self, version: &str, name: &str, port: u16) -> io::Result<()> {
        let conf = self.system(&format!("etc/postgresql/{version}/{name}"));
        let data = self.system(&format!("var/lib/postgresql/{version}/{name}"));
        fs::create_dir_all(&conf)?;
        fs::create_dir_all(&data)?;
        fs::write(data.join("PG_VERSION"), version)?;
        fs::write(
            conf.join("postgresql.conf"),
            format!("data_directory = '{}'\nport = {port}\n", data.display()),
        )
    }

    pub fn postgres_holds(&self, lines: &str) -> io::Result<()> {
        self.set(HELD, lines)
    }

    pub fn postgres_creation_breaks(&self) -> io::Result<()> {
        self.set(CUT_SHORT, "")
    }

    pub fn postgres_start_breaks(&self) -> io::Result<()> {
        self.set(START_BREAKS, "")
    }

    pub fn postgres_release(&self, version: &str) -> io::Result<()> {
        self.set(POSTGRES, version)
    }

    pub fn postgres_listing_fails(&self, stderr: &str) -> io::Result<()> {
        self.set(LISTING_FAILS, stderr)
    }

    pub fn mariadb_client(&self) -> String {
        format!(
            "{MARIADB}: [{}, --batch]",
            self.root.join(MARIADB).display()
        )
    }

    pub fn mariadb_holds(&self, rows: &[(&str, &str, &str)]) -> io::Result<()> {
        let rows: String = rows
            .iter()
            .map(|(kind, name, host)| format!("keel-row\t{kind}\t{}\t{}\n", hex(name), hex(host)))
            .collect();
        self.set(MARIADB_HOLDS, &rows)
    }

    pub fn mariadb_listens(&self, address: &str) -> io::Result<()> {
        self.set(
            MARIADB_LISTENS,
            &format!("keel-row\topen\t{}\t\n", hex(address)),
        )
    }

    pub fn mariadb_installation_breaks(&self) -> io::Result<()> {
        self.set(MARIADB_BREAKS, "")
    }

    pub fn mariadb_wakes_with_dpkg(&self) -> io::Result<()> {
        self.set(MARIADB_WAKES, "")
    }

    pub fn mariadb_stays_down_after_apt(&self) -> io::Result<()> {
        self.set(MARIADB_SLEEPS, "")
    }

    pub fn mariadb_started_with(&self) -> io::Result<String> {
        self.get(MARIADB_STARTED_WITH)
    }

    pub fn listeners(&self, lines: &str) -> io::Result<()> {
        fs::write(self.system(LISTENERS), format!("{NO_LISTENERS}{lines}"))
    }

    pub fn left_mark(&self, name: &str) -> io::Result<()> {
        let folder = self.root.join(JOBS);
        fs::create_dir_all(&folder)?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
        let mark = folder.join(name);
        fs::write(&mark, "true")?;
        fs::set_permissions(&mark, fs::Permissions::from_mode(0o600))
    }

    pub fn crontab(&self, user: &str) -> PathBuf {
        self.root.join(SPOOL).join(user)
    }

    pub fn sql_fails(&self) -> io::Result<()> {
        self.set(SQL_FAILS, "")
    }

    pub fn sql(&self) -> io::Result<String> {
        self.get(SQL)
    }

    pub fn needs(&self, download: &str, unpacked: &str) -> io::Result<()> {
        self.set(
            SIZES,
            &format!(
                "Need to get {download} of archives.\nAfter this operation, {unpacked} of additional disk space will be used.\n"
            ),
        )
    }

    pub fn also_plans(&self, lines: &str) -> io::Result<()> {
        self.set(FOREIGN, lines)
    }

    pub fn stays_busy(&self, attempts: u32) -> io::Result<()> {
        self.set(BUSY, &attempts.to_string())
    }

    pub fn another_program_mends(&self, package: &str) -> io::Result<()> {
        self.set(MENDED, package)
    }

    pub fn refuses(&self, stderr: &str) -> io::Result<()> {
        self.set(REFUSED, stderr)
    }

    pub fn leaves_fpm(&self, state: &str, file: &str) -> io::Result<()> {
        self.set(LEFT, &format!("{state}\n"))?;
        self.set(LEFT_FILE, &format!("{file}\n"))
    }

    pub fn finds_the_configuration_wrong(&self, stderr: &str) -> io::Result<()> {
        self.set(WRONG, stderr)
    }

    pub fn spoil_record(&self, job: &str, record: &str) -> io::Result<()> {
        self.set(&format!("{JOBS}/{job}.{record}.json"), "{")
    }

    pub fn job_left_services(
        &self,
        job: &str,
        running: &[&str],
        resting: &[&str],
    ) -> io::Result<()> {
        let name = format!("{JOBS}/{job}.state.json");
        let mut state: Value = serde_json::from_str(&self.get(&name)?)?;
        state["services"] = json!({ "running": running, "resting": resting });
        self.set(&name, &state.to_string())
    }

    pub fn calls(&self) -> io::Result<Vec<String>> {
        Ok(self.get(CALLS)?.lines().map(str::to_owned).collect())
    }

    pub fn run_job(&self) -> Result<u8, SoftwareError> {
        let (policy, id) = self.arguments()?;
        self.serve(&Policy::load(&policy)?, &id)
    }

    pub fn run_job_under(&self, policy: &str) -> Result<u8, SoftwareError> {
        let (_, id) = self.arguments()?;
        self.set(POLICY, policy)?;
        self.serve(&Policy::load(&self.root.join(POLICY))?, &id)
    }

    pub fn lose_job(&self) -> Result<(), SoftwareError> {
        self.started()?;
        self.end_unit()?;
        Ok(())
    }

    fn arguments(&self) -> Result<(PathBuf, String), SoftwareError> {
        let argv = self.started()?;
        let [_, _, _, policy, _, id] = argv.as_slice() else {
            return Err(SoftwareError::Arguments(argv));
        };
        Ok((PathBuf::from(policy), id.clone()))
    }

    fn serve(&self, policy: &Policy, id: &str) -> Result<u8, SoftwareError> {
        let status = software::serve(policy, id);
        self.end_unit()?;
        Ok(status)
    }

    fn started(&self) -> Result<Vec<String>, SoftwareError> {
        match self.get(JOB) {
            Ok(argv) => Ok(argv.lines().map(str::to_owned).collect()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(SoftwareError::NoJob),
            Err(error) => Err(error.into()),
        }
    }

    fn end_unit(&self) -> io::Result<()> {
        self.unit(UNIT, "inactive")?;
        fs::remove_file(self.root.join(JOB))
    }

    fn get(&self, name: &str) -> io::Result<String> {
        fs::read_to_string(self.root.join(name))
    }

    fn set(&self, name: &str, text: &str) -> io::Result<()> {
        let fresh = self.root.join(format!("{name}.fresh"));
        fs::write(&fresh, text)?;
        fs::rename(fresh, self.root.join(name))
    }

    fn tool(&self, name: &str, body: &str) -> io::Result<()> {
        let path = self.root.join(name);
        let text = format!("#!/bin/sh\necho \"{name} $*\" >> ROOT/{CALLS}\n{body}")
            .replace("LOCKED\n", LOCKED)
            .replace("ROOT", &self.root.display().to_string());
        let mut tee = Command::new("tee")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        tee.stdin
            .take()
            .ok_or_else(|| io::Error::other("tee has no stdin"))?
            .write_all(text.as_bytes())?;
        if !tee.wait()?.success() {
            return Err(io::Error::other(format!("tee could not write {name}")));
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
    }
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}
