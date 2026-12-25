use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use keel_host_agent::{Policy, PolicyError, software};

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
const UNITS: &str = "units";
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

const LOCKED: &str = r#"if [ -s ROOT/busy ]; then
  left=$(($(cat ROOT/busy) - 1))
  if [ $left -gt 0 ]; then echo $left > ROOT/busy; else rm ROOT/busy; fi
  echo "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4242 (unattended-upgr)" >&2
  exit 100
fi
"#;
const APT_GET: &str = r#"verb=$1; mode=real; names=
shift
while [ $# -gt 0 ]; do
  case $1 in
    -o) shift ;;
    --simulate) mode=plan ;;
    --print-uris) mode=size ;;
    -*) ;;
    *) names="$names $1" ;;
  esac
  shift
done
[ "$verb" = update ] && exit 0
if [ "$verb" = install ]; then
  for name in $names; do case $name in php-*) names="$names php8.4-${name#php-}" ;; postgresql) names="$names postgresql-$(cat ROOT/postgres-release)" ;; esac; done
fi
if [ $mode = plan ]; then
  for name in $names; do
    if [ "$verb" = remove ]; then echo "Remv $name [1]"; else echo "Inst $name (1 Debian:13 [all])"; fi
  done
  [ -f ROOT/foreign ] && cat ROOT/foreign
  exit 0
fi
if [ $mode = size ]; then cat ROOT/sizes; exit 0; fi
LOCKED
if [ -f ROOT/refused ]; then cat ROOT/refused >&2; exit 100; fi
for name in $names; do
  echo "$verb $name"
  awk -F'\t' -v name="$name" '$1 != name' ROOT/packages > ROOT/packages.new
  [ "$verb" = install ] && printf '%s\tii \t%s\n' "$name" 8.4.29-1~deb13u1 >> ROOT/packages.new
  mv ROOT/packages.new ROOT/packages
done
echo active > ROOT/units/php8.4-fpm.service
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
for unit; do
  case $unit in -*) continue ;; esac
  file=${unit%.service}.service
  state=inactive
  [ -f "ROOT/units/$file" ] && state=$(cat "ROOT/units/$file")
  case $verb in
    show) printf 'LoadState=loaded\nActiveState=%s\n\n' "$state" ;;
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
const SYSTEMD_TMPFILES: &str = r#"mkdir -p "$(awk '{ print $2 }' "ROOT/system/etc/tmpfiles.d/$2")"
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
const PG_LSCLUSTERS: &str = r#"if [ -f ROOT/listing-fails ]; then cat ROOT/listing-fails >&2; exit 1; fi
for conf in ROOT/system/etc/postgresql/*/*/postgresql.conf; do
  [ -f "$conf" ] || continue
  dir=${conf%/postgresql.conf}
  version=${dir%/*}
  port=$(sed -n 's/^port = //p' "$conf")
  echo "${version##*/} ${dir##*/} ${port:-5432} down owner data log"
done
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
        for folder in [root.join(UNITS), root.join(SPOOL), host.system(PROCESSES)] {
            fs::create_dir_all(folder)?;
        }
        host.set(CALLS, "")?;
        host.set(POSTGRES, POSTGRES_RELEASE)?;
        for name in [PACKAGES, PASSWD, GROUP, HELD, SQL] {
            host.set(name, "")?;
        }
        host.needs("1000 kB", "3000 kB")?;
        for (name, body) in [
            ("apt-get", APT_GET),
            ("dpkg", LOCKED),
            ("dpkg-query", DPKG_QUERY),
            ("systemctl", SYSTEMCTL),
            ("systemd-run", SYSTEMD_RUN),
            ("php-fpm", ""),
            ("getent", GETENT),
            ("groupadd", GROUPADD),
            ("useradd", USERADD),
            ("systemd-tmpfiles", SYSTEMD_TMPFILES),
            ("pg_createcluster", PG_CREATECLUSTER),
            ("pg_lsclusters", PG_LSCLUSTERS),
            ("runuser", RUNUSER),
            ("psql", PSQL),
        ] {
            host.tool(name, body)?;
        }
        host.package("php-fpm", "ii ", "2:8.4+96")?;
        host.package(&format!("php{PHP}-fpm"), "ii ", PHP_VERSION)?;
        host.package(&format!("php{PHP}-opcache"), "ii ", PHP_VERSION)?;
        host.unit(&format!("php{PHP}-fpm.service"), "active")?;
        Ok(host)
    }

    pub fn tools(&self) -> String {
        let root = self.root.display();
        format!(
            "apt_get: {root}/apt-get, dpkg: {root}/dpkg, dpkg_query: {root}/dpkg-query, systemctl: {root}/systemctl, systemd_run: {root}/systemd-run, software_dir: {root}/{JOBS}, getent: {root}/getent, groupadd: {root}/groupadd, useradd: {root}/useradd, systemd_tmpfiles: {root}/systemd-tmpfiles, pg_createcluster: {root}/pg_createcluster, pg_lsclusters: {root}/pg_lsclusters, runuser: {root}/runuser, psql: {root}/psql, cron_spool: {root}/{SPOOL}, system_root: {root}/{SYSTEM}"
        )
    }

    pub fn checks(&self) -> String {
        format!(
            "php{PHP}-fpm.test: [{}, -t]",
            self.root.join("php-fpm").display()
        )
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

    pub fn refuses(&self, stderr: &str) -> io::Result<()> {
        self.set(REFUSED, stderr)
    }

    pub fn calls(&self) -> io::Result<Vec<String>> {
        Ok(self.get(CALLS)?.lines().map(str::to_owned).collect())
    }

    pub fn run_job(&self) -> Result<u8, SoftwareError> {
        let argv = self.started()?;
        let [_, _, _, policy, _, id] = argv.as_slice() else {
            return Err(SoftwareError::Arguments(argv));
        };
        let status = software::serve(&Policy::load(Path::new(policy))?, id);
        self.end_unit()?;
        Ok(status)
    }

    pub fn lose_job(&self) -> Result<(), SoftwareError> {
        self.started()?;
        self.end_unit()?;
        Ok(())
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
        fs::write(self.root.join(name), text)
    }

    fn tool(&self, name: &str, body: &str) -> io::Result<()> {
        let path = self.root.join(name);
        let text = format!("#!/bin/sh\necho \"{name} $*\" >> ROOT/{CALLS}\n{body}")
            .replace("LOCKED\n", LOCKED)
            .replace("ROOT", &self.root.display().to_string());
        fs::write(&path, text)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
    }
}
