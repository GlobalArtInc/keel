# Storage and migrations

This document specifies the storage layer of Keel: Postgres as the only database engine, how it is
delivered together with the installation and how the kernel connects to it, the identifier and
column conventions, schema migrations with sqlmig and the additive-only policy, the isolation rules
between module tables, encrypted secrets, and the eight tables the kernel owns. The dispatcher
pipeline that opens and commits transactions is specified in [02-functions.md](02-functions.md),
the accounts and principals that live in the kernel tables in [03-access.md](03-access.md), and
installation, updates and backups in [09-operations.md](09-operations.md).

## One database engine

Every product of the line keeps its data in Postgres. Keel is installed on the customer's own
server, so Postgres is part of the delivery: `install.sh` installs it from the distribution's
packages, creates the role `keel` and the database `keel` once per host, and the kernel connects
over the unix socket with peer authentication. Every enabled product's tables live in that one
database, distinguished by their module prefix; there is nothing per product in Postgres.

Database access goes through sea-orm 1.1 (`sqlx-postgres`, `runtime-tokio-rustls`); modules
contain no raw sqlx. The connection pool belongs to `keel-kernel`. `keel-sdk` knows nothing about
the pool: a module receives only the transaction of the current call through `call.tx()`. The
crate `keel-storage` has nothing to do with the database: it is the client of remote storages for
backups, see [Backup storages](#backup-storages).

A single engine for the whole line means one SQL dialect, one migrator without extensions, and one
test matrix instead of the whole class of tests that would have to run against two engines. The
alternatives considered and the review notes are in [11-decisions.md](11-decisions.md). The price is
one more service on the customer's server; the mitigations are listed below.

## Delivery of Postgres

- The minimum version is 15; Debian 12, Ubuntu 24.04 and RHEL 9 ship it.
- `install.sh` installs the server package only when the host has no Postgres server; otherwise it
  only creates the role `keel` and the database `keel`. The role matches the unix user `keel`, so
  peer authentication over the unix socket needs no password.
- An update never touches Postgres.
- Keel never manages a server it does not own. It owns its role and its database and nothing
  else; a pre-existing server with its own settings is left as it is.
- `doctor` checks the Postgres version, the socket, the privileges of the role and free disk space.
  `/readyz` reports the database and the state of migrations.
- When the database is unreachable the installation raises a problem on the dashboard through the
  notify module (see [05-modules.md](05-modules.md)).
- An external database, whether a managed service or a shared server, is configured through the
  same `database` parameter with a TCP URL.

The operational risks of shipping Postgres are known: the version comes from the distribution,
the server takes memory, a server that is already on the host may be configured differently, and a
major upgrade of Postgres arrives with an upgrade of the operating system. The minimum version and
the `doctor` checks, the rule of never managing a foreign server, the logical dump before every
update and the dashboard problem on an unreachable database are the mitigations. Whether to install
Postgres from distribution packages or to ship a private build under `/opt/keel/pg` remains open;
see "Open points" below and [11-decisions.md](11-decisions.md).

## Connection

The `database` key of `/etc/keel/config.yaml` holds the connection URL. The file may be absent;
the default is:

```yaml
database: postgres:///keel?host=/run/postgresql
```

That is the unix socket with peer authentication under the uid `keel`. For an external database
the value is a TCP URL, and the password comes from the environment variable `${KEEL_DB_PASS}`
rather than from the file. A binary started without `config.yaml` connects to the default
database; this is an M0 acceptance criterion ([docs/plan.md](../plan.md)).

Pool parameters: 20 connections, connect and acquire timeout 10 s, `search_path` set to the
installation's schema `keel`, which the kernel creates at connect time when it is missing, so the
role needs `CREATE` on its database, which the role that owns the database has. Every table of
every enabled module, ledgers included, lives in that schema; `public` is not on the search path.
Nothing but Keel's own tables belongs there: a restore replaces the whole schema, and builds the new
one under the name `keel_restore`, which a start removes when it finds it
([09-operations.md](09-operations.md)). No extension is created in either of them, since dropping
the schema would take the extension along.

The placeholder `${KEEL_DB_PASS}` is the only substitution the kernel performs in the
`database` value: the variable's value is percent-encoded and put in the placeholder's place, an
unset variable fails the start, and any other `${...}` is refused. A value that does not start
with `postgres://` (`postgresql://` is accepted and normalised) or does not parse as a
connection URL fails the start with a message naming the `database` key; the password is never
part of such a message or of a log line.

Transactions are opened by the kernel, not by handlers. The rules, in full in
[02-functions.md](02-functions.md):

- A function with `mode: write` runs inside a transaction that the kernel opens in `Call`. Modules
  never call `begin()` themselves. A nested `call.invoke` reuses the transaction of the outer call.
  The outbox row and the idempotency record are written in the same transaction, and `within` hooks
  (quotas, limits, invariant checks) run inside it. The transaction does not end with the request:
  the call runs in a task of its own, so a client that goes away cancels neither it nor its commit.
- A function with `mode: read` has no transaction: it takes one connection from the pool, with no
  idempotency and no outbox.
- `before` hooks run outside the transaction with a timeout. Operations on the operating system and
  calls to peer products happen only in `after_commit` or as a task: a transaction never waits for
  the host agent or for the network.
- Audit is an in-process event after commit or rollback; the audit module writes in batches from a
  background worker so that the response of a call is not extended.

The cron leader and the single task worker are elected with `pg_advisory_lock`; the design names
no other coordination mechanism. The kernel's own advisory lock keys are the 64-bit big-endian
values of eight ASCII bytes, kept in one place in `keel-kernel`: `keelmigr` is the session lock
held on a pinned connection for the whole migration step of a boot (kernel catalogue first, then
the modules), `keelledg` is the per-catalogue lock sqlmig takes underneath for the kernel ledger,
`keelschm` is the transaction lock around the creation of the schema `keel`, and `keelinst`
the transaction lock around the first-start rows of `keel_kv`, around every write of the
enabled product set by `keel product enable|disable` and around every change of `components`, `keeltask` is the session lock the task
worker holds while it is the leader, `keelcron` the session lock of the cron leader, `keelprin`
the transaction lock under which a login is deleted or an administrator demoted, and `keeloutb` the
transaction lock the dispatcher takes before the first outbox row of a call, so that the
transactions that write events commit in `seq` order. A module holds a session lock
through the hidden `AdvisoryLock` seam of the SDK, `take(key)` answering a guard on a pinned
connection that releases the lock when dropped; a module never calls `pg_advisory_lock` itself.
A transaction lock that serialises calls on one object, released with the transaction, is taken
with `pg_advisory_xact_lock` on `hashtextextended` of a text that starts with the prefix of its
owner: the dispatcher's `keel_idempotency:<principal>:<key>` around a keyed write, and a module's
own inside the call's transaction, such as `dns_zone:<account>` and `hosting_site:<account>` of the
limit hooks, `dns_service:<account>` and `hosting_site_service:<account>` of the service kinds,
`svc_account:<origin> <external id>` of `svc` and `auth_link:<principal>` of `auth`, which minting
under a link takes shared and retiring the link exclusive ([07-ecosystem.md](07-ecosystem.md)).
Advisory locks are scoped to a database; the installation's keys are the only Keel keys in `keel`.

## Identifiers, time and JSON

- Identifiers are ULIDs stored as `TEXT` everywhere, 26 characters, for example
  `01J9Q3W6B1R8N5X2K4T7M0V9Z3`. They are stable across peers, import and export, and they sort by
  creation time. Every function key, every foreign key and every id on the wire is such a ULID.
- JSON columns are `jsonb`.
- Time columns are `timestamptz`. On the wire time is RFC 3339 in UTC. The time zone of a person is
  kept in `settings_pref` and returned by `/boot`; date filters compute the boundary of a day in the
  time zone of the principal, and the client converts RFC 3339 to local dates by the same time zone
  (see [08-frontend.md](08-frontend.md)).

## Migrations

Migrations are run by sqlmig 0.2 as it is; the migrator is not extended. Each module embeds its
own migrations directory and keeps its own ledger table `keel_migration_<module>`
(`keel_migration_auth`, `keel_migration_task`); sqlmig already accepts the ledger table name as a
parameter, which is why one ledger per module needs no change in the migrator. The name is fixed
when the module's static is built, `migrator::embed!(...).table("keel_migration_dns")`, so the
module names its own ledger and the loader verifies at start that it is `keel_migration_<id>`,
refusing the composition otherwise. The kernel's own migrations are recorded in
`keel_migration`. The layout of a ledger table is sqlmig's own and is
not part of the Keel schema contract.

A module declares its migrations in `ModuleDef`:

```rust
pub static MODULE: ModuleDef = ModuleDef {
    id: "dns", version: env!("CARGO_PKG_VERSION"), sdk: keel_sdk::VERSION,
    requires: &["auth", "tasks", "host"],
    migrations: Some(&MIGRATIONS),           // migrator::embed!("$CARGO_MANIFEST_DIR/migrations")
    init,
};
```

At start the kernel applies its own migrations first; then the runtime reads the enabled products
from `keel_kv` and the loader fixes the loaded module set (the platform modules, the modules of
the enabled bundles and the chosen side of every bridge, [05-modules.md](05-modules.md)) and
migrates those modules in topological order of `requires`, before `/api/v1` answers and before
any module `init` runs, under a session-level lock so that two processes never migrate
concurrently; the listener itself is bound first, so `/healthz` answers and `/readyz` reports
`migrating` while the migrations run ([09-operations.md](09-operations.md)). Modules of disabled
products are not migrated. Enabling a product writes the set and takes effect at the next start,
where the newly enabled modules migrate before the port opens. The `migrate` subcommand runs this
step on its own, and `keel-dev migrate create` creates a new migration file in a module.

The schema contract lives in `keel-types` and in `keel-conformance`, not in SQL markers: a
migration file carries no annotations about compatibility, and what a table must contain for the
protocol to hold is checked by the type fixtures and the conformance suite.

## Additive-only policy

Within one major version migrations are additive only: they may add a table, a column or an index
and may never rename or drop one. An older binary therefore runs against a newer schema without
noticing, which is what makes a rollback of the binary possible without down files. `keel-dev
check` lints migration files for this rule, and CI runs the check on every change.

A released migration keeps its name and its file for good. An archive records by name the
migrations its rows were written under, and `keel restore` runs exactly those before it loads them,
so a binary that no longer carries one of them refuses the archive.

A change that breaks the schema is a major release. The release manifest of a channel carries a
`contract` field, and `update rollback` refuses to cross a contract boundary without `--restore`
from a backup; see [09-operations.md](09-operations.md).

Before every update the kernel takes a logical dump of the database through its own connection
using `COPY ... TO STDOUT`, table by table, so that no `pg_dump` has to be invoked from the
unprivileged process. The backup subcommand uses the same dump, or `pg_dump` when it is present on
the host; the archive layout and the restore procedure are in [09-operations.md](09-operations.md).

## Orphaned modules and schema prune

A module outside the loaded set — because its product was disabled with `keel product disable`,
or because the binary no longer composes it — leaves its tables in place. The kernel records the
module in `keel_module` with `state = orphaned` and keeps running; nothing is deleted implicitly.
`schema prune` removes the tables of an orphaned module as a deliberate operator action and is
never implied by `disable`. The row is written right after the module's own migrations have run,
so a module whose migration fails leaves no row; a module loaded again after an absence goes back
to `active` on the next start with its ledger untouched and applies only the migrations it
missed.

## Isolation between modules

- The prefix of every table is the id of the module that owns it (`auth_session`, `task_job`,
  `settings_pref`). `keel_` is reserved for the kernel.
- A foreign key from a module's table may point only to a table of a module named in its declared
  `requires`, or to `keel_account` and `keel_principal`. Any other cross-module foreign key is an
  error of `keel-dev check`.
- A module reads another module's data through `call.invoke` or through a service it requires,
  never through SQL against the other module's tables.
- Foreign keys to `keel_account` are `ON DELETE RESTRICT` by default. Deleting an account is a task
  that walks the modules in reverse order of `requires` through their `AccountLifecycle`
  contributions and deletes the row only afterwards; a module that forgot to clean up fails the
  operation instead of losing data. See [03-access.md](03-access.md).

## Secrets

A value that must not be readable from the database is typed `Secret` in the SDK. It is encrypted
with AES-GCM under the key from `/var/lib/keel/secret.key`, a file with mode 0600 that the
installation generates at its first start; one key serves the `Secret` columns of every product;
`keel_kv` holds the wrapped key. A copy of the database without the matching `secret.key` cannot
decrypt its `Secret` columns, which is why a backup includes the key only optionally, under a
passphrase (`--with-secret-key`, see [09-operations.md](09-operations.md)).

Two keys are involved. `secret.key` holds 32 random bytes written as 64 hex characters; it is
the key-encryption key and never leaves the data directory. The data key that encrypts `Secret`
columns is generated at first start, sealed with AES-256-GCM under the file key, and stored in
`keel_kv` under `secret_key` as `{"alg": "A256GCM", "nonce": <hex>, "data": <hex>}`. On every
start the kernel opens the stored value with the file key; a file that does not open it (a
regenerated key, or a database restored next to the wrong data directory) fails the start
instead of silently starting an installation that cannot read its own secrets. A `secret.key`
readable by group or others is refused the same way.

Two backups carry `secret.key`, and only sealed under a passphrase with Argon2id: the one of
`keel backup --with-secret-key`, and a scheduled copy of the panel that goes to a storage
([09-operations.md](09-operations.md#backup-and-restore)). The passphrase of the scheduled one is the
text of the open key of the storage, the key new copies are sealed with at that moment, so the key file
of the storage and its password open it, and `keel restore --with-secret-key` takes that text as its
passphrase. Without the flag the restore looks at neither. One function inside the module `backup` hands
this text over to the schedule, and another one, after the password was given, to `keel backup fetch`, which
writes it into a file of the mode 0600
([Finding copies without the database](#finding-copies-without-the-database)). It is wiped from the memory
after use and is in no answer, error, task or log. A copy taken for no
storage has no key in it, and neither has one whose storage key cannot be read. When the storage is
disconnected while the copy is being taken, the archive stays on this server with the key in it, sealed
under the same passphrase.

The data key also yields the key of the request fingerprints in `keel_idempotency`: HMAC-SHA-256 of
the fixed label `keel idempotency fingerprint v1` under the data key. The derived key lives only in
memory, is wiped when its last holder, the dispatcher or the kernel's service registry, drops it,
and is never printed; the data key itself signs no fingerprint, and another use derives its own key
under its own label.

A module seals a value under the data key through the hidden service `SecretCipher` of
`keel_sdk::system`, whose sealed form is the same JSON text as the wrapped key above, so a `TEXT`
column holds it; the `auth` module keeps TOTP secrets that way, and sealing `Secret` columns by
the type itself is left to the first product that stores one. Fields marked `x-keel.secret` in a
function schema are the same fields that audit, logs and the support bundle mask; see
[02-functions.md](02-functions.md). Session and API tokens are not `Secret` values: the auth
module stores only their SHA-256 hashes, so a backup contains no usable token
([05-modules.md](05-modules.md)).

## Encrypted copies

A backup copy that leaves for somebody else's storage is sealed on the server first. The library
`keel-age` does it in the [age v1 format](https://c2sp.org/age), so a copy opens without
Keel. It turns bytes into bytes in portions of any size, with thin wrappers over `Write` and `Read`,
and knows neither files nor the network. The module `backup` makes the keys of the storages with it
(see [Keys of the copies](#keys-of-the-copies)), seals the copies on their way
([Sending of the copies](#sending-of-the-copies)) and opens them when they come back
([Reading a copy back](#reading-a-copy-back)).

- **Recipients.** A copy is sealed to the public half of an identity (the stanza `X25519`), a small
  secret such as the key file to a passphrase (the stanza `scrypt`, always alone in its header). A
  file that names other recipients too opens when one of its stanzas is ours. ASCII armor, SSH keys,
  plugins and the hybrid recipient are not read.
- **Chunks.** Text is sealed and opened in chunks of 64 KiB. A chunk is handed out only after its tag
  has been verified, and a file that ends before its last chunk is an error. A sealed copy is 184
  bytes and 16 for every chunk longer than the text, so its size is known before the first byte.
- **The price of a passphrase.** One try takes 64 MiB (`log2(N)` is 16). A file that asks for more
  than 256 MiB (18) is refused before anything is computed. The library runs a try where it is
  called, so the caller sees to it that tries do not run side by side.
- **The author.** The format does not say who wrote a file: whoever knows the public half can make
  one. The description that lies beside a copy is therefore signed with HMAC-SHA-256 under a key
  derived from the secret half with HKDF-SHA-256 and the label `keel backup description v1`.

The `age` utility opens a copy with the key file and asks for its passphrase:

```
age -d -i key.age copy.age > copy
```

On a copy that is cut or damaged it writes the chunks it could verify and exits with an error. What a
failed run leaves in `copy` is not a copy and is to be thrown away.

## Backup storages

`keel-storage` is a client of S3 and of the storages that speak the same protocol. It is a library
without a screen, a table or a task. The module `backup` connects and checks storages with it
([below](#storages-of-copies)), sends copies to them
([Sending of the copies](#sending-of-the-copies)) and reads them back
([Reading a copy back](#reading-a-copy-back)). A ready SDK is too large for the size limit of the
binary, and only a few calls are needed, so the client is our own.

**What it does.** A `Client` works with one `Place`: an address, a bucket, a prefix, a region and
the way the bucket is named, in the path or in the host name. It writes, reads, measures, lists and
deletes objects, and it starts, fills, finishes, cancels and lists uploads in parts. Every request
is signed with Signature Version 4, and the hash of the body is always the real one. Every key is
taken under the prefix. A key from a list that is outside the prefix or cannot be asked for is left
out and counted. A list goes on by the token of the storage, and by the last key when the storage
gives none. `list_all` and `uploads_all` walk every page up to a limit of the caller; more than
that is an error of its own and never a shortened list. A 404 counts as "no such object" only when
the storage says so in its own words, or in the answer to `HEAD`, which has no words. `get` tells
the size the storage announces, and the time allowed for the reading grows with that size, so the
caller compares `size()` with the size it expects before it reads.

**The rest of an object.** An object that was read in part has a mark: its ETag together with its full
size. A weak ETag does not name the very bytes, so it is no mark. `get_from` asks for the rest from a
byte on, with `Range` and with the tag in `If-Match`; both headers are signed. Only a 206 is taken whose
`Content-Range` goes from this byte to the end and names the same full size. A 200 is the whole object
once more: the storage cannot go on in the middle, the error is `NoRange`, and nothing of the answer is
read. A 412, a 416 or another ETag means that another object lies under the name; the error is
`Replaced`. A 416 says so too, because the byte asked for is always inside the object that was read, so
the one there now is shorter. `get_from` gives no new time for the reading. The caller hands over what is
left of the time the first `get` allowed, which `patience()` of its object tells.

**Storage class.** A client can be given a storage class, for example a colder and cheaper one. The
signed header `x-amz-storage-class` goes with the write of an object, also the one of the check,
and with the start of an upload in parts, and with nothing else. When the storage does not know the
class, or the class does not let an object be read back, the error is `Class`.

**Sending a file.** `send` takes a source of a known length. Below 16 MiB it is one request; from
there on it goes in parts of 16 MiB, or larger ones when there would be more than 9000 parts. Two
parts travel at a time, and no more than two are in memory. The caller gets the source back before
the object is finished and says in `confirm` whether it is right, for example whether the hash of
the archive fits. A source of another length, a refusal, a stop and a dropped call cancel the
upload. When the cancelling fails too, the first failure is told together with the id of the upload
that stays. After the end the size of the object is compared; the ETag is not, because it means
something else at every storage.

**Unfinished uploads.** `begun` gives the caller the id of an upload before the first part goes
out, so the id can be written down and the upload cancelled after a crash; when it answers `false`,
nothing is sent and the upload is cancelled. It is not called for an object that goes in one
request. The written id is the main way to clean up. `uploads` is the spare one, for an id that
never arrived because the answer to the start was lost: some storages list unfinished uploads only
when they are asked for the full name of the object, not for a prefix.

**A stop and an unknown end.** A stop takes effect at once until `confirm` has answered. After that
the write is brought to its end, but for no longer than 10 seconds after the stop is noticed. When
the answer to the end of an upload is lost, the client looks at the object: with the right size,
and no object of that size there before, the sending has succeeded. In every other failure `stored`
says whether an object of ours may be under the key: it is true when the write went out and its
outcome is unknown, or when the size is wrong. The caller then deletes the object or writes over
it. It is false when the storage clearly refused or nothing was written.

**Repeats.** A lost connection, a 5xx answer other than 501, 505 and 507, `SlowDown` and
`RequestTimeout` are repeated up to five times after 1, 4, 15, 60 and 120 seconds. Any other
refusal ends the call at once. Every request has a time limit that grows with its size. `get_from` is
asked once: whoever reads an object in several goes counts its breaks and makes the same pauses.
`get_once` is `get` without repeats, for a caller a person waits for.

**Addresses.** The address is `https` and holds no login, query or fragment. Link-local addresses,
the metadata services of clouds, multicast, the zero network and broadcast are refused. A private
network and the server itself are allowed, because a storage often stands there. `http` is allowed
only when every address of the name is private or the server itself. Each new connection looks the
name up again and goes only to addresses that passed these rules (`keel_types::net`). Redirects are
not followed, and a proxy from the environment is not used. A certificate is always checked; an own
CA can be added to the ones the server trusts.

**Region.** The client starts with `us-east-1`. When the storage names another region in a header,
in `<Region>` or in `<Endpoint>`, the request is repeated once with it, at the same address: the
address from the answer is never used.

**The check.** `check` walks the steps address, TLS, list, write, read, parts and delete, and tells
which one failed. It returns the region and the way of naming the bucket that worked, so the caller
can keep them. All steps together have 60 seconds; when they are over, the check ends at the step
it has reached with `Slow`. The addresses of a name share the time for the first connection, so a
silent one does not hide the next. The object it writes, `<prefix>/check/<id>`, is removed also
when a step fails, the time is over or the caller leaves, and the removal has 15 seconds of its
own. When that is not possible, the answer says so. A deletion the storage has accepted counts,
also when the key is not allowed to look afterwards.

**Errors.** Every known refusal has a name of its own: the access key, the secret key, the bucket,
the region, the clock, the right, the room, the storage class. Any other is a status and a code of
letters and digits. The text of the storage, the secret key and the signature are in no error and
in no debug output. The body of an answer is read up to 1 MiB, and a page of a list holds 200 keys
so that the longest keys fit.

## Storages of copies

The module `backup` keeps the storages an administrator connected in its table `backup_storage`,
made by its own migrations with the ledger `keel_migration_backup`. The table says where copies can
go. The keys that seal the copies are in a table of their own, see
[Keys of the copies](#keys-of-the-copies), and so are the copies, see
[Sending of the copies](#sending-of-the-copies).

| Column | Content |
|---|---|
| `id`, `name` | the name is unique without regard to case |
| `endpoint`, `bucket`, `prefix` | the place; an empty prefix is the root of the bucket |
| `region`, `style` | what the check found out; `style` is `path`, `host`, or `NULL` while it is not known |
| `storage_class` | `NULL` for the usual one; the archive classes `GLACIER` and `DEEP_ARCHIVE` are refused, `GLACIER_IR` is not |
| `access_key`, `secret_sealed` | the secret key is sealed with the data key, see [Secrets](#secrets) |
| `encrypt`, `key_id` | whether new copies are sealed, and the current key; `encrypt` without a key is refused by the table |
| `limit_bytes` | the limit of space for this server, `NULL` without one; the form takes it in GiB |
| `state`, `error` | `works`, `down` or `full`, and the reason or a warning as the text of an error with its parameters |
| `checked_at`, `created_at`, `updated_at` | `updated_at` moves on with every change of the settings and not with a check |

**Only a storage that works is kept.** The form checks the storage first, outside a transaction, and
writes the row after that. When a step up to the upload in parts fails, nothing is written and the
error stands at the field it is about: the address, the access key, the secret key, the bucket, the
region or the storage class. A missing right, a full storage and a wrong clock are told for the whole
form. When only the deletion fails, the storage is kept with a warning in its row. A change that
leaves the connection as it is, such as a new name or limit, is saved without a check only while the
storage works and has no warning; otherwise it is checked, and nothing is saved while it fails, the
new name included. A check from the list notes `full` when the storage has no room left, and `down`
for any other failure up to the upload in parts.

**A secret does not travel.** The kept secret key is used again only while the address, the bucket and
the access key stay the same. When one of them changes, the secret key has to be typed again. This is
looked at before the check and once more under the lock of the row. The secret key is in no answer,
no error and no journal entry.

**A change in between wins.** The check ends long after the form was sent. The row is then locked and
its `updated_at` compared with the one seen before the check. If it moved, the form is refused with a
conflict, and the outcome of a check from the list is not written down.

**A move takes the copies along.** Another address, bucket or folder is refused while a copy is on its
way to the storage. When the storage has copies, the newest one that arrived is looked for at the new
place under the same name. If it is there with the size it should have, the change is kept: the same
bucket got another address, or somebody moved the files. If it is not, the change is refused with the
advice to connect a new storage. Which copy was looked for is compared again under the lock of the row.
An upload that was not finished stays at the old place, where a lifecycle rule of the bucket removes it.

**A storage goes, its copies stay.** Copies do not hold a storage back: the question before the
deletion tells how many stay in the bucket and what sends copies there. Their rows and the keys go
with the row of the storage, the files are not touched. The rules that sent copies there send none
from then on and keep at least one copy on the server.

## Keys of the copies

The copies in a storage are sealed with a key of `keel-age`. The key sealed with the password of the
administrator is the *key file*. The bucket holds it twice, `v1/keys/<key_id>.copy.age` and
`v1/keys/<key_id>.age` under the prefix of the storage, so that the password and the bucket are enough
to open the copies when this server is gone. The panel keeps the key and the key file in the table
`backup_storage_key` and does not keep the password anywhere.

| Column | Content |
|---|---|
| `key_id` | random, says nothing about the key |
| `storage_id` | the storage; its keys are deleted together with it |
| `identity_sealed` | the key, sealed with the data key, see [Secrets](#secrets) |
| `file` | the key file, byte for byte as it lies in the bucket |
| `created_at`, `retired_at` | `retired_at` is `NULL` for the current key |

**First the bucket, then the row.** The password has at least 12 characters and no space at its edges,
and the administrator confirms that it is kept somewhere else; all of it is looked at before anything
is sent. After the check of the storage the key file is made and written, first the `.copy.age`, then
the `.age`, and after that the storage and the key are written in one transaction. When a file does
not get there, nothing is kept. The file of a key that was never kept does no harm in the bucket.

**On and off.** The encryption can be turned off and on again. The key stays when it is off, so no
password is asked the second time, and a key file that went missing in the meantime is written again.
Only a missing file, or one of another size, is written: a panel restored from an old copy of itself
must not write its old key file over one under a newer password. When the address, the bucket or the
folder changes, the files of all keys, the retired ones too, are written to the new place before the
change is kept. They replace what lies there, because an earlier stay in the same folder may have left
a file under an older password.

**A new password.** After every change the last password opens every copy of the storage. The files of
all its keys, the retired ones too, are made again under the new password; the copies stay as they are
and nothing is sent again. There are two ways:

- *Just change it*: the keys stay the same. This does not help against somebody who knows the old
  password: he may have kept an earlier key file, and a storage with versions of files keeps it by
  itself. The key in it is the same one.
- *Strangers learned it*: besides that, a new key is made for the new copies and the current one is
  retired. A stranger who kept an earlier key file can still read the earlier copies with it, until they
  are deleted.

A kept key that cannot be read, for example under another data key, stops the first way. The second way
passes over it, and the copies under it open with the password they had.

**One at a time.** Everything that writes key files stands in one queue of the process. The row is
read in the queue and its `updated_at` compared again when it is written, so the bucket and the panel
do not end up with different files. A storage that does not answer is found out before anything is
written to it. A change of the password makes all files first, then writes them key by key, and then
changes the rows of all keys in one transaction. When a file does not get there or the transaction
fails, the earlier files of every key that was reached are put back from the database, the one that
failed included, for a refusal does not prove that nothing was written. One file that cannot be put
back does not stop the others; the form then says so and asks to keep both passwords. A process that
dies between the bucket and the rows can leave new files in the bucket and the earlier ones in the
panel. The keys are the same, and changing the password once more brings both together.

**What is not told.** The password and the open key do not leave the function of the form. The internal
functions get the keys sealed, and both they and the key files are masked in the journal. The file of
the current key can be downloaded with `backup.storage.key`, but not with a token that only reads: with
the file a password can be guessed at leisure.

## Sending of the copies

The table `backup_copy` holds one row for every copy of an archive in a storage. A module that has an
archive hands it over with the service `Copies` in its own transaction, so the row of the archive and
the row of the copy are written together or not at all. `hosting-backup` does it with the archives of
sites ([06-host.md](06-host.md)), and so do the scheduled copies of the panel
([below](#scheduled-copies-of-the-panel)).

| Column | Content |
|---|---|
| `id`, `storage_id` | the copy and its storage; the row goes with the row of the storage |
| `source`, `source_id` | the module that made the archive and the archive; unique together with `storage_id` |
| `kind` | `site`, `database` or `panel` |
| `account_id`, `label`, `details` | whose archive it is, its name for people, and what else the module says about it |
| `path`, `size`, `digest` | the archive on this server, its length and its SHA-256 |
| `object`, `bytes`, `key_id` | the name in the storage, the length there, and the key; `NULL` when the copy is not sealed |
| `state`, `error` | the state, and the reason as the text of an error with its parameters |
| `attempts`, `next_at` | how often the copy was taken up, and when it is due |
| `upload` | the id of an unfinished upload, sealed with the data key |
| `expires_at` | when the copy is to be removed; `NULL` for never |
| `created_at`, `stored_at`, `updated_at` | the instants |

**States.** `queued` waits for `next_at`. `sending` is on its way. `stored` has arrived, with its
description. `error` will not be repeated by itself, because the archive is gone or is not the one
that was handed over; the module can hand it over again. `deleting` is to be removed, and its row goes
after the object has gone. A copy that was never taken up has left nothing in the storage, so its row is
deleted at once when it is no longer wanted.

**One storage, one line.** The task `backup.copy.send` works for one storage, in the class
`backup.copy.<storage_id>`, and sends its copies that are due one after another, those with fewer
attempts first. For each of them:

1. In one transaction the row of the storage is locked, the room is counted and the copy becomes
   `sending`. The room is the sum of `bytes` in `sending`, `stored` and `deleting`, so two sendings
   never count on the same gigabyte. `bytes` is known before, since the length of a sealed copy
   follows from the length of the archive. A copy that does not fit stays `queued`, the storage
   becomes `full`, and a smaller copy may go before it. Copies that arrived are never removed to make
   room.
2. An upload left by an earlier attempt is cancelled.
3. A sealed copy needs its key file in the bucket: a missing one is written again.
4. The archive is opened. A link and anything that is not a plain file are refused, and the length is
   compared.
5. The archive is read once. The same reader counts the SHA-256 of the text and seals it, and nothing
   is written to the disk. The object is finished only when the archive had the length and the
   SHA-256 it was handed over with; otherwise there is no object and the copy becomes `error`.
6. The description is written beside the object, and the copy becomes `stored`.

No transaction is open while the network is in use. Locks are taken in one order: first the row of the
storage, then the rows of its copies. Where many copies change at once, their rows are locked in the
order of their ids, and one that somebody else holds is passed over until the next pass.

**One task waits.** A storage has at most one task of a kind that has not started yet, however many
copies are handed over. Two of them stand side by side only when the later one does more: it also tries
a storage that does not work, or also looks for uploads nobody recorded. Whoever asks for a task holds
the row of the storage with `FOR KEY SHARE`, writes the copy, and only then looks for a waiting task. A
task takes the same row `FOR UPDATE` before it looks for copies. So a task that starts in between waits
for the copy to be written and sees it. Transactions that hand copies over at the same moment do not see
each other's task; the second task finds nothing to do.

**Only a storage that works is used.** While it is `down` or `full`, a copy handed over waits without a
task, and a task that was already asked for takes nothing: a storage without room is tried with one copy
and not with all of them. Only the passes and a request to send now ask for a task that tries such a
storage.

**Send now.** `Copies::hurry` takes archives of a module and makes their copies in `queued` due at once,
whatever `next_at` says, and asks for a task for each of their storages. When the storage does not work,
that task tries it as the task of a pass does. Copies in any other state stay as they are, and the answer
is how many copies were touched. The storages are locked first and then the copies by id.

**What a failure does.**

| What happened | The copy | The storage |
|---|---|---|
| no archive, another length, another SHA-256, too many parts | `error` | as it was |
| the archive cannot be read, a stop | `queued`, until the next pass | as it was |
| the storage has no room | `queued`, until the next pass | `full` |
| any other refusal, no answer, a key that cannot be read | `queued`, until the next pass | `down` |

`next_at` is then 45 minutes ahead and not an hour. An hour after its end a sending that took a minute
would not be due yet when the pass runs again, and would lose one more hour.

A failure of the storage ends the task, so the other copies do not run into it one by one. The state of
the storage is written only while its settings are those the sending started with. When an object may be
there although the sending failed, it is deleted. When an upload could not be cancelled, its id stays in
the row.

The outcome is written only over a row that is still `sending` in the same attempt. Every two seconds
the sending looks whether its row is still wanted. When it was marked `deleting`, or went with its
storage, the sending stops and removes what it has written.

**The end is told.** After the outcome of a copy is written, whether it arrived, failed or waits again,
the internal function `backup.copy.told` emits the event `backup.copy.settled` with `id`, `source`,
`sourceId`, `kind` and `state`, and never with the storage, the reason, the path or the name of the
object. A copy refused before it is sent, such as one over the limit, is told in the same way, and the
same refusal at a later pass is not told again. Its subject carries the account of the copy, so an open
list of that account is read again; a copy without an account, such as one of the panel, is told to
administrators alone. An event that cannot be written is a line in the log of the panel and changes
nothing about the sending. A copy nobody wants any more is not told.

**Clean-up.** The task `backup.copy.clean`, in a class of its own for each storage, removes the objects
and the descriptions of the copies in `deleting` and cancels the uploads recorded for copies that are
not being sent. When the storage refuses for good to cancel the upload of a copy in `deleting`, the
object and the row go all the same, and the daily look for uploads finds what stayed; a failure that may
pass keeps the row for the next pass. Once a day the task
also asks the storage for unfinished uploads under `v1/<installation>/` and cancels those no sending of
this process owns. A storage that has no such list, or does not let the key read it, is passed over with
a line in the log of the panel. Files of other installations in the same folder are not touched.

**The passes.** `backup.copy.pass` runs at the start of the panel, every hour, and once a day with the
list of uploads. It gives back the copies that are `sending` although nobody sends them, due at once,
takes back the expired ones, and asks for a task for every storage that has something to do. At the start
the copies whose sending was stopped are due at once too. A copy handed over to a storage that works, or
taken back, does not wait for a pass.

**The way back.** A storage that is `down` or `full` gets a task from every hourly pass, even when no copy
is due. When that task finds nothing to send, it checks the connection as the screen of the check does
and writes the outcome through the same `backup.storage.checked`. It does not check a storage that is
`full` only because of its own limit, as long as a copy waits for that room. When a check or a changed
setting brings a storage back to `works`, all its waiting copies are due at once and a task is asked for,
so nobody waits for the hour after the key was corrected or the limit was raised.

**Names.** `v1/<installation>/<kind>/<copy>` with `.age` for a sealed copy, and `.tar.zst` or, for a
database, `.dump` for an open one. The description has the same name with `.json`. The names say nothing
about sites and accounts.

**The description** is `{"format":1,"body":"<JSON as a text>","mac":"<hex>"}`. `mac` is the HMAC of the
bytes of `body` with the key described in [Encrypted copies](#encrypted-copies), and `null` for an open
copy. The body always tells `id`, `kind`, `at`, `bytes`, `keel` (the version), `keyId` and `instance`.
The name of the server and the `label`, `digest`, `size` and `details` of the archive stand beside them
for an open copy. For a sealed one they are in `sealed`: the same fields as JSON, sealed to the key of
the copy, in base64.

**A copy of the panel** holds the keys of the panel, so it goes only to a storage with encryption.

**What is not told.** The id of an upload is written down sealed. Neither it nor the secret key, the
password or the key of the copies is in an answer, an error, the parameters of a task or its log.

**The problem.** The source `backup.storage.state` raises `backup.storage.problem.down` or
`backup.storage.problem.full` with the number of copies that wait. The problem is over when the storage
works again.

## Scheduled copies of the panel

`backup_schedule` has one row, `panel`: whether the schedule is on, five fields of a time in UTC,
whether the data of customers goes along, how many copies stay on this server, the storage and how many
stay there, the next and the last run, and the error of the last one as a key with its parameters.
`backup_archive` has a row for every archive the schedule made: `file`, `bytes`, `digest`, whether the
key and the data of customers are in it, the storage, `keep_remote` as it was agreed on when the archive
was made, `unsent` with the reason the storage refused it before the sending, and `details`. An archive
made by hand has no row, is sent nowhere and is never removed by the schedule. When a storage is
disconnected, both tables lose it. In the same transaction `keep_remote` of the schedule becomes 0 and
`keep_local` at least 1, so the schedule goes on with copies on this server. A schedule with a storage
always keeps at least one copy there: `backup.schedule.edit` refuses 0 on the field `keepRemote`.

**The screens.** `backup.schedule.edit` is a form. It takes the time either as the fields `every`, `at`,
`weekday` and `day` or as the five fields in `schedule`, and reads `backup.schedule.get`, which gives
both. While no storage is chosen, `get` suggests 30 copies for one; while there is no storage with a
password, it gives in `storageHint` where to connect one. Above the copies `backup.list` has one notice:
a warning when the schedule is off, a warning with the reason when its last copy failed, and otherwise
the time, the numbers and the next run in the time zone of the reader. A copy that did not reach its
storage has the words of that reason in `reason`, from the error of the copy or else from `unsent`.

**The file decides.** No column says whether an archive is on this server. After a restore on another
machine the table would name files that are not there, so the panel looks for a plain file of the right
length each time. When a file of another length has the name of a scheduled copy that is in a storage, the
list shows both of them; a download takes the copy from the storage, and a restore, which would take it
from there too, is refused until the file is moved away.

**`details`** are enough to know a copy without the panel that made it: `keel`, `products`, `takenAt`,
`secretKey`, `customerData`, the numbers of `tables` and `sources`, and `keyId`, the key of the storage
whose text is the passphrase of `secret.key`. When the password was changed because strangers learned it
while a copy waited, the copy itself is sealed to the new key, and only `keyId` names the earlier one.

**The error of the last run.** Before a copy is taken the row gets the error `stopped`, so that a panel
that dies in the middle leaves a trace. The dump is made after that, so the mark is in every scheduled
copy. The backup source `backup.schedule.state` writes nothing and only names `error` and `error_params`
as columns a restore forgets. When a person stops the task, `last_at` and the error are put back as they
were before the copy; when the panel is stopped, the error stays and is a problem in the centre of
problems. A copy cut that way is not made again before the next time of the schedule.

**Taking a copy.** The archive is written under a hidden name and its SHA-256 is counted from the disk.
Then one transaction locks the storage, hands the archive over with `Copies::queue`, writes the row and
gives the archive its name with a hard link. A name that is taken is an error and nothing is
overwritten. An archive the storage refuses stays on this server and is offered again every hour. The
schedule as it was before the dump decides only what goes into the archive and to which storage. The
numbers of copies are read again under the lock of the schedule, when the row is written and when the
older copies are gone through, so a number changed during a long dump counts at once. When the storage
itself was changed during the dump, the copy still goes to the earlier one and its row keeps the number
agreed on for that one, so the number of the new storage removes nothing from the earlier one.

**What is kept** is decided by the function `surplus` in the `api` of the module, from the places of the
copies, the numbers and the moment. It touches neither the database nor the disk:

- on this server only copies beyond the number that have arrived in the storage are removed;
- the newest whole copy always stays in at least one place;
- a smaller number for the storage counts from the first copy that arrives after the change;
- while the storage does not take copies, at most two that did not arrive stay beyond the number.

An archive that `<data_dir>/restore.request` names is not removed while the request is there: the next
start needs it. The writing of the request and the removal of the archives take turns inside the
process, so a request never names an archive that is just being removed. A request that cannot be read
stops the removal.

**An archive in use.** `Copies` holds nothing while a copy is read, so the module keeps a list of its
own, in memory: the names of the archives that are being restored or are streamed out of a storage. A
name is put on it in the turn of the archives and before the archive is looked for, and leaves it when
the task or the stream ends. An archive named by a `backup.restore.apply` that waits in the queue of the
tasks or runs counts as in use too, so it is held from the moment the restore is asked for. The
schedule passes over such an archive, and a deletion is refused. An archive on this server is opened
before the answer to a download begins, while its name is on the list, and the open file is given, so
its removal does not cut the download off.

**A copy that comes back.** `backup.restore.apply` looks for the archive on this server and then in the
storage. A copy from the storage is fetched under a hidden name `.staging-*` with the mode 0600; the
length and the digest are checked on the way. Then it gets the name of the archive with a hard link, in
the turn of the archives, so a file that has the name already is never overwritten: that is an error.
From then on the archive is an ordinary one of this server, and stays here under the numbers of the
schedule. A failure or a stop before the link removes the hidden file and writes no request. What a crash
leaves is removed with the other `.staging-*` that are older than a day.

**Deleting an archive.** `backup.delete` takes up to a hundred names and deletes all of them or none. In
one transaction it locks what it needs, looks at the request and at the archives in use, hands the copies
to `Copies::forget` and deletes the rows. The storage is not asked, so one that does not answer holds
nothing up; the objects go in the task of the copies. The files go only after the commit, and the turn
of the archives is held from the check until then, so nothing begins to use a file that is about to go.
In this order a rollback leaves everything as it was, and a row never stays without its file. When the
panel dies between the commit and the removal, or the removal fails, the file stays in the list as an
archive made by hand and can be deleted again.

Locks are taken in the order of the module: storages, then `backup_schedule`, then `backup_archive`,
then the turn of the archives, and `backup_copy` last, when copies are forgotten. Handing an archive over
locks `backup_copy` earlier. The transaction that writes a new archive down does so right after the
schedule, before it adds its row to `backup_archive`, and never takes the turn. `backup.schedule.tend`,
and a new copy when it goes through the older ones, offer again what a storage refused after
`backup_archive` and before they take the turn. This cannot end in a deadlock, because all of these and a
deletion hold the row of the schedule by then and so go one after another. The turn is taken before it is
looked which archives are on this server and what goes. Whoever holds the turn without a transaction does
not ask the database.

## Reading a copy back

The service `Copies` gives a copy back in two ways. `fetch` puts the archive into a file on this server,
so that the agent can restore from it. `open` gives the archive as a stream, so that a person can
download it. Both take the id of the copy. `hosting-backup` calls both of them
([06-host.md](06-host.md#what-panel-places-on-the-host)), and `backup.restore.apply` and
`backup.download` call them for the copies of the panel.

**Who may read a copy is decided by the caller.** The service does not look at the principal, the
account or the module the copy belongs to, and trusts the id it gets. A function that calls it has to
check first that the caller may read this archive.

**Before the first byte.** Only a copy in the state `stored` is read. A sealed copy is opened with the
key its row names, not with the current key of the storage, so a copy from before a change of the
password opens too. The key is taken from the database. Without it, or when it cannot be read, the error
says that the copy opens with its key file and the password. The object has to have the length in
`bytes`.

**A break.** When the connection breaks off, the reading goes on from the byte it has reached, with the
mark of the object, after the same pauses as the parts of a sending. It ends at the fifth break in a row
that brought not a single byte. A storage that cannot go on, or gave no mark, ends it at the first break.
The start is never read again over what was already taken.

**The time.** All connections of one copy share one time to wait for the storage, the one the client
allows for an object of this size: a minute, and a second more for every 32 KiB. It starts with the first
answer. Waiting for an answer, waiting for bytes and the pauses count; the time the browser or the disk
takes does not. When it is used up, the storage did not answer in time, and nothing goes on from there. A
storage that gives one byte for every connection therefore cannot keep a reading alive for ever. For a
small copy the time can end before the fifth break.

**The end.** The text has to have the length and the SHA-256 in the row, and a sealed copy its last
chunk. The hash is counted over the opened text, so it is the one the archive was handed over with.
Anything else, like a mark that no longer fits or a chunk that does not open, is one error: the copy in
the storage is damaged or was replaced.

**A file.** `keel` makes the file itself, with the mode 0600. It has to be a new one: a file or a link
that is already there is an error and stays as it is. A failure, a stop and a caller that has gone
remove the file; `fetch` returns only after that, and a file it returned is whole. When the caller has
gone, nobody waits for the removal, and the path is free only a little later. Every attempt therefore
takes a new file name, or it can fail over the file of the one before. After a crash of
the process a part of a file can stay, so the caller has to clean up its folder at the start. The agent
makes a copy of its own from this file. The disk therefore needs room for two archives and 1 GiB more, and
this is looked at before the storage is asked. Before every piece that is written the rest of the archive
and 1 GiB have to fit still. The error names what is needed and what is free. The work with the disk runs
outside the threads that serve requests.

**A download.** The hash is known only at the end, when most of the archive has already left. So at
least the last 64 KiB, or the whole of a smaller archive, are held back until everything fits. When it
does not, the stream breaks off with an error, and the browser shows a download that failed and not a
whole file. One connection is open at a time, and about two pieces of the archive are in memory. The
first answer of the storage has 30 seconds, because a person waits for it. It is asked for once and
without repeats, so the person reads the real reason, for example a name that has no address, and not
that the time ran out.

The caller has to pass the `size` of the opened copy on with `Download::sized`, so that the answer has a
`Content-Length`. Without a length only the last chunk of the coding tells that a body is whole. A proxy
that speaks HTTP/1.0 to the browser cannot pass that on: the connection just closes, and a copy that was
cut off would look like a whole one. With the length the browser sees that the end is missing.

**Nothing is held.** No lock and no transaction is open while a copy is read, and neither a deletion nor
the clean-up waits for it. A copy that disappears in the middle is an ordinary error: it is no longer in
the storage. A failure does not change the state of the storage: it says nothing about whether copies
can be sent. The error is told in the words of the check of a storage.

**What is not told.** The key of the copy and the secret key of the storage are in no error and in no
line of the log.

## Finding copies without the database

On a new server there is no row of a copy, so the descriptions in the storage are all there is. The
service `PanelCopies` of `keel_sdk::system`, provided by the module `backup`, reads them. It needs neither
the database nor a storage that is connected, only the address, the access key and the password. It
writes and deletes nothing. `keel backup fetch` is its caller
([09-operations.md](09-operations.md#backup-and-restore)). Only copies of the panel are looked for.

**The connection** takes the first two steps of the check of a storage: the address with its certificate,
and a listing. So a wrong address is told in seconds, and the region and the kind of the address are
found out.

**The listing.** The installations are found under `v1/` by jumping over the objects of each one. Under
`v1/<installation>/panel/` an object and its description belong together by the id in their names.
More than 200 installations, 10,000 copies or 64 MiB of descriptions are refused as too many, and so are more
than 16 keys for one password. For one copy named by its id only its description and its keys are read, but
the installations are still gone through, because the id does not tell which of them the copy belongs to.
One installation named by its id is read alone, without a look at the others. The name of a server is sealed
in the descriptions, so it narrows nothing before the password is given. At most 16 descriptions are read at
a time, each of at most 64 KiB; one of a real copy has about 3 KiB.

**The key.** `keyId` is read before the signature can be checked, and only as an id: it chooses the file
`v1/keys/<keyId>.age`, and the signature shows whether the choice was right. When this file is damaged or
missing, `.copy.age` takes its place. The password opens every key once.

**The choice of the newest copy.** Whoever writes to the bucket sets both `keyId` and `at`, and somebody who
kept an earlier key file can sign a description of his own with a time later than any other. So the bucket
does not tell which key is the last one. `keel backup fetch` takes the newest copy of a server by itself only
when one identity opens all copies of this server that can be read, and none of its copies is left out because
of its key, the password or its signature. Identities are compared by their public halves: one identity under two
`keyId` is one key. Otherwise the command lists the copies, numbers the keys and asks for `--id`. Without
`--server` and `--id` it chooses only when the folder has copies of one server, and a server whose copies
cannot be read, for whatever reason, counts as well, so damage to one server does not put another in its
place. One case stays open: when the new key and all copies under it are deleted from the bucket, only the
earlier ones are left, and nothing there shows that others existed.

**The order.** First the signature over the bytes of `body`, then that `id`, `kind`, `instance` and `keyId`
fit the name the description lies under and that `bytes` is the length of the object, and only then
`sealed`. The name of the archive has to be one an archive in the backup directory can have, so it does
not lead anywhere else. Control and bidirectional signs are refused in it, and shown as spaces in the other
names. A description without a signature or a key is refused: the panel never sends an open copy of itself.

**One bad copy does not hide the others.** An unknown format, a wrong signature, fields that cannot be read,
an object without a description and a description without an object each give a row with the reason. A
storage that does not answer in the middle ends the search instead: the newest copy could be the one that
is missing.

**The archive** comes through the same reading as any copy, with its pauses, its room on the disk and its
check of the length and the SHA-256. It is written under a hidden name in the same directory, brought to
the disk and gets its name with a hard link, so that a file of this name stays as it is. An error and a
stop remove the hidden file.

**The passphrase of `secret.key`** is the text of the key `details.keyId` names, which can be another one than
the key of the copy. When it cannot be opened, the archive is fetched all the same and the caller is told.

## Kernel tables

The kernel owns exactly eight tables. Everything else belongs to a module and carries the module's
prefix.

| Table | Purpose | Key columns |
|---|---|---|
| `keel_account` | Tenant: the unit of ownership, a tree by materialized path | `id`, `kind`, `parent_id`, `path`, `state`, `origin`, `external_id` |
| `keel_principal` | Person or token holder, member of one account with a role | `id`, `account_id`, `login`, `level`, `role`, `state`, `lang`, `origin`, `external_id`, `acl_gen` |
| `keel_migration` | sqlmig ledger of the kernel's own migrations | sqlmig's own layout |
| `keel_module` | Registry of modules that ever ran against this database; a module outside the loaded set is `orphaned` | `id`, `version`, `state` |
| `keel_kv` | Instance-level values: instance id, wrapped key, enabled products, components turned off, version history, monotonic time | `key`, `value` |
| `keel_outbox` | Events written in the call transaction, delivered at least once, and the events of paired installations relayed onto the bus | `seq`, `id`, `type`, `module`, `actor_json`, `subject_json`, `data_json`, `instance_id` |
| `keel_idempotency` | Recorded responses for `Idempotency-Key` replays | `principal_id`, `key`, `func`, `request_hash`, `status`, `response_json`, `expires_at` |
| `keel_limit` | Per-account values of the limits modules contribute through `LimitDef`, inherited along `path` | `account_id`, `key`, `value` |

### keel_account

`id TEXT`, `kind TEXT`, `parent_id TEXT`, `path TEXT`, `state TEXT`, `origin TEXT`,
`external_id TEXT`, `created_at timestamptz`, `updated_at timestamptz`,
`suspended_at timestamptz` (the latest suspension, kept by `resume`, `NULL` if never suspended).

`path` is the materialized path of the account in the tree, so the scope of a reseller is one
`LIKE` on the prefix. The root account with `kind = system` and `path = /` is created by a kernel
migration; its id is the nil ULID `00000000000000000000000000`, the constant `Id::ROOT_ACCOUNT`
of `keel-types` that every product knows without a query; it owns the owner, the administrators,
the service tokens and the principals of plugins and peer products. The pair
`(origin, external_id)` is the stable identity used by peers:
`keel.account.upsert` is idempotent by it. The semantics are in [03-access.md](03-access.md).

### keel_principal

`id TEXT`, `account_id TEXT`, `login TEXT`, `level TEXT`, `role TEXT`, `state TEXT`, `lang TEXT`,
`origin TEXT`, `external_id TEXT`, `acl_gen` (an integer counter), `created_at timestamptz`,
`updated_at timestamptz`.

At M0 a principal belongs to exactly one account through `account_id` and `role`. Sessions,
tokens and the response envelope carry the account explicitly, so N:M membership can be added
later as an additive table `keel_membership` without a change of protocol. `acl_gen` is
incremented in the same transaction that changes the principal's permissions, role or account,
and for the subtree of a reseller by `path`; it is part of the descriptor `ETag`
([10-contracts.md](10-contracts.md)). `keel.principal.upsert` is idempotent by
`(origin, external_id)`.

### keel_migration

The sqlmig ledger of the kernel's migrations. Module ledgers are the separate tables
`keel_migration_<module>` created by sqlmig for each module; they are not counted among the eight.
sqlmig keeps a companion table `<ledger>_checksum` next to every ledger; it is part of the
ledger's own layout and is not counted either.

### keel_module

`id TEXT`, `version TEXT`, `state TEXT` (`active` or `orphaned`), `installed_at timestamptz`,
`updated_at timestamptz`.

One row per module id that has ever migrated this database. A module outside the loaded set — its
product disabled, or absent from the binary — keeps its row with `state = orphaned` until `schema
prune`.

### keel_kv

`key TEXT`, `value jsonb`. A small key-value store for values that exist once per installation:
the instance id and its key, the wrapped secret key, the enabled products, the history of versions
that ran against this database ([05-modules.md](05-modules.md)).

The kernel writes `instance_id` (a ULID, the same value as `instance.id` in the data directory),
`secret_key` (the wrapped data key, see "Secrets") and `instance_key` (the Ed25519 seed of the
instance key, sealed under the data key, [07-ecosystem.md](07-ecosystem.md)) at first start, in one
transaction under the `keelinst` lock. The instance id is
generated once and copied in both places; a missing `instance.id` file is restored from the
row, and a file that names a different id than the row fails the start, because a data
directory and a database of two installations must not be combined.

`products` holds the enabled product bundles as a map from product id to the time it was enabled
and the principal that enabled it, `{ "<id>": { "enabledAt": "<RFC 3339>", "by": "<login>" } }`,
where `by` is `install` when the offline subcommand wrote the entry. Enabling and disabling is
one read-modify-write of the value in a transaction under the `keelinst` lock: the call's own
transaction for `keel.product.enable` and `keel.product.disable`, a transaction of its own for
`keel product enable` and `keel product disable` while the service is stopped. The runtime
reads it once before validation and hands the ids to the loader
([05-modules.md](05-modules.md)); no row means no product enabled. A product id absent from the
map is disabled: its modules are neither migrated nor initialised, and their `keel_module` rows
are `orphaned`. The set lives in `keel_kv` rather than in a ninth table because it is one
instance-level value consulted once at boot, like the instance id.

`product_setup` holds the last attempt to turn on a product that needs programs of the server,
`{ "<id>": { "task": "<ULID>", "at": "<RFC 3339>", "by": "<login>", "error"?: CallError } }`, under
the same lock. An entry without `error` belongs to the task it names; a task
cancelled while it runs leaves its entry with the error `task.error.cancelled`; the transaction that
puts the product into `products` removes it, and so does turning the product off
([05-modules.md](05-modules.md#programs-a-product-needs)).

`components` holds the components a person turned off, `{ "<id>": { "at": "<RFC 3339>", "by":
"<login>", "mode": "stopped" | "hidden", "stopped": ["<service>"] } }`, and nothing about the ones
that are off only because they need one of those ([05-modules.md](05-modules.md)). A program that is
turned off alone has a record of its own under `<component id>:<program id>`, always `stopped`; an
earlier version ignores and keeps it. `stopped` names
the services that were told to stop with it, its own and those of the components that need it, and
is left out when there are none. A record without `mode`, as 0.8.0-rc.2 wrote it, is `hidden`, and
that version reads a newer record and ignores both fields. Turning on or off is one
read-modify-write in the transaction of the call under the `keelinst` lock. The kernel reads the
value once at start. No row means that everything is turned on; an id no loaded module declares is
kept and ignored, so disabling a product does not lose its choice. A value that cannot be read is
logged as an error and counts as everything turned on for what is shown, and the next change writes
over it; the task that stops and starts services refuses to act on it.

### keel_outbox

`seq` (monotonic, assigned by the database), `id TEXT` (ULID of the event), `type TEXT`,
`module TEXT` (the module of the function whose handler emitted the event, the `module` of the
event shape in [07-ecosystem.md](07-ecosystem.md)), `at timestamptz`, `actor_json jsonb`,
`subject_json jsonb`, `data_json jsonb`, `created_at timestamptz`, and since M6 `instance_id TEXT`,
`NULL` for an event of this installation and the instance id of a paired installation for an event
the hidden `EventRelay` entered from the inbox of `peers`, under the event's own id, in its own
transaction under the outbox lock. `id` stays the global key of the table, so an id the outbox holds
for another installation is refused rather than taken for a repeat.

A row is inserted inside the transaction of the call that produced the event, so an event exists
exactly when its change is committed. `seq` is an identity value assigned at insert; before its
first insert the dispatcher takes the transaction lock `keeloutb`, so the transactions that write
events commit in `seq` order and a consumer that has read past a `seq` has seen every row below
it. Delivery to webhooks, peer products and notifications reads the outbox at least once, through
the kernel's hidden `OutboxSubscriber` — `after(seq, limit)` for the rows past a cursor and
`latest()` for the highest committed `seq` — never by SQL on the table. Every consumer keeps its
own cursor over `seq` (`notify_cursor`, `webhook_cursor`, the browser stream's in memory per
connection); retention never discards a row that some consumer has not yet delivered, and nothing
discards a row before the operator plane of M4. `seq` is also the `Last-Event-ID` of the SSE
stream, which lets a client catch up after a reconnect ([08-frontend.md](08-frontend.md)). Event
shapes are in [07-ecosystem.md](07-ecosystem.md).

### keel_idempotency

`principal_id TEXT`, `key TEXT`, `func TEXT`, `request_hash TEXT`, `status TEXT`,
`response_json jsonb`, `created_at timestamptz`, `expires_at timestamptz`; the record is keyed by
`(principal_id, key)`.

The kernel writes the record in the transaction of a write call that carries an `Idempotency-Key`,
or of the transaction that queues the job of a `result: task` function, under a transaction lock on
the principal and the key, so concurrent repeats wait for the first and the handler runs once
([02-functions.md](02-functions.md)). A repeat with the same body is answered from `response_json`,
which holds the response masked like every stored copy, with the header `X-Keel-Idempotent-Replay`;
a repeat with a different body or from the same principal at another level, detected through
`request_hash`, the fingerprint of the principal, the key, the function, the caller's level and the
canonical parameters, is rejected with `409 idempotency_mismatch`. The column holds `v1:` and 64 hex
characters, HMAC-SHA-256 under the key derived from the data key (see "Secrets"), so neither a copy
of the database without `secret.key` nor the record of another call is an oracle for a password
among the parameters; a value without the mark is the plain SHA-256 an earlier release took of the
level and the parameters alone, still compared as such until its record expires. When the data key
changes, as after a restore on another host without `--with-secret-key`, a repeat of a call recorded
before gets `409 idempotency_mismatch` until the record expires: the call is not run again, and the
caller checks the outcome and sends a new key. An earlier release does not know the mark, so after a
rollback a repeat of a marked call gets the same answer. `expires_at` is the time of the write plus
the hours of the kernel's setting `keel.idempotency.hours` (1 to 720, 24 by default); the internal
function `keel.idempotency.prune` deletes the expired records, run hourly by the job
`cron.idempotency.prune` of the `cron` module, and an expired record is never replayed and is taken
over by the next call with its key.

## Testing against Postgres

There is no in-memory substitute. `keel-testkit` gives every test its own temporary database,
created with `CREATE DATABASE` from a template on the server named by `KEEL_TEST_DATABASE_URL`
and dropped when the test finishes; `hack/check-test-databases.sh` fails CI when one remains.
When `KEEL_TEST_DATABASE_URL` is unset the testkit starts a `postgres:16` container through
testcontainers and keeps it for the next test process, so a developer needs no local server; CI
proves that path in a step of its own and keeps its Postgres service for the checks that need a
server outliving one process — the binary proof, the conformance run and the leftover check. The
CI matrix of
`keel-system` ("every module alone and without each one in turn") and the test "a composition
of the bare kernel starts and answers on the socket" start the binary for each composition and
enabled set and therefore run its migrations. See [05-modules.md](05-modules.md) and
[docs/plan.md](../plan.md).

## Open points

- Postgres on the host: install from the distribution's packages (proposed: one dependency,
  upgraded with the operating system) or ship a private build under `/opt/keel/pg` (the same
  version everywhere, but then Keel owns its updates and its data). Tracked in
  [11-decisions.md](11-decisions.md).
- Account membership: 1:N at M0 with an additive `keel_membership` later, or N:M from the start.
  The answer changes the meaning of `keel_principal.account_id`; see
  [11-decisions.md](11-decisions.md).
