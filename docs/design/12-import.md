# Import from another panel

Status: design for briefs. Stage 1 (DNS) targets 0.6.0, the first release after 0.5.1; stage 2
(hosting) targets 0.8.0. Nothing here is built yet.

The source is named by its directory, `mgr5`; texts say "another panel". Two flavours share one
reader and one archive format:

- **hosting flavour**: the hosting panel of `/usr/local/mgr5`, settings in sqlite (or MySQL),
  zones in bind files or in a PowerDNS `gmysql` database;
- **DNS flavour**: the DNS panel of the same family. Version 5 lives in `/usr/local/mgr5` like the
  hosting panel. **Version 6 does not**: its vendor documentation puts it in a directory of its own
  under `/opt`, with its settings in a MySQL database and PowerDNS keeping one MySQL database per
  name space (see "Unverified facts"). The reader therefore finds version 6 by a glob, never by a literal path.

Vocabulary: the reader and every repository text avoid the vendor's product and company names, which
`hack/check-vocabulary.sh` hashes (its company name is one of them, and it is part of the version 6
path). The reader identifies files by content and globs (`etc/*.db` holding the tables `users` and
`domain`; `etc/*.conf.d/db.conf`; `/opt/*/*/etc/*.conf` holding `PdnsDBHost`). Table and column
names of the source appear as they are: they are data, not names of products.

## 1. Decisions

| # | Decision | Rejected, one line each |
|---|----------|-------------------------|
| D1 | A **reader** run by root on the source writes **one tar archive** to a file or to stdout; the target checks and imports it. The recommended call writes nothing on the source: `ssh root@old 'python3 - --parts dns' < read-mgr5.py > old.tar` | target pulls over ssh: the unprivileged Keel process would hold a root credential to another machine · the vendor's HTTP API: same core and lock as the panel's own command, and it hides the hashes · AXFR plus a list of names: needs a change of the source's transfer ACL, gives neither owners nor mail, sites or slave zones |
| D2 | The reader is **one Python 3 file, stdlib only, Python ≥ 3.6**, at most 1350 lines of 110 characters, plain enough for the administrator who runs it as root to audit, which reads files and opens databases read-only and does nothing else. Only external programs: `mysql` and `mysqldump`, through an allowlist | POSIX shell: no sqlite reader without the `sqlite3` CLI, which a source rarely has · a static Rust binary: not readable by an administrator, and a sqlite engine would cost the `keel` binary ~1 MB of a 0.3 MB margin |
| D3 | The reader is **dumb**: it copies rows of allowlisted columns to JSON and zone files as raw bytes. **All interpretation happens on the target**, in Rust, under limits, fuzzed | interpreting on the source: two parsers in two languages, and the untrusted side would decide |
| D4 | The archive is **untrusted input**. It is parsed by the unprivileged `keel` process in the new module `import`; file contents (stage 2) are extracted by a worker running **as the target uid** of the hosting user, never as root | parsing content in the agent as root |
| D5 | Every object is created **through the functions of the module that owns it**, invoked as the importing administrator, so their validation, limits, audit and after-commit host work apply. Where a function cannot take what the import carries (no template, a foreign hash), the owning module adds an **internal** sibling (`.internal()`, reachable only through `invoke`) that shares the create code. `import` never writes another module's table | the import writing tables directly; a rehearsal through savepoints, which needs a dispatcher change and still would not see the host refusals that happen after commit |
| D6 | One module `import` (crate `products/import`, `keel-import`), named by **both** bundles `dns` and `panel`, so it is loaded once when either is enabled, and it imports the parts whose functions the installation has. It depends on no product crate; it reaches them by function name | a module per product: two plans and two runs of one archive on an installation with both products · a platform module: product knowledge in `keel-system` |
| D7 | **Panel logins get new passwords**; mailbox, FTP and MariaDB hashes are **carried** when their scheme is one the target daemon verifies, otherwise a new password is issued. New passwords are sealed in `import_secret` and answered **once** by a download | carrying `$1$` panel hashes into `auth`: a legacy verifier in the security core for a handful of logins · decrypting mailbox passwords with the panel's key: puts every plaintext in the archive and makes the reader handle a private key |
| D8 | Admin-level only, no license feature | gating migration from another product behind an edition |

## 2. Transport

### The reader, `read-mgr5.py`

- Lives at `products/import/reader/read-mgr5.py`; embedded in the binary (`include_bytes!`) and served
  by `import.reader` (a `download`: admin, unowned, no parameters, `GET` or `POST`, named
  `read-mgr5.py`, `text/x-python; charset=utf-8`; nothing of the installation is in it); shipped in
  the release archive as `share/import/read-mgr5.py` with mode 0644 (`hack/check-release.sh` proves it
  is there and equal to the file of the tree; the installer and the updater take any regular file, so
  they need no list), so the Ed25519-signed channel manifest covers it through the archive's sha256.
  The `file` page of the add wizard carries a `note` (see `pages[].note` in
  [10-contracts.md](10-contracts.md)): the sentence, the command to copy
  `ssh root@old 'python3 - --parts users,dns' < read-mgr5.py > old.tar` and the button that downloads
  the reader. The operator manual shows the command lines and the file's sha256.
- Flags: `--parts dns|users|web|mail|db|ftp|certs|cron|all` (default `dns`), `--content` (stage 2:
  document roots, maildirs, dumps), `--out FILE|-` (default `-`), `--root DIR` (a mounted copy of
  the source's `/`, used by the tests and for an offline read), `--settings PATH` to choose one
  settings database when several match.
- What it reads, in order:
  1. **Settings.** sqlite: copy `X.db` and `X.db-wal` (never `-shm`) into a private `0700`
     directory under `/dev/shm` (else `$TMPDIR`), twice; when both copies hash alike, open the copy
     with `sqlite3`; else retry up to 5 times, then fail asking to run when the panel is idle.
     MySQL (when `etc/*.conf.d/db.conf` exists, or the version-6 config names `DBType mysql`): read
     `DBHost`, `DBUser`, `DBPassword`, `DBName` (key and value split by space or `=`), write a `0600`
     `--defaults-extra-file` into the private directory, run `mysql --batch` with
     `SET SESSION TRANSACTION /*!50605 READ ONLY, */ ISOLATION LEVEL REPEATABLE READ; START TRANSACTION WITH CONSISTENT SNAPSHOT`
     (5.5 lacks the read-only statement and is still found on old servers), `--local-infile=0`, the
     character set `binary` (text arrives as the bytes the name server serves) and
     `MYSQL_HISTFILE=/dev/null`. Root's unix-socket login is tried when no password is configured.
  2. **Tables**: only the allowlist below, only the columns of the allowlist that exist; the actual
     column list goes into the manifest. Never read: `users.passwd`, `users.safepasswd`,
     `email.password`, `email.depr_password`, `db_server.password`, `slave_ns.username/password`,
     anything of `core_slaveserver` but its name.
  3. **Zones.** PowerDNS `gmysql` (`launch=` in `pdns.conf` and `pdns.d/*.conf` under `/etc/powerdns`
     or `/etc/pdns`; `gmysql-host|port|socket|user|password|dbname`; for version 6 `PdnsDBHost`,
     `PdnsDBUser`, `PdnsDBPassword` and the default name space as the database): `domains(id, name,
     type, master)` and `records(domain_id, name, type, content, ttl, prio, disabled)` of the
     domains the settings list, plus the **count** of `cryptokeys` and `domainmetadata` rows per
     domain, never their content. A named instance `gmysql:<name>` likewise; `launch=bind` reads the
     file of `bind-config`; any other backend, or two supported ones, fails the part by name and
     never falls through to another source. bind: `named.conf` from
     `/etc/bind/named.conf` or `/etc/named.conf`, `include` followed four deep under `/etc`, the
     `directory` option, `zone "N" { file "F"; masters {…}; }` by a small regex; each listed zone's
     file copied raw, at most 16 MiB. A zone of the settings that no source holds is listed in
     `skipped`; one declared in several views is taken from no view or from the view named
     `external` or `public`, else listed: internal addresses must not become public.
  4. **Mail** (`--parts mail`): `/etc/dovecot/dovecot.passwd`, else `/etc/dovecot/dovecot-passwd`,
     fields 1 and 2 only (address, hash).
  5. Stage 2 parts: `ftp_users`; `mysql.user` (`User, Host, plugin, authentication_string`) for the
     users granted on the panel's databases; certificates by the `sslcert` rows under
     `/var/www/httpd-cert/<owner>/<name>.{crt,key,ca}`; crontabs `/var/spool/cron/crontabs/<user>`
     or `/var/spool/cron/<user>`; with `--content`: each document root (only when it lies inside the
     owner's home), each `email.path` maildir, and `mysqldump --single-transaction
     --skip-lock-tables --routines --triggers --events --hex-blob --default-character-set=utf8mb4`
     per MySQL database.
- Rules: every source file opened `O_RDONLY | O_NOATIME | O_NOFOLLOW` (root holds `CAP_FOWNER`),
  directories walked by descriptor, a symbolic link followed only when root owns it, hard links and
  special files skipped and listed; `subprocess` only through one function whose first argument must be `mysql` or
  `mysqldump`; the private directory removed in `finally` and on `SIGINT`/`SIGTERM`; output created
  with `O_EXCL` mode `0600` and removed on failure; stderr prints the counts, the skipped items and
  the archive's sha256. Exit code 0: every requested part is in the archive; 3: a part failed, it is
  absent from the archive and from `parts` and named in the last lines; anything else: no archive.
- An archive the target would refuse (its limits below) is refused by the reader already.
  It never calls `mgrctl` or anything else of the panel, never writes under the panel's tree.
- Allowlist (hosting flavour; the DNS flavour reads `users` and `domain` and lists its own table
  names into the manifest): `users(id,name,active,level,home,fullname,uid,gid,shell,parent?,
  owner?)`, `userprops(users,name,value)` for `name='email'` only, `domain(id,name,name_idn,users,
  dtype,comment)`, `core_dnssec_domain(*)` names only, `webdomain(id,name,name_idn,docroot,active,
  users,php,php_mode,php_cgi_version,secure,ssl_cert,ssl_cert_id,redirect_http,redirect_www,hsts,
  nodejs,python,nginx_proxy,autosubdomain,cgi)`, `webdomain_alias(name,name_idn,webdomain)`,
  `webdomain_ipaddr(value,webdomain)`, `ipaddr(name)`, `emaildomain(id,name,name_idn,defaction,
  redirval,active,users)`, `email(id,name,domain,maxsize,path,active)`, `email_alias(name,email)`,
  `email_forward(name,email)`, `email_responder(email)` count only, `db_server(id,name,type,host)`,
  `db_assign(id,name,users,db_server)`, `db_cache(db_assign,size)`, `sslcert(id,name,users,
  valid_after,type,letsencrypt)`, `ftp_users(id,name,home,passwd,hash,active,enabled,users)`,
  `core_slaveserver(name)`.

### The archive, format `keel-import-mgr5` version 1

An uncompressed POSIX tar (stdlib `tarfile`, format `PAX`). Member names come from a fixed grammar:

```
panel/<table>.json             {"columns":[…],"rows":[[…],…]}
dns/pdns/domains.json, dns/pdns/records.json, dns/pdns/signed.json
dns/bind/index.json            [{"zone","file":"dns/bind/<n>.zone","masters":[…],"type"}]
dns/bind/<n>.zone              raw bytes
mail/passwd.json               [{"address","hash"}]
mysql/users.json               [{"user","host","plugin","hash"}]
certs/<n>.crt|.key|.ca
cron/<n>.txt                   with cron/index.json [{"user","file"}]
content/site/<webdomain id>/…  content/mail/<email id>/…  content/db/<db_assign id>.sql
keel-import/manifest.json      last member
```

`manifest.json`: `format`, `version`, `reader` (version string), `createdAt`, `source` (`id` = the
first 16 hex of sha256 of `/etc/machine-id` and the settings path, `flavour`, `panelVersion` when a
file states it, `os`), `parts`, `schema` (the columns found per table), `members` (`name`, `size`,
`sha256`), `skipped` (path and reason). It lists every file; a directory carries no data and may be
left out, and one that is listed ends in `/`. Text that is not UTF-8 in a database is replaced
visibly and the row is listed in `skipped`. A file name that is not UTF-8 cannot be a member: the
content of stage 2 lists such a file in `skipped` and does not carry it.

### Intake on the target

- The drop directory `<data_dir>/import/` (`keel:keel 0700`). The operator puts the file there
  (`install -o keel -m 0600 old.tar /var/lib/keel/import/`), or uploads it through
  `import.source.upload` (`upload`, at most 64 MiB, enough for any DNS archive).
- `import.source.add { name }` names a file of the drop directory, `^[A-Za-z0-9._-]{1,100}$`,
  never a path, opened relative to the directory with `O_NOFOLLOW` (the directory itself is opened
  with `O_NOFOLLOW` too; `<data_dir>` may be a link). An upload lands as `.upload-<id>` (`0600`) and
  is linked to its name only when complete, never over an existing file; staged files older than an
  hour are removed when the directory is opened for the next upload. Delete removes a file only when
  no other source names it, its size and sha256 are those of a snapshot of the source, and the name
  still points at the file it hashed.
- Parsing limits (refusal before reading further, naming the member): the
  archive ≤ 64 GiB; ≤ 200 000 members; a metadata member (`panel/`, `dns/`, `mail/`, `mysql/`,
  `certs/`, `cron/`, `keel-import/`) ≤ 64 MiB and ≤ 256 MiB in sum; a zone file ≤ 16 MiB, a line ≤
  64 KiB; a table ≤ 500 000 rows; an extension header ≤ 64 KiB; only regular files and directories
  outside `content/`; inside `content/` also symlinks, and a database dump is a regular file; no hard
  link, device, fifo; no absolute name, `..`, NUL, name > 4096 bytes; no member below a file or a
  symlink; every member's sha256 equals the manifest's; JSON read by `serde_json` from a size-capped
  reader into typed structs (unknown columns ignored, missing optional columns `None`); strings ≤ 4096
  bytes and without U+0000, except zone and certificate bytes.
- A damaged row does not refuse the archive. A cell of a table that holds a value of the wrong type,
  a list or an object, a number that is not whole or lies outside `i64`, or a text over the limit or
  with U+0000 empties an optional column and leaves the row out when the column is required; NULL
  in a required column leaves the row out, NULL in an optional one is a plain `None`. Each is
  counted per table and column (one entry per column the module reads, names from the module's own
  list, never from the archive) and kept in the snapshot's `counts` as `dropped: [{table, column,
  count, key, params}]` beside `skipped`; the key is `import.dropped.rows` or
  `import.dropped.values`, and the task log of `import.source.add` prints one line per entry.
  `records` requires `name`, `type` and `content` like `domain_id`, and its `ttl`, `prio` and
  `disabled` are optional columns of a third need, *whole*: NULL there is normal, a damaged cell
  leaves the row out, so a disabled record never becomes an active one and no MX gets another
  priority; no row of `records` is carried with an emptied cell. A row whose `type` and `content`
  are both NULL or blank is an empty non-terminal and is left out without a count; a blank `type`
  beside a `content` is a damaged row counted under `type`. A `records` row left out while its
  `domain_id` was readable is counted by domain id against the budget, and its zone gets warning
  `import.zone.records_unreadable` with the count. The row limit counts every row read, left out or not; malformed JSON, a row with
  more or fewer cells than columns and the budget still refuse the archive. A zone of the bind index
  with more than 16 masters keeps the first 16 (the rest are only counted while they are read) and
  gets warning `import.zone.masters_truncated` with `listed` and `kept`; a master that is not a
  readable text is left out and counted, and its zone gets warning `import.zone.masters_unreadable`
  with the count, or blocker `import.zone.masters_missing` when none is left. A damaged cell of
  `users.active`, `users.level`, `users.parent`, `users.owner` or `domain.users` is read the safe
  way and named on its object: the user is suspended, an ordinary user and without a parent (a
  damaged `parent` is not replaced by `owner`) and gets one warning `import.user.cells_unreadable`
  naming the columns; the zone goes to the main account with warning
  `import.zone.owner_unreadable` in place of the plan's `import.plan.zone.root_owner`. An empty or
  absent cell there reads as before.
- What the parsed archive keeps in memory (rows, members, index and manifest entries) is charged
  against one budget of 256 MiB before it is kept, because a row of a few bytes of JSON becomes
  hundreds of bytes of typed fields. The worst accepted archive peaks near 700 MiB while it is read.
- An error names the member and a position, never a value of the source. A refusal is one of six
  keys, `import.error.archive_damaged`, `_too_large`, `_manifest` (the archive does not match its own
  list), `_unsafe` (names, kinds, links, duplicates), `_format` (format, version, source id) and
  `_json`, with the parameters `member` (the archive's file name when no member is at fault) and
  `code`, a token for a report shown in brackets. A table without a column the import needs does not
  refuse the archive: it is listed as unreadable and the plan shows a blocker.
- One archive is parsed at a time in the process, off the async executor. The blocking thread that
  parsed keeps the permit while it streams the objects: a head (source id, flavour, file facts), then
  batches of at most 200 objects or 4 MiB of payload, then the counts, over a channel of one; it stops
  when the receiver is gone. Payloads travel as serialised text. `import.source.check` walks the same
  stream and keeps the counts. On generated archives (one zone of 500 000
  records, 20 000 zones, 500 000 empty zones, 500 000 users, 500 000 users with 500 000 zones) intake
  adds at most 70 MiB to the parsed snapshot and 41 MiB to the parser's peak.
- The parsed snapshot (metadata only) is kept as typed rows in `import_object`; content stays in the
  archive until stage 2 stages it.

## 3. Mapping

"Report" names the problem the plan and the run report show for the object. Severities: **blocker**
(the object is not imported until resolved), **warning** (imported with a change), **info**.

| Source | Keel function | Carried | Not carried, and what the report says |
|---|---|---|---|
| user, level 16 | `keel.account.upsert` (origin `import:mgr5:<source id of the manifest>`, external id = the name when it fits the external-id pattern and does not start with `sha256-`, else `sha256-` and the hex sha256 of the name, so no name is the external id of another; kind `user`), `keel.principal.upsert` (login = the planned login, level `user`) | name, full name, active (suspended → `keel.account.suspend`), e-mail from `userprops` → `auth.address.set` | password: warning "new password issued" (D7); quotas, presets, limits: info; a login taken by another origin: blocker, choice skip or rename |
| user, level 29/30 | none | — | info "administrator of the other panel: not imported; its objects go to the root account" |
| user, reseller level (17 and above, if present) | account of kind `reseller` under the account of its parent, or the root; principal level `reseller`; children under it when `parent`/`owner` exists | tree | info "reseller of the other panel"; without a parent column every user goes under the root account |
| user (OS side) | `hosting.user.create` (name = source name when it fits `^[a-z][a-z0-9_-]{0,28}$`, else a derived name), `hosting.user.edit` shell | shell: `/bin/bash` or `/bin/sh` → true, `nologin`/`false` → false | another shell: warning; uid/gid: info "new uid" |
| domain, dtype master | internal `dns.zone.adopt` + `dns.record.create` per record | see §5 | see §5 |
| domain, dtype slave | a primary without a peer whose set of addresses equals the masters is reused, else `dns.primary.create` (manual, label = the first master, addresses = masters), so one per distinct master set; `dns.replica.create` per zone | name, masters | owner: warning "replicas belong to the root account"; TSIG: warning "the master must allow transfers to this host"; no masters found: blocker |
| DNSSEC (`core_dnssec_domain`, `cryptokeys`) | none | zone unsigned | **blocker on cutover**, not on import: "remove the DS record at the registrar and wait its TTL before changing NS"; keys never read |
| `core_slaveserver`, `slave_ns` | none | — | info listing the names; Keel secondaries are `dns.secondary.*` |
| webdomain | `hosting.site.create` (`dnsZone=false`, `letsEncrypt=false`, `root` = docroot relative to the owner's home, `php` = nearest offered version ≥ source, else highest) | domain (ASCII), aliases ≤ 16, root, PHP | apache/mod_php/cgi mode: warning "served by nginx and php-fpm; .htaccess is ignored" (+ count of `.htaccess` files with `--content`); nodejs, python, cgi: warning "not carried"; redirects, HSTS, `nginx_proxy`, custom templates: info "re-create with the configuration editor"; aliases beyond 16 and `autosubdomain`: warning; docroot outside the home: blocker |
| sslcert / files | `hosting.certificate.upload` | certificate, key, chain | expired: info, skipped; `letsencrypt`: info "request after the DNS switch" (row action calls `hosting.certificate.request`) |
| emaildomain | internal `hosting.mail.domain.adopt` (no MX/SPF added: the zone carries its own) | name | catch-all (`defaction`, `redirval`): warning; DKIM keys: info "TXT kept, signing not carried" |
| email | internal `hosting.mail.mailbox.adopt` | local part, quota (`maxsize` MiB → Keel unit), aliases ≤ 16, forwards ≤ 16, hash | responders, filters: warning; hash not carriable: warning "new password issued" |
| ftp_users | internal `hosting.ftp.adopt` on the site whose root contains `home` | name, directory, hash | home outside every site root: warning "not carried"; hash not carriable: new password |
| db_assign, type mysql | `hosting.database.create` (name `hp_<user>_<suffix>`, suffix = source name folded to `[a-z0-9]{1,16}`, collisions get a digit) | name (renamed), data (stage 2, `--content`) | warning "renamed X → Y; update the application's configuration"; MyISAM tables: info "dump not transactional" |
| db_assign, type postgresql | none | — | warning "PostgreSQL is not served by Keel: move with pg_dump to a server you run", with size from `db_cache` |
| MySQL users | internal `hosting.database.user.adopt` with grants on the mapped databases | name (renamed), hash when `mysql_native_password` (`^\*[0-9A-F]{40}$`) | `caching_sha2_password`, `sha256_password`, `ed25519`, `unix_socket`: new password; host other than `localhost`: info |
| crontab | none | — | warning listing each line; Keel runs no customer commands |
| shells, SSH keys, API tokens, 2FA | none | — | info |
| documents, maildirs, dumps | stage 2 content, §7 | bytes, modes masked `0775`, mtimes | special files and hard links: info listing |

## 4. Passwords and secrets

- **Panel logins.** Principals are created without the source hash. The run generates a password
  (20 characters from the OS generator, no ambiguous characters) and sets it through
  `auth.password.set`; option "no password" leaves the principal to `auth.password.reset.request`
  when an address was carried.
- **Mailboxes.** Carried from the dovecot passwd file when the hash matches `^\$(1|5|6|y|2[aby])\$`
  or `^\{ARGON2I?D?\}`; stored as `{CRYPT}<hash>`, which Keel's dovecot passwd-file verifies through
  crypt(3). `$1$` is carried with warning "weak hash, change the password": losing every mail
  client's password at cutover is worse than a hash the source already holds. DES crypt, `{PLAIN}`,
  anything else: new password. The panel's encrypted copy is never read (D7).
- **FTP.** `pam_pwdfile` verifies any crypt(3) hash: `$1$`, `$5$`, `$6$`, `$y$` carried, else new.
- **MariaDB users.** `mysql_native_password` hash carried through a new `mariadb.exec` statement
  `user.adopt` (`IDENTIFIED BY PASSWORD '<hash>'`, the hash checked `^\*[0-9A-F]{40}$` by the agent);
  else new password.
- **Adopt functions** take `hash` as a `Secret` field (`x-keel.secret`), so audit and task params
  mask it; each validates its grammar again before rendering; a later password change replaces it
  with the module's own scheme.
- **New secrets reach people once.** `secret::issue(call, run, object, kind, subject)` draws 20
  characters from the generator of the operating system (letters and digits without `0 O 1 l I`,
  at least one digit, one capital and one small letter; the password rules of Keel take it unless
  an administrator raised `auth.password.min_length` above 20, and then the owning module refuses
  the password and the run reports that object as failed), seals them with `SecretCipher` and
  writes one row `import_secret(run, object, kind, subject, login, sealed, created_at)` in the
  caller's transaction: an object that rolls back leaves no row. `login` is the object's
  `planned_name` at that moment; the run and the object must belong to one source. A new row for
  the same object, kind and subject replaces an unread older one. The value comes back as a
  `Secret`, which prints `***`.
- `import.run.secrets { source }` is a `download` (admin, unowned) of a CSV
  `kind,subject,login,password` with every unread row of the source, named `<label>-passwords.csv`
  where every character of the label outside `[A-Za-z0-9._-]` becomes `_`; downloads answer
  `Cache-Control: no-store`. It is taken by POST only (`post_only` of the SDK): a GET or a HEAD of
  the raw route answers `keel.error.method_not_allowed` with `Allow: POST` before the handler runs,
  because the download spends the rows and a link from another site carries a cookie with
  `SameSite=Lax`. The client of the panel downloads it by POST. Cells are quoted as the list export quotes them (RFC 4180). The list export has no
  rule for a cell that starts like a formula, so here a cell that starts with `=`, `+`, `-`, `@`, a
  tab or a carriage return gets a leading apostrophe. The download runs in read
  mode and refuses before it reads anything a read-only token (`keel.error.token_read_only`) and a
  token whose scope does not admit `import.secret.take` (`keel.error.token_scope` naming
  `import.run.secrets`). One download answers at most 100 000 rows, the oldest first; the rest wait
  for the next one.
  Order: read the rows, open each and build the whole body; then the internal write
  `import.secret.take { source, secrets }`, through the hidden `Caller`, locks the rows in id order
  and deletes them, all or none: when one of them is gone it answers `import.error.secrets_taken`
  and deletes nothing. Two calls at the same time therefore never both get a row, and a failure
  before the body is built loses nothing; a failure after the take (the connection drops while the
  file is sent) loses the rows, and the logins need new passwords. Nothing unread: conflict
  `import.error.secrets_taken`.
- The audit has a row of `import.run.secrets` and a row of `import.secret.take` per download, both
  with the source as subject and the administrator as principal; the take lists the ids of the
  rows it deleted, never a value. The task log names subjects only.
- A row older than 7 days is never answered; the job `import.secret.prune` (minute 35 of every
  hour) calls the internal function of that name, which deletes such rows. An undo deletes the
  unread rows of every object it deletes, in the transaction of the deletion, and keeps those of
  what stays; deleting the source deletes its rows through the foreign keys of
  `import_run` and `import_object`.
- The archive of stage 1 contains no secret at all; with `mail`, `ftp`, `db` or `certs` it contains
  hashes and private keys and is to be handled like a backup (the manual says so, the target
  deletes it with the source unless kept).

## 5. Zones

- **Names.** Zone and record names go to Keel in ASCII; a non-ASCII label is converted with `idna`
  (UTS 46, workspace crate) and the plan shows the Unicode form of the zone. An invalid
  zone name is a blocker; a record under an invalid name is left out with a warning, so that one
  damaged row does not hold back the zone.
- **SOA.** Not carried as a record: Keel renders it from the DNS settings (`dns.nameservers`,
  `dns.soa_name`, `dns.hostmaster`), or from `dns.nameserver` and `dns.hostmaster` of the
  configuration while they are empty.
  `refresh`, `retry`, `expire`, `minimum` are carried, clamped to the ranges of `dns.zone.create`
  with warning. A blocker on every zone while the first name server of the zones is still `localhost`.
- **Serial.** Not carried: Keel starts its own serial. Info shows the source's. Only Keel
  secondaries transfer from Keel, so no secondary compares the two.
- **NS.** Apex NS records are dropped; Keel renders the name servers of the DNS settings, or, while that list is empty, `dns.nameserver` and the secondaries that have a name; the plan reads that list through the internal `dns.zone.nameservers`, which answers with the list the zone file gets. The intake stores no
  problem for the dropped records. The plan compares the set of the source (lowercased, without the final dot) with that list
  and, when they differ, shows on the zone the warning `import.plan.zone.nameservers` ("Name servers {old} become {new}.
  Change them at the registrar"); equal sets, or a source that names no server, show nothing. NS below the apex
  (delegations) and their glue are kept.
- **Templates.** `dns.zone.adopt` creates the zone **without** a template (and without the account's
  default one), because the source's records already are the result of its templates. Source
  templates are not carried.
- **Records.** PowerDNS rows: name lowercased, the zone suffix stripped (`@` for the apex), rows
  outside the zone dropped with warning; `disabled=1` → info, not carried; rows with an empty type
  (empty non-terminals) skipped silently, already at intake (§2); MX and SRV priority from
  `content` when it holds every field, else from `prio` put in front of it, since both layouts are
  met; targets without the trailing dot. Zone
  files: a bounded RFC 1035 master-file parser (`$ORIGIN`, `$TTL`, blank owner, optional class and
  TTL, parentheses, quoted strings with escapes, `;` comments); `$INCLUDE` and `$GENERATE` are
  blockers. TTL outside 60…604800 clamped with warning. TXT with bytes outside printable ASCII:
  warning, not carried. A CNAME beside other data at one name: warning, the CNAME not carried.
- **Roles.** A zone is primary when its kind reads `master` or `primary`, secondary when it reads
  `slave` or `secondary`, in any case.
- **Unsupported types.** Anything but A, AAAA, CNAME, MX, TXT, NS, SRV, CAA (PTR, DS, TLSA, SSHFP,
  NAPTR, DNAME, LOC, HINFO, SPF, ALIAS, LUA, DNSSEC types…): warning per record, not carried, with
  name, type and value in the report.
- **Limits.** The zone and record limits of the target account apply as for any call. The plan does
  not read or count them: an excess is a refusal of that call, which the run reports on the object.
- **Re-run.** A run changes or deletes only what an import of this source made and what is still
  as the import made it. A zone the import created is planned `update` when its digest changed and
  updated, not recreated. Records are matched by `source` (the sha256 of the payload record),
  counted, so equal records are not merged: an entry of `applied` whose record left the payload is
  deleted (`dns.record.delete`) when the record here (read through `dns.zone.get` and
  `dns.record.get` by id) still equals the entry in every field, left
  with warning `import.record.kept` when it was changed by hand, forgotten when it is gone; a
  payload record that `applied` does not hold is created as on creation (refusals are warnings, and
  all of them refused does not fail an update); a record that `applied` holds is not touched, even
  when it was changed or deleted here by hand. A record missing from the new archive because it
  could not be carried is not taken for deleted at the source: when the intake of the zone
  reported damaged rows (`import.zone.records_unreadable`) or cut its list of problems, no entry of
  `applied` is deleted; a record the normaliser did not carry keeps the entries of the same name
  and type. Deletions come before creations (a CNAME may replace an A) and go in portions of 1000
  ids. The update of a zone first calls the internal `dns.zone.hold {id}`, which locks
  the row of the zone the way every write of a record or of the zone does, changes nothing and
  answers its account, SOA and DNSSEC state; every read and write of the update comes after it in
  the same transaction, so a change made by hand meanwhile is either seen or waits for the update.
  A zone given here to another account than the one `applied` holds is not touched at all, warning
  `import.zone.moved`. The SOA timers follow the source (`dns.zone.edit`) while the zone here still
  has the values of `applied`, else they stay with warning `import.zone.soa_kept`. A zone is never
  moved to another account: when the owner of the source maps to another account, warning
  `import.zone.owner_kept`. The update of a secondary zone first calls the internal
  `dns.primary.hold {id}` on the primary `applied` holds (the same row lock as `dns.primary.edit`,
  `dns.primary.delete` and `dns.replica.create`). A secondary zone whose masters changed is deleted
  and created again (one transaction, primary shared or created as on creation) while it still
  points at the primary the import gave it and that primary still has the addresses the import
  wrote (`masters`), else it stays with warning `import.replica.masters_kept`; a primary the import
  created and the zone left is kept in `abandoned`, for the undo. An object deleted here after the
  plan fails with `import.error.target_gone`
  and the next plan creates it again. A zone of the same name that the import did not create is a
  blocker (skip only). Records added here by hand are never touched.

## 6. The module `import`

Crate `products/import` (`keel-import`), module id `import`, requires `task` and `cron` (the one
crate beside the facade `keel` it depends on is `keel-system` with feature `cron`); named in the
`modules` of `products/dns/src/lib.rs` and `products/panel/src/lib.rs`; menu node `system/import`.
Its stage-2 agent operation is class `import` in `deploy/agent.yaml`. `hack/check-deps.sh` gains
the crate as a module crate.

Tables (one additive migration per stage):

- `import_source`: `id`, `source_key` (the manifest's source id, unique), `flavour`, `label`,
  `created_at`.
- `import_snapshot`: `id`, `source_id`, `file`, `sha256`, `size`, `read_at` (manifest), `parts`
  (only the parts the module knows: `dns`, `users`), `options` jsonb (the wizard's choices: parts and logins), `state` (`checking`, `ready`, `failed`),
  `error` (an i18n key), `error_params` jsonb, `counts` jsonb, `created_at`. The newest ready
  snapshot of a source is its current one; a `checking` row left by a crash is never current, and
  the next add of the source marks it `failed` with `import.error.interrupted`. A failed add of a
  source that has no ready snapshot removes the source.
- `import_object`: `id`, `source_id`, `snapshot_id` (the last snapshot that held the row), `kind`,
  `source_key` (`zone:example.org`, `user:alice`, …; over 512 bytes a prefix and the sha256 of the
  whole, with blocker `import.zone.name_too_long` or `import.user.name_too_long`),
  `parent_key`, `name` (the Unicode name the plan lists), `position` (the order of the list: kind rank, the lowered name cut at 256 characters, the id; `COLLATE "C"`, written by the intake, indexed with `source_id`), `records` (zones: the count), `payload` jsonb (normalised parameters, no secret), `sealed` (hashes, sealed),
  `digest`, `choice` (`import`, `skip`, `rename`), `target_name`, `planned_name` (the name or login the object becomes), `problems` jsonb (`[{severity, key,
  params}]`; a record the zone normaliser does not carry adds `record: {name, type, value}`, the name whole and in Unicode without the final dot, the value cut at 1 KiB), `plan` jsonb (the problems of the plan, same shape), `run_problems` jsonb (what the last apply of the row had to say, same shape: `import.record.refused`, `import.record.kept`, `import.user.address_invalid`, `import.zone.soa_kept`, `import.zone.owner_kept`, `import.zone.moved`, `import.replica.masters_kept`, and of an undo `import.undo.zone_changed`, `import.undo.replica_changed`, `import.undo.account_in_use`, `import.undo.account_kept`, `import.undo.account_login_kept`, `import.undo.account_renamed`; every apply writes it whole, the intake of another archive keeps it, a reset empties it; `problems` holds only what the intake found), `action` (`create`, `update`, `unchanged`, `blocked`, `not_carried`, `skipped`, `gone`),
  `target_id` (the object here: written by a run, and for a user by the plan when it recognises the
  account an earlier import of the same source created, its state staying `planned`),
  `applied_digest`, `applied` jsonb (what the owning modules answered, below),
  `created_by_run`, `run_id` (the last run that touched the row),
  `state` (`planned`, `applied`, `failed`, `undone`), `error`, `error_params` jsonb, `updated_at`.
  `applied` is version 1 and typed, unknown fields refused: a user
  `{"v":1,"account":id,"accountCreated":bool,"principal":id|null,"principalCreated":bool}`, a zone
  `{"v":1,"zone":id,"account":id,"soa":{"refresh","retry","expire","minimum"},"records":[{"id","source","name","type","value","ttl","priority","weight","port"}]}`
  (the records the import made and still answers for, absent fields left out; `source` is the
  sha256 in hex of the payload record it was made from, all its fields in a typed fixed order;
  `account` the account the import gave the zone), a secondary zone
  `{"v":1,"replica":id,"primary":id,"primaryCreated":bool,"label":text,"masters":[address],"abandoned":[{"primary":id,"label":text,"masters":[address]}]}`
  (`masters` the addresses of the primary when the import created it or chose it, `label` the
  label `dns.primary.create` answered when the import created the primary, absent otherwise and in
  rows written before it was kept, `abandoned` the primaries the import created earlier for this
  zone and left in an update, absent when empty). No function answers it. When the plan
  finds that the object of an `applied` row is not here any more and plans `create`, the same write
  puts the row back to `planned` and empties `target_id`, `applied`, `applied_digest`,
  `created_by_run` and `error`; the next run creates it again, its children too.
  Unique `(source_id, kind, source_key)`. A second archive of the same source updates the rows it
  holds (payload, digest, problems, `snapshot_id`; `action` back to empty until the plan), keeps
  `choice`, `target_name`, `target_id` and what a run recorded, and marks `gone` the rows of a kind
  whose table the archive read and whose `snapshot_id` is another one. A table that is absent or
  unreadable overwrites nothing: without `panel/users` the `parent_key` of an existing row stays;
  a zone whose records the archive does not carry (`dns/pdns/records` unread, no zone file) keeps its
  payload and digest and gets blocker `import.zone.records_unread` or `import.zone.source_absent`.
  The digest is the sha256 of the typed object with a fixed field order and its parent key; it leaves
  the serial out and sorts name servers and masters. Problems stored at intake besides those of the
  zone normaliser: `import.user.parent_cycle` (warning, the parent dropped),
  `import.user.duplicate` and `import.zone.duplicate` (warning on the first of several entries with
  one key, which wins; `count` names the others), `import.zone.both_roles` (blocker) on a
  secondary zone also listed as primary, `import.zone.masters_missing` (blocker),
  `import.zone.masters_truncated`, `import.zone.masters_unreadable`, `import.zone.records_unreadable`,
  `import.zone.owner_unreadable` and `import.user.cells_unreadable` (warnings, §2). Two users whose
  names differ only by case are two rows; the plan decides, since the logins of Keel are compared
  without case.
- Indexes besides the unique ones: `import_snapshot (source_id, created_at)`, `import_run
  (source_id, started_at)`, `import_run (snapshot_id)`, `import_object (snapshot_id)`,
  `import_object (run_id)`, `import_object (created_by_run)`, `import_secret (run_id)`,
  `import_secret (object_id)`, `import_secret (created_at)`.
- `import_run`: `id`, `source_id`, `snapshot_id`, `task_id`, `started_by` (the login of the
  principal who started it, as the audit writes it: `owner` on the socket), `kind` (`import`, `undo`), `options` jsonb (copied from the current snapshot), `counts` jsonb
  (`planned`, `applied`, `failed`, `left`), `state` (`running`, `done`, `partial`, `cancelled`,
  `interrupted`), `error`, `error_params` jsonb, `started_at`, `finished_at`. A run goes while its
  state is `running` and its task exists and has not ended, read through `task.get` and the hidden
  `Caller`; an `interrupted` task has not ended, since both functions that own a run are resumable.
  The next open closes a run whose task is `done`, `failed`, `cancelled` or missing as `interrupted`
  with `import.error.interrupted`; a run in `running` or `cancelled` whose task is the one that opens is
  its own and goes on, with or without a checkpoint. The cancel button closes a run as `cancelled`; a
  drain for an update or a restart leaves it `running`, and its task goes on with it. While a run of
  a source goes, `import.source.add`, `.delete`, `import.plan.refresh`, `import.object.choose` and `.rename` answer conflict `import.error.running`,
  checked in one place right after the lock of the source row.
- `import_secret` as §4.

Functions (all `Level::Admin`, `.unowned()`, i18n `import.*` in en and ru):

| Function | Kind | What |
|---|---|---|
| `import.reader` | download | the embedded reader |
| `import.source.upload` | upload | a file into the drop directory |
| `import.file.options` | options | files of the drop directory |
| `import.source.check` | action, read | format, manifest, flavour, counts; nothing written (the wizard's validate step, as `note.import.check`) |
| `import.source.add` | wizard → task | takes the lock of the source row first (the order every writer follows: `choose` and `rename` lock the source before the objects), parses the archive, upserts the source, writes the snapshot and the objects, computes the plan; the source and a `checking` snapshot are written through the internal `import.snapshot.open` in their own transaction, the objects, `gone`, the flavour of the source and `ready` (last) in the task's transaction under a savepoint; a failure or a cancel rolls back to the savepoint, which releases the locks, and marks the snapshot `failed` through the internal `import.snapshot.fail`, which emits `import.source.failed` |
| `import.source.list`, `.get`, `.delete` | list, get, action | sources with columns source, kind, read at, objects, blockers (a row whose last attempt failed counts as one, by the rule the plan view uses), warnings, last run and its result; row actions plan, runs, import (function `import.run` with `{source}` through a confirmation that lists the label of the row, as `delete` does) and delete; `get` also answers `dropped`, one line per entry of the snapshot's `counts.dropped` (table, column, count, text), nothing when nothing was dropped; delete (role delete, `{ids}`, destructive confirmation by label, "Delete the source and its archive") removes rows of `import` and the file, never imported objects |
| `import.plan.refresh` | action → task, class `import` | recomputes actions and problems against the current state, in one transaction under the lock of the source row; `import.source.add` calls the same code before `ready`. Reads `keel.account.list`, `keel.principal.list`, `dns.zone.list`, `dns.replica.list` page by page and `dns.zone.nameservers` through the hidden `Caller`; the view `import_plan` reads the stored rows of one source through the index `(source_id, position)` and shows one row per record that is not carried (`<object id>.<ordinal>`, from `problems` and `run_problems`). A user that exists here is never changed: whose digest changed is `unchanged` with info `import.plan.user.changed`; it is `update` only when an earlier import of the source made its account (`import.plan.user.earlier`, the row adopts it) or when the options want a login and it has none here; a login that exists keeps its name, and `import.object.rename` of such a user is refused with `import.error.rename_login_exists`. A zone planned `update` shows info `import.plan.zone.update` `{added, removed}`, counted from the `source` sums of the payload and of `applied` for these rows only |
| `import.object.list` | list, child of a source (scope `source_id`), filters kind/action (the severity is a column of the view and of `get`, not of the list), columns name, action, changes, kind, records (the login a user becomes is in its changes and on the object screen); a primary button "Import" calls `import.run` as a function action with `{source}` taken from `$screen.params.source_id`, after a confirmation, and the task is followed as elsewhere; the button "Download new passwords (once)" downloads `import.run.secrets` for the same source, after its own confirmation; both are disabled while the list is shown without a source; the changes are the blockers and warnings, and the info lines only for a row that has neither; the wizard's file field offers the upload through `x-keel.upload` | the plan and, after a run, the report |
| `import.object.get` | get | one row with all its changes, and the value of a record that is not carried; the old name servers of a zone are a line of their own here and not in the list |
| `import.object.choose`, `.rename` | action, form | `choice` of a group of rows (`import`, `skip`), and the login of one user (`rename`); both refresh the plan in the same transaction |
| `import.run` | action → task, resumable, class `import`, mode read (it holds no transaction of its own; a read-only token is refused by hand with `keel.error.token_read_only`, as `dns.primary.sync` does), confirmation "nothing changes on the other panel" | `{source}`; the options come from the current snapshot. Opens the run through the internal `import.run.open` (lock of the source, refuse a run that goes, close dead ones, refresh the plan, insert `running` with the task id, the options and the planned count; nothing planned is conflict `import.error.nothing_to_run`), checkpoints the run id, then applies every row planned `create` or `update` (also those a former run failed): users parents first, zones, secondary zones, by position. One object = one call of the internal `import.apply` through the hidden `Caller` (own transaction, as the administrator who started the run, as `dns.primary.sync` calls `dns.primary.apply`); a refusal is written by the internal `import.object.fail` in a transaction of its own. Progress "zone example.org (12 of 40)", one log line per object ("applied" or "updated"). A cancel closes the run `cancelled` at the next object; a resume of the same task continues its run (a run it closed `cancelled` on drain goes on) and skips the rows this run applied or failed. A failure that is not about the object (the database, `import.object.fail` itself) closes the run `interrupted` with its reason and leaves the other rows alone. The internal `import.run.close` refreshes the plan, stores the counts and the state: `done` without failures, else `partial` |
| `import.apply` | internal write | one object, under the lock of the source row and then the object row: the run must be `running`, the row still planned `create`, or planned `update` and not applied by this run (see §5 for zones and secondary zones). A user planned `update` reads its account with `keel.account.get` (it must carry the origin and external id of the row) and its principal with `keel.principal.list`, first among the principals of the account (filter `accountId`) and only when none is there over the whole origin, and writes nothing to them; only a missing login wanted by the options is created as on creation (with a password under `new_password`), the account fields left out of `keel.principal.upsert`. A user planned `create` is `keel.account.upsert` (kind `user` or `reseller`, under the account of its parent or the root), unless `no_login` `keel.principal.upsert` with the planned login, with `new_password` a password from §4 through `auth.password.set` when both were created here, the e-mail through `auth.address.set` when valid (else warning `import.user.address_invalid`), `keel.account.suspend` last for a suspended one. A zone is `dns.zone.adopt` with the SOA in the owner's account, then `dns.record.create` per record under a savepoint each: a validation, conflict, forbidden or not-found answer rolls the record back and becomes warning `import.record.refused` on a record row with the module's reason; any other error fails the zone, and so does a zone whose records were all refused (`import.error.records_refused` with the count and the reason of the first), which leaves nothing behind. The owner of a user or a zone is the account of its parent row when that row is applied, or planned `update` or `unchanged` with a `target_id`, whichever source applied it; a parent that failed gives `import.error.parent_failed`, one still to be created `import.error.parent_pending`. A secondary zone reuses a primary without a peer whose addresses equal its masters, else `dns.primary.create` (label = first master), then `dns.replica.create`. Writes `target_id`, `applied`, `applied_digest` (of a user: the digest its account was created or adopted with, kept by later updates, so `import.plan.user.changed` stays), `run_problems`, `run_id`, state `applied` and, on creation only, `created_by_run`. The plan takes a parent as carried when its row is applied with a `target_id`, as the run does, also when the new archive no longer carries it. `import.object.fail` marks a row failed unless this run applied it |
| `import.run.open`, `.close`, `import.object.fail` | internal write | see `import.run` |
| `import.run.list`, `.get` | list (child of a source, scope `source_id`), get | runs of a source, newest first: started, result, applied, failed and `started_by`; one run with planned, applied, failed and left, the times and the text of its error |
| `import.run.secrets` | download | §4 |
| `import.run.undo` | action → task, with confirmation | §8 |

Order of a run: accounts and principals → hosting users (waits for `active`, ≤ 2 min, through
`hosting.user.get`) → databases and their users → sites → certificates → mail domains → mailboxes →
FTP → zones with records → slave zones → content (stage 2). A failed user fails its children and its
zones with `import.error.parent_failed` naming it, without calling anything, and the run goes on. In
the plan list a row shows `applied` when the run applied it and nothing changed since, `failed` with
the error as the first change (blocker) when its last attempt failed, else the planned action. Parts
the installation lacks (no `hosting.*` functions, no `dns.*`) are `not_carried` with info "needs
KeelPanel/KeelDNS here"; on two installations the same archive is imported on each, panel side
first. On a panel installation whose DNS is a neighbour, zones are imported on the neighbour.

## 7. Content (stage 2)

1. The `keel` process re-serialises the members of one object (`content/site/<id>/`,
   `content/mail/<id>/`) into a staged tar `<data_dir>/import/<run>/<object>.tar`, keeping regular
   files, directories and symlinks whose target is relative and does not climb out of the object,
   modes masked to `0775`; refusing everything else with a listed info. Free space is checked first
   (2.2 × the content size, `import.error.space`).
2. The agent operation `import.unpack { object, uid, dest }` of class `import` copies the staged file
   into a root-only directory while hashing it, as `hosting.backup.unpack` does, then runs
   `keel agent-exec --uid <owner>` with a hidden worker that reads the tar from stdin and writes under
   `dest` (a home-relative path checked like `host.home.*`): openat by descriptor, `O_NOFOLLOW`, no
   write through a link. Because the worker runs as the owner, a hostile archive can do nothing the
   owner could not. Maildirs go to the owner of the maildirs the way `hosting.backup` restores them.
   Re-run: files overwritten or added, nothing deleted; maildir messages merged by the unique part of
   the name before `:2,`, so flags changed on the source do not duplicate messages.
3. Dumps: the agent creates the database's own user first (`user.adopt` with a temporary random
   password the agent alone holds), loads the dump as that user (`mariadb --sandbox
   --database=<db>`, rights on that database only: no `FILE`, `SUPER`, grant option), rewriting
   `DEFINER=<anything>` inside versioned comments to `DEFINER=CURRENT_USER` on the stream, then sets
   the carried hash or the new password. On a re-run the database is replaced only when the option
   "replace databases" is set (the final sync).

## 8. Flow for the administrator

CLI first; screens through the existing renderers in the same steps (descriptors, no custom view).

1. **Read.** The reader comes from the button of the first page of "Add archive" (`import.reader`; the
   socket of `keel ctl` refuses downloads) or from `share/import/` of the release archive.
   `ssh root@old 'python3 - --parts dns' < read-mgr5.py > /var/lib/keel/import/old.tar`, `chown keel`.
2. **Check and plan.** `keel ctl import.source.add name=old.tar` → task; `keel ctl import.object.list
   source=<id>`. Nothing outside `import_*` is written.
3. **Choose.** `import.object.choose` skips or renames; `import.plan.refresh` after changing
   something on Keel.
4. **Import.** `keel ctl import.run source=<id>` → task with progress (`zone example.org (12 of
   40)`); the parts and logins are the snapshot's; cancellation at the next object; a resume
   continues the same run.
5. **Report.** `import.object.list` filtered by run; the passwords once, by the button «Download
   new passwords (once)» of the plan of the source or by `POST /api/v1/x/import/run.secrets` with an
   API token that admits `import.run.secrets` and `import.secret.take` (the socket of `keel ctl`
   refuses downloads).
6. **Repeat.** A new archive of the same source attaches to it by source id; objects are matched by
   key: `unchanged` (equal digest) skipped, `update` applied through get/edit/delete functions on
   what the import made and is still as it made it (§5), `gone` reported and left in place; the
   report of the last run of each row stays until the row is applied again. Users that exist here
   are administered here: the run only adopts them or adds a missing login. A partial run is repeated the same way:
   failed and unapplied objects are retried, applied ones skipped.
7. **Undo.** `import.run.undo source=<id>` undoes everything the imports of that source created,
   of any run. It is a run like the others: an `import_run` row of kind `undo`, the same open and
   close, `import.error.running` both ways, a resumable task of class `import`, the right to write
   checked by hand, cancellation between objects. `counts`: `planned` what the source has here that
   the import created, `applied` what was deleted, `failed`, `left` what stayed; nothing to undo is
   conflict `import.error.nothing_to_undo`. The order is zones and secondary zones, then users,
   deepest first; a primary goes right after the secondary zone that answered for it, the
   secondary zones that answer for a primary the import created last. Each object is one step in
   one transaction under the lock of its row:
   - a zone (after `dns.zone.hold`) goes with `dns.zone.delete` when its records and SOA are
     exactly those of `applied`, its account the one `applied` holds and it is not signed, else it
     stays with `import.undo.zone_changed`;
   - a secondary zone (after `dns.primary.hold` of its primary) goes when it still has the primary
     the import gave it, else it stays with `import.undo.replica_changed`; a primary the import
     created (`primaryCreated` or in `abandoned`) goes when no secondary zone is left on it, it has
     no peer and no TSIG key, still has the label `applied` holds and the addresses of `masters`,
     else it stays and the task log says so (an entry without a label stays too);
   - an account is first held with the internal `keel.account.hold {id}` of the kernel: it locks
     the row of the account (a row that refers to it cannot be inserted meanwhile) and answers its
     state, origin and external id, its principals, the number of its child accounts and `holds`,
     the names of the tables outside the kernel's own that have a row of the account (every foreign
     key to `keel_account` from `pg_constraint` but those a partition inherits, one EXISTS each,
     identifiers quoted by the database; a composite key is probed by its column that points at
     `id`, and a key without such a column counts its table as holding when the table has any row;
     a table outside the schema of `keel_account` is named `schema.table`, so it is never taken for
     a trace or a word, and only `keel_*` tables of that schema are the kernel's own). While an
     account is held or marked, nothing new is created for it: `Call::resolve_account` reads the
     account `FOR KEY SHARE` and refuses one in `deleting` ([03-access.md](03-access.md)). The undo
     decides from that answer alone: it deletes the account with
     `keel.account.delete` when the import created it, it has no child account, no principal but the
     one the import created and no row in a table outside the short list of traces, what use leaves
     behind by itself (sessions, notifications, problems, webhook deliveries, the DNS settings of
     the account); else it stays with `import.undo.account_in_use`, `reason` the
     word of the first table found (zone, zone template, hosting user, site, database, mail domain,
     FTP login, certificate, backup, service of the billing, API token, access grant, webhook,
     setting) or `other data` for a table without a word, so the tables of a product that is
     switched off keep the account too. Neither the import nor a first login writes a token, a
     grant, a webhook subscription or a setting of the account; a login writes only its session.
     The panel tests compare the foreign keys of the full panel with the traces and the words, and
     those of the kernel's own tables with a fixed list. `keel.account.delete` marks the account and starts its own
     task; the undo checkpoints that task, looks at it every second through `task.get`
     (cancellable) and writes the row when the account is gone; a failed deletion fails the row
     with the reason of that task; a resumed undo waits for an account still `deleting` or deletes
     it again. An account that was here before the import never goes: the row is only forgotten,
     `import.undo.account_kept`, or `import.undo.account_login_kept` naming the login when the
     import added one to it (the login stays as well). An account the import created whose origin
     or external id was changed here is forgotten too, `import.undo.account_renamed`. The step
     `import.undo.apply` takes the kind and the name of the object (cut as in the log) for the
     audit only; it reads the row itself. The records of a zone are read page by page sorted by
     name and id (`dns.record.list` breaks ties by `id`).
   A deleted object (or one deleted here by hand before) and a forgotten account turn the row
   `undone`: `target_id`, `applied`, `applied_digest` and `created_by_run` empty, its unread
   secrets deleted, in the transaction of the step. A row that stays keeps everything, the reason in `run_problems`
   as a warning. A missing function or a licence refusal of a module fails the step, it never
   counts as gone. The plan is refreshed in the closing write of the undo (the rows say `create`
   again), of a cancelled or interrupted one too unless the deletion of an account is under way, so
   that account is not forgotten. Nothing changes on the other panel.

**Cutover, DNS only (stage 1).** Import; compare answers (`hack/import-compare.sh old new <zone…>`:
`dig +norec` of every name and type of the zone against both servers, the names first from
`--archive FILE`, the tar of the reader, whose PowerDNS rows hold what Keel may have lost and the
types Keel does not carry (a zone the archive holds as a zone file needs a transfer or
`--records`), united with `--records FILE`, the answer of `keel ctl dns.record.list` for the zone,
one file per zone, or else with a zone transfer of the zone from the old server; a zone with none
of them stops with exit code 2. The strings of a TXT record are joined before they are compared,
and a different split is printed and not counted. Answers are compared without their order and names without case, the TTL is shown and is a
difference only with `--ttl`, SOA and the NS of the apex are printed apart and not counted; exit code
0 equal, 1 different, 2 could not ask; `--self-test` is run by CI); resolve DNSSEC blockers (DS
removed at the registrar, wait its TTL); change NS at the registrar; keep the source unchanged for
twice the parent's NS TTL, re-reading and re-importing if anything changed there; retire the source.

**Cutover, hosting (stage 2).** Two days before: lower TTLs to 300 on the source (in the other panel;
the report lists each zone's largest TTL). Day −1: read with `--content`, import, test sites with a
hosts entry. Day 0: freeze the source, read again with `--content`, run with "replace databases" and
the address rewrite (each source address → this host's, applied to A and AAAA values; SPF text is
reported, not edited); switch NS or the A/MX records; after the old TTL, read `--parts mail
--content` once more and run (merge); retire the source.

### Screens (the owner approved the mock-up on 2026-12-23)

```
System › Import                                              [ Add archive ]
 Source        Kind      Read at          Objects  Problems     Last run
 old-panel     hosting   23.12 10:41      186      3 ■  12 ▲    applied 23.12 11:02
                                                    row: Plan · Runs · Delete

Add archive (wizard)
 1 Get the archive   note: the sentence, the command in a block with a copy button, [ Download read-mgr5.py ]
                     ( ) upload a file   ( ) a file in /var/lib/keel/import  [select]
                     → validate: format, flavour, counts
 2 Options           Parts [x] DNS [ ] users [ ] sites [ ] mail [ ] databases [ ] FTP [ ] certificates
                     Accounts (•) one per user of the other panel, under [root ▾]  ( ) all into [▾]
                     Logins (•) new password  ( ) no password  ( ) do not create
                     Addresses  [source address] → [this host's address]  (+)

old-panel › Plan     [ Import ]  [ Check again ]  [ Download new passwords (once) ]  [ Undo the import ]   filters: kind · action
 Kind     Source            Keel              Action     Problems
 zone     example.org       example.org       create     ▲ NS ns1.old.net → ns1.keel.example
 record   _sip._tcp SRV …   —                 create
 record   @ PTR …           —                 not carried ▲ type PTR is not supported
 zone     shop.example      —                 blocked    ■ zone exists in another account
 login    alice             alice-1           create     ▲ renamed · new password
                                                    row: Skip · Include · Rename
 Import → progress modal: "Zone example.org (12 of 40)"

old-panel › Runs     What (Import · Undo) · Started · State · Counts
old-panel › Runs › 23.12 11:02 (Report)
 Severity  Object             Outcome   Message                                   [ Export CSV ]
```

Renderers: list with child navigation and scope (as records under a zone), wizard with a validate
step (as `note.import`), form for `choose`, action with `ScreenResult::Task` (progress modal),
`download` actions, list export. No custom view.

## 9. Stages and briefs

Briefs within a stage name what they wait for; those without a wait run in parallel. `dns-zones` is
being edited by another stream: brief S1.4 starts after that stream lands.

### Stage 1 — DNS from both flavours (0.6.0)

**S1.1 Fixtures.** coder-pro, high. Goal: synthetic sources for every test. Touches
`products/import/tests/fixtures/` (new): `build.py` writes, under a given directory, a fake `/`:
`usr/local/mgr5/etc/` with a hosting-flavour sqlite in WAL mode (the tables and columns of §2, 3
users, 6 zones of which 1 slave and 1 signed, an IDN zone, 2 mail domains, rows with secret columns
filled with marked garbage `SECRET-…`), a DNS-flavour-5 sqlite, `etc/bind/named.conf` with includes
and zone files (every supported and some unsupported types, `$ORIGIN`, parentheses, a `$INCLUDE` zone),
`etc/powerdns/pdns.conf`, `etc/dovecot/dovecot.passwd`, and canned `mysql --batch` answers with a
`mysql` shim for the PowerDNS and version-6 variants; no real names, `example.*` only. Acceptance:
`python3 build.py /tmp/x` is deterministic (two runs hash alike); `hack/check-vocabulary.sh` green.

**S1.2 Reader, DNS parts.** coder-opus, high (root on a foreign production machine; must not leak
or write). Waits for S1.1. Touches `products/import/reader/read-mgr5.py`,
`products/import/reader/test_reader.py`, `hack/check-import-reader.sh`, `.github/workflows/ci.yml`
(one step). Recipe: §2, parts `dns` and `mail`. Acceptance: tests
`the_archive_of_each_flavour_lists_every_zone_and_owner`, `no_secret_column_reaches_the_archive`
(no `SECRET-` byte in the output), `the_source_tree_is_unchanged` (hash and mtime of every fixture
file, `-shm` included, before and after), `only_mysql_and_mysqldump_are_executed`,
`a_wal_copy_changing_between_reads_is_retried`, `stdout_mode_writes_no_file`,
`links_hard_links_and_special_files_are_skipped_and_listed`,
`the_script_uses_nothing_newer_than_python_3_6` (an `ast` check: no walrus, no `dataclasses`, no
`from __future__ import annotations`); ≤ 1350 lines. Check: `hack/check-import-reader.sh`.

**S1.3 Archive and snapshot parser.** coder-opus, high (untrusted input). Parallel with S1.2 (the
format is §2). Touches `products/import/` (new crate: `Cargo.toml`, `src/archive.rs`,
`src/snapshot.rs`, `src/fuzz.rs`), workspace `Cargo.toml`, `hack/check-deps.sh`. Recipe: tar walk
with the limits of §2, digests against the manifest, typed rows per table and per DNS source.
Acceptance: `an_archive_with_a_climbing_name_a_link_or_a_device_is_refused`,
`a_member_over_its_limit_is_refused_before_it_is_read`, `a_digest_mismatch_names_the_member`,
`missing_optional_columns_read_as_none_and_unknown_ones_are_ignored`, a bounded proptest that no
input panics or allocates past the limits. Check: `cargo test -p keel-import --features fuzz`, clippy.

**S1.4 Zone normaliser.** coder-opus, high. Parallel with S1.2 and S1.3. Touches
`products/import/src/zone/` (`master.rs`, `pdns.rs`, `normalise.rs`, `fuzz.rs`). Recipe: §5 into
`PlannedZone { name, unicode, soa, records, problems }`. Acceptance:
`apex_ns_and_soa_are_replaced_and_delegations_kept`, `relative_and_absolute_targets_lose_the_origin`,
`unsupported_types_are_listed_with_their_values`, `ttl_out_of_range_is_clamped_with_a_warning`,
`include_and_generate_block_the_zone`, `an_idn_label_becomes_ascii`,
`mx_priority_comes_from_prio_or_from_content`, `a_cname_beside_data_is_not_carried`, proptest of the
master-file parser (no panic, bounded). Check: `cargo test -p keel-import --features fuzz`.

**S1.5 `dns.zone.adopt`.** coder-pro, high. Waits for the stream now in `dns-zones`. Touches
`products/dns/crates/dns-zones/src/functions.rs`, `src/lib.rs`, `products/dns/tests/dns/zones.rs`.
Recipe: an internal sibling of `dns.zone.create` with the same checks and limit and no template, not
even the account default. Acceptance: `an_adopted_zone_has_no_template_records`,
`adopt_refuses_what_create_refuses`, `adopt_is_not_callable_over_http`. Check: `cargo test -p keel-dns`.

**S1.6 The module, plan side.** coder-pro, high. Waits for S1.3 and S1.4. Touches
`products/import/src/{lib,functions,plan,migrations}`, `products/import/i18n/`, the `modules` of
`products/dns/src/lib.rs` and `products/panel/src/lib.rs`, `contracts/dump` (regenerated),
`products/import/tests/`. Recipe: tables of §6; `import.reader`, `.source.upload`, `.file.options`,
`.source.check`, `.source.add`, `.source.list|get|delete`, `.plan.refresh`, `.object.list`,
`.object.choose`; DNS-part planning (accounts, principals, zones, records, slave zones) with the
problems of §3 and §5 using `dns.zone.list`, `dns.replica.list`, the internal `dns.zone.nameservers`, `keel.account.list`, `keel.principal.list`. Acceptance:
`each_flavour_plans_every_zone_with_its_owner`, `a_zone_of_another_account_is_blocked`,
`a_login_taken_elsewhere_is_blocked_until_renamed_or_skipped`,
`the_plan_writes_nothing_outside_its_own_tables`,
`localhost_as_nameserver_blocks_every_zone`, `a_second_archive_of_the_source_marks_unchanged_updated_and_gone`,
`a_dns_only_installation_marks_hosting_parts_not_carried`, descriptors snapshot updated. Check:
`cargo test -p keel-import`, `hack/descriptors.sh`.

**S1.7 The module, run side.** coder-pro, high. Waits for S1.5 and S1.6. Touches
`products/import/src/{run,apply,undo}.rs`, tests. Recipe: `import.run`, `import.apply`,
`import.run.list|get`, `import.run.undo` as §6 and §8, DNS parts only. Acceptance:
`a_run_creates_accounts_principals_zones_and_records_through_the_modules`,
`a_record_refused_by_dns_record_create_fails_alone`, `a_resumed_run_skips_what_it_applied`,
`a_re_run_updates_records_it_created_and_leaves_hand_made_ones`,
`slave_zones_become_replicas_of_a_manual_primary`, `undo_removes_what_the_run_created`,
`a_cancelled_run_stops_at_the_next_object`. Check: `cargo test -p keel-import`.

**S1.8 Secrets.** coder-opus, high. Waits for S1.6; parallel with S1.7. Touches
`products/import/src/secret.rs`, the job `import.secret.prune`, tests. Recipe: §4 for principals.
Acceptance: `new_passwords_are_answered_once`,
`no_password_reaches_the_audit_the_task_log_or_the_event_stream`,
`unread_secrets_expire_after_seven_days`, `a_rolled_back_object_leaves_no_secret`,
`a_read_only_token_is_refused`, `a_formula_in_a_name_is_defused`,
`deleting_the_source_deletes_its_secrets`, `an_issued_password_passes_the_policy_of_auth_password_set`;
`undo_deletes_the_runs_secrets` goes with the undo of S1.7. Check: `cargo test -p keel-import`.

**S1.9 Delivery and manual.** coder, high (mechanics). Waits for S1.2. Touches `hack/release.py`
(add `share/import/read-mgr5.py` to the archive), `docs/operator/README.md` (section "Import from
another panel": commands of §8, the stage-1 cutover), `hack/import-compare.sh`. Acceptance:
`hack/check-release.sh` lists the file; `hack/check-docs.sh` and the vocabulary check green.

**S1.10 Proof.** Operator-run by the coordinator, on the test installation with a real bind instead of a
VM of its own (`hack/import-vm.sh` was not written: the fixtures cover the reader, the real server the
rest). The real server is read only: `ssh root@<real> 'python3 - --parts users,dns' < read-mgr5.py >
real.tar`, with before/after: `find /usr/local/mgr5 /etc -newer <stamp>` empty, the panel's login page
answering during the read, no `mgrctl` process. Import into the test installation, 14 zones, compare the
answers of all of them with `hack/import-compare.sh`, import again (`unchanged`), undo, compare the
installation with what it was before. The archive is deleted after.

Done on 2026-12-23 with bdcd9ee and 665adbd. The 14 zones and the user were created without a failure,
and the answers of both servers were equal for all 227 names and types except one `PTR` record, which
the plan lists as not carried over. The same archive again changed nothing; a changed one updated only
its zone and left a record added by hand. The undo deleted 13 zones and kept the zone with that record
and its owner; with the zone deleted by hand a second undo took the owner, and the installation was
what it was before the import. One lost packet left a whole zone uncompared, so the script now asks up
to three times.

Design document: the coordinator turns this file into `docs/design/12-import.md` and plan steps
(not code).

### Stage 2 — hosting (0.8.0)

**S2.1 Reader, hosting parts and content.** coder-opus, high. Parts `users,web,mail,db,ftp,certs,cron`
and `--content` (§2). Acceptance adds `a_docroot_outside_the_home_is_skipped`,
`a_dump_runs_in_one_consistent_snapshot`, `private_keys_are_read_only_with_certs`.

**S2.2 Hosting snapshot and planner.** coder-pro, high. Waits for S2.1 format only. The rows of §3
into plan objects with renames (hosting users, databases) and problems.

**S2.3a Mail and FTP adopt.** coder-opus, xhigh (foreign hashes rendered into files daemons read as
root). `hosting.mail.domain.adopt`, `hosting.mail.mailbox.adopt`, `hosting.ftp.adopt` with the grammar
of §4. Touches `products/panel/crates/hosting-mail/`, `hosting-ftp/`, `products/panel/tests/panel/`.
Acceptance: `a_carried_hash_logs_in_through_dovecot` (VM), `a_hash_outside_the_grammar_is_refused`,
`an_adopted_mail_domain_adds_no_record`. Parallel with S2.3b.

**S2.3b MariaDB adopt.** coder-opus, xhigh (agent). `mariadb.exec` statement `user.adopt`,
`hosting.database.user.adopt`. Touches `crates/host-agent/`, `products/panel/crates/hosting-db/`.

**S2.4 Hosting apply.** coder-pro, high. Waits for S2.2, S2.3a, S2.3b. Order and waits of §6.

**S2.5 Content.** coder-opus, xhigh (privileges). Waits for S2.4. Staging, `import.unpack`, the
worker, dump load, maildir merge (§7), `deploy/agent.yaml` class `import`.

**S2.6 Cutover options and proof.** coder-pro, high. "Replace databases", the address rewrite, the
"request certificates" row action, `hack/import-vm.sh` with a site, a database, a mailbox and an FTP
login; then the real server's mailbox.

## 10. Testing

- Synthetic sources only (S1.1), committed as a builder, never as copies of a real server. The reader
  is tested on them through `--root`; the Rust side is tested on archives the reader writes from
  them, so the format is proved end to end in CI.
- Per-rule tests as named above; property tests for the two parsers.
- One manual proof per stage against the real server, read only, with the before/after checks of
  S1.10.

## 11. Risks

- **Formats of the source are partly unverified** (below). The reader is tolerant (allowlist ∩ actual
  columns, schema in the manifest); the planner turns an unknown shape into a blocker naming the
  table, never into a guess.
- **Binary size.** The import brought the release binary from 43,269,392 to 46,710,128 bytes, over the
  cap of 45,000,000. The crates of the products are therefore compiled for size (`opt-level = "s"` in
  the root `Cargo.toml`), which gives 42,327,408 bytes; the import left the cap as it was.
- **Reading a live sqlite** without touching it relies on two equal copies; a busy panel may need a
  quiet minute.
- **Long transactions are avoided** by one object per call; a zone of 10 000 records is one call.
- **Undo deletes whole accounts** the run created; the confirmation says so.
- **PowerDNS general query log**, if enabled on the source, records the reader's queries; the manual
  says so.

## 12. Unverified facts about the source

Verified in the vendor's public documentation: the settings sqlite under `/usr/local/mgr5/etc/`; the
optional switch of the hosting panel's settings to MySQL from 6.79.0, recorded in
`etc/<panel>.conf.d/db.conf`, database name likely `<panel>`; levels 30, 29, 16; the tables and most
columns listed in §2 (`ftp_users` with `passwd` and `hash`); `docroot` as a full path; certificates as
`/var/www/httpd-cert/<user>/<name>.crt|.key|.ca|.crtca`; the dovecot passwd file
`/etc/dovecot/dovecot.passwd` (another page says `dovecot-passwd`) read with `scheme=CRYPT`; the
DNS panel 6 in its own directory under `/opt`, settings in MySQL `dnsmgr`, connection keys `DBHost`,
`DBUser`, `DBPassword`, `DBName`, PowerDNS keys `PdnsDBHost`, `PdnsDBUser`, `PdnsDBPassword`,
`DefViewName`, records in one MySQL database per name space.

Unverified, to be settled by the fixture review and the S1.10 proof:

1. Tables and columns of the DNS panel 5 sqlite and of the DNS panel 6 MySQL (users, zones, owners).
2. Parameter names inside the hosting panel's `db.conf`.
3. How `email.password` is encrypted (344 base64 characters suggest RSA-2048) — irrelevant to the
   design, which never reads it.
4. Which crypt scheme the dovecot passwd file holds in practice, and whether exim reads its own
   `/etc/exim4/passwd` with the same hash.
5. Which of `ftp_users.passwd` and `.hash` holds the crypt hash, and which FTP daemon reads it.
6. `name` versus `name_idn` (assumed: `name` ASCII, `name_idn` Unicode).
7. The value of a reseller level, and a parent column, in the editions that have resellers.
8. Where bind zone files live when the hosting panel uses bind (the reader reads `named.conf`
   instead of assuming).
9. The layout of maildirs (the reader takes `email.path`).
10. That `python3` exists on a typical source (Debian 12/13 with the panel; EL 8 has
    `/usr/libexec/platform-python` 3.6).

## Noted nearby (not part of this design)

- `hosting.mail.domain.create` adds `v=spf1 …` through `DnsProvider::add_records` without looking
  for an SPF already in the zone; a zone that has one ends with two, which is an SPF `permerror`.
