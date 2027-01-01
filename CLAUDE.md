# Working in this repository

Keel is the framework every product of the line is built on. Read `docs/design/01-overview.md`
before touching anything; the rest of `docs/design/` is the specification, and `docs/plan.md` is
the order of work. When code and design disagree, fix one of them in the same change. Where the
work stopped and what comes next is in `HANDOFF.md`.

## Rules

- English everywhere that lands in git: code, docs, tests, CI, commit messages.
- No comments in code. Explain in the commit message or in `docs/`. The only exception is a link
  to an RFC next to the code that implements it.
- The project's own vocabulary only. Do not name other control-panel products in code, docs, or
  commit messages, and do not borrow their identifiers.
- One task is one branch from `dev` and one pull request into `dev`; CI checks the pull request, a
  green one is squashed. `main` only fast-forwards to a `dev` commit CI has passed, and release tags
  are cut on `main`. Do not push to `main` directly.
- Before pushing run `cargo fmt --check`, `cargo clippy` and the tests of what the change touches,
  against a local Postgres, and for the frontend `pnpm lint && pnpm test`. CI runs the whole set;
  push once per round, not once per commit.
- Postgres is the only database. Tests get a database per test from a template; no in-memory
  substitutes.

## Boundaries that CI enforces

- `keel-kernel` depends on neither `keel-system` nor `keel-host`.
- A module depends on `keel-sdk` and on the `api` module of crates named in its `requires`,
  nothing else.
- Every table, function, permission key, setting and i18n key of a module carries the module id
  as its prefix.
- Migrations inside a major version are additive only.

## Names

Platform `keel`; crates `keel-*`; npm `@globalart/keel`. Products carry a brand for people and
an id for machines: KeelDNS is `dns`, KeelPanel is `panel`, KeelVM is `vm`, KeelBill is `bill`;
`demo` is the dogfood bundle, compiled in only behind the `demo` feature. One installation per
host: binary and CLI `keel`, unix user `keel`, `/opt/keel`, `/etc/keel`, `/var/lib/keel`, `/run/keel`, database
and schema `keel`, cookie `__Host-keel_session`. Product ids name bundles, module groups, menu
groups, the `--product` flag and the prefixes `keel-<product>-` in shared
include directories.
