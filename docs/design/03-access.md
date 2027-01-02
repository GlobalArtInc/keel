# Accounts, principals and access

This document defines who owns data in a Keel installation and who may call what: the account as the
unit of ownership, the principal as a member of an account, the fixed ladder of access levels,
fine-grained permissions, delegation (`su`, socket, on-behalf), the ownership and scoping helpers
the SDK gives to modules, per-account limits, the account lifecycle, and the stable external
identity used to synchronise accounts with neighbouring products. The dispatcher pipeline that
enforces these rules is described in [02-functions.md](02-functions.md); the tables live in the
kernel schema described in [04-storage.md](04-storage.md); the `auth` module that implements
sessions, tokens and `su` is described in [05-modules.md](05-modules.md).

## Ownership model

The unit of ownership is the account: a tenant. A person is a principal, a member of an account
with a role inside it. Ownership is never modelled as a tree of users with an `owner_id` on each
user, because that shape fits only a hosting panel where one person equals one customer. A billing
customer is a company with several people; a virtual-machine project is a team. With the account
as the owner, every owned row of every module carries an `account_id`, and the kernel can answer
"may this caller see this row" with one rule for every product.

The kernel owns three of its eight tables for this: `keel_account`, `keel_principal` and
`keel_limit`. It also owns the `keel.account.*` and `keel.principal.*` functions and the
ownership guard in the dispatcher. Passwords, sessions, API tokens, `su` and the storage of
fine-grained permissions are not in the kernel; they belong to the `auth` system module, which is
written on the public SDK and can be replaced by the product composition (for example by an SSO
module).

Accounts and principals belong to the installation, not to a product. Every product enabled on a
host shares the one account tree, the one principal set and the one session: a customer of
KeelPanel and KeelDNS on the same host has one login and sees the objects of both, an
administrator administers both, and a reseller's subtree is the same subtree in every product. A
product contributes only vocabulary — the account kinds and roles it creates — and its own owned
tables, which carry `account_id` like any other. What separates products for a principal is
permission keys, never a second account table. Products on different hosts
remain separate installations with separate trees, synchronised through `origin` and
`external_id` ([07-ecosystem.md](07-ecosystem.md)).

## Levels

The ladder of access levels is a fixed enum in `keel-types`:

```
guest < service < user < reseller < admin < owner
```

| Level      | Meaning                                                                          |
|------------|----------------------------------------------------------------------------------|
| `guest`    | No principal. Only functions declared at this level: `auth.login`, the one-time |
|            | login-key page, `keel.setup.admin` while no admin exists.                        |
| `service`  | Integration tokens without a UI.                                                 |
| `user`     | A member of a customer account.                                                  |
| `reseller` | A principal of level `reseller` in an account of kind `reseller`; sees the       |
|            | subtree of accounts under its own.                                               |
| `admin`    | Administrator of the installation; sees everything in every enabled product.    |
| `owner`    | The local control socket (`ctl` with peer credentials), not an HTTP login.       |

The enum itself never changes per product. What a product bundle controls is the labels and
which levels are enabled: a billing product labels `user` as "client", a VM product does without
`reseller`. Disabling a level hides it; it does not renumber the ladder. With exactly one product
enabled on the installation its labels and disabled levels apply everywhere. With several, the
platform labels `keel.level.<level>` apply and a level is hidden only when every enabled bundle
disables it; whether a product's own labels should still appear inside its own screens is an
open question below.

Levels are used in several places of the protocol, always with the same ordering:

- `access.level` of a function: the minimum level of the caller.
- `x-keel.level` on a schema field and `access.level` on a descriptor column or action: the
  minimum level that may see or write that field. A field above the caller's level is stripped
  from responses and from the projected descriptor; writing it answers `forbidden_field` (403),
  never a silent drop.
- The level ceiling of an API token and of a peer token's scope.
- `$principal.level` in screen conditions (`show_if`, `required_if`, `readonly_if`).
- The `level` of a plugin manifest: a plugin's hooks may not target functions above its own level.
- Defaults of permissions, settings (`SettingDef::level`) and limits (`LimitDef` level).
- `keel-testkit` snapshots descriptors once per level, and `call_as(Level::Reseller, ...)`
  runs a function as a synthetic principal of that level.

The Rust form, as fixed in `keel-types`:

```rust
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Level { Guest, Service, User, Reseller, Admin, Owner }
```

## Permissions

Levels are coarse. Fine-grained rights are string keys such as `dns.zone.manage`, registered by
the module that owns them together with the levels that hold them by default:

```rust
r.permission("dns.zone.read", &[Level::User, Level::Reseller])
    .permission("dns.zone.manage", &[Level::User, Level::Reseller]);
```

The kernel knows the keys and their defaults from the registry. Which principal actually holds
which key is stored by the `auth` module through the `PermissionSource` extension point; the
kernel asks the source, it does not read the table itself: the HTTP transport asks once per
request, the socket for a frame with `as`, and the answer is overlaid on the principal as
`Principal.grants`, an in-process map from key to `granted` that is skipped by serde and never
crosses the wire. The guard reads a stored grant over the registered default, so a grant gives a
lower level a key its module did not list and a denial takes a default key away; the descriptor
projection and the menu go through the same function, so a denial hides the screen as well as
refusing the call. The kernel provides `PermissionCatalogue { registered, holds }` under the
platform name, so `auth` checks a key without the registry through the guard's own function.
`Principal::can(permission)` is the call-side view of the same answer. The defaults are the answer
when no source is composed, and
the floor under any source: `admin` and `owner` hold every registered key, and a lower level
holds a key exactly when the module listed that level in the defaults — the levels do not
inherit from one another, so a module that wants a reseller to read its subtree lists
`reseller` next to `user`, as the `keel` module does: `keel.account.read`,
`keel.principal.read` and `keel.principal.manage` default to `[user, reseller]`, and
`keel.account.manage` to `[reseller]`.

The registry holds the keys of the modules that are loaded, so the permission set of an
installation is the union over its enabled products. Grants the `auth` module stores for a key of
a product that is later disabled stay in its tables like any orphaned data and count again when
the product is enabled. `admin` and `owner` hold every registered key of every enabled product: an
administrator of the installation administers all of them, and a lower level holds by default
every key whose module listed that level, whichever product the module belongs to.

A function declares its access as a pair: a level and a permission.

```rust
function::<ZoneEdit, Saved>("dns.zone.edit")
    .kind(Kind::Form).mode(Mode::Write)
    .access(Level::User, "dns.zone.manage")
    .owned::<zone::Entity>()
```

which is projected into the descriptor as

```json
"access": { "level": "user", "permission": "dns.zone.manage" }
```

The same pair appears in the descriptor of every function of `dns` and `panel`; the list descriptor
returned by `GET /api/v1/functions/dns.zone.list` carries `"access": { "level": "user",
"permission": "dns.zone.read" }`.

Columns and actions carry the same `access` block at a finer grain, and a schema field carries
the level in `x-keel`:

```json
{ "key": "dnssec", "type": "toggle", "edit": { "function": "dns.zone.update" }, "access": { "permission": "dns.zone.manage" } },
{ "key": "account", "type": "text", "access": { "level": "reseller" }, "filter": { "remote": "keel.account.options" } }
```

```rust
#[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
pub account: Option<Id>,
```

The descriptor a client receives is already projected for its principal: columns, actions and
fields above the caller's level or permission are cut out, so the frontend never renders a
control the server would refuse.

The dispatcher evaluates access before the handler, in a fixed order: level, permission, token
scope, module guards, then the ownership guard described below. A token whose scope names one
function receives `forbidden` (403) on any other. The full pipeline is in
[02-functions.md](02-functions.md).

## Delegation

An operation can be performed by one principal on behalf of another. In every such case the call
context carries two identities: the effective `principal` and the `actor` who initiated it, with
`via` naming the mechanism.

| Mechanism | Who                                              | `actor.via` |
|-----------|--------------------------------------------------|-------------|
| `auth.su` | an admin or reseller entering a lower principal  | `su`        |
| `ctl --as`| the local socket (`owner`) running as a principal | `socket`    |
| on-behalf | a paired neighbour acting for one of its clients | `peer`      |

The mechanism is the `via` of the actor principal itself: the actor of a `su` session carries `via:
Su`, the `--as` actor is the socket principal with `via: Socket`, the on-behalf actor is the
principal of the peer's link with `via: Peer(<link id>)`; an actor with any other `via` is a kernel
bug, so `actor.via` on the wire is a closed set of exactly these three values. The dispatcher checks
this before the call runs: a principal whose actor arrived any other way is answered `500` with
`keel.error.actor_not_delegated` and the offending `via` in `params`, and no function runs for it.

Rules for `su`:

- Only downwards on the ladder: a reseller may enter a `user` of its subtree, an admin may enter
  a reseller or a user, nobody enters a level equal to or above their own.
- `su` opens a separate session that records the actor; `su.exit` returns to the session it was
  started from. The session, not the request, carries the actor, so every call made inside the
  delegated session is attributed the same way.
- In `auth_session` the delegated session is a second row of `kind: su` carrying
  `actor_principal_id` and `parent_id_hash`, created with the parent's lifetimes; the parent row
  names its live child in `su_id_hash`, and the cookie does not change: the authenticator
  resolves the cookie to the parent row, follows `su_id_hash`, slides both rows and answers the
  child's principal with the parent's as `actor`. `su.exit` revokes the child and clears
  `su_id_hash`; revoking the parent revokes its child through `parent_id_hash`, and a revoked or
  expired child is ignored, so the parent answers as itself again. A target outside the caller's
  scope answers `not_found`, one at or above the caller's level `auth.error.not_below`, and a
  caller already delegated `auth.error.su_nested`.
- "Below the caller" is one rule of `auth` for every function that names another principal
  (`auth.su`, `auth.password.set`, `auth.identity.unlink`, the grants, second factor, reset,
  login key and address functions): the caller holds `keel.principal.read` at level `user` or above, the target lies in
  the caller's `AccountScope` and its stored level is strictly below the caller's, which leaves out
the caller itself unless a peer token raised its level above its stored one. It
  reads the principals in one statement however many ids it is given. Modules ask the same rule
  through `SignInReach` of `keel_sdk::system`, which `auth` provides: for a caller and the ids of
  a page it answers per id whether `auth.password.set` would go through (also level `reseller` or
  above, `auth.password.manage`, a scope that admits the function and writes) and whether
  `auth.su` would (also `auth.su` held, no actor, a session rather than a token); an id out of
  reach answers as an unknown one, both false. `password_set_at` gives the moment of the stored
  password of one principal in reach, to a caller of level `reseller` or above. The answer only
  decides what a screen offers; the functions refuse by themselves. `auth.password.set` for
  another principal asks the rule again under a `FOR NO KEY UPDATE` lock on the target, taken after
  the lock on its password. The lock excludes itself, so of two such calls only one holds the row,
  and the one that goes on to write it, as the edit form of a hosting user does with its grants,
  never waits for the other in a circle; a row that merely refers to the principal is not held up.
  `auth.su` compares the level again on the principal it enters.
- The right to enter is asked on every request of a delegated session, by the function `auth.su`
  itself uses: the one who entered is of level `reseller` or above, still holds `auth.su`, and the
  target is below it by the rule above, in its reach as the tree stands now. The grants of the one
  who entered come with the row of the delegated session, so a delegated request costs one read more
  and an ordinary one none. A rule that no longer holds, the target raised, the caller lowered, the
  permission taken away, the target moved out of reach, ends the delegated session for good: its row
  is revoked with the reason `su_refused`, `su_id_hash` is cleared, and the request answers
  `403 auth.error.su_ended` without running anything. The next request is the caller's own again,
  and a level or a permission that comes back opens nothing. A read that fails is a fault and not an
  answer: the request is refused and the session stays. The event and function streams ask the same
  at every keep-alive. The check of a stream may be the request that ends the delegated session, and
  its refusal reaches nobody; so a stream whose credential stands for another principal, or whose
  delegated session has just ended, sends `meta.invalidate` with `meta: null` before it closes, and
  the shell reads again whose session it holds ([08-frontend.md](08-frontend.md)).
- The audit record contains both sides: the effective principal and the actor.
- A guest has no principal, so `audit_call.principal_id` is `NULL` and `principal_login` is
  `guest`, except for `auth.login`: its row carries the text of `params.login` cut to 64
  characters as `principal_login`, so the list of sign-ins shows who tried. The name is a claim,
  never a known principal: `principal_id` stays `NULL`. A guest function whose parameters carry no
  login names it with `CallExt::signs_in`, from the handler or a hook, and its row carries that name
  the same way; for a caller who is signed in the name is ignored. Any other guest call keeps
  `guest`, and rows written earlier stay as they are.
- Metadata is keyed by the effective principal, so entering a user in the same browser shows that
  user's menu, not the admin's (see `acl_gen` below).

The envelope of every call reports the pair in `meta.principal`:

```
POST /api/v1/call/dns.zone.edit
Authorization: Bearer kat_01J9…          (or Cookie: __Host-Http-keel_session=ks_…)
Idempotency-Key: bill-order-9912-open
{ "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3", "ttl": 300 }

200  X-Keel-Request-Id: req-1a2b   X-Keel-Meta-Version: m-7f3a2c
{ "ok": true, "data": { "id": "01J9Q3…" },
  "meta": { "requestId": "req-1a2b",
            "principal": { "id": "01J9…", "login": "alice", "level": "user", "account": "01J8A…",
                           "actor": { "id": "01J8…", "login": "root", "level": "admin", "via": "su" } } } }
```

The same shape is returned by the CLI, which runs over the local socket and may name the
principal to act as:

```
CLI:  keel ctl dns.zone.edit id=01J9Q3… ttl=300 --as alice --out json     (same envelope; --out table renders ui.columns)
```

Without `--as` every frame on the socket runs as the owner principal: the nil id
`Id::ROOT_ACCOUNT` as its id, login `owner`, level `owner`, the root account, no actor, `via:
socket`. With `--as <login>` the call frame carries `as`, and the kernel runs it as that stored
principal with the owner as `actor` and `via: socket`, answering `not_found` for a login it does
not know ([10-contracts.md](10-contracts.md)).

On-behalf calls from a neighbouring product (`X-Keel-On-Behalf-Of: origin=…; external_id=…`)
produce a principal whose `actor` is the principal of the peer's link, `{ id, login, level, via:
peer }` in the envelope like the actor of `su`. They are accepted only for principals and accounts
whose `origin` names that peer, so a leaked billing token does not open a login under manually
created users. The call runs with the customer's level, grants, ownership and account scoping, and
the token's function masks and level apply on top: a customer above the token's level answers
`keel.error.token_level`. The hidden `OnBehalf` seam of the SDK turns the header into the principal
of the call, so the kernel knows nothing of origins. A peer hands its customer over with
`auth.key.handover`, a one-time key for the customer itself issued by the link, which answers only a
call on behalf of a customer lying below the level granted to the link; and every credential
minted through a link, an API token, a login key and the session such a key opens, dies with the
link at `peer.rotate` and `peer.delete`. The pairing, scope and login rules are in
[07-ecosystem.md](07-ecosystem.md).

The M1 acceptance sequence exercises all of this end to end:
`login → boot → keel.account.list → auth.su → list narrowed and actor filled → su.exit`;
a token scoped to one function gets 403 on another; writing a field above level gives
`forbidden_field`; the audit contains both sides of `su` and masks the password, including for
failed calls. The M1 exit checklist of [../plan.md](../plan.md) names the test and the command
that demonstrate each item.

### `acl_gen` and metadata caching

Descriptors and `/api/v1/boot` depend on the principal's rights, so their cache key must include
the principal. The ETag is `hash(build, modules, products, lang, principal_id, acl_gen)`, where
`modules` is the loaded module set and `products` the enabled products, so enabling a product
changes the key. `acl_gen` is a counter in
`keel_principal` that is incremented in the same transaction that changes the principal's
permissions, role or account; when an account subtree changes, every principal in that subtree is
bumped by `path`. Responses are `private, no-store`, and the SSE event `meta.invalidate` tells
open clients to refetch.

## Accounts

`keel_account` is the tenant table. Its columns:

| Column        | Meaning                                                                        |
|---------------|--------------------------------------------------------------------------------|
| `id`          | ULID, `TEXT`.                                                                  |
| `kind`        | Account kind. The kernel uses `system` for the root account and `reseller`     |
|               | for reseller accounts; other values (`user`, `client`, `project`) are declared |
|               | by the bundles enabled on the installation through                             |
|               | `ProductManifest.account_kinds`, and the kernel accepts their union — the      |
|               | same kind declared by two bundles is one kind.                                 |
| `parent_id`   | Parent account; `NULL` only for the root.                                      |
| `path`        | Materialized path from the root: the root's path is `/`, a child's is its      |
|               | parent's path followed by the child's id and `/`, so `/<id>/…/`.               |
| `state`       | `active`, `suspended`, `deleting`.                                             |
| `origin`      | Which neighbour created the account (`NULL` for local ones).                   |
| `external_id` | The account's id in that neighbour. `(origin, external_id)` is unique.         |
| `created_at`, `updated_at` | `timestamptz`.                                                    |
| `suspended_at` | `timestamptz`, the latest suspension of the account; `resume` keeps it and   |
|               | `NULL` means never suspended.                                                  |

The materialized path is what makes reseller scoping cheap: "everything under account A" is a
single `LIKE 'A.path%'` predicate, added to a query by the kernel. The depth of the chain is not
bounded by the schema; whether products allow arbitrary nesting or exactly one reseller level is
an open question (see below).

The root account has `kind: system` and `path: /` and is created by a kernel migration. It owns
everything that is not a customer: `owner` and `admin` principals, service tokens, and the
principals of plugins and paired neighbours. There is therefore no principal without an account
and no owned row without a tenant. The first administrator is created through `keel.setup.admin`,
a `guest` function that exists only while no admin exists and is reached by the one-time link
printed at first start ([09-operations.md](09-operations.md)).

A reseller is not a special table: it is a principal of level `reseller` in an account of kind
`reseller`, and its customers are accounts whose `parent_id` is that account. An account is
visible to every enabled product whatever its kind, because scoping is by `path`, not by kind.

```sql
CREATE TABLE keel_account (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    parent_id   TEXT REFERENCES keel_account(id),
    path        TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'active',
    external_id TEXT,
    origin      TEXT,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL,
    suspended_at TIMESTAMPTZ,
    UNIQUE (origin, external_id)
);
```

```rust
pub struct Account {
    pub id: Id,
    pub kind: String,            /* "user" | "client" | "project": vocabulary of the enabled bundles */
    pub parent_id: Option<Id>,
    pub path: String,
    pub state: State,
    pub external_id: Option<String>,
    pub origin: Option<String>,
}
```

On the wire the row of `keel.account.get` and `keel.account.list` carries these members in
camelCase — `parentId`, `externalId`, `createdAt`, `updatedAt` — while the columns stay
snake_case ([10-contracts.md](10-contracts.md)). An account has no name, so the rows of
`keel.account.list` and the options of `keel.account.options` carry a `label` computed when they
are read, with no column behind it: the login of the principal with the role `owner` created
first in that account, and the last eight characters of the id when the account has no such
principal. A caller who may not list principals, by the rule of `keel.principal.list` (the level,
the permission `keel.principal.read` and the scope of its token), gets the short id, so a label
never shows a login the caller could not already read; the value of an option stays the id. The
forms `keel.account.create` and
`keel.account.update` take the parent as `parent`. `keel_account` is itself `Owned` by `id`:
the scope of a caller over accounts is the same subtree rule as over any owned row, so a user
sees only its own account and a reseller its subtree. The kernel reserves `kind = system` for
the root and refuses it on create and update (`keel.account.error.kind_reserved`); the root
row cannot be changed (`keel.account.error.root_immutable`), and an account cannot be moved
under itself or one of its descendants (`keel.account.error.parent_cycle`). Moving an account
rewrites the `path` of its whole subtree, locking the rows from the top down, by the length of the
path and then the id, the order every reader of a chain takes. The union of the enabled bundles'
`account_kinds` is not yet enforced on create: at M0 any identifier other than `system` is
accepted, and the check arrives with the first bundle that declares a kind other than `user`. An account carries no name,
so `keel.account.renamed` is not emitted and `AccountLifecycle`'s `on_rename` keeps no caller.

## Principals

`keel_principal` holds identity and membership. At M0 a principal belongs to exactly one account:
`account_id` and `role` are columns of the principal row.

| Column        | Meaning                                                                        |
|---------------|--------------------------------------------------------------------------------|
| `id`          | ULID, `TEXT`.                                                                  |
| `account_id`  | The account the principal is a member of.                                      |
| `login`       | Unique login name.                                                             |
| `level`       | One of the ladder values, never `guest`. `keel.principal.create` and `update` refuse a level above the caller's own, and bind the level to the account's kind: `admin` and `owner` live only in the root account, `reseller` only in an account of kind `reseller`. |
| `role`        | Role inside the account (`owner`, `member`, ...): product vocabulary.          |
| `state`       | Principal state; `active` by default. No function suspends a principal, so `suspended` stays reserved and the events `keel.principal.suspended` and `resumed` are not emitted. |
| `lang`        | Language of the principal.                                                     |
| `origin`, `external_id` | Stable external identity, unique as a pair.                          |
| `acl_gen`     | Rights generation counter for metadata caching; bumped by a change of the principal's level, role or account, and for every principal of a subtree by a change of an ancestor account. |
| `created_at`, `updated_at` | `timestamptz`.                                                    |

The row on the wire carries `accountId`, `externalId`, `aclGen`, `createdAt` and `updatedAt`;
the forms take the account as `account` ([10-contracts.md](10-contracts.md)).

```sql
CREATE TABLE keel_principal (
    id          TEXT PRIMARY KEY,
    account_id  TEXT NOT NULL REFERENCES keel_account(id),
    login       TEXT NOT NULL UNIQUE,
    level       TEXT NOT NULL,
    role        TEXT NOT NULL DEFAULT 'owner',
    state       TEXT NOT NULL DEFAULT 'active',
    lang        TEXT NOT NULL DEFAULT 'en',
    external_id TEXT,
    origin      TEXT,
    acl_gen     INTEGER NOT NULL DEFAULT 0,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL,
    UNIQUE (origin, external_id)
);
```

The in-process call context is richer than the row: it carries the actor, the token scope and
`via`: the transport the call arrived on, or `Su` for the actor recorded by a delegated session.

```rust
pub struct Principal {
    pub id: Id, pub login: String, pub level: Level,
    pub account_id: Id, pub role: String,           /* role inside the account (owner|member|...): product vocabulary */
    pub actor: Option<Box<Principal>>,               /* su, --as, on-behalf (via = su|socket|peer) */
    pub scope: Scope,                               /* Full | Functions(masks) | ReadOnly | Assistant */
    pub via: Via,                                   /* Http | Socket | Plugin(id) | Peer(id) | Internal | Su */
    pub external_id: Option<String>, pub origin: Option<String>, pub lang: String,
    pub grants: BTreeMap<String, bool>,             /* PermissionSource; in-process, skipped by serde */
}

impl Principal {
    pub fn can_see(&self, account_path: &str) -> bool;                       /* path.starts_with(self.account.path) for reseller */
    pub fn can(&self, permission: &str) -> bool;                              /* PermissionSource */
}

impl<P> Call<P> {
    pub async fn resolve_account(&self, requested: Option<Id>) -> keel::Result<Id>; /* user: own; reseller/admin: inside the subtree */
}
```

`resolve_account` lives on the call rather than on the principal because a reseller's answer
needs the database: whether the requested account lies under the reseller's path is a query
against `keel_account`, run on the call's connection.

`/api/v1/boot` returns the principal the shell renders for, including the preferences the shell
needs (language, time zone, whether TOTP is enrolled) and the actor when a delegated session is
active:

```json
"principal": { "id": "01J8…", "login": "res1", "level": "reseller", "account": "01J8A…", "lang": "ru", "tz": "Europe/Belgrade", "actor": null, "totp": true }
```

Note that `account` is explicit in the boot payload, in the envelope `meta.principal`, in the
session and in the token. It is never derived on the client from the principal id. This is what
allows N:M membership to arrive later: a person who is a member of two billing companies gets an
additive table `keel_membership` and a "current account" in the session, while the wire protocol,
the audit record (one `(principal_id, account_id)` pair per call) and every `Owned` table stay as
they are. Whether to start with N:M immediately is an open question (see below and
[11-decisions.md](11-decisions.md)).

### Ways to sign in

Every login has a password unless a sign-in method created it; on top of that it may have linked
services and passkeys ([05-modules.md](05-modules.md)). Who changes what:

| Who | May |
|-----|-----|
| guest | sign in by a method that is on; learn nothing but the names of those methods and the address of the panel |
| the person, in a session they signed in to | link a service and add a passkey with their password and, if enrolled, a code; unlink and delete their own |
| the person under `su`, an API token, a peer link or a login key | see their own ways, change none (`auth.error.own_session`) |
| an `admin` | add, edit, turn on and off and delete methods; `auth.identity.unlink { principal }` on a login below, and `auth.password.set { principal }` |

Nobody links or adds for another: a way in that somebody else made would be theirs. `su` shows
the ways of the entered user as read-only. `auth.identity.*` and `auth.passkey.begin`, `add` and
`delete` run under the permission `auth.password.manage`, so a login that may not change its
password gets no other way in either.

A login created by a member of a group (`createLogin` of an `oidc` method) has no password: its
provider manages it, so it can neither link nor unlink, the reset by mail writes it nothing, and
an administrator who wants it to have a password gives one. Removing someone from the group stops
new sign-ins only; open sessions run to their end and API tokens stay until the method is turned
off, the link removed or the login deleted. A login deleted while its person stays in the group is
created again at their next sign-in. Whoever manages a group that creates logins of level `admin`
manages the installation.

## Assistant tokens

An assistant that speaks MCP signs in with a token of its own, `kmt_`, and with nothing else. It
is a row of `auth_token` whose column `assistant` is set; the stored scope of the row is
`read_only`. The two kinds never stand in for each other: `kmt_` answers `401` on `/api/v1`, and
an API token, a peer token, a login key or a session cookie answers `401` on `/mcp`, the only
route that builds `Credential::Assistant`.

The principal behind it is the person, with their account, ownership, components and limits and
with their level, never above the one they had at issue, under
`Scope::Assistant { token, change, remove }`. That scope admits no function by name: a function is
open only by its declaration ([02-functions.md](02-functions.md), "Functions open to assistants"),
and through the tool of its right alone: a token with `change` does not delete and one with
`remove` does not change. It contains no other scope, counts as narrowed and, with `change` and
`remove` both false, writes nothing. The two are read from the row, are independent, are off unless
the issue asks for them, and never change on a token that exists.

`auth.assistant.create` issues one, under the permission `auth.assistant.manage`, which no level
holds by default below `admin`, for a caller of `Scope::Full` alone, and only while the setting
`keel.assistant.enabled` is on. Its person is the caller or, for a `reseller` or
above, a principal below them; never the owner. It lives 90 days, or 30 when it may change or
remove, unless `expiresAt` says otherwise, 365 at most, may be held to `ipAllow`, and is shown
once. Issued by an API token, it lives no longer than that token, opens from no address outside its
`ipAllow` and ends with it ([05-modules.md](05-modules.md), "auth"). `auth.assistant.list` lists these tokens and `auth.token.list` leaves them out. It ends as
any token does: by `auth.token.revoke`, with its person, and with the way they signed in.

Three answers serve the screen of these tokens, and none of them is open to an assistant.
`auth.assistant.options`, under `auth.assistant.manage`, offers the people `auth.assistant.create`
accepts as `principalId` and nobody else: the caller first, then those below them within their
reach, each as an id and a login. Both functions judge by the same rule, so a caller of another
scope than `Scope::Full` is refused here too, one without `keel.principal.read` or below
`reseller` is offered themself alone, and the owner is never offered. The switch does not narrow
the choices. `auth.assistant.state`, under the same permission, answers `{ enabled }`, whether
`keel.assistant.enabled` is on, since only an administrator reads the setting itself; a setting that
cannot be read is an error, never `false` or `true`. A row of `auth.assistant.list` carries
`principalLogin`, which is `null` when the caller may not read that person: without
`keel.principal.read`, or when the person has moved to an account outside the caller's reach.

The screen is Settings, Access, Assistant access. It keeps the generic list and form and adds
what a descriptor cannot say. The list view puts the switch of `keel.assistant.enabled` above the
tokens, a toggle for an administrator and the state alone for anybody else who may issue; while
access is off the tokens stay listed and revocable and the create action is disabled. A row carries
`rights` for its chips and offers, besides Revoke with its own confirmation, the audit log searched
by `assistant:<token id>`, added by the view since `auth` does not require `audit`. The form view
shortens the lifetime to 30 days when `change` or `remove` is turned on, unless a lifetime was
chosen by hand. The token is shown once with `<origin>/mcp` and a configuration to paste. The panel
cannot tell whether an assistant would trust its certificate, so that page states the need and
claims nothing about the certificate in use.

**What `change` and `remove` risk.** An assistant reads text that others wrote: DNS records,
names, the words of errors. An instruction can be hidden in that text, and the assistant may
follow it as if its person had given it. A token with `change` can then, without asking anybody,
add or rewrite DNS records and zones, which can lead a site or its mail to another server, start,
stop and restart containers, restart a service of the server and make a backup of the panel. The
services are those the policy of the agent names: an administrator who adds a container engine to
that list lets the assistant restart it, with whatever the restart does to its containers. A
token with `remove` can delete DNS records, one a call, and a deleted record does not come back.
One object a call, the rate limit and the trail make the damage slower and visible; they do not
prevent it. A revoked token makes no new call, but a task it has queued still runs. Whatever the
assistant reads, names and addresses of people included, goes on to the provider of the
assistant. Give these rights only when they are needed, and for a short time: such a token lives
30 days unless told otherwise.

## What the SDK gives to modules

### `Owned` and `scope_by_account`

A module entity that belongs to a tenant implements `Owned`, naming its account column. The
kernel then scopes every query on it by the caller:

```rust
pub trait Owned: EntityTrait { fn account_column() -> Self::Column; }
pub fn scope_by_account<E: Owned>(q: Select<E>, p: &Principal) -> Select<E>;
#[async_trait] pub trait ScopePolicy: Send + Sync { async fn visible_accounts(&self, p: &Principal) -> keel::Result<AccountScope>; }
```

| Caller level       | Visible accounts                                   |
|--------------------|----------------------------------------------------|
| `guest`            | nothing                                            |
| `service`, `user`  | its own account                                    |
| `reseller`         | the subtree under its account, by `path`           |
| `admin`, `owner`   | everything                                         |

The table is the `AccountScope` of a principal: `Nothing`, `Own(account)`, `Subtree(account)`
or `All`. A service token sits in an account like a user and sees that account; a guest has no
account and sees no row.

The rule is a `ScopePolicy` service; a product may provide its own implementation (for example a
project-based product with a different visibility rule) without touching the kernel. The same
policy is what filters SSE events per client, so a user receives `data.invalidate` only for its
own objects, and what `keel.export` applies while streaming pages.

A function that has a `key` must say whether it is owned. `.owned::<E>()` turns on the ownership
guard: before the handler runs, the kernel loads the `account_id` of the addressed row (or of all
ids in a batch) and answers `not_found` (404) if it is outside the caller's scope, so that the
existence of foreign rows is not revealed. A function that deliberately has no owner declares
`.unowned()`; a function with a key and neither declaration is rejected by `keel-dev check`.
`keel-testkit` ships two tests in the module template that pin this invariant, the helpers
`Harness::assert_reseller_sees_only_subtree(func_list, &fixture)` and
`Harness::assert_user_cannot_edit_foreign_row(func_edit, &fixture)`, where the `Fixture` creates
a row of the module in a given account. They hold only when the module's permission defaults
list `reseller`: under the default source a level holds a key exactly when listed (see
"Permissions").

Foreign keys from module tables to `keel_account` and `keel_principal` are the only cross-module
references the storage rules permit outside a declared `requires` ([04-storage.md](04-storage.md)).

### `resolve_account`

When a form lets a higher level choose the tenant for a new row, the handler asks the call to
resolve the requested account for its principal:

```rust
let account = call.resolve_account(call.params().account).await?;
```

- `user`: always its own account; the `account` field is above its level, so a value sent by a
  user is refused earlier as `forbidden_field`.
- `reseller` and `admin`: any account inside their visible subtree; an account outside it, or
  one that does not exist, is answered with `keel.error.account_not_found` attached to the
  `account` field, which the envelope carries as `422 validation` with one entry in `fields[]`
  ([10-contracts.md](10-contracts.md)), so the form shows the error on the field and the
  existence of foreign accounts is not revealed.
- In a call with a transaction, the resolved account is read through `AccountSource::held_by_id`,
  which the kernel answers with `FOR KEY SHARE` on its row: the call waits for a writer that holds
  the row (`keel.account.hold`, the step that marks the account) and then sees its new state. An
  account in `deleting` is refused with conflict `keel.account.error.deleting` on the `account`
  field, so nothing new is created for an account under deletion; `keel.account.create` and
  `keel.account.upsert` move the refusal to their `parent` field. A call without a transaction
  is not checked. A provider of `AccountSource` that does not override `held_by_id` answers
  `by_id`, without the lock.

The `account` field of such a form uses `keel.account.options` as its remote option source, so
the select shows only what the caller may pick.

### Limits

Quantitative limits per account (zones, domains, disk) are a kernel-level mechanism, not a
per-module convention. A module contributes a `LimitDef` with the key, unit, default, the level
that may edit it and whether "unlimited" is allowed:

```rust
r.contribute(LimitDef::new("dns.zones", Unit::Count).default(50).unlimited(true));
```

Values are stored per account in `keel_limit(account_id, key, value)` and inherited along
`path`: a reseller cannot grant a customer more than it has itself. A handler checks
before creating:

```rust
call.check_limit(key, current)
```

and receives `limit_exceeded`, a 409 in the envelope with an i18n key, when `current` does not
fit under the effective value, with the parameters `limit` and `max`. Invariant checks like this
belong in `within` hooks or the handler, inside the transaction
([02-functions.md](02-functions.md)). The effective value is the tightest one stored along the
account's `path`; a stored `null` means unlimited where the definition allows it, and the default
applies otherwise. Account limits shipped with the first product, dns, at M4: `dns.zones` (50 per
account) and `dns.record.max` (500 per zone, checked against the zone's account under the zone's
row lock), both admitting unlimited. The `panel` bundle of M5 adds `hosting.users`,
`hosting.site.max`, `hosting.database.max`, `hosting.database.user.max` and `hosting.ftp.max`,
10 per account each and unlimited allowed, each checked under an advisory lock per account
before the insert; `hosting.users` is the one key named after the module `hosting`, the others
after their modules (`hosting_site`, `hosting_database`, `hosting_ftp`), as `dns.record.max` is.
The stored values have two writers since M6: the service kinds `dns.zones` and `hosting.sites`
store the account's `dns.zones` and `hosting.site.max` through the hidden
`LimitSource::store(key, account, value, db)`, which the kernel answers by writing the account's
row of `keel_limit` and refuses for an undeclared key or for `null` where the definition admits no
unlimited, the effective limit staying the tightest along the path
([07-ecosystem.md](07-ecosystem.md)).

The stored values are read and written by `keel.limit.get { account }` and `keel.limit.set
{ account, key, value | unlimited | inherit }`, reseller-level kernel functions under
`keel.account.manage` with the ownership guard of `keel.account.*` on `account`: an account outside
the caller's subtree answers `not_found`, the caller's own account `keel.limit.error.own_account`
and the root `keel.account.error.root_immutable`, so an account's limits are set only from above.
`get` answers, for every declared limit in key order except those of a component that is off
([05-modules.md](05-modules.md)), which stay enforced all the same, the key, the unit, the account's own value
`own` (`{ kind: "inherit" }` when no row is stored, `{ kind: "value", value }` or `{ kind:
"unlimited" }`), the effective value (`null` for no limit), the largest value this caller may set,
`max` (`null` for no ceiling), and whether this caller may set `unlimited`. `set` takes exactly one
of `value: <n>`, `unlimited: true` and `inherit: true`, which removes the account's row, and refuses
anything else with `keel.limit.error.choice`; it answers the row as `get` reports it. The ceiling
of a reseller is the effective value of the account's parent, the default included; the ceiling of
an administrator is the tightest value stored on the account's ancestors, since a stored value
replaces the default, so an administrator may raise an account above the default but not above a
stored value higher up, where the call would be accepted and change nothing. A value above the
ceiling answers `keel.limit.error.above_max` with `limit` and `max` on `value`; `unlimited` answers
`keel.limit.error.no_unlimited` where the definition admits none and `above_max` under a finite
ceiling; an undeclared key answers `keel.limit.error.unknown` on `key`, and an account in `deleting`
`keel.account.error.deleting`. A form that sets several limits calls `set` once per limit through
`call.invoke`, in the caller's transaction, so the limits are written or rolled back together. In
that transaction `set` reads the ancestors of the account `FOR SHARE`, from the root down, and then
the account itself `FOR NO KEY UPDATE`, so a change of a limit higher up waits for the call or makes
it wait, and a ceiling read by one call cannot be changed under it by another; an account moved in
between answers `keel.limit.error.moved`. The writes of `LimitSource::store` do not take these
locks. Changes are audited like every write; no event is emitted, as for `keel.account.update`.

The limit table is `keel_limit(account_id, key, value)`, one of the kernel tables
([04-storage.md](04-storage.md)); the keys stored in it come from `LimitDef` contributions.

### `AccountLifecycle`

Suspending, resuming, renaming or deleting an account has consequences in every module that owns
rows for it, and in host products those consequences include operations on the OS that may only
run after commit or as a task. A module therefore contributes an `AccountLifecycle` with the
handlers it needs:

```rust
r.contribute(AccountLifecycle { on_delete: Some(lifecycle::drop_zones), ..Default::default() });
```

The handlers are `on_suspend`, `on_resume`, `on_delete` and `on_rename`. For each state change
the kernel invokes the matching handler in every module that contributed one and emits the
matching event. The contribution, `keel.account.delete`, `suspend` and `resume` were built in M4,
for the `on_delete` of `dns`.

`keel.account.suspend` and `keel.account.resume` (reseller, `keel.account.manage`, owned) lock the
row, refuse the root account, the caller's own account and an account in `deleting`, answer
`changed: false` when the state is already the requested one, and emit
`keel.account.suspended` or `resumed`. Their handlers run after commit, in `requires` order, each
in a transaction of its own that first reads the account row `FOR SHARE` and runs the handler
only while the row still holds the state the change set, so a suspend and a resume in quick
succession cannot leave a module in the state of the earlier one; a failing handler is logged and
the walk goes on.

An account is out of service while it or any of its ancestors by `path` is `suspended` or
`deleting`, or while an id of its `path` names no account; suspension does not cascade to the rows
of the subtree, the state of the chain is read when it matters, and the chain always takes the
account's own row as well, so an empty or damaged `path` still answers for the account itself.
The rule is one SQL fragment of `keel_sdk::system`, `account_in_service`, that `auth`, the task
worker and the webhook consumer embed in their own statements. The `auth` module refuses every way of opening a
session for a principal of such an account, `auth.login`, `auth.totp.verify` (also when the
account was suspended between the password and the code), `auth.key.redeem`, and also
`auth.password.reset.confirm`, with `403 auth.error.account_inactive`, only after the password,
the challenge, the key or the reset token was found right, so a wrong password answers
`auth.error.credentials` as before and the answer does not tell whether a login exists. A
principal with a second factor learns it at the code, since `auth.login` reads the chain once,
when the session opens. Opening a session reads the chain `FOR SHARE`, from the root down, so a
suspension waits for a sign-in in flight or makes it wait. Its authenticator checks the chain on
every request, in the same statement that resolves the session or the API token, so live sessions
and tokens of such an account stop at once; the SSE event stream and the function streams check
their credential again at every keep-alive through the same authenticator and close, a stream whose
credential now stands for another principal after a last `meta.invalidate`. A byte stream, the
terminal or the screen of a machine, checks more and sooner: not the credential alone but the
whole access, the grants, the component, the module guards and the ownership of the object too, once
a minute while it is open, and at once when an account is suspended or marked for deletion, when a
login is deleted, when a component is turned off and when somebody signs in or out, so a suspended
customer loses the machine in a moment. A suspension is checked as soon as it is written, not after
the handlers of the modules, which may take their time, and once more when they have run. The streams
that end are those opened with a credential that no longer stands, the delegated sessions of actors
from the account's subtree
among them; an administrator who opened a machine of the suspended account from their own session
stays connected ([10-contracts.md](10-contracts.md), "Byte streams").
`keel.account.suspend` also stores the moment of the suspension in `keel_account.suspended_at`, in
the transaction that changes the state and after it locked the row, taking the later of the stored
value and the clock; `resume` keeps it. A session counts only while it was created after the
`suspended_at` of every account of its chain, so a session from before a suspension never comes
back with `resume`, whether the cleanup below ran or not: a resume right after the suspend, a crash
after the commit or a failing handler change nothing. The comparison is strict, so a session
created at the very instant of a suspension, which with a stored precision of a microsecond means
the same microsecond, does not survive it. API tokens carry no such moment and work again after
`resume`. A delegated session is checked on its parent, the one who entered: an administrator or a
reseller enters a user of a suspended account with `auth.su` and works there, while a delegated
session of a reseller whose own account is out of service stops with its parent. The local socket,
`keel ctl` with or without `--as`, does not go through `auth` and keeps working, which is how an
account is resumed. `auth` contributes an `on_suspend` that revokes, with the reason
`account_suspended`, the sessions of the principals of the account's subtree and the delegated
sessions they act in; it is the cleanup of rows that already stopped counting, and the delegated
sessions of actors outside the subtree stay. A call a peer makes on behalf of a customer whose
account is out of service answers `401 keel.error.unauthenticated`, as a session of that account
would ([07-ecosystem.md](07-ecosystem.md)).

A task queued for an account out of service waits: the worker takes a queued job only while the
account of the one who acts stands, which is the actor's for a job queued through `auth.su` or the
local socket with `--as` and the principal's otherwise, so a job an administrator queues inside a
suspended account, or about it from its own, runs as usual, while a job the customer queued, by
itself or through a peer, waits for `resume` and nothing in the queue changes meanwhile. A job that
already started finishes, also after a restart: recovery queues a resumable job again with its
`started_at`, and a queued job with a `started_at` is taken whatever the state of the account, so
an operation is never left half done; the worker starts in the ready hook, once the caller is
filled, so it never puts such a job back for want of a caller. The claim of a job repeats the
condition in its own conditional update, so a suspension between the read of the queue and the
claim holds the job back. Deleting a suspended account is not held by its waiting jobs, since
`task_job` holds no key to the account: the transaction that removes the account row also cancels
the queued jobs of the account and those whose acting account it is, except the deletion job
itself, through `TaskRunner::cancel_queued`. A webhook subscription whose principal belongs to an
account out of service receives no event: the consumer reads the state of the chain when it reads
an event from the outbox, not the state at the time of the event, skips the subscription while the
account is out of service and moves its cursor on. A running consumer therefore sends none of the
events of the suspension, but one that reads them only after `resume`, because it was stopped or
lagged behind, sends them, since `keel_account` keeps the moment of the last suspension and not of
the resume. Deliveries queued before the suspension are still sent.

`keel.account.delete` is an action whose result is a task:

1. the kernel sets the account `state` to `deleting`, refusing the root account, the caller's
   own account and an account with child accounts;
2. the task walks the modules in reverse `requires` order, dependents first, calling `on_delete`
   with progress per module, a checkpoint `{ done: [module] }` and the log line `deleted
   <module>` after each; a resumed job skips the modules the checkpoint names;
3. only then does it cancel the queued jobs of the account, remove the account's limits, its
   principals and the `keel_account` row in the job's own transaction and emit
   `keel.account.deleted`; a foreign key that still holds the
   row answers `keel.account.error.rows_remain` with the constraint's detail.

A failing handler fails the task with its own error and the module as a parameter and leaves the
account in `deleting`, which `doctor` reports; calling delete again runs a new job. The modules
`auth`, `settings`, `notify`, `webhooks` and `svc` of `keel-system` contribute an `on_delete`: `auth`
removes the tokens, sessions (with the sessions that hang from them by `parent_id_hash`; a session
that merely pointed at a removed one by `su_id_hash` stays and loses the pointer), login keys and
challenges, mail tokens, recovery codes, second factors, passwords, passkeys, identities of outside
sign-in services, addresses and grants of the account's principals and of the account; a token that
one of them minted under `su` for a principal of another account stays and loses `signed_in_id`,
the login that signed in, and a sign-in method that created logins in the account no longer creates
any (`auth_method.create_login`, `new_account_id` and `new_level`, with a new `revision`);
`settings` its values and the principals' preferences;
`notify` its messages, problems and pending direct mails through `drop_account` and one more
statement; `webhooks` its subscriptions and deliveries through `drop_account`. The `plugins`
module, which only a build with the `plugins` feature carries, contributes none yet, so deleting an
account whose principals toggled a plugin fails with `rows_remain` there. `on_rename` keeps no
caller, since an account carries no name.

Module migrations use `ON DELETE RESTRICT` on their account foreign keys by default. A module
that forgot to contribute `on_delete` therefore makes the deletion fail at step 3 rather than
leaving orphaned rows or OS resources behind: the operation breaks loudly instead of losing data.
A module may also refuse the deletion up front with a `within` hook, which runs inside the
transaction of the call:

```rust
r.within("keel.account.delete", hooks::forbid_delete_with_zones);
```

The other state changes drive the matching handlers and emit the matching events
(`keel.account.suspended`, `resumed`). For service accounts opened by billing, the `close` of the
last open service of an account moves the account to `suspended` and keeps the service for a
retention period, and deletion remains a separate explicit call
([07-ecosystem.md](07-ecosystem.md)).

### External identity: `origin` and `external_id`

Accounts and principals that a neighbouring product creates carry that product's identity for
them: `origin` names the neighbour, `external_id` is the id there, and the pair is unique in both
tables. `keel.account.upsert` and `keel.principal.upsert` are idempotent on this pair, which makes
them the primitive for synchronisation from billing: repeating a call creates nothing twice, and
two services of different kinds for the same client resolve to one account.

Products enabled on the same installation need none of this: they share the rows directly.
`origin` and `external_id` are for installations on different hosts.

```
POST /api/v1/call/keel.principal.upsert
{ "origin": "bill:01J9A…", "externalId": "client-42", "login": "alice", "level": "user",
  "account": { "origin": "bill:01J9A…", "externalId": "acc-7", "kind": "user" } }
→ { "id": "01J9P…", "accountId": "01J8A…", "created": true }
```

`keel.account.upsert { origin, externalId, kind?, parent? }` answers `{ id, created }` and
`keel.principal.upsert { origin, externalId, login, level, role?, lang?, account }` `{ id,
accountId, created }`; both are kernel actions at the `reseller` level, under `keel.account.manage`
and `keel.principal.manage`, without a screen and without an ownership guard, and the principal
upsert upserts its account first through `call.invoke` of `keel.account.upsert`, so that function's
level, permission and hooks apply and its field errors come back under `account`. Both members of
both pairs are 1 to 256 characters of `EXTERNAL_PATTERN` of `keel-types`, visible ASCII without `"`,
`,`, `;` and `\`, the alphabet of the on-behalf header, so every synced customer stays addressable
on behalf; a character outside it answers `keel.schema.pattern`. A new account takes the kind `user`
unless `kind` names another, and the caller's own account as its parent unless `parent` names one
within the caller's reach; `parent` applies only when the account is created. On an existing account
a different kind is applied and `acl_gen` is bumped for its subtree, as `keel.account.update` does,
the state is never changed, and an account in `deleting` answers `409 keel.account.error.deleting`;
on an existing principal the login, level, role, language and account are applied with the rules of
`keel.principal.update`, which shares the change path, and a taken login answers
`keel.principal.error.login_exists`. A pair held outside the caller's reach answers `422
keel.account.error.external_taken` or `keel.principal.error.external_taken` on `externalId`.
Concurrent upserts of one pair insert with `ON CONFLICT DO NOTHING` and read the row again for
update, so they end with one row and one `created: true`.

The pair also gates access from a peer. A peer may act only for principals whose origin and whose
account's origin name that peer's instance ([07-ecosystem.md](07-ecosystem.md)), and the upserts
refuse an origin naming an instance, `<name>:<instance id>`, to a caller below `admin` other than
the principal of the link to that instance, whether it calls through its peer token, a token minted
under it or on behalf of a customer, with `403 peer.error.origin`: a record under the origin of a
peer was placed by that peer or by an administrator. The `peers` module checks it in hooks inside
the transaction of both upserts; origins of any other shape stay open to resellers, and a
composition without `peers` binds nothing.

`keel.principal.delete { ids }` (user, `keel.principal.manage`, owned) deletes logins and leaves
their accounts, answering `{ deleted }`. Under the transaction lock `keelprin`, which it takes
first, it reads the rows ordered by id, refuses with `404` a set with a missing row or an account
outside the caller's reach, the caller's own login and, in a `su` session, the login that entered it
with `409 keel.principal.error.delete_own`, a level above the caller's with
`keel.principal.error.level_above_caller`, and a call after which the root account keeps no `active`
login of the level `admin` or `owner` with `409 keel.principal.error.last_admin`; the login of a
plugin, which has the role `plugin`, counts for none, whatever its level. Then it runs the
`on_delete` of every contributed `PrincipalLifecycle` ([05-modules.md](05-modules.md)) once with all
the ids, in reverse `requires` order inside the call's transaction: a handler removes the module's
rows of the logins or refuses, as `peers` does for the login of a link and `plugins` for the login
of a plugin, and one refusal rolls the whole call back. Last go the kernel's idempotency rows and
the rows themselves, each only while it still holds the level, the role and the account that were
checked: a login changed meanwhile answers `409 keel.principal.error.changed` with `login`, one gone
`404`, and one another table still references, by a token minted meanwhile for example, `409
keel.principal.error.rows_remain` with `login` and `detail`. Tasks, the audit log and the columns
naming who made a change keep the id as history; a token the login minted under `su` for another
stays without its `signed_in_id`. No answer about a credential is cached, so sessions
and tokens of a deleted login are refused on the next request and its event streams close at the
next keep-alive, as after a revocation.

`keel.principal.update` and `upsert` keep an administrator as well: a change that takes an `active`
login of the level `admin` or `owner` out of the root account or below `admin`, or gives it the role
`plugin`, takes `keelprin` before it writes and answers `last_admin` when no other remains, so of
two calls that remove or demote each other's logins one is refused. `update` checks the caller's
reach again on the row it read, and a change is written only over the level, the role and the account
it read: when another call changed them meanwhile it answers `409 keel.principal.error.changed` with
`login`, and `404` when the login is gone or out of reach.

Changes to accounts and principals are published through the outbox as `keel.account.created`,
`suspended`, `resumed` and `deleted` and `keel.principal.created`, `renamed` (a change of the
login) and `deleted` (a principal removed alone or with its account); `keel.setup.admin` and the
principals of peer links emit nothing. A billing peer with the `identity` role is the source of
truth, and the installations it pairs with apply its suspensions, resumptions, deletions and
renames in the `peers` module, through the same functions a local change calls
([07-ecosystem.md](07-ecosystem.md)).

## Open questions

The following questions are open and change the design depending on the answer.

- Membership cardinality. 1:N at M0 with an additive `keel_membership` later is the proposal; the
  alternative is N:M from the first migration. If a billing product with "a company of three
  employees" is planned within the first year, N:M from the start is the better choice. One tree
  serving a hosting product and a billing product on the same host makes the question more
  pressing.
- Reseller depth. An arbitrary chain of accounts by `path`, as proposed, or exactly one reseller
  level. The answer shapes the UI for granting permissions and limits.
- Account kinds across products. With one tree an account carries the kind of the product that
  created it; whether a kind should become a set, or be replaced by a per-account product
  entitlement, is open.
- Product-scoped administrators. `admin` sees every enabled product and no grant limits an
  administrator to one product on a shared installation; fine-grained keys can be withdrawn per
  product, but a product-scoped `admin` would need a new mechanism.
- Level labels inside a product's own screens when several products are enabled: platform labels
  everywhere is the rule; a product's labels inside its own screens is the alternative.
