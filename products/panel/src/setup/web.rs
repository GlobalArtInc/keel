use std::collections::BTreeMap;
use std::time::Duration;

use keel::setup::{Fault, Package, Refresh, Rights, Service, Setup};
use md5::{Digest, Md5};

const NGINX: &str = "nginx";
const PHP: &str = "php-fpm";
const NGINX_SERVICE: Service = Service {
    unit: "nginx.service",
    refresh: Refresh::Reload,
};
const PHP_OF_DEBIAN: &str = "php8.4-fpm";
const PHP_SERVICES: [(&str, Service); 3] = [
    ("php8.2-fpm", restarted("php8.2-fpm.service")),
    ("php8.3-fpm", restarted("php8.3-fpm.service")),
    (PHP_OF_DEBIAN, restarted("php8.4-fpm.service")),
];
const PACKAGES: [Package; 9] = [
    Package {
        name: NGINX,
        unit: Some(NGINX_SERVICE.unit),
    },
    Package {
        name: PHP,
        unit: Some("php8.4-fpm.service"),
    },
    module("php-curl"),
    module("php-gd"),
    module("php-intl"),
    module("php-mbstring"),
    module("php-mysql"),
    module("php-xml"),
    module("php-zip"),
];
const OS_RELEASE: &str = "/etc/os-release";
const NGINX_CONF: &str = "/etc/nginx/nginx.conf";
const NGINX_FOLDERS: [(&str, &str); 2] = [
    ("/etc/nginx/conf.d", ".conf"),
    ("/etc/nginx/sites-enabled", ""),
];
const OF_KEEL: &str = "keel-";
const CERTIFICATES: &str = "/etc/ssl/keel";
const DROP_INS: &str = "/etc/systemd/system/keel.service.d";
const DROP_IN: &str = "/etc/systemd/system/keel.service.d/keel-panel.conf";
const DROP_IN_TEXT: &str = "[Service]\nReadWritePaths=/var/lib/keel-panel-transfer\n";
const WRITABLE: &str = "ReadWritePaths=";
const TRANSFER: &str = "/var/lib/keel-panel-transfer";
const OPEN: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o755,
};
const PASSABLE: Rights = Rights {
    mode: 0o711,
    ..OPEN
};
const CLOSED: Rights = Rights {
    mode: 0o700,
    ..OPEN
};
const SHARED_FOLDERS: [&str; 3] = ["/var/www", "/etc/ssl", DROP_INS];
const FOLDERS: [(&str, Rights); 5] = [
    ("/var/lib/keel-panel-acme", OPEN),
    ("/var/lib/keel-panel-dumps", PASSABLE),
    ("/var/lib/keel-panel-backups", PASSABLE),
    (CERTIFICATES, CLOSED),
    (
        TRANSFER,
        Rights {
            user: "keel",
            group: "keel",
            mode: 0o700,
        },
    ),
];
const PLAIN: Rights = Rights {
    mode: 0o644,
    ..OPEN
};
const DPKG_QUERY: &str = "dpkg-query";
const UNKNOWN_PACKAGE: i32 = 1;
const APT_CACHE: &str = "apt-cache";
const NOT_IN_THE_LISTS: i32 = 100;
const SYSTEMCTL: &str = "systemctl";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const FOR_A_CHANGE: Duration = Duration::from_secs(60);

const fn module(name: &'static str) -> Package {
    Package { name, unit: None }
}

const fn restarted(unit: &'static str) -> Service {
    Service {
        unit,
        refresh: Refresh::Restart,
    }
}

type Held = BTreeMap<String, bool>;

pub(super) fn steps(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let held = held(setup)?;
    let is_whole = |package: &str| held.get(package) == Some(&true);
    let has_php = PHP_SERVICES.iter().any(|(package, _)| is_whole(package));
    let mut wanted = PACKAGES.to_vec();
    wanted.retain(|package| package.name == NGINX || !has_php || held.contains_key(package.name));
    if setup.is_check() {
        if !wanted.iter().all(|package| is_whole(package.name)) {
            needs_debian_13(setup)?;
        }
        php_is_known(setup, &held)?;
        let has_nginx = held.contains_key(NGINX);
        let is_prepared = setup.look(DROP_IN)?.is_some() && setup.look(CERTIFICATES)?.is_some();
        if !is_prepared || !has_nginx {
            ports_are_free(setup, has_nginx)?;
        }
        if !is_prepared {
            serves_nobody(setup)?;
        }
        if is_whole(NGINX) {
            nginx_accepts(setup)?;
        }
    }
    setup.install_after(&wanted, |setup, _| {
        let held = self::held(setup)?;
        php_is_known(setup, &held)
    })?;
    for folder in SHARED_FOLDERS {
        setup.folder(folder, OPEN)?;
    }
    for (folder, rights) in FOLDERS {
        setup.own_folder(folder, rights)?;
    }
    lets_keel_write(setup)?;
    for (package, service) in &PHP_SERVICES {
        if is_whole(package) || (!has_php && *package == PHP_OF_DEBIAN) {
            setup.service(service)?;
        }
    }
    setup.service(&NGINX_SERVICE)
}

fn held(setup: &Setup<'_>) -> Result<Held, Fault> {
    if !setup.has(DPKG_QUERY) {
        return Ok(Held::new());
    }
    let format = "-f=${db:Status-Status}\\t${Package}\\n";
    let packages = setup
        .ask(DPKG_QUERY, &["-W", format], FOR_A_QUESTION)?
        .whole()?;
    let lines = packages
        .out
        .lines()
        .filter_map(|line| line.split_once('\t'));
    Ok(lines
        .filter(|(state, _)| !matches!(*state, "not-installed" | "config-files"))
        .map(|(state, package)| (package.to_owned(), state == "installed"))
        .collect())
}

fn needs_debian_13(setup: &Setup<'_>) -> Result<(), Fault> {
    let release = setup.text(OS_RELEASE)?.unwrap_or_default();
    let value = |name: &str| {
        let mut lines = release.lines();
        lines
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map_or("", |value| value.trim_matches('"'))
    };
    match (value("ID"), value("VERSION_ID")) {
        ("debian", "13") => Ok(()),
        (id, version) => Err(Fault::refused(
            "not_debian",
            format!(
                "the web server of keel is installed on Debian 13 only, and this server runs {}",
                format!("{id} {version}").trim()
            ),
        )),
    }
}

fn php_is_known(setup: &Setup<'_>, held: &Held) -> Result<(), Fault> {
    let is_whole = |package: &str| held.get(package) == Some(&true);
    let has_known = PHP_SERVICES.iter().any(|(package, _)| is_whole(package));
    if has_known || held.contains_key(PHP_OF_DEBIAN) {
        return Ok(());
    }
    let brought = match is_whole(PHP) {
        true => held.keys().cloned().collect::<Vec<_>>().join(" "),
        false => offered(setup)?,
    };
    let is_fpm =
        |package: &&str| *package != PHP && package.starts_with("php") && package.ends_with("-fpm");
    let brought: Vec<&str> = brought.split([' ', ',', '|']).filter(is_fpm).collect();
    if brought.is_empty() || brought.contains(&PHP_OF_DEBIAN) {
        return Ok(());
    }
    Err(Fault::refused(
        "php_version",
        format!(
            "the package {PHP} of this server stands for {}, and keel runs sites on PHP 8.2, 8.3 and 8.4. Install {PHP_OF_DEBIAN} with the modules the sites need and run the setup again",
            brought.join(", ")
        ),
    ))
}

fn offered(setup: &Setup<'_>) -> Result<String, Fault> {
    if !setup.has(APT_CACHE) {
        return Ok(String::new());
    }
    let args = ["show", "--no-all-versions", PHP];
    let shown = setup.ask(APT_CACHE, &args, FOR_A_QUESTION)?;
    if shown.status.code() == Some(NOT_IN_THE_LISTS) {
        return Ok(String::new());
    }
    let shown = shown.whole()?.out;
    let mut lines = shown.lines();
    let depends = lines.find_map(|line| line.strip_prefix("Depends:"));
    Ok(depends.unwrap_or_default().to_owned())
}

fn ports_are_free(setup: &Setup<'_>, has_nginx: bool) -> Result<(), Fault> {
    let args = ["is-active", NGINX_SERVICE.unit];
    let state = setup.ask(SYSTEMCTL, &args, FOR_A_QUESTION)?.out;
    let is_ours = has_nginx && matches!(state.trim(), "active" | "reloading");
    let args = ["-Hltnp", "sport = :80 or sport = :443"];
    let listening = setup.ask("ss", &args, FOR_A_QUESTION)?.whole()?.out;
    let mut others = Vec::new();
    for line in listening.lines().filter(|line| !line.trim().is_empty()) {
        let quoted = line.split_once("((\"").map(|(_, rest)| rest);
        let holder = quoted.and_then(|rest| rest.split('"').next());
        if is_ours && holder.is_none_or(|holder| holder == NGINX) {
            continue;
        }
        let is_address = |field: &&str| field.ends_with(":80") || field.ends_with(":443");
        let address = line.split_whitespace().find(is_address);
        others.push(format!(
            "{} is held by {}",
            address.unwrap_or("one of them"),
            holder.unwrap_or("a program ss does not name")
        ));
    }
    if others.is_empty() {
        return Ok(());
    }
    Err(Fault::refused(
        "port_taken",
        format!(
            "nginx needs the ports 80 and 443, and another program listens there: {}. Stop it or move it to other ports and run the setup again",
            others.join(", ")
        ),
    ))
}

fn serves_nobody(setup: &Setup<'_>) -> Result<(), Fault> {
    let mut files = Vec::new();
    if setup.look(NGINX_CONF)?.is_some() {
        files.push(NGINX_CONF.to_owned());
    }
    for (folder, end) in NGINX_FOLDERS {
        let mut names = setup.names(folder)?;
        names.retain(|name| {
            name.ends_with(end) && !name.starts_with('.') && !name.starts_with(OF_KEEL)
        });
        files.extend(names.iter().map(|name| format!("{folder}/{name}")));
    }
    if files.is_empty() {
        return Ok(());
    }
    let args = ["-W", "-f=${Conffiles}\\n", "nginx*"];
    let known = setup.ask(DPKG_QUERY, &args, FOR_A_QUESTION)?;
    let known = match known.status.code() {
        Some(UNKNOWN_PACKAGE) => String::new(),
        _ => known.whole()?.out,
    };
    let mut own = Vec::new();
    for file in files {
        let text = setup.text(&file)?.unwrap_or_default();
        let digest = format!("{:x}", Md5::digest(text));
        if !known.split_whitespace().any(|word| word == digest) {
            own.push(file);
        }
    }
    if own.is_empty() {
        return Ok(());
    }
    Err(Fault::refused(
        "own_nginx_conf",
        format!(
            "nginx on this server has a configuration of somebody else: {}. The setup leaves it as it is. If nothing needs it, move these files away or put back those of the package and run the setup again; else put the sites of keel on another server",
            own.join(", ")
        ),
    ))
}

fn nginx_accepts(setup: &Setup<'_>) -> Result<(), Fault> {
    let answer = setup.ask(NGINX, &["-t"], FOR_A_CHANGE)?;
    match answer.status.success() {
        true => Ok(()),
        false => Err(Fault::refused(
            "nginx_check",
            format!("nginx -t refuses the configuration: {}", answer.err.trim()),
        )),
    }
}

fn lets_keel_write(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let drop_in = setup.file(DROP_IN)?;
    let is_written = match drop_in.content() {
        None => setup.write(&drop_in, DROP_IN_TEXT.as_bytes(), PLAIN, None)?,
        Some(text) if names_transfer(&String::from_utf8_lossy(text)) => false,
        Some(_) => {
            return Err(Fault::refused(
                "own_drop_in",
                format!(
                    "{DROP_IN} does not let keel.service write {TRANSFER}; the setup leaves the file as it is. Add this line to its section [Service] and run the setup again: {WRITABLE}{TRANSFER}"
                ),
            ));
        }
    };
    if (is_written || is_unread(setup)?) && setup.plan("systemctl daemon-reload") {
        setup.done(SYSTEMCTL, &["daemon-reload"], FOR_A_CHANGE)?;
        setup.say("keel.service may write the files of uploads after its next restart");
    }
    Ok(())
}

fn names_transfer(text: &str) -> bool {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix(WRITABLE))
        .flat_map(str::split_whitespace)
        .any(|path| path.trim_start_matches(['-', '+']) == TRANSFER)
}

fn is_unread(setup: &Setup<'_>) -> Result<bool, Fault> {
    let args = [
        "show",
        "--property=NeedDaemonReload,ReadWritePaths",
        "keel.service",
    ];
    let shown = setup.ask(SYSTEMCTL, &args, FOR_A_QUESTION)?.whole()?.out;
    let is_waiting = shown.lines().any(|line| line == "NeedDaemonReload=yes");
    Ok(is_waiting && !names_transfer(&shown))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::{MutexGuard, PoisonError};

    use keel::sdk::serde_json::{self, Value, json};
    use keel::setup::Asked;

    use super::*;
    use crate::setup::tests::ONE_AT_A_TIME;

    const INSTALLER: &str = include_str!("../../../../deploy/install.sh");
    const STOCK: &str = "include /etc/nginx/conf.d/*.conf;\n";
    const PHP_84: &str = "Package: php-fpm\nDepends: php8.4-fpm\n";
    const PHP_85: &str = "Package: php-fpm\nDepends: php8.5-fpm, php-common\n";
    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $1" >>"$here/log"
[ "$1" = install ] || { [ ! -e "$here/fresh" ] || cp "$here/fresh" "$here/offered"; exit 0; }
for name; do
  case $name in nginx | php-*) printf 'installed\t%s\n' "$name" >>"$here/packages" ;; esac
  case $name in
    php-fpm) printf 'installed\tphp8.4-fpm\n' >>"$here/packages"; unit=php8.4-fpm.service ;;
    nginx) mkdir -p "$here/etc/nginx"; cp "$here/stock" "$here/etc/nginx/nginx.conf"; unit=nginx.service ;;
    *) continue ;;
  esac
  : >"$here/enabled-$unit"
  : >"$here/active-$unit"
done
"#;
    const DPKG_QUERY_SCRIPT: &str = r#"case $2 in
  *Conffiles*) cat "$here/conffiles" ;;
  *Package*) cat "$here/packages" ;;
  *) grep -w -- "$3" "$here/packages" | cut -f1 | grep . ;;
esac
"#;
    const SYSTEMCTL_SCRIPT: &str = r#"case $1 in
  is-enabled) [ -e "$here/enabled-$2" ] && echo enabled || echo disabled ;;
  is-active) [ -e "$here/active-$2" ] && echo active || echo inactive ;;
  show) cat "$here/shown" ;;
  *) echo "$*" >>"$here/log" ;;
esac
case $1 in
  enable) : >"$here/enabled-$2" ;;
  start) : >"$here/active-$2" ;;
  daemon-reload) : >"$here/shown" ;;
esac
"#;
    const NGINX_SCRIPT: &str = r#"[ ! -e "$here/broken" ] || { echo "[emerg] broken" >&2; exit 1; }
"#;
    const CHECK: Asked = Asked {
        check: true,
        json: false,
        turn_on: false,
    };
    const APPLY: Asked = Asked {
        check: false,
        ..CHECK
    };
    const TURN_ON: Asked = Asked {
        turn_on: true,
        ..APPLY
    };

    struct Room {
        temporary: tempfile::TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        fn empty() -> Self {
            let room = Self {
                _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
                temporary: tempfile::tempdir().unwrap(),
            };
            for folder in ["run", "var/lib", "etc/systemd/system"] {
                fs::create_dir_all(room.path(folder)).unwrap();
            }
            for (name, script) in [
                ("apt-get", APT_GET),
                (DPKG_QUERY, DPKG_QUERY_SCRIPT),
                (SYSTEMCTL, SYSTEMCTL_SCRIPT),
                (NGINX, NGINX_SCRIPT),
                ("ss", "cat \"$here/ports\"\n"),
                (APT_CACHE, "cat \"$here/offered\"\n"),
            ] {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script));
                fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
            }
            let ours = fs::metadata(room.path("run")).unwrap();
            let (user, group) = (ours.uid(), ours.gid());
            let digest = Md5::digest(STOCK);
            for (file, text) in [
                ("etc/passwd", format!("root:x:{user}:0\nkeel:x:{user}:0\n")),
                ("etc/group", format!("root:x:{group}:\nkeel:x:{group}:\n")),
                (OS_RELEASE, "ID=debian\nVERSION_ID=\"13\"\n".to_owned()),
                ("conffiles", format!("\n {NGINX_CONF} {digest:x}\n")),
                ("stock", STOCK.to_owned()),
                ("packages", "installed\tbind9\n".to_owned()),
                ("offered", PHP_84.to_owned()),
                ("ports", String::new()),
                ("shown", String::new()),
            ] {
                room.put(file, &text);
            }
            room
        }

        fn with_nginx() -> Self {
            let room = Self::empty();
            room.put("packages", "installed\tnginx\n");
            room.put(NGINX_CONF, STOCK);
            room.put("enabled-nginx.service", "");
            room.put("active-nginx.service", "");
            room.put("ports", &held_by("80", NGINX));
            room
        }

        fn path(&self, path: &str) -> PathBuf {
            self.temporary.path().join(path.trim_start_matches('/'))
        }

        fn put(&self, path: &str, text: &str) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.path(path)).unwrap()
        }

        fn remove(&self, path: &str) {
            fs::remove_file(self.path(path)).unwrap();
        }

        fn run(&self, asked: Asked) -> Result<Vec<String>, Fault> {
            let mut said = Vec::new();
            let mut say = |line: &str| said.push(line.to_owned());
            Setup::new(self.temporary.path(), asked, &mut say).run(steps)?;
            Ok(said)
        }

        fn json(&self) -> Value {
            let before = self.files();
            let mut say = |_: &str| {};
            let mut setup = Setup::new(self.temporary.path(), CHECK, &mut say);
            let answer = setup.answer(steps).unwrap();
            assert_eq!(self.files(), before);
            serde_json::from_str(&answer).unwrap()
        }

        fn files(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let (mut files, mut left) = (BTreeMap::new(), vec![self.path("")]);
            while let Some(folder) = left.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path == self.path("run/keel-setup") {
                        continue;
                    }
                    let found = fs::symlink_metadata(&path).unwrap();
                    let mut bytes = Vec::new();
                    if found.is_dir() {
                        left.push(path.clone());
                    } else {
                        bytes = fs::read(&path).unwrap();
                    }
                    files.insert(path, (found.mode(), bytes));
                }
            }
            files
        }
    }

    fn held_by(port: &str, program: &str) -> String {
        format!("LISTEN 0 511 0.0.0.0:{port} 0.0.0.0:* users:((\"{program}\",pid=7,fd=5))\n")
    }

    #[test]
    fn an_empty_server_gets_what_the_installer_prepares_and_a_repeat_changes_nothing() {
        let room = Room::empty();
        let names = PACKAGES.map(|package| package.name);
        assert!(INSTALLER.contains(&format!("PANEL_PACKAGES=({} mariadb", names.join(" "))));
        let answer = room.json();
        assert_eq!(answer["refusal"], Value::Null);
        assert_eq!(answer["packages"], json!(names));
        assert_eq!(
            answer["changes"],
            json!([
                format!("install {}", names.join(" ")),
                "make /var/www",
                "make /etc/ssl",
                "make /etc/systemd/system/keel.service.d",
                "make /var/lib/keel-panel-acme",
                "make /var/lib/keel-panel-dumps",
                "make /var/lib/keel-panel-backups",
                "make /etc/ssl/keel",
                "make /var/lib/keel-panel-transfer",
                "write /etc/systemd/system/keel.service.d/keel-panel.conf",
                "systemctl daemon-reload",
                "enable php8.4-fpm.service",
                "start php8.4-fpm.service",
                "enable nginx.service",
                "start nginx.service",
            ])
        );
        room.run(APPLY).unwrap();
        for (path, mode) in [
            ("/var/www", 0o755),
            ("/var/lib/keel-panel-acme", 0o755),
            ("/var/lib/keel-panel-dumps", 0o711),
            ("/var/lib/keel-panel-backups", 0o711),
            ("/etc/ssl/keel", 0o700),
            (TRANSFER, 0o700),
            (DROP_IN, 0o644),
        ] {
            let found = fs::metadata(room.path(path)).unwrap().mode();
            assert_eq!(found & 0o7777, mode, "{path}");
        }
        assert_eq!(room.read(DROP_IN), DROP_IN_TEXT);
        assert!(INSTALLER.contains(r#""[Service]" "ReadWritePaths=$PANEL_TRANSFER""#));
        assert_eq!(room.read(NGINX_CONF), STOCK);
        let log = "apt-get update\napt-get install\ndaemon-reload\n";
        assert_eq!(room.read("log"), log);

        room.put("ports", &held_by("80", NGINX));
        let before = room.files();
        for asked in [CHECK, APPLY, TURN_ON] {
            assert_eq!(room.run(asked).unwrap(), ["nothing to change"]);
        }
        assert_eq!(room.files(), before);
    }

    #[test]
    fn a_prepared_server_keeps_its_own_settings_and_the_modules_somebody_removed() {
        let room = Room::empty();
        room.run(APPLY).unwrap();
        room.put(
            "packages",
            "installed\tnginx\nconfig-files\tphp-curl\ninstalled\tphp8.4-fpm\n",
        );
        room.put(NGINX_CONF, "worker_connections 4096;\n");
        room.put("/etc/nginx/conf.d/own.conf", "server { }\n");
        room.put(DROP_IN, &(DROP_IN_TEXT.to_owned() + "MemoryMax=4G\n"));
        room.put("ports", &held_by("443", "haproxy"));
        let before = room.files();
        assert_eq!(room.run(TURN_ON).unwrap(), ["nothing to change"]);
        assert_eq!(room.files(), before);

        let packages = room.read("packages") + "half-configured\tphp-gd\n";
        room.put("packages", &packages);
        assert_eq!(room.json()["packages"], json!(["php-gd"]));
    }

    #[test]
    fn a_reload_that_was_cut_off_is_made_good_and_a_service_switched_off_waits_for_turn_on() {
        let room = Room::empty();
        room.run(APPLY).unwrap();
        let waiting = "ReadWritePaths=/var/lib/keel /run/keel\nNeedDaemonReload=yes\n";
        room.put("shown", waiting);
        assert_eq!(room.json()["changes"], json!(["systemctl daemon-reload"]));
        room.put(
            "shown",
            &waiting.replace(" /run/keel", &format!(" {TRANSFER}")),
        );
        assert_eq!(room.json()["changes"], json!([]));

        room.remove("active-nginx.service");
        room.remove("enabled-nginx.service");
        room.remove("log");
        room.run(APPLY).unwrap();
        assert!(!room.path("log").exists());
        room.run(TURN_ON).unwrap();
        let log = "enable nginx.service\nstart nginx.service\n";
        assert_eq!(room.read("log"), log);
    }

    #[test]
    fn what_belongs_to_somebody_else_is_refused_before_anything_changes() {
        type Case = (&'static str, &'static str, fn(&Room));
        let cases: [Case; 13] = [
            ("not_debian", "ubuntu 24.04", |room| {
                room.put(OS_RELEASE, "ID=ubuntu\nVERSION_ID=\"24.04\"\n");
            }),
            ("port_taken", "0.0.0.0:443 is held by haproxy", |room| {
                room.put(
                    "ports",
                    &(held_by("80", NGINX) + &held_by("443", "haproxy")),
                );
            }),
            ("port_taken", "0.0.0.0:80 is held by nginx", |room| {
                room.remove("active-nginx.service");
            }),
            ("port_taken", "[::]:80 is held by a program", |room| {
                room.remove("active-nginx.service");
                room.put("ports", "LISTEN 0 511 [::]:80 [::]:*\n");
            }),
            ("port_taken", "0.0.0.0:80 is held by nginx", |room| {
                room.put("packages", "installed\tbind9\n");
            }),
            ("php_version", "stands for php8.5-fpm", |room| {
                room.put("offered", PHP_85);
            }),
            ("php_version", "stands for php8.5-fpm", |room| {
                let packages = ["nginx", PHP, "php8.5-fpm"];
                room.put(
                    "packages",
                    &packages.map(|name| format!("installed\t{name}\n")).concat(),
                );
            }),
            ("own_nginx_conf", NGINX_CONF, |room| {
                room.put(NGINX_CONF, "http { }\n");
            }),
            ("own_nginx_conf", NGINX_CONF, |room| {
                room.put(DROP_IN, DROP_IN_TEXT);
                room.put(NGINX_CONF, "http { }\n");
            }),
            ("own_nginx_conf", "/etc/nginx/conf.d/shop.conf", |room| {
                room.put("/etc/nginx/conf.d/keel-panel-1.conf", "server { }\n");
                room.put("/etc/nginx/conf.d/shop.conf", "server { }\n");
            }),
            ("own_nginx_conf", "/etc/nginx/sites-enabled/shop", |room| {
                room.put("packages", "config-files\tnginx\n");
                room.put("ports", "");
                room.put("/etc/nginx/sites-enabled/shop", "server { }\n");
            }),
            ("nginx_check", "[emerg] broken", |room| {
                room.put("broken", "");
            }),
            ("own_drop_in", DROP_IN, |room| {
                room.put(DROP_IN, "[Service]\nMemoryMax=4G\n");
            }),
        ];
        for (key, named, spoil) in cases {
            let room = Room::with_nginx();
            assert_eq!(room.json()["refusal"], Value::Null);
            spoil(&room);
            let before = room.files();
            let refused = room.run(TURN_ON).unwrap_err();
            assert!(refused.to_string().contains(named), "{refused}");
            assert_eq!(room.files(), before, "{key}");
            assert_eq!(room.json()["refusal"]["key"], key);
        }
    }

    #[test]
    fn a_newer_php_that_only_fresh_lists_know_stops_the_setup_before_the_packages() {
        let room = Room::empty();
        room.put("fresh", PHP_85);
        let refused = room.run(APPLY).unwrap_err();
        assert!(refused.to_string().contains("php8.5-fpm"), "{refused}");
        assert_eq!(room.read("log"), "apt-get update\n");
        assert!(!room.path(TRANSFER).exists() && !room.path(DROP_IN).exists());
    }
}
