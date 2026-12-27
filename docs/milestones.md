# Milestones

Where the work stands. The breakdowns and the exit checklists are in [plan.md](plan.md), the design is
in [design/](design/01-overview.md).

| Milestone | Scope | State |
|---|---|---|
| M0 | Walking skeleton: types, SDK, kernel, dispatcher, storage, control socket, `demo` bundle | done |
| M1 | Identity, access and audit: `auth`, `settings`, `audit`, conformance skeleton | done |
| M2 | Frontend runtime `@globalart/keel` and the host agent spike | done |
| M3 | Background work and feedback: `tasks`, `cron`, `notify`, `webhooks`, SSE, TLS | done |
| M4 | Operator plane, `keel-host`, KeelDNS alpha | done |
| M5 | KeelPanel, `license`, `stats`, report and dashboard renderers | done |
| M6 | Products working together: `peers`, events, services, `keel-client` | done |
| MVP | The first public release | built, open items left |
| M7 | External plugins, SDK 1.0, product module crates may move to their own repositories | next |
| M8 | Cluster of nodes | later |

KeelContainers and KeelKube are built outside this list; their design is in
[design/15-containers.md](design/15-containers.md) and [design/16-kubernetes.md](design/16-kubernetes.md).

## M0

The binary `keel` serves the `keel` module and the `demo` bundle over HTTP and the control socket,
with every check of the M0 exit checklist in `docs/plan.md` green.

## M1

The binary composes `auth`, `settings` and `audit`; login, tokens, TOTP, `su`, login keys, IP rules,
rate limit, lockout, settings, preferences and the audit trail are served over HTTP and the control
socket, `keel-conformance` is green against the built binary, and every check of the M1 exit
checklist in `docs/plan.md` is green.

## M2

- the binary embeds the shell and serves it beside the API;
- `@globalart/keel` with its six entry points and the nested `testing/playwright` renders the `demo`
  bundle's list, form, wizard and custom view from descriptors alone and switches `en` and `ru`;
- `publish-npm.yml` publishes it to Nexus from the closing commit;
- the host spike `bin/spike` created an OS user and a vhost through its root agent and rolled an
  invalid template back on `keel-demo`;
- the musl binary with the frontend is 19.8 MB against the 40 MB cap;
- every CI-run item of the M2 exit checklist in `docs/plan.md` is green, and the three operator-run
  items are ticked by hand on `keel-demo` after the push.

## M3

- the binary composes `tasks`, `cron`, `notify` and `webhooks`;
- `note.export` runs as a task with progress, log, cancellation and a checkpoint that survives a
  restart, run in the background and watched in the browser through the task drawer;
- a cron job raises a problem that reaches the dashboard, the notification centre and the mail
  catcher;
- the event stream at `/api/v1/events` carries `data.invalidate` scoped to the principal's account;
- `keel.export`, group editing through `ui.multi`, the `upload` kind with the brand logo as its
  first upload, TLS with a generated certificate and `trusted_proxies` are served;
- `@globalart/keel` pins phoenix-ui 0.3.1 and `keel-dev i18n missing` holds `en` and `ru` complete;
- every CI-run item of the M3 exit checklist in `docs/plan.md` is green, and the operator-run items
  are ticked by hand on `keel-demo` after the push;
- `keel.account.delete` as a task and the per-session cap of the stream were left undone and are
  named in the checklist.

## M4

- `deploy/install.sh --product <id>` installs from the signed channel with the uid range, the four
  units and the setup link, and only `keel privileged` runs as root;
- `update` checks the channel, applies from a button as a task after the drain and the pre-update
  dump and rolls back, the root side installing signed versions alone;
- `backup` and `restore` with `--with-secret-key`, `doctor`, `support-bundle` and `keel product
  enable|disable` on a running installation with the restart exit 75;
- `keel-host-agent` serves the typed catalogue under `agent.yaml` with every operation in the
  journal, and `keel-host` reaches it from modules;
- the feature guard runs over the features of the enabled products;
- the `dns` bundle (`dns-zones`, `dns-records`, `dns-templates`) renders bind zones after commit and
  is driven from the browser, the CLI and a token;
- `release.yml` publishes `keel-v*` tags, the rehearsal builds the `dns` crates from a git revision,
  the privileged path passed its security review, and `keel.account.delete` as a task and the stream
  cap closed the two M3 leftovers;
- every CI-run item of the M4 exit checklist in `docs/plan.md` is green, and the operator-run items
  (the tag `keel-v0.2.0` on the channel, the update and rollback of `keel-demo` from the button, a
  fresh VM with `--product dns`, a backup restored on a second VM) and the review findings without a
  fix are named there, unticked.

## M5

- the `license` module verifies an Ed25519 lease bound to the instance, grants the features of the
  listed editions, refuses to enable an unlisted product and degrades to grace and read-only on a
  clock that only moves forward, and `keel-dev license issue` issues leases by hand (retired in 0.7:
  no editions and no license keys, decision 13 of `docs/design/11-decisions.md`);
- `stats` samples, rolls over and serves series;
- the renderers `report`, `dashboard` with stat widgets and a per-principal layout, `tree`,
  `master-detail` and `stream` over SSE run on phoenix-ui 0.4.0;
- a forgotten password is reset through a link `notify` mails to a confirmed address;
- the `panel` bundle keeps hosting users, sites on nginx and php-fpm, ACME certificates, MariaDB
  databases, mail, FTP, per-site backups and services through the host agent, reaches `dns` through
  `dns-local` in the same transaction or `dns-peer`, has exactly two custom views (the file manager
  and the configuration editor, 3.0 % of its functions), and `install.sh --product panel` installs
  its daemons;
- the release binary is capped at 42,000,000 bytes and the security review of `panel` fixed its
  findings;
- every CI-run item of the M5 exit checklist in `docs/plan.md` is green, and the operator-run items
  (the production license key pair and a lease for `keel-demo`, the Let's Encrypt site and the
  module proofs on a VM, the tag `keel-v0.3.0` with `keel-demo` updated from the button, the OwnLate
  project `keel-panel`) and what was left undone or without a fix are named there, unticked.

## M6

- the `peers` module pairs installations by a one-time code into mutual `kpt_` tokens with scopes,
  pins the neighbour's Ed25519 instance key on first use and asks a signed challenge before every
  rotation and daily check, lets a peer act on behalf of the customers it synced and hand them over
  to a browser with a one-time key, and retires every credential minted through a link with it;
- events of a link travel as signed webhooks or through a pull feed into an inbox that keeps each
  event once, and an identity link applies its peer's account and principal events;
- `keel.account.upsert` and `keel.principal.upsert` key customers by origin and external id;
- the kernel answers repeated writes once per `Idempotency-Key`;
- the `svc` module sells the kinds `dns.zones` and `hosting.sites` through `svc.<kind>.*` and the
  catalogue `svc.kinds`;
- `keel-client` is the typed Rust client with pinned or system TLS;
- `dns-peer` creates a site's zone on a paired `dns` installation with the DNS error on the hosting
  form and opens it there with "Open in KeelDNS";
- the conformance suite runs in full over `dns` alone, `panel` alone and both, `hack/peers-e2e.sh`
  proves the milestone on two binaries, and the security review of peers and services fixed its
  findings;
- every CI-run item of the M6 exit checklist in `docs/plan.md` is green, and the operator-run items
  (the two-machine transcript of `hack/peers-vm.sh`, the tag `keel-v0.4.0` with `keel-demo` updated
  from the button) and what was left undone or without a fix are named there, unticked.

## MVP

The first public release: CI on GitHub-hosted runners, the release channel on Astrum, the findings
of the M4 and M5 reviews that a customer can reach, the plugin host compiled out of the release
binary, KeelDNS and KeelPanel run on clean machines, `docs/operator/`.

Built and proved on a clean Debian 13 machine, with the open items in the MVP exit checklist of
`docs/plan.md`: a real-domain certificate, two machines, and the stable tag; 0.5.0-rc.1 is in the
beta channel.
