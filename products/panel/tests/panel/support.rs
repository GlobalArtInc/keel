use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::Scope;
use keel_system::cron::ERROR_RUNNING;
use keel_system::cron::api::{Outcome, Scheduler};
use keel_testkit::{Builder, Harness, Reply, SoftwareHost, Who, tokio};

pub(crate) const PATIENCE: Duration = Duration::from_secs(20);
pub(crate) const FIRST_UID: u32 = 100_000;
pub(crate) const LAST_UID: u32 = 100_009;
pub(crate) const PHP: &str = "8.4";
pub(crate) const OLDER_PHP: &str = "8.3";
const BARE: &str = ", names: bare, home_roots: [www], home_group: www-data";
const WEB_GID: u32 = 33;
const BARE_UID_FLOOR: u32 = 1000;

const KEYS: &str = "system/var/lib/keel-panel-dkim";
const POSTCONF: &str = r#"#!/bin/sh
if [ "$1" = -xP ]; then
  cat <<EOF
pickup/unix/cleanup_service_name = keel-cleanup
keel-cleanup/unix/header_checks = regexp:/etc/keel-mail-filter/origin
keel-cleanup/unix/mime_header_checks =
keel-cleanup/unix/non_smtpd_milters = { unix:/run/keel-mail-filter/milter.sock, default_action=accept }
keel-cleanup/unix/milter_macro_daemon_name = keel-local
EOF
else
  cat <<EOF
non_smtpd_milters =
cleanup_service_name = cleanup
header_checks =
mime_header_checks = \$header_checks
nested_header_checks = \$header_checks
receive_override_options =
mail_name = Postfix
myhostname = mail.example.test
EOF
fi
"#;
const GETENT: &str = "if [ -f ROOT/hold-getent ]; then : > ROOT/held-getent; while [ -f ROOT/hold-getent ]; do sleep 0.05; done; rm -f ROOT/held-getent; fi\necho \"$*\" >> ROOT/getent.log\nif [ -f ROOT/getent.broken ]; then echo \"getent: ROOT/passwd is unreadable\" >&2; exit 3; fi\ndb=$1; shift\n[ \"${1:-}\" = -- ] && shift\ncase $db in passwd) file=ROOT/passwd;; group) file=ROOT/group;; *) exit 1;; esac\nif [ $# -eq 0 ]; then cat \"$file\"; exit 0; fi\nif [ -f \"ROOT/hide-$db-$1\" ]; then rm \"ROOT/hide-$db-$1\"; exit 2; fi\nline=$(awk -F: -v k=\"$1\" '$1 == k || $3 == k' \"$file\")\n[ -n \"$line\" ] || exit 2\nprintf '%s\\n' \"$line\"\n";
const USERADD: &str = "echo \"useradd $*\" >> LOG\nuid=; gid=; shell=; home=\nwhile [ $# -gt 1 ]; do\n  case $1 in\n    --uid) uid=$2; shift 2;;\n    --gid) gid=$2; shift 2;;\n    --shell) shell=$2; shift 2;;\n    --home-dir) home=$2; shift 2;;\n    --create-home) mkdir -p \"$home\"; shift;;\n    --no-create-home) shift;;\n    *) echo \"useradd: unexpected $1\" >&2; exit 3;;\n  esac\ndone\nprintf '%s:x:%s:%s::%s:%s\\n' \"$1\" \"$uid\" \"$gid\" \"$home\" \"$shell\" >> ROOT/passwd\n";
const USERDEL: &str = "echo \"userdel $*\" >> LOG\nif [ -f ROOT/userdel.broken ]; then echo 'userdel: cannot lock /etc/passwd; try again later.' >&2; exit 1; fi\nfor last; do :; done\nhome=$(awk -F: -v k=\"$last\" '$1 == k {print $6}' ROOT/passwd)\nif [ \"$1\" = --remove ] && [ -n \"$home\" ]; then rm -rf \"$home\"; fi\nawk -F: -v k=\"$last\" '$1 != k' ROOT/passwd > ROOT/passwd.new && mv ROOT/passwd.new ROOT/passwd\n";
const GROUPADD: &str =
    "echo \"groupadd $*\" >> LOG\nprintf '%s:x:%s:\\n' \"$3\" \"$2\" >> ROOT/group\n";
const GROUPDEL: &str = "echo \"groupdel $*\" >> LOG\nawk -F: -v k=\"$1\" '$1 != k' ROOT/group > ROOT/group.new && mv ROOT/group.new ROOT/group\n";
const CHECK: &str = "echo \"NAME $*\" >> LOG\nif [ -f FLAG ]; then echo \"NAME: [emerg] the configuration of the test is broken\" >&2; exit 1; fi\nexit 0\n";
const POSTMAP: &str = "echo \"NAME $*\" >> LOG\nif [ -f FLAG ]; then echo \"NAME: [emerg] the configuration of the test is broken\" >&2; exit 1; fi\nfor map; do : > \"${map#hash:}.db\"; done\nexit 0\n";
const NGINX: &str = "echo \"nginx $*\" >> LOG\nif [ -f ROOT/hold-nginx ]; then : > ROOT/held-nginx; while [ -f ROOT/hold-nginx ]; do if rm ROOT/pass-nginx 2>/dev/null; then break; fi; sleep 0.05; done; rm -f ROOT/held-nginx; fi\nif [ -f FLAG ]; then echo \"nginx: [emerg] the configuration of the test is broken\" >&2; exit 1; fi\nif grep -qs keel_test_refused ROOT/vhosts/*.conf; then echo \"nginx: [emerg] unknown directive \\\"keel_test_refused\\\" in ROOT/vhosts\" >&2; exit 1; fi\nif [ -f ROOT/pairs-checked ]; then\n  for file in $(sed -n 's/^ *ssl_certificate[_key]* \\(.*\\);$/\\1/p' ROOT/vhosts/*.conf 2>/dev/null); do\n    [ -f \"$file\" ] || { echo \"nginx: [emerg] cannot load certificate $file\" >&2; exit 1; }\n  done\nfi\nexit 0\n";
const SYSTEMCTL: &str = r#"echo "systemctl $*" >> LOG
case $1 in
  list-unit-files) printf 'php8.4-fpm.service enabled enabled\nphp8.3-fpm.service enabled enabled\n' ;;
  show)
    if [ -e ROOT/mute-status ] && [ ! -e ROOT/stopped-mariadb ]; then
      case "$*" in *nginx*mariadb* | *mariadb*nginx*) rm ROOT/mute-status; echo 'Failed to connect to bus' >&2; exit 1 ;; esac
    fi
    shift
    sep=
    for unit; do
      case $unit in -*) continue ;; esac
      [ -n "$sep" ] && echo
      sep=1
      if [ -e "ROOT/failed-$unit" ]; then
        printf 'LoadState=loaded\nActiveState=failed\nMemoryCurrent=[not set]\nActiveEnterTimestamp=@1789000000\n'
      elif [ -e "ROOT/stopping-$unit" ]; then
        printf 'LoadState=loaded\nActiveState=deactivating\nMemoryCurrent=7340032\nActiveEnterTimestamp=@1790000000\n'
      elif [ -e "ROOT/stopped-$unit" ]; then
        printf 'LoadState=loaded\nActiveState=inactive\nMemoryCurrent=[not set]\nActiveEnterTimestamp=@1789000000\n'
      else
        printf 'LoadState=loaded\nActiveState=active\nMemoryCurrent=7340032\nActiveEnterTimestamp=@1790000000\n'
      fi
      if [ -e "ROOT/disabled-$unit" ]; then echo UnitFileState=disabled; else echo UnitFileState=enabled; fi
    done
    ;;
  reload)
    if [ -e "ROOT/stopped-$2" ]; then echo "$2.service is not active, cannot reload." >&2; exit 1; fi
    ;;
  stop) : > "ROOT/stopped-$2" ;;
  start | restart) rm -f "ROOT/stopped-$2" ;;
  disable)
    if [ -e "ROOT/stuck-$3" ]; then echo "Job for $3.service canceled." >&2; exit 1; fi
    : > "ROOT/disabled-$3"
    : > "ROOT/stopped-$3"
    ;;
  enable) rm -f "ROOT/disabled-$3" "ROOT/stopped-$3" ;;
esac
exit 0
"#;
const DPKG_QUERY: &str = "echo \"dpkg-query $*\" >> LOG\nif [ -f ROOT/dpkg-query.broken ]; then echo 'dpkg-query: the database is locked' >&2; exit 2; fi\nshift 2\nif [ $# -eq 0 ]; then\n  printf 'php8.4-fpm\\tii \\t8.4.29-1~deb13u1\\n'\n  set -- nginx php-fpm mariadb-server mariadb-client postfix dovecot-core dovecot-imapd dovecot-lmtpd rspamd\n  if [ -f ROOT/with-vsftpd ] && [ ! -f ROOT/without-vsftpd ]; then set -- \"$@\" vsftpd libpam-pwdfile; fi\nfi\nmissing=0\nfor name; do\n  if [ -f \"ROOT/without-$name\" ]; then missing=1; continue; fi\n  case $name in\n    vsftpd) if [ ! -f ROOT/with-vsftpd ]; then missing=1; continue; fi; version='3.0.5-0.2';;\n    libpam-pwdfile) if [ ! -f ROOT/with-vsftpd ]; then missing=1; continue; fi; version='1.0-4';;\n    nginx) version='1.26.3-3+deb13u1';;\n    php-fpm) version='2:8.4+96';;\n    mariadb-server|mariadb-client) version='1:11.8.3-0+deb13u1';;\n    postfix) version='3.10.5-1~deb13u1';;\n    dovecot-core|dovecot-imapd|dovecot-lmtpd) version='1:2.4.1+dfsg1-6';;\n    rspamd) version='3.12.1-1';;\n    *) missing=1; continue;;\n  esac\n  printf '%s\\tii \\t%s\\n' \"$name\" \"$version\"\ndone\nexit $missing\n";
const MARIADB: &str = "input=$(cat)\n{ echo \"mariadb $*\"; printf '%s\\n' \"$input\"; } >> LOG\nif [ -e ROOT/stopped-mariadb ]; then echo \"ERROR 2002 (HY000): Can't connect to local server through socket '/run/mysqld/mysqld.sock' (2)\" >&2; exit 1; fi\nif [ -f ROOT/hold-mariadb ]; then : > ROOT/held-mariadb; while [ -f ROOT/hold-mariadb ]; do sleep 0.05; done; rm -f ROOT/held-mariadb; fi\nif [ -f ROOT/mariadb-refusal ]; then cat ROOT/mariadb-refusal >&2; rm ROOT/mariadb-refusal; exit 1; fi\ncase \"$input\" in *'HEX(`host`) AS `h`'*) printf 'keel-row\\t6C6F63616C686F7374\\nkeel-end\\n';; *'AS `p` FROM'*) if [ -f ROOT/mariadb-logins ]; then cat ROOT/mariadb-logins; fi;; *'AS `s`, JSON_EXISTS'*) if [ -f ROOT/mariadb-secrets ]; then cat ROOT/mariadb-secrets; fi;; *SCHEMATA*) if [ -f ROOT/mariadb-databases ]; then cat ROOT/mariadb-databases; fi;; *EVENT_DEFINITION*) if [ -f ROOT/mariadb-uses-another ]; then cat ROOT/mariadb-uses-another; fi;; esac\n";
const MARIADB_DUMP: &str = "echo \"mariadb-dump $*\" >> LOG\nif [ -f ROOT/hold-mariadb-dump ]; then : > ROOT/held-mariadb-dump; while [ -f ROOT/hold-mariadb-dump ]; do sleep 0.05; done; rm -f ROOT/held-mariadb-dump; fi\nfor last; do :; done\nif [ -e \"ROOT/stops-at-$last\" ]; then : > ROOT/disabled-mariadb; : > ROOT/stopped-mariadb; fi\nif [ -e ROOT/stopped-mariadb ]; then echo \"mariadb-dump: Got error: 2002: Can't connect to local server\" >&2; exit 2; fi\nprintf -- '-- dump of %s\\n' \"$last\"\n";
const SETPRIV: &str = "while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n";
const TAR: &str = "echo \"tar $*\" >> LOG\nprintf 'the maildirs of the test\\n'\n";
const KEEL: &str = r#"echo "keel $*" >> LOG
[ "$1" = agent-exec ] && [ "$2" = --uid ] || exit 126
shift 3
[ "$1" = --policy ] && shift 2
shift
[ "$1" = agent-home ] && [ "$2" = --home ] || exit 2
shift 3
op=$1
shift
if [ -f "ROOT/full-$op" ]; then echo "$1: No space left on device" >&2; exit 1; fi
case $op in
  list)
    [ -d "$1" ] || { echo "$1: Not a directory" >&2; exit 1; }
    printf '{"entries":['
    sep=
    for entry in "$1"/*; do
      [ -e "$entry" ] || continue
      if [ -d "$entry" ]; then kind=dir; size=0; else kind=file; size=$(wc -c < "$entry" | tr -d ' '); fi
      printf '%s{"name":"%s","kind":"%s","size":%s,"mode":"0644","modified":0}' "$sep" "${entry##*/}" "$kind" "$size"
      sep=,
    done
    printf '],"truncated":false}'
    ;;
  mkdir)
    if [ -e "$1" ] || [ -L "$1" ]; then echo "$1 already exists" >&2; exit 4; fi
    mkdir -m 755 "$1"
    ;;
  rename) if [ -e "$2" ]; then echo "$2 already exists" >&2; exit 4; fi; mv "$1" "$2" ;;
  remove) rm -rf "$1" ;;
  chmod) chmod "$2" "$1" ;;
  read) cat "$1" ;;
  way) cat ROOT/told-way ;;
  write) cat > "$1" ;;
  *) exit 2 ;;
esac
"#;
const USERMOD: &str = "echo \"usermod $*\" >> LOG\nfor last; do :; done\nif [ -f \"ROOT/refused-$last\" ]; then echo 'usermod: cannot lock /etc/passwd; try again later.' >&2; exit 1; fi\nif [ -f ROOT/hold-usermod ]; then : > ROOT/held-usermod; while [ -f ROOT/hold-usermod ]; do sleep 0.05; done; rm -f ROOT/held-usermod; fi\nshell=; lock=\nwhile [ $# -gt 1 ]; do\n  case $1 in\n    --shell) shell=$2; shift 2;;\n    --expiredate) shift 2;;\n    --lock) lock=yes; shift;;\n    --unlock) lock=no; shift;;\n    *) echo \"usermod: unexpected $1\" >&2; exit 3;;\n  esac\ndone\nif [ \"$lock\" = yes ]; then : > ROOT/locked-$1; fi\nif [ \"$lock\" = no ]; then rm -f ROOT/locked-$1; fi\nif [ -n \"$shell\" ]; then awk -F: -v OFS=: -v k=\"$1\" -v s=\"$shell\" '$1 == k { $7 = s } { print }' ROOT/passwd > ROOT/passwd.new && mv ROOT/passwd.new ROOT/passwd; fi\nexit 0\n";

pub(crate) struct Site {
    dir: tempfile::TempDir,
}

impl Site {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        for sub in [
            "www",
            "bin",
            "vhosts",
            "zones",
            "named",
            "certs",
            "acme",
            "dumps",
            "mail",
            "dovecot",
            "maildirs",
            "ftp",
            "ftp-users",
            "transfer",
            "backups",
        ] {
            fs::create_dir(dir.path().join(sub)).expect("a directory of the site");
        }
        for version in [PHP, OLDER_PHP] {
            fs::create_dir(dir.path().join(format!("pools-{version}")))
                .expect("a pool directory of the site");
        }
        let signer = dir.path().join("system/etc/keel-mail-filter");
        fs::create_dir_all(&signer).expect("the directory of the signer");
        fs::write(signer.join("ready"), "").expect("the mark of a signer that is set up");
        let postfix = dir.path().join("system/etc/postfix/keel");
        fs::create_dir_all(&postfix).expect("the directory of the maps");
        fs::write(postfix.join("submission-ready"), "").expect("the mark of a set up submission");
        let webmail = dir.path().join("system/etc/keel-webmail");
        fs::create_dir_all(&webmail).expect("the directory of the client");
        for mark in ["ready", "sends"] {
            fs::write(webmail.join(mark), "").expect("a mark of a client that is set up");
        }
        let site = Self { dir };
        fs::write(site.path("passwd"), "root:x:0:0:root:/root:/bin/sh\n").expect("passwd");
        fs::write(site.path("group"), "root:x:0:\n").expect("group");
        fs::write(site.path("shells"), "/bin/sh\n/bin/bash\n").expect("shells");
        for (name, body) in [
            ("getent", GETENT),
            ("useradd", USERADD),
            ("userdel", USERDEL),
            ("groupadd", GROUPADD),
            ("groupdel", GROUPDEL),
            ("usermod", USERMOD),
            ("systemctl", SYSTEMCTL),
            ("mariadb", MARIADB),
            ("mariadb-dump", MARIADB_DUMP),
            ("setpriv", SETPRIV),
            ("tar", TAR),
            ("dpkg-query", DPKG_QUERY),
            ("keel", KEEL),
        ] {
            site.stub(name, body);
        }
        for tool in [
            "named-checkconf".to_owned(),
            "nginx".to_owned(),
            format!("php-fpm{PHP}"),
            format!("php-fpm{OLDER_PHP}"),
            "postfix".to_owned(),
            "doveconf".to_owned(),
            "postmap".to_owned(),
            "vsftpd".to_owned(),
        ] {
            let check = match tool.as_str() {
                "nginx" => NGINX,
                "postmap" => POSTMAP,
                _ => CHECK,
            };
            let body = check
                .replace("FLAG", &format!("ROOT/{tool}.broken"))
                .replace("NAME", &tool);
            site.stub(&tool, &body);
        }
        site
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn stub(&self, name: &str, body: &str) {
        let body = body
            .replace("LOG", "ROOT/calls.log")
            .replace("ROOT", &self.dir.path().display().to_string());
        write_tool(&self.path("bin").join(name), &format!("#!/bin/sh\n{body}"));
    }

    fn policy(&self, panel: &str) -> String {
        let bin = self.path("bin");
        format!(
            "policy:
  uid_range: {{ from: {FIRST_UID}, to: {LAST_UID} }}
  file_roots: {{ www: {www}, vhosts: {vhosts}, pools-{PHP}: {pools}, pools-{OLDER_PHP}: {older}, zones: {zones}, named: {named}, certs: {certs}, acme: {acme}, dumps: {dumps}, mail: {mail}, dovecot: {dovecot}, maildirs: {maildirs}, ftp: {ftp}, ftp-users: {ftp_users}, transfer: {transfer}, backups: {backups} }}
  services: [nginx, php*-fpm, named, postfix, dovecot]
  packages: {{ allow: [nginx, php-fpm, mariadb-server, postfix, dovecot-core, vsftpd, bind9] }}
  checks: {{ nginx.test: [\"{bin}/nginx\", \"-t\"], php{PHP}-fpm.test: [\"{bin}/php-fpm{PHP}\", \"-t\"], php{OLDER_PHP}-fpm.test: [\"{bin}/php-fpm{OLDER_PHP}\", \"-t\"], named.check: [\"{bin}/named-checkconf\", \"-z\"], postfix.check: [\"{bin}/postfix\", check], dovecot.check: [\"{bin}/doveconf\", -n], vsftpd.check: [\"{bin}/vsftpd\", /etc/vsftpd.conf, -v] }}
  exec_allow: [{{ mariadb: [\"{bin}/mariadb\", --batch, --sandbox, --skip-column-names] }}, {{ mariadb-dump: [\"{bin}/mariadb-dump\", --single-transaction] }}, {{ postmap: [\"{bin}/postmap\", \"hash:{mail}/keel-panel-domains\", \"hash:{mail}/keel-panel-mailboxes\", \"hash:{mail}/keel-panel-aliases\"] }}, {{ mail.archive: [\"{bin}/tar\", --create, --file=-, \"--directory={maildirs}\", .] }}]
  products:
    panel: {{ user_prefix: hp_, drop_in_prefix: keel-panel-, account_roots: [ftp-users], classes: {{ {signing}backup: {{ archives: backups, homes: www, maildirs: maildirs, dumps: dumps }} }}{panel} }}
    dns: {{ drop_in_prefix: keel-dns- }}
  tools:
    getent: {bin}/getent
    useradd: {bin}/useradd
    userdel: {bin}/userdel
    groupadd: {bin}/groupadd
    groupdel: {bin}/groupdel
    usermod: {bin}/usermod
    setpriv: {bin}/setpriv
    systemctl: {bin}/systemctl
    dpkg_query: {bin}/dpkg-query
    shells: {shells}
    keel: {bin}/keel
    agent_dir: {agent}
    system_root: {system}
",
            signing = if self.path(KEYS).exists() {
                "mail_signing: {}, "
            } else {
                ""
            },
            www = self.path("www").display(),
            vhosts = self.path("vhosts").display(),
            pools = self.path(&format!("pools-{PHP}")).display(),
            older = self.path(&format!("pools-{OLDER_PHP}")).display(),
            zones = self.path("zones").display(),
            named = self.path("named").display(),
            certs = self.path("certs").display(),
            acme = self.path("acme").display(),
            dumps = self.path("dumps").display(),
            mail = self.path("mail").display(),
            dovecot = self.path("dovecot").display(),
            maildirs = self.path("maildirs").display(),
            ftp = self.path("ftp").display(),
            ftp_users = self.path("ftp-users").display(),
            transfer = self.path("transfer").display(),
            backups = self.path("backups").display(),
            bin = bin.display(),
            shells = self.path("shells").display(),
            agent = self.path("agent").display(),
            system = self.path("system").display(),
        )
    }

    pub(crate) fn set_up_signer(&self) {
        for (file, text, mode) in [
            ("system/usr/sbin/postconf", POSTCONF, 0o755),
            (
                "system/usr/bin/systemctl",
                "#!/bin/sh\necho active\n",
                0o755,
            ),
            ("system/etc/keel/mail-keys.key", &"5e".repeat(32), 0o600),
        ] {
            let path = self.path(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("a system directory");
            fs::write(&path, text).expect("a file of the signer");
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("its mode");
        }
        let keys = self.path(KEYS);
        fs::create_dir_all(&keys).expect("the folder of the keys");
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o750)).expect("its mode");
    }

    pub(crate) fn filter_of_the_server(&self) {
        let postconf = self.path("system/usr/sbin/postconf");
        let filtered = POSTCONF
            .replace(
                "pickup/unix/cleanup_service_name = keel-cleanup",
                "submission/inet/syslog_name = postfix/submission",
            )
            .replace(
                "\nnon_smtpd_milters =\n",
                "\nnon_smtpd_milters = inet:127.0.0.1:8891\n",
            );
        let filtered: Vec<&str> = filtered
            .lines()
            .filter(|line| !line.starts_with("keel-cleanup/"))
            .collect();
        fs::write(postconf, filtered.join("\n")).expect("a filter of the server");
    }

    pub(crate) fn home(&self, name: &str) -> PathBuf {
        self.bare_home(&format!("keel-panel-{name}"))
    }

    pub(crate) fn bare_home(&self, name: &str) -> PathBuf {
        fs::canonicalize(self.path("www"))
            .expect("the www root")
            .join(name)
    }

    pub(crate) fn add_account(&self, name: &str, uid: u32, home: &Path) {
        append(
            &self.path("passwd"),
            &format!(
                "{name}:x:{uid}:{uid}::{}:/usr/sbin/nologin\n",
                home.display()
            ),
        );
        append(&self.path("group"), &format!("{name}:x:{uid}:\n"));
    }

    pub(crate) fn lookups(&self, name: &str) -> usize {
        fs::read_to_string(self.path("getent.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.split_whitespace().any(|word| word == name))
            .count()
    }

    pub(crate) fn hide_once(&self, db: &str, name: &str) {
        fs::write(self.path(&format!("hide-{db}-{name}")), "")
            .expect("the marker of a hidden entry");
    }

    pub(crate) fn hold(&self, tool: &str) {
        fs::write(self.path(&format!("hold-{tool}")), "").expect("the hold of a stub");
    }

    pub(crate) fn release(&self, tool: &str) {
        fs::remove_file(self.path(&format!("hold-{tool}"))).expect("the hold of a stub goes");
    }

    pub(crate) fn pass_nginx_once(&self) {
        fs::write(self.path("pass-nginx"), "").expect("the pass of one held check");
    }

    pub(crate) fn held(&self, tool: &str) -> bool {
        self.path(&format!("held-{tool}")).exists()
    }

    pub(crate) fn refuse_mariadb_once(&self, answer: &str) {
        fs::write(self.path("mariadb-refusal"), format!("{answer}\n"))
            .expect("the refusal of the next mariadb call");
    }

    pub(crate) fn passwd_line(&self, user: &str) -> Option<String> {
        fs::read_to_string(self.path("passwd"))
            .unwrap_or_default()
            .lines()
            .find(|line| line.split(':').next() == Some(user))
            .map(str::to_owned)
    }

    fn flag(&self, tool: &str) -> PathBuf {
        self.path(&format!("{tool}.broken"))
    }

    pub(crate) fn break_check(&self, tool: &str, broken: bool) {
        if broken {
            fs::write(self.flag(tool), "").expect("the flag of a broken check");
        } else {
            fs::remove_file(self.flag(tool)).expect("the flag of a broken check is removed");
        }
    }

    pub(crate) fn check_pairs(&self) {
        fs::write(self.path("pairs-checked"), "").expect("the mark of a check of the pairs");
    }

    pub(crate) fn vhost(&self, domain: &str) -> PathBuf {
        self.path("vhosts")
            .join(format!("keel-panel-{domain}.conf"))
    }

    pub(crate) fn pool(&self, domain: &str) -> PathBuf {
        self.pool_of(PHP, domain)
    }

    pub(crate) fn pool_of(&self, version: &str, domain: &str) -> PathBuf {
        self.path(&format!("pools-{version}"))
            .join(format!("keel-panel-{domain}.conf"))
    }

    pub(crate) fn locked(&self, user: &str) -> bool {
        self.path(&format!("locked-{user}")).exists()
    }

    pub(crate) fn refuse_usermod(&self, user: &str, refused: bool) {
        let flag = self.path(&format!("refused-{user}"));
        if refused {
            fs::write(flag, "").expect("the flag of a refused account");
        } else {
            fs::remove_file(flag).expect("the flag of a refused account is removed");
        }
    }

    pub(crate) fn silence(&self, tool: &str, silent: bool) {
        let flag = self.path(&format!("{tool}.broken"));
        if silent {
            fs::write(flag, "").expect("the flag of a silent tool");
        } else {
            fs::remove_file(flag).expect("the flag of a silent tool is removed");
        }
    }

    pub(crate) fn fill(&self, op: &str, full: bool) {
        let flag = self.path(&format!("full-{op}"));
        if full {
            fs::write(flag, "").expect("the flag of a full disk");
        } else {
            fs::remove_file(flag).expect("the flag of a full disk is removed");
        }
    }

    pub(crate) fn install_vsftpd(&self) {
        fs::write(self.path("with-vsftpd"), "").expect("the package of vsftpd is marked installed");
    }

    pub(crate) fn lack(&self, package: &str, lacking: bool) {
        let flag = self.path(&format!("without-{package}"));
        if lacking {
            fs::write(flag, "").expect("the package is marked missing");
        } else {
            fs::remove_file(flag).expect("the package is marked installed");
        }
    }

    pub(crate) fn stop(&self, service: &str) {
        fs::write(self.path(&format!("stopped-{service}")), "")
            .expect("the service is marked stopped");
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.path("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn append(path: &Path, line: &str) {
    let mut text = fs::read_to_string(path).unwrap_or_default();
    text.push_str(line);
    fs::write(path, text).expect("the account file");
}

fn write_tool(path: &Path, body: &str) {
    let mut tee = Command::new("tee")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("tee starts");
    tee.stdin
        .take()
        .expect("the stdin of tee")
        .write_all(body.as_bytes())
        .expect("the stub is written");
    assert!(tee.wait().expect("tee ends").success());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("the stub mode");
}

pub(crate) async fn panel(site: &Site) -> Harness {
    composed(site).boot().await
}

pub(crate) fn composed(site: &Site) -> Builder {
    composed_with(site, "")
}

pub(crate) fn composed_ftp(site: &Site) -> Builder {
    site.install_vsftpd();
    let policy = site.policy("").replace("dovecot]\n", "dovecot, vsftpd]\n");
    composed_with_policy(site, &policy).module(&keel_system::audit::MODULE)
}

pub(crate) fn composed_data(site: &Site) -> Builder {
    let policy = site.policy("").replace("dovecot]\n", "dovecot, mariadb]\n");
    composed_with_policy(site, &policy)
}

pub(crate) fn composed_software(site: &Site, software: &SoftwareHost, packages: &str) -> Builder {
    let bin = site.path("bin").display().to_string();
    let own = format!("    systemctl: {bin}/systemctl\n    dpkg_query: {bin}/dpkg-query\n");
    let policy = site.policy("");
    assert!(policy.contains(&own), "{policy}");
    let kept = policy.replace(&own, "");
    let theirs: String = software
        .tools()
        .split(", ")
        .filter(|tool| {
            let (name, _) = tool.split_once(": ").expect("a named tool");
            !kept.contains(&format!("    {name}: "))
        })
        .map(|tool| format!("    {tool}\n"))
        .collect();
    let policy = policy
        .replace(&own, &theirs)
        .replace("allow: [nginx,", &format!("allow: [{packages}, nginx,"));
    composed_with_policy(site, &policy)
}

pub(crate) fn composed_bare(site: &Site) -> Builder {
    append(&site.path("group"), &format!("www-data:x:{WEB_GID}:\n"));
    composed_with(site, BARE)
}

pub(crate) fn composed_bare_as_self(site: &Site) -> (Builder, Option<u32>) {
    let uid = ids("-u")[0];
    if uid == 0 {
        return (composed_bare(site), Some(FIRST_UID));
    }
    if uid < BARE_UID_FLOOR {
        return (composed_bare(site), None);
    }
    let Some(web) = ids("-G").into_iter().find(|gid| *gid != uid) else {
        return (composed_bare(site), None);
    };
    append(&site.path("group"), &format!("www-data:x:{web}:\n"));
    let policy = site.policy(BARE).replace(
        &format!("uid_range: {{ from: {FIRST_UID}, to: {LAST_UID} }}"),
        &format!("uid_range: {{ from: {uid}, to: {uid} }}"),
    );
    (composed_with_policy(site, &policy), Some(uid))
}

fn ids(flag: &str) -> Vec<u32> {
    let output = Command::new("id").arg(flag).output().expect("id runs");
    assert!(output.status.success(), "id {flag} fails");
    String::from_utf8(output.stdout)
        .expect("id answers in text")
        .split_whitespace()
        .map(|id| id.parse().expect("a numeric id"))
        .collect()
}

fn composed_with(site: &Site, panel: &str) -> Builder {
    composed_with_policy(site, &site.policy(panel))
}

fn composed_with_policy(site: &Site, policy: &str) -> Builder {
    Harness::new()
        .product(&keel_panel::MANIFEST)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::stats::MODULE)
        .module(&keel_system::backup::MODULE)
        .section(
            "hosting",
            json!({ "transfer_dir": site.path("transfer").display().to_string() }),
        )
        .agent(policy)
}

pub(crate) fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("a result was expected, got {:?}", reply.error()))
}

pub(crate) async fn chosen(
    harness: &Harness,
    who: Who,
    function: &str,
    values: &[&str],
) -> Vec<String> {
    chosen_by(harness, harness.principal(who), function, values).await
}

pub(crate) fn without_sites(harness: &Harness, who: Who, function: &str) -> [Principal; 2] {
    let mut unpermitted = harness.principal(who).clone();
    unpermitted
        .grants
        .insert("hosting.site.read".to_owned(), false);
    let mut token = harness.principal(who).clone();
    token.scope = Scope::Functions(vec![function.to_owned()]);
    [unpermitted, token]
}

pub(crate) async fn chosen_by(
    harness: &Harness,
    caller: &Principal,
    function: &str,
    values: &[&str],
) -> Vec<String> {
    let query = json!({ "values": values, "search": "no-such-name", "cursor": "zzzz", "limit": 1 });
    let reply = harness.call_as_principal(caller, function, query).await;
    let mut found: Vec<String> = data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| choice["value"].as_str().expect("a value").to_owned())
        .collect();
    found.sort();
    found
}

pub(crate) async fn create(harness: &Harness, who: Who, name: &str) -> String {
    let reply = harness
        .call(who, "hosting.user.create", json!({ "name": name }))
        .await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

pub(crate) async fn seed_user(
    harness: &Harness,
    site: &Site,
    account: Id,
    name: &str,
    uid: u32,
    home: &str,
) -> String {
    let home = site.bare_home(home);
    fs::create_dir_all(&home).expect("the home of a seeded user");
    site.add_account(name, uid, &home);
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_user (id, account_id, name, uid, home, shell, state, confirmed, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, false, 'active', true, now(), now())",
            [
                id.as_str().into(),
                account.to_string().into(),
                name.into(),
                i64::from(uid).into(),
                home.display().to_string().into(),
            ],
        ))
        .await
        .expect("the row of a seeded user");
    id
}

pub(crate) async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

pub(crate) async fn eventually<F>(what: &str, mut done: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(crate) async fn state_becomes(harness: &Harness, id: &str, state: &str) {
    let sql = format!(
        "SELECT state || ' ' || coalesce(error, 'without an error') FROM hosting_user WHERE id = '{id}'"
    );
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let last = rows(harness, &sql).await;
        if last
            .first()
            .is_some_and(|row| row.split(' ').next() == Some(state))
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the hosting user {id} was not {state} within {PATIENCE:?}, the last state and error are {last:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn scheduler(harness: &Harness) -> Arc<Scheduler> {
    harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler")
}

pub(crate) async fn run_job(harness: &Harness, job: &str) {
    let scheduler = scheduler(harness);
    let waiting = Arc::clone(&scheduler);
    eventually("the cron leader takes the lock", async || {
        waiting.is_leader()
    })
    .await;
    let started = loop {
        match scheduler.run_now(job).await {
            Ok(started) => break started,
            Err(error) if error.key() == ERROR_RUNNING => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{job} did not start: {error:?}"),
        }
    };
    assert_eq!(
        scheduler.wait(started.run).await.expect("the run ends"),
        Outcome::Ok,
        "{job}"
    );
}
