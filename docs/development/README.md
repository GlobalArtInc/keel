# Developing Keel

What lies where in the repository, the checks CI runs and how to run the binary by hand. The rules of
the work are in [CLAUDE.md](../../CLAUDE.md), the order of the work in [plan.md](../plan.md).

## Layout

```
crates/      keel-types, keel-sdk, keel-kernel, keel-system, keel-testkit, keel-conformance,
             keel (the facade), keel-dev (crates/dev: types, descriptors, views share, openapi,
             and crates/dev/src/i18n with extract and missing), keel-host, keel-host-agent,
             keel-release (the release manifest, its signature and the keys), keel-client (the
             Rust client of the wire contract)
products/    demo, dns (KeelDNS), panel (KeelPanel) — one bundle (lib crate) each
bin/keel/    keel-bin — the binary keel: the composition of every module and every bundle of
             the workspace; the only crate that depends on product crates. Its cargo feature
             demo is on by default so the workspace, CI and hack/prove-binary.sh carry the
             demo bundle; release builds pass --no-default-features and carry no demo
frontend/    pnpm workspace (node 24, pnpm 11, Angular 21): libs/keel is @globalart/keel with
             the entry points meta, client, forms, renderer, shell and testing and the nested
             testing/playwright; apps/shell the one shell application the binary embeds;
             products/demo the demo's view library; .storybook, e2e (Playwright) and tools (the
             generators, theme boot, brotli, stamp)
contracts/   golden fixtures, the kernel's descriptor snapshots, the JSON Schema of keel-types
             (schema/), the projected contract of the binary per level (dump/), the phoenix
             icon set (icons.json), the generated openapi.json and the translation projects
             (i18n.json); protocol.md comes later
deploy/      install.sh, uninstall.sh, the four systemd units, the sample config and the host
             agent policy agent.yaml, with a README that is the operator's manual
docs/        design and plan
hack/        scripts CI runs
integrations/
             cert-manager: the DNS-01 webhook of cert-manager, a Go module of its own
```

## The words

The dictionaries `<directory>/en.json` and `ru.json` of the directories `contracts/i18n.json` names
are not in git, and neither are the `i18n/` catalogues of `contracts/dump/`. Their one source is the
published releases of the translation projects in OwnLate. `cargo build` brings them: the build
script of `keel-words` runs `hack/words.py --missing-only`, which asks nobody when every dictionary
is here and otherwise writes the missing ones and leaves the others as they are. When some are here,
the missing ones come from the releases the checkout started from, whose answers are under
`target/words/`; when none is here, or nothing says where the checkout started, from the latest ones.
To take a newer release, or to have the words before a step cargo takes no part in, such as the
frontend tests, run

```
python3 hack/words.py
```

It needs Python 3.9 and no token, downloads the latest release of every project, writes the
dictionaries and the catalogues of the dump and keeps the answers as
`target/words/<project>.json`; when anything is wrong with any release, a directory without a single
`en` or `ru` text included, it writes nothing. The
catalogues it writes hold every dictionary; `hack/descriptors.sh` replaces them with what the binary
serves. `--from <directory>`, or `KEEL_WORDS_FROM` with an absolute path, takes the releases from
such a directory instead of the network. `KEEL_OWNLATE_URL` replaces the address of the service.

- A new or changed text is created in OwnLate and published before the CI run that needs it: CI
  takes the latest release of that moment.
- A run that failed for a missing text is started again, once the text is published, with
  `Re-run all jobs`; `Re-run failed jobs` takes the artifact `words` of the first attempt.
- To draft a text, edit the dictionaries and build. `python3 hack/words.py --changed` writes nothing
  and prints per project what the dictionaries changed against the releases in `target/words/`: the
  texts, a language the text is missing in with an empty one, and under `gone` the keys no dictionary
  holds any more. That is what to import into OwnLate. A key that changed both here and in the latest
  release is listed under `conflicts` instead, with the three texts, to be settled by hand. Without
  the answers in `target/words/`, after `cargo clean` for one, it refuses. The next plain run
  overwrites the local edits.
- A change of a text a test quotes goes with the change of the test. Publish it right before the run
  of that pull request: every other branch takes the new text too and fails until it has the change
  of the test.
- A release is shared by every branch. A key whose prefix no directory of `contracts/i18n.json`
  claims is skipped and named in one line, since another branch may have published it; a key this
  branch needs and lost that way is reported by `keel-dev i18n missing`. A new directory lands in
  `contracts/i18n.json` with its two paths in `.gitignore`. A key is removed from OwnLate only when
  no branch reads it.
- `python3 hack/words.py --versions <directory>` builds with earlier words: it fetches exactly the
  releases the answers in the directory name. A release of Keel keeps its answers as the artifact
  `words-releases` and prints the versions in the summary of the run.
- `python3 hack/words.py --keeps <directory>` refuses releases that lost a key the answers in the
  directory hold, retired keys aside.

CI downloads the words once in a run through the action `.github/actions/words`: its mode `fetch`
runs `hack/words.py`, keeps `target/words` in the cache and hands it out as the artifact `words`,
its mode `use` takes that artifact and writes the words from it. When OwnLate cannot be reached or
answers 429 or 5xx, `fetch` takes the releases of an earlier run from the cache and warns; a release
that cannot be read as words fails the run. `release.yml` downloads them without the cache and fails
when it cannot, or when they lost a key the artifact `words` of the last green CI run of `dev` holds;
the artifact is kept for 14 days, and without one the release warns and goes on.
A job that sets `KEEL_WORDS_FROM` takes the words after the Rust setup: restoring a build cache
that does not match entirely empties `target/`.

## Building and running

The checks below are the ones CI runs; run them before pushing. CI runs them as parallel jobs. The
first, `scope`, downloads the words, always runs `hack/ci-scope.py --self-test`, `hack/words.py
--self-test`,
`hack/check-vocabulary.sh --self-test`, `hack/check-vocabulary.sh` and `hack/check-docs.sh`, and
decides which of the other jobs run: a push
to `dev` runs all of them, a pull request only those its files can break. `hack/ci-scope.py <base>`
prints that decision. A file inside a crate counts for the crate and for every crate that depends on
it, a change of `Cargo.lock` is followed from the changed packages up to the crates of the
workspace, and a change of the root `Cargo.toml` that reaches further than its members and workspace
dependencies runs everything. The tables at the head of the script say what the files outside the
crates count for, and a path they do not know runs everything, so a test, spec or script that starts
to read a file of another crate or directory needs a row there unless its job already follows that
file. The job `ci` is green only when `scope` passed and every other job passed or was skipped
because the change does not need it. A pull request also leaves out the job `rehearsal` and runs the
job `system` over the single modules alone. Two things are left to the push to `dev`: a change of
the frontend alone does not run the tests and proofs of the binary that read its sources or the
built shell, and a change of the documents alone does not run the operator blocks
`hack/check-docs.sh` runs against the binary. A push to a task branch that has an open pull request
into `dev` leaves the Rust, frontend, storage and containers agent jobs of the workflow `Task check`
to CI. `main` only takes a `dev` commit that passed, so CI does not run there again.

The four stands of the workflows `guard-stand`, `containers-stand`, `vm-stand` and `node-stand` run every night on `dev`, and before a release they are started by hand through the workflow `stands of dev`.

Every job that compiles `bin/keel` provides the shell first, since
`cargo build -p keel-bin` embeds `frontend/dist/shell` through `embed_frontend!`. The checks take it
from the action `.github/actions/shell`, which keeps the built directory in the cache under a key of
the sources in `frontend/`, the dictionaries, `contracts/` and the demo brand, and installs node and
builds only when no shell of exactly these sources is there; the job `frontend`, the musl release of
the Build workflow, `release.yml` and `publish-npm.yml` build from the sources every time. The tests,
`hack/prove-binary.sh`, `hack/conformance.sh`, `hack/descriptors.sh`, `hack/e2e.sh`,
`hack/peers-e2e.sh` and `hack/webmail-e2e.sh` use the Postgres superuser connection in `KEEL_TEST_DATABASE_URL`, from which
every test creates and drops a database of its own; when the variable is unset, `keel-testkit`
starts the container `keel-testkit-postgres` from `postgres:16` through the local Docker socket,
keeps it running for the next test process and prints the URL it uses, which is the path the
`env -u` command below proves. The frontend commands run in `frontend/`; every dependency,
`@globalart/phoenix-ui` among them, comes from the public npm registry, so no account is needed.
`pnpm exec playwright install chromium` is needed once for the browser suite.

The `dev` profile, which the tests inherit, compiles the dependencies with `opt-level = 1` and
without debug information, so that the tests spend less time in them; the first build takes longer
for it.

The job `lint` needs no database:

```
cargo fmt --all --check
pnpm install --frozen-lockfile
pnpm build
cargo clippy --workspace --all-targets -- -D warnings
hack/words.py --self-test
cargo run -p keel-dev -- types --out contracts/schema --check
hack/check-deps.sh
```

The job `test` splits the tests of the workspace into eight parts, the last one naming what it
leaves out, so that a new crate falls into it; `cargo test --workspace` runs all of them at once.
`keel-system` makes two parts: the tests whose name contains the word in `SYSTEM_SPLIT`, and all the
others.

```
export KEEL_TEST_DATABASE_URL=postgres://keel:keel@127.0.0.1:5432/postgres
export SYSTEM_SPLIT=auth_
cargo test -p keel-panel
cargo test -p keel-system -- "$SYSTEM_SPLIT"
cargo test -p keel-system -- --skip "$SYSTEM_SPLIT"
cargo test -p keel-dns
cargo test -p keel-import
cargo test -p 'keel-kube*' -p 'keel-containers*' -p 'keel-vm*'
cargo test -p keel-kernel -p keel-types -p keel-sdk -p keel-client -p keel-host -p keel-host-agent
cargo test --workspace --exclude keel-panel --exclude keel-system --exclude keel-dns --exclude keel-import --exclude 'keel-kube*' --exclude 'keel-containers*' --exclude 'keel-vm*' --exclude keel-kernel --exclude keel-types --exclude keel-sdk --exclude keel-client --exclude keel-host --exclude keel-host-agent --features keel-dns-records/fuzz,keel-dns-zones/fuzz
env -u KEEL_TEST_DATABASE_URL cargo test -p keel-testkit
hack/check-test-databases.sh
```

The job `bundles` builds the binary with other feature sets, in three groups that run side by
side, `demo-dns`, `kube-panel` and `containers-plugins`:

```
cargo test -p keel-bin --no-default-features
cargo build -p keel-bin --no-default-features --features demo
cargo build -p keel-bin --no-default-features --features dns
cargo build -p keel-bin --no-default-features --features kube
cargo build -p keel-bin --no-default-features --features panel
cargo build -p keel-bin --no-default-features --features containers
cargo build -p keel-bin --no-default-features --features vm
cargo check -p keel-bin --features plugins
```

The job `build` builds the binary once, and the jobs `binary`, `conformance` and `browser` run it;
`conformance` runs `hack/conformance.sh` alone:

```
cargo build -p keel-bin
hack/prove-binary.sh target/debug/keel
hack/check-install.sh target/debug/keel
hack/check-release.sh target/debug/keel
hack/conformance.sh target/debug/keel
hack/descriptors.sh target/debug/keel
cargo run -p keel-dev -- i18n missing --dump contracts/dump
hack/check-docs.sh target/debug/keel
pnpm exec playwright install chromium
hack/e2e.sh target/debug/keel
hack/peers-e2e.sh target/debug/keel
pnpm exec playwright install --with-deps chromium firefox webkit
hack/webmail-e2e.sh target/debug/keel
hack/check-test-databases.sh
```

The job `frontend-tests` runs the Jest tests in `frontend/` in two halves:

```
pnpm install --frozen-lockfile
pnpm test --shard=1/2
pnpm test --shard=2/2
```

The job `frontend` runs the lint, the format check, the build and the publication dry run of the
workspace in `frontend/`, the last command in `frontend/dist/keel` after the version stamp:

```
pnpm install --frozen-lockfile
pnpm generate
git diff --exit-code
pnpm lint
pnpm format
pnpm build
node tools/stamp.mjs
pnpm publish --dry-run --no-git-checks
```

The job `storybook` builds the static Storybook in `frontend/` and runs every story and its
accessibility check against it:

```
pnpm install --frozen-lockfile
pnpm build-storybook
pnpm exec http-server storybook-static --port 6006 --silent &
pnpm exec wait-on http://127.0.0.1:6006/index.json
pnpm test-storybook
```

The job `rehearsal` builds the shell and then `bin/keel` in a throwaway workspace whose `dns`
module crates come from the pushed revision by git. Its `[patch]` gives them the `keel-words` of
the checkout, so the script brings the dictionaries into the revision's checkout itself; a consumer
without such a patch gets `keel-words` from the same checkout as the crates and needs no step:

```
pnpm install --frozen-lockfile
pnpm build
hack/rehearsal.sh "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" "$GITHUB_SHA"
hack/check-test-databases.sh
```

`pnpm generate` writes what the repository commits and `git diff --exit-code` holds current: the
TypeScript wire types from `contracts/schema/`, `contracts/icons.json` from the phoenix icon set and
the `KEEL_BOOT` fixtures of `@globalart/keel/testing`. `hack/descriptors.sh` starts the built binary
on a fresh database, checks `contracts/dump/` against its answers per level, holds every `en` and
`ru` text it answers to the dictionaries in the place of the catalogues git does not hold, checks
`contracts/openapi.json` against the dump and prints the custom-views share per product and for the
composition, failing above 20 %; `KEEL_UPDATE_DUMP=1` rewrites the dump and the document after a
reviewed change. `cargo run -p keel-dev -- i18n missing --dump contracts/dump` derives every key the
descriptors of the dump emit and fails on one the dictionaries do not translate in `en` or
`ru`. `hack/e2e.sh` prepares a site the same way, with an admin, a reseller and a user, an email
channel to a mail catcher (`KEEL_TEST_SMTP_URL` and `KEEL_TEST_SMTP_API`, or a container the script
starts through podman or docker) and an overdue todo whose problem the poll job raises, and runs the
Playwright suite of `frontend/e2e/` against it; the traces of a failed run are kept as a CI
artifact. `hack/peers-e2e.sh` starts two installations of the binary on two databases and ports,
`dns` alone and `panel` alone, each with a host agent of its own, pairs them by code over `ctl`,
creates a site on the `panel` side whose zone lands on the `dns` side on behalf of the site's
customer, runs the `@peers` specs of `frontend/e2e/`, which show a DNS error on the hosting form and
open the `dns` side by a one-time key, calls `svc.dns.zones.open` twice with one `Idempotency-Key`,
sees a signed event delivered once though its delivery is repeated, and revokes a token to get
`401`. The two reach each other through relays on plain HTTP, since neither trusts the self-signed
certificate of the other; the relay in front of the `panel` side drops the answer of the first
delivery, so the `dns` side reads it as failed and `webhook.delivery.retry` resends it under a later
signature. `hack/webmail-e2e.sh` starts one installation with a hostile service on the socket of the mail
client and runs `frontend/e2e/webmail/` in Chromium, Firefox and WebKit: no page of that service calls the
panel, reads an answer of it or keeps hold of its window, and the same page does all of it on an address where
the bounds of the panel are missing. It needs `sudo`, makes the user `keel-webmail` and is for a throwaway
machine. Every script that starts the binary speaks https to it with the certificate the binary
generates under the site's data directory. `hack/check-install.sh` checks the installer under
`deploy/`: `bash -n` and shellcheck over the scripts, `--help` printing the usage, every subcommand
and flag they call found in the built binary's `--help`, every function they call defined in the
workspace, and the sample config parsing. `hack/check-release.sh` runs the release script
`hack/release.py --dry-run` into a directory, verifies the manifests it signed with `keel-release
verify`, checks the archive, its digest and the unpacked binary's version, feeds the beta channel
of the dry run to `keel privileged update --from-request` in a temporary tree with a stub
`systemctl`, and exercises the refusals. The builds with `--no-default-features` hold the
binary with each of the `demo`, `dns`, `kube`, `panel`, `containers` and `vm` bundles alone to
compiling, and `cargo check` with the feature `plugins` the plugin host. The frame parser
of the host agent and the manifest verifier are fuzzed by bounded property tests inside `cargo
test`, and so are the template inputs of `panel` and the MariaDB statement
builder. `hack/check-docs.sh` holds the documents to the code: the names M1 to M6 introduced are
found under `docs/design/` and under `crates/`, `products/` or `frontend/libs/keel`, every Rust
test, Jest and Playwright spec and command the M1 to M6 exit checklists of `docs/plan.md` cite
exists, and the lists above, the "How we work" section of the plan and `ci.yml` name the same
commands. The job `lint` ends with `cargo-semver-checks` against the facade crate `keel`, whose baseline, a
checkout of an earlier commit, gets its dictionaries from the releases of the run through
`KEEL_WORDS_FROM`, and the job
`system` runs the `keel-system` matrix, `cargo clippy` and `cargo test -p keel-system
--no-default-features --features <set>` over twenty-two sets: each of the thirteen modules alone
(`auth`, `settings`, `audit`, `tasks`, `cron`, `notify`, `webhooks`, `update`, `backup`, `stats`,
`peers`, `svc`, `plugins`), `tasks,cron,notify,update` and
`tasks,backup`, the seven modules of M3 without each of `auth`, `settings`, `audit` and `tasks` in
turn, and the nested prefixes `auth,settings,audit,tasks`, `…,cron` and `…,cron,notify`, against
Postgres and the mail catcher;
one job runs a group of sets one after another, runs them all even when one fails and names the
failed ones at the end; a pull request has five such groups and a push to `dev` five more;
every integration test of the crate is a module of the one test binary `tests/system/main.rs`, gated
with `#[cfg(feature = ...)]` on the modules it needs, so a test is skipped when they are off. The
job `rehearsal` proves that the `dns` module crates build and pass their tests when `bin/keel` takes
them from a git revision instead of the workspace, and that a module crate reaching another
workspace path is refused. On a push to `dev` or `main` the Build workflow
builds the musl release of the binary with the frontend, measures it with `hack/check-size.sh` against the cap in
`hack/size-cap` after `hack/check-size-test.sh` has proven the check, and uploads it as an artifact. On a push to `main` it also compiles the
workspace into the build cache `task`, the one the jobs of `Task check` restore and never write,
since a branch reads only its own caches and those of `main`. The key of a build cache does not take
the profiles of `Cargo.toml` into account. After a change of a profile raise `prefix-key` in
`.github/actions/rust-setup/action.yml`, `build.yml` and `release.yml`, or every run finds the old
libraries, builds its own and never keeps them. `release.yml` publishes an
annotated `keel-v*` tag to the release channel behind `https://dl.globalart.hu/keel/`, and
`publish-npm.yml` publishes `@globalart/keel` to Astrum on a `keel-v*` tag or by hand, stamped with
the binary's version. One job installs and builds with no password; a second one installs nothing,
runs no script of the artifact, checks it before the password is written and publishes it as
`keel-release`. A version with a pre-release part gets the dist-tag `next`, any other `latest`.

### Running by hand

`cargo build -p keel-bin` produces `target/debug/keel` with the `demo` bundle compiled in, since
the feature `demo` of `keel-bin` is on by default; `--no-default-features` builds the binary a
release ships, without it. `hack/prove-binary.sh` drives the built binary through a fresh
database: it enables `demo`, starts `serve`, exercises the socket and HTTP, then repeats the run
with `demo` disabled. The same steps by hand, against the default database `keel` when no
`config.yaml` names another one:

```
keel product enable demo          # writes the enabled set; the service must be stopped
keel serve                        # migrates, then listens on 127.0.0.1:1500 and the socket
keel ctl note.edit title=x        # the envelope of the call, as JSON
keel ctl note.list --out table    # the rows rendered by ui.columns with translated headers
keel product list                 # every bundle the binary carries, enabled or disabled
```

`keel serve` also serves the panel: `https://localhost:1500/` opens the embedded shell, whose
login is `auth.login` over the same API. The listener speaks TLS alone, with the self-signed
certificate the first start writes to `<data_dir>/tls/cert.pem` and logs by its SHA-256
fingerprint, or with the pair `tls.cert` and `tls.key` of `config.yaml` name; a browser warns
once about the self-signed certificate and the fingerprint tells the operator it is the right
one. Behind a reverse proxy, `trusted_proxies` lists the proxy addresses whose `X-Forwarded-For`
and `X-Forwarded-Host` the kernel believes.

Installing the built binary on a host is `deploy/install.sh --product demo --binary <artifact>`
on a clean Debian or Ubuntu; `deploy/README.md` describes the steps, the flags and what the
installer leaves to later milestones.

`hack/conformance.sh target/debug/keel` runs `keel-conformance`, the contract suite, against three
compositions in turn: `dns` alone, `panel` alone and both. For each it prepares a fresh database
and `data_dir` the same way, enables the products, creates an admin and a user in a second account
over `ctl`, admits webhook deliveries to private addresses, sets `auth.shell_url` to the
installation's own address and raises the guest rate, starts `serve` and runs the suite;
`KEEL_CONFORMANCE_COMPOSITIONS` names other sets, such as `"dns,panel"`. The suite is a black-box
client of the started binary on `keel-client`, typed with `keel-types`, that prints one line per
check and exits non-zero on any failure: health, boot, auth, tokens, lists, export, errors,
the fields a descriptor shows and hides, webhooks with their signature and retries, the
event stream, idempotency, every service kind of `svc.kinds` built from its schemas, and peers,
where a listener of the suite plays the neighbouring installations for pairing, scopes, on-behalf
calls, deliveries, the pull feed, the inbox and revocation. It takes `--url`, `--admin-login`,
`--admin-password` (or `KEEL_CONFORMANCE_ADMIN_PASSWORD`), `--user-login`, the login of a user in
another account, and `--cacert`, a PEM whose certificates are pinned: the one the installation
presents.

`keel --config <path>` (or `KEEL_CONFIG`) points at another configuration file; `keel ctl
--socket <path>` at another control socket than `/run/keel/core.sock`. The descriptor snapshots
of the kernel under `contracts/fixtures/descriptors/` are refreshed with
`KEEL_UPDATE_SNAPSHOTS=1 cargo test -p keel-kernel` after reviewing the diff.
