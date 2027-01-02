# Products working together

This document covers how Keel products cooperate at runtime: the surface the kernel guarantees to
every caller so that one product can drive another, how two instances establish trust (pairing,
`kpt_` tokens, trust-on-first-use by instance key with a proof of possession, rotation), how a peer
acts on behalf of a customer and hands that customer over with a one-click login, how customer
identity and its events flow from an identity peer, how events are delivered (signed webhooks and a
pull feed with inbox deduplication), how a product exposes services to a future billing product
(`ServiceKind` and `svc.*`), and how a hosting product reaches DNS through `DnsProvider`:
in-process when both products are enabled on one installation, through a peer when DNS lives on
another host. Everything described here is implemented by system modules and libraries on the
public SDK ([05-modules.md](05-modules.md)); the kernel itself knows nothing about peers, services
or tariffs.

## What the kernel guarantees

Every product exposes the same surface, so a neighbour written against one product works against
any other. The pieces a neighbour relies on:

| Guarantee | Where | What it gives a neighbour |
|---|---|---|
| One call protocol | `POST /api/v1/call/{func}` | the same envelope for HTTP, the local socket, plugins and peers |
| Envelope with i18n keys | every response | errors carry keys and field paths, not rendered text; the caller renders them in its own language and can map them onto its own form |
| Descriptors | `GET /api/v1/functions` | a neighbour can render a form or a list from a foreign schema |
| `ListQuery` / `Page` | every `kind: list` function | one paging, sorting and filter contract |
| ULID identifiers | every `id` | ids that stay stable across instances, import and export |
| Instance handshake | `GET /api/v1/instance` | `protocol`, the instance public key, a proof of that key over a challenge, the enabled products and the list of service kinds |
| `Idempotency-Key` | request header, handled by the kernel | safe retries over the network |
| Events of one form | outbox | one event shape for the in-process bus, the outbox, webhooks and the pull feed |

The envelope, error codes and event form are specified in [10-contracts.md](10-contracts.md); the
dispatcher pipeline that produces them is in [02-functions.md](02-functions.md).

Idempotency is a kernel concern, not a module convention. The kernel keeps
`keel_idempotency(principal_id, key, func, request_hash, status, response_json, created_at,
expires_at)`; a repeat with the same key and the same body is replayed with the header
`X-Keel-Idempotent-Replay`, a repeat with a different body is refused with `409`
(`idempotency_mismatch`), and a concurrent repeat waits for the first call and is then answered from
what it committed, so the handler runs once ([02-functions.md](02-functions.md)). `keel-client`, the
Rust client for calling a neighbour with `keel-types` types, retries only requests that carry an
`Idempotency-Key`. For other languages the client is generated from the OpenAPI document that the
kernel derives from the function registry.

Products enabled on one installation are not peers. They share the process, the database, the
account tree, the principal set, the session and the outbox ([03-access.md](03-access.md),
[09-operations.md](09-operations.md)) and reach each other in-process through services and
`call.invoke`, never through pairing. Everything in this document is for installations on
different hosts: a billing installation elsewhere, a DNS installation on its own server. A peer
may carry one product or several; its handshake says which.

The endpoints and headers that appear in this document:

| Endpoint or header | Owner | Purpose |
|---|---|---|
| `GET /api/v1/instance` | kernel; contents extended through `InstanceInfoSource` | handshake: `instanceId`, `keel`, `protocol`, `products`, `publicKey`, `features`, `serviceKinds`; with `?challenge=` also `proof` |
| `POST /api/v1/call/{func}` | kernel | every call, including `peer.*` (the guest exchanges `peer.pair` and `peer.renew` among them), `svc.*`, `auth.key.issue`, `auth.key.handover`, `keel.account.upsert`, `keel.principal.upsert` |
| `Authorization: Bearer kpt_…` | auth generates the token, peers authenticates it | the peer token of a paired instance |
| `X-Keel-On-Behalf-Of: origin=…; external_id=…` | the kernel passes it on, peers resolves it | act as a customer principal that belongs to the calling peer |
| `/login?key=kok_…` | auth, shell | one-click login page; performs a same-origin `POST auth.key.redeem` |
| `POST /api/v1/x/peer/hook` | peers | inbound signed event deliveries |
| `GET /api/v1/x/peer/feed?after=&types=&limit=` | peers | pull feed of outbox events for instances behind NAT |
| `Idempotency-Key` | kernel | replay protection on retried calls |
| `X-Keel-Idempotent-Replay` | kernel | marks a response that was replayed from the idempotency store |
| `X-Keel-Event-Id`, `X-Keel-Peer`, `X-Keel-Signature` | webhooks | identity and HMAC signature of a webhook delivery |

The module that owns pairing has the id `peer`, the prefix of its tables, functions, settings and
i18n keys, and the cargo feature `peers`, so its raw routes live under `/api/v1/x/peer/`
([05-modules.md](05-modules.md)).

## Instance identity and the handshake

Every instance has an `instanceId` (kept in `keel_kv`, [04-storage.md](04-storage.md), and written
to `/var/lib/keel/instance.id`, [09-operations.md](09-operations.md)) and an Ed25519 key pair. The
key is 32 random bytes of Ed25519 seed, established at the first start in the same transaction and
under the same lock as the instance id and the data key, sealed under the data key in the `Sealed`
form every `Secret` takes and kept in `keel_kv` under `instance_key`. A restore that drops the
dump's data key, because no local `secret.key` opens it, drops the instance key sealed under it as
well, so a copy restored on another host comes up under the instance id of the dump with a new
instance key, and keeps the dump's links, whose sealed tokens no longer open. Pairing is then
refused on both sides, by a neighbour that knows the id under another key
(`403 peer.error.instance_key`) and by the copy that still holds a link to the neighbour
(`409 peer.error.paired`), so an administrator on each side deletes the stale link with
`peer.delete` before the two pair again; answering to the same id, the copy then reaches the
records the neighbour keeps under origins naming it ("Threat model and review notes"). With the
key, the identity and the links follow the backup ([09-operations.md](09-operations.md)). The
public half is published in the handshake, which is the first thing a neighbour reads:

```
GET /api/v1/instance
{ "instanceId": "01J9B…", "keel": "1.2.0", "protocol": 1, "products": ["dns", "panel"],
  "publicKey": "ed25519:MCowBQYDK2Vw…", "features": ["peers", "svc"],
  "serviceKinds": ["dns.zones", "hosting.sites"] }
```

`protocol` is the wire version (`PROTOCOL` in `keel-types`); an instance supports versions N and N-1
([05-modules.md](05-modules.md)). `keel` is the version of the installation and of every product on
it; `products` lists the enabled product ids, so a neighbour that needs DNS looks for `dns` in the
list. Editions are not published in the handshake. `publicKey` is `ed25519:` followed by the base64
of the RFC 8410 SubjectPublicKeyInfo, the fixed twelve-byte prefix and the 32 key bytes. The kernel
serves the route outside the authenticating layer, since a neighbour reads it before it holds any
token, and answers `503 keel.error.unavailable` while the composition carries no instance id or
key. It folds the handshake once at freeze and provides it to the modules as the hidden
`InstanceInfo` service; `InstanceInfo` itself is a wire type of `keel-types` and
`contracts/schema`. `features` and `serviceKinds` are assembled from `InstanceInfoSource`
contributions, sorted and without duplicates: the `peers` module contributes the feature `peers`,
the `svc` module the feature `svc` and the name of every service kind the enabled products offer,
so the kernel never learns what a feature or a service is.

A neighbour that must know it talks to the holder of the key asks with a challenge. `GET
/api/v1/instance?challenge=<c>`, a challenge of 32 to 128 letters, digits, `-` and `_`, answers the
handshake with `proof`: `ed25519:` and the base64 of a signature of the instance key over
`keel-instance-proof`, a line break and the JSON array `[challenge, instanceId, publicKey, keel,
protocol, products]`.

```
GET /api/v1/instance?challenge=3f9c…e1
{ "instanceId": "01J9B…", "keel": "1.2.0", "protocol": 1, "products": ["dns"],
  "publicKey": "ed25519:MCowBQYDK2Vw…", "features": ["peers", "svc"], "serviceKinds": ["dns.zones"],
  "proof": "ed25519:k3Jd…" }
```

The proof covers everything a link records of the handshake, its identity, version, protocol and
products; `features` and `serviceKinds`, which no link keeps, stay unsigned. The handshake with its
proof is `ProvenInstance`, which joins `keel-types` and `contracts/schema` like every other wire
type. A malformed or repeated challenge answers `422 validation` with `keel.error.challenge` on
`challenge`; the handshake without a challenge is unchanged.

## Pairing

Trust between two instances is created by pairing with a one-time code. The receiving side issues
the code and, with it, fixes what the other side will be allowed to do; the initiating side
presents the code in a single request that exchanges everything both sides need.

1. On the receiving side an administrator runs `peer.pair_code { scopes, level, onBehalf, ttl }`
   with the scopes to grant: masks of functions, a level ceiling (`service` by default), whether
   on-behalf calls are allowed (`false` by default) and a time to live for the code in seconds, 60
   to 86400, 600 by default. It answers `{ id, code, expiresAt }`, the code shown once and `id`
   naming it without revealing it.
2. On the initiating side an administrator runs `peer.create { url, code, subscribe, pull,
   identity, scopes, level, onBehalf }` with the receiver's address, the code, the masks of the
   events to subscribe to, and the scopes it grants back to the token the receiver will call it
   with (no functions, `service` and no on-behalf by default). It reads the receiver's handshake,
   then calls the receiver's guest function `peer.pair` with the code, its own instance
   description, an inbound `kpt_` token with which the receiver may call back, the scopes of that
   inbound token, its own address and the subscription.
3. The receiver answers with its `peerId`, the `kpt_` token the initiator will use, the granted
   scopes and, when the initiator gave an address and masks, the secret with which deliveries to
   the initiator's hook will be signed.

```
On B (an installation with `dns` enabled):
keel ctl peer.pair_code scopes='["svc.*","auth.key.issue","keel.principal.upsert"]' level=admin onBehalf=true ttl=600
→ { "code": "PAIR-7K2Q-91XD", "expiresAt": "…" }

On A (KeelBill):
POST /api/v1/call/peer.create
{ "url": "https://dns.example:8443", "code": "PAIR-7K2Q-91XD", "subscribe": ["dns.zone.*", "svc.*"],
  "scopes": ["billing.service.sync"], "level": "service" }

A → B: POST /api/v1/call/peer.pair
{ "code": "PAIR-7K2Q-91XD", "instance": { …A… }, "url": "https://bill.example",
  "inboundToken": "kpt_…", "inboundScopes": { "functions": ["billing.service.sync"], "level": "service", "onBehalf": false },
  "subscribe": ["dns.zone.*", "svc.*"] }

B → A: 200
{ "peerId": "01J9B…", "token": "kpt_…",
  "scopes": { "functions": ["svc.*", "auth.key.issue", "keel.principal.upsert"], "level": "admin", "onBehalf": true },
  "webhookSecret": "whs_…" }
```

The exchange is a function rather than a raw route: `peer.pair` is a guest write action on the call
route, so it gets the guest rate limit, schema validation, a transaction and an audit record with
the code and the tokens masked, and a raw route of the module would live under `/x/peer/` anyway.
The code is `PAIR-XXXX-XXXX`, eight symbols of a 32-symbol alphabet without `I`, `L`, `O` and `U`,
forty bits from the operating system's generator, stored as the SHA-256 of the trimmed, uppercased
code and consumed by `DELETE … RETURNING` inside the pairing transaction: a used code is gone, a
pairing that fails afterwards rolls back and leaves it usable, and an expired code is refused and
pruned by the daily check. A code goes with the login that issued it, and pairs only while that
login could issue it itself: one whose issuer no longer exists, or has now a level below `admin` or
below the level of the code, is refused like an expired one. The level of a link is the one of its
grant, so its codes end with the link; the socket owner, who has no row, stays the owner.
`peerId` is the receiver's instance id, which the initiator checks
against the handshake it read, together with the form of the token. Every grant, the code's and
the one `peer.create` sends back, checks its masks, keeps its level between `service` and the lower
of the caller's level and `admin`, and must fit inside the caller's own scope
(`peer.error.scope`), so a token cannot pair a link wider than itself.

`url` is the initiator's base address, its `auth.shell_url`, which the receiver also keeps for the
handshake of its daily check and for a rotation from its side. An initiator without a valid
`auth.shell_url` counts as behind NAT and sends no address; `peer.create { pull: true }` says "the
receiver cannot reach me" and sends none either. The receiver makes a webhook subscription to
`<url>/api/v1/x/peer/hook` and issues the secret, `whs_` and 32 random bytes as hex, only when the
initiator sent both an address and masks and the hook address passes the check
`webhook.subscription.set` makes of a URL: it resolves the name, and while
`webhook.private_targets` is off it issues nothing for a plain `http` address, an IP literal or a
name resolving to a private network; a name that does not resolve gets nothing whatever the
setting. Without a secret the initiator reads the pull feed instead. Masks follow the webhook rule,
`module.*` or a dotted event name, at most 64 of them.

`peer.create` and `peer.rotate` are read-mode functions, so the transaction of a call never waits on
the network: they do the exchange first and then write through the hidden `Caller` into the
internal functions `peer.link` and `peer.rekey`, which run as the caller with the scope widened to
full, as a nested invoke would, in one transaction, and are audited. Before any network call they
refuse a read-only token, as the dispatcher would for a write. If the initiator's write fails after
the receiver committed, the receiver keeps a link the initiator lacks, which its administrator
deletes before pairing again. Pairing refuses the installation
itself (`peer.error.self`), an instance already paired (`409 peer.error.paired` for the same key,
`403 peer.error.instance_key` for another), a protocol out of reach (`409 peer.error.protocol`) and
an address that is not an `http` or `https` base with a host and without credentials, query or
fragment; two pairings racing for one instance end with one link and the same refusal as in
sequence. A refusal of the other side surfaces as `peer` (`502`) carrying its key, params and field
errors, so a bad code lands on the code field; a transport failure answers
`peer.error.unreachable`, an answer that is not a handshake `peer.error.handshake` and an
unreadable one `peer.error.answer`. The outgoing client of the module follows no redirect, gives a
connection 10 seconds and an exchange 30, reads at most 1 MiB of an answer and 8 MiB of a page of
the pull feed, and verifies TLS against the roots of the operating system
([09-operations.md](09-operations.md)).

After the exchange each side keeps one row per link,
`peer_product(id, instance_id, products_json, keel_version, protocol, url, public_key,
inbound_token_hash, inbound_scopes_json, outbound_token_enc, webhook_secret_enc, status,
last_seen_at, created_at, principal_id, events, feed_seq, pull_seq, identity, pair_code_id)`: the
token the other side uses to call us is stored as a sha256 hash, like every other token; the token
we use to call them is stored through the SDK `Secret` type, sealed under the data key
([04-storage.md](04-storage.md)). `url` and `webhook_secret_enc` are nullable, since an initiator
behind NAT has neither a reachable address nor a hook, and `webhook_secret_enc` is the secret that
verifies the deliveries this installation receives, which the initiator alone keeps: the receiver
keeps its signing secret in the webhook subscription of the link and nowhere else.
`principal_id` names the link's principal, `events` the masks the peer subscribed to (set on the
receiving side alone), `feed_seq` the outbox `seq` at pairing, below which the feed never serves,
`pull_seq` the cursor of a link the initiator pulls, `identity` the role of "Shared customer
identity", and `pair_code_id` the id of the code the receiver consumed to create the link, null on
the initiator's side and on a link paired before the column existed; the hidden
`PeerLinks::listed` answers it as `code`, and neither `peer.list` nor `peer.get` nor the other side
ever sees it. The one-time codes live in `peer_pair_code(id, code_hash, scopes_json, expires_at,
created_by, created_at)` until they are used or expire. The only status is `active`.

The module's functions are `peer.list` and `peer.get` (admin, never answering a token hash, a
sealed token or a secret), `peer.pair_code`, `peer.create`, `peer.rotate` and `peer.delete`, the
guest exchanges `peer.pair` and `peer.renew`, and the internal writes `peer.link` and `peer.rekey`;
they sit behind the menu node `system/settings/peers`, and the events `peer.created`, `peer.rotated` and
`peer.deleted` refresh the list.

**Trust on first use.** The identity of a peer is its Ed25519 instance key, pinned in the link at
pairing: the initiator pins the key the handshake published, the receiver the key in the instance
description of the request. Pairing asks for no proof, as trust on first use does. Every later
contact must present the same key: a second pairing answers `403 peer.error.instance_key`, and
`peer.rotate` and the daily check read the handshake with a fresh challenge of 32 random bytes as
hex and take it only when its proof verifies under the presented key, which must be the pinned one.
A server presenting the pinned key without a valid proof answers `403 peer.error.proof {
instanceId, url }` before `peer.renew` carries any token; the daily check raises the warning
`peer.problem.proof` and records nothing of that handshake, and clears it with
`peer.problem.instance_key` once a proof verifies. TLS is deliberately not the identity: a
certificate renewed by ACME or replaced by the operator does not break the link.

**Rotation and removal.** `peer.rotate` issues fresh tokens for a link and retires the old ones
without re-pairing. Either side that holds the other's address may start it, otherwise it answers
`409 peer.error.no_url`: it makes the new token the other side will call it with and sends it,
with its current token in the body, to the guest function `peer.renew { token, inboundToken }`,
which needs no scope mask to admit it; the other side swaps both tokens in one transaction and
answers its own new token, which `peer.rekey` stores. The old tokens stop working at once, and a
rotation cut off between the two commits needs a re-pair. `peer.delete` removes the link with its
webhook subscription and the deliveries not yet sent, its inbox and its identity rows, and clears
its three problems (`peer.problem.instance_key`, `peer.problem.proof`, `peer.problem.protocol`)
after commit. Because tokens are opaque values whose hashes live in the database, revocation is
immediate: the next call with a revoked token fails with `401`. Whenever a link's inbound token is
retired, by `peer.delete`, `peer.renew` or `peer.rekey`, every other credential of the link's
principal is retired in the same transaction through the `auth` module: its API tokens, the sessions
where it is the principal or the actor, the unused login keys issued for it or by it, its login
challenges and mail tokens and its stored password, and with them every credential minted through
the link ("One-click login"). The principal row stays, with no credential left. A rotation is
included because a rotation after a leak would otherwise leave alive what the leaker minted.

**Compatibility.** The `protocol` of the other side is checked at pairing time and once a day
thereafter; two versions are compatible when they differ by at most one, since each side speaks N
and N-1. Pairing refuses an incompatible peer with `409 peer.error.protocol`. The daily cron job
`peer.check`, at 03:40, reads the proven handshake of every link with an address: another key
raises the warning `peer.problem.instance_key` and a key without a valid proof `peer.problem.proof`,
both recording nothing of that handshake; a proven one clears the two and records the products, the
version, the protocol and `last_seen_at`, and its protocol raises the warning
`peer.problem.protocol` about the link when it is incompatible and clears it otherwise; an
unreachable peer is logged without a problem. The same job prunes expired codes, the processed
inbox rows older than seven days and the rows of links that are gone, and clears the open problems
of links that are gone.

## Peer tokens and scopes

`kpt_` is one of the four opaque token prefixes of the `auth` module (`ks_` session, `kat_` API
token, `kpt_` peer token, `kok_` one-time login key). `auth` generates it, 32 random bytes as hex
like a `kat_` token, and keeps its own authenticator to `ks_` and `kat_`; `peers` contributes the
authenticator that finds a link by the hash of a `kpt_` token in `inbound_token_hash`. The side
that verifies a token stores only its sha256, so that database holds no usable token value and
revocation is a row change with immediate effect.

The principal behind a peer token is the link's own stored principal, created in the pairing
transaction through the hidden `PrincipalSource::create`: level `service`, the level for
integrations without a UI, the login `peer-<link id>`, the role `peer`, in the root account (`kind:
system`, `path: /`) together with the owner, administrators, API tokens and plugin principals
([03-access.md](03-access.md)).

A token carries three scope facets, fixed when the pair code is issued:

| Facet | Meaning |
|---|---|
| `functions` | masks of function names the token may call (`svc.*`, `auth.key.issue`, …) |
| `level` | the level the token acts at, which is also the ceiling of a customer it acts for |
| `onBehalf` | whether the token may carry `X-Keel-On-Behalf-Of` |

A call with a peer token runs as the link's principal at the granted level, at most `admin`, with
`scope` the peer scope and `via` the link (`Peer(<link id>)`); since the stored principal is
`service`, the level facet is the level it acts at rather than a minimum with the stored level. The
dispatcher enforces the token scope in its guards together with level and permission
([02-functions.md](02-functions.md)): a token scoped to one function receives `403` on any
other. A token created under a peer token defaults to the peer's masks, and a scope of function
masks contains a peer scope whose masks it covers, so nothing a peer derives is ever a full or a
read-only scope. A peer with the narrowest useful scope is the expected configuration; the pairing
example above grants a billing instance only the service functions, key issuing and principal
synchronisation, and "Hosting to DNS" names what a panel needs.

## Acting on behalf of a customer

A peer that manages customers (a billing instance) calls the installation as the customer, not as
an administrator who then reaches into the customer's data. It sends its own `kpt_` token plus
the header

```
X-Keel-On-Behalf-Of: origin=bill:01J9A…; external_id=client-42
```

The header names `origin=<name>:<instance>` and `external_id=<id>`, each key exactly once, in
either order, separated by `;` with whitespace allowed around each part: the name follows the rule
of a module id, a lowercase ASCII letter followed by up to 63 lowercase letters, digits and `_`; the
instance is a canonical ULID; the external id is 1 to 256 visible ASCII characters without `"`,
`,`, `;` and `\`. Anything else answers `422 peer.error.header`. The kernel reads the header and
passes it on as sent, repeated values joined with `, `, to the hidden `OnBehalf` contributions once
the credential is authenticated, and the first that answers supplies the principal of the call; a
header no contribution accepts, which is the case of any credential other than a peer token granted
`onBehalf` and of a request without one, answers `403 keel.error.on_behalf`. The `peers` resolver
declines a token without `onBehalf` before it parses the header or looks anything up, so such a
token probes neither the grammar nor the external ids. The same resolution serves the call route,
the raw routes, the event stream and the function streams, and a stream re-resolves the header at
each keep-alive and closes on a refusal. A byte stream wants the same header again in the handshake
that presents its ticket and re-resolves it at every check of its access
([10-contracts.md](10-contracts.md), "Byte streams").

On-behalf is restricted by origin. An origin names the calling peer when its instance part equals
the instance id pinned for the link; the name part is a label the peer chooses, by convention the
product that owns the customer, so one peer may hold several origins but never another peer's, and
a foreign instance answers `403 peer.error.origin` with the origin. The principal is looked up by
its exact `(origin, external_id)`, and its account's origin must name the same peer. Principals
created by hand on the installation, synchronised from a different peer, or placed in an account
that is not the peer's all answer the same `404 peer.error.customer { origin, externalId }`, so the
answer does not tell which case applied. The consequence is the point of the rule: a leaked billing
token opens no session under a manually created user, and two identity peers cannot act for each
other's customers.

The call runs as the customer: its level, its stored grants, its language and time zone, the
`OwnedGuard`, account scoping and field stripping behave exactly as if the customer had called. A
customer whose account is out of service, the account itself or an ancestor `suspended` or
`deleting`, is refused once it is found and reached, with `401 keel.error.unauthenticated`, the
answer a session of that account gets ([03-access.md](03-access.md)); the peer's own principal is
not a customer, so a call without the header still suspends, resumes and deletes the customer's
account. The customer principal also carries the peer scope, so the token's function masks apply
on top as an intersection checked at entry like every token scope, and the token's level is a
ceiling: a customer above it answers `403 keel.error.token_level`. The actor is the principal of
the link exactly as the peer token authenticated it, its login `peer-<link id>`, the token's level
and `via: peer`, and the customer carries the same `via`; in the envelope `meta.principal.actor`
reads `{ id, login, level, via: "peer" }`, the shape of the actor of `su`, with no `kind` member
and the id of the link's principal rather than the peer's instance id:

```
Authorization: Bearer kpt_…
X-Keel-On-Behalf-Of: origin=bill:01J9A…; external_id=client-42
→ principal = alice, actor = { id: 01J9L…, login: peer-01J9L…, level: admin, via: peer }
```

In the audit the principal is the customer, `actor_principal_id` and `actor_login` name the link's
principal, and `via` is `peer:<link id>`, the way `su` records the acting administrator.

## One-click login

A customer who is already signed in to a peer (the billing account page, for example) should open
the installation without a second password. The peer, on behalf of the customer, asks for a
one-time `kok_` key for a path to land on — a path starting with a single `/`, neither `//` nor a
scheme — with a `ttl` of at most 300 seconds, and receives the key and the URL to send the browser
to:

```
POST /api/v1/call/auth.key.handover          (on behalf of the customer)
{ "ttl": 60, "redirect": "/f/dns.zone.list" }
→ { "key": "kok_…", "url": "https://dns.example:8443/login?key=kok_…" }
```

`auth.key.handover { ttl, redirect }` is a write action at the `user` level without a permission
that issues the key for the caller itself. It answers a call on behalf of a customer alone, one
whose actor is the principal of a link, and `403 auth.error.handover` any other caller, the link
calling as itself and a token it minted included; the customer lies below the level granted to the
link or the answer is `403 auth.error.not_below`; the key's `issued_by` is the principal of the
link. The trail of the installation therefore records the customer as the principal and the link
as the actor of the key, the redeem answers that principal as `issuedBy`, and the session is an
ordinary one of the customer without an actor. The redeem is a guest call, so its audit row names
no principal and records no result, as for any one-click login: the session reaches the link
through the `issued_by` of its key and the key's audit row alone. A call through a peer, as the link
or for a customer, gets the `url` absolute under the installation's public address,
`<auth.shell_url>/login?key=…`, when that setting holds an `http` or `https` address, and the
relative path otherwise; local callers keep the relative path the shell navigates to.

The administrator's tool beside it is `auth.key.issue { principal | externalId, ttl, redirect }`,
which issues a key for another principal: the target must lie below the caller's level and inside
its scope, as for `auth.su`, and exactly one of `principal` and `externalId` is given
(`auth.error.key_target` otherwise). `externalId` is accepted only from a caller that arrived
through a peer link and is refused with `auth.error.external_id` for any other. Whenever
`auth.key.issue` is called through a link, as the link or for a customer, the target is a principal
whose origin and whose account's origin name the peer's instance, whatever the origin's name, or
the answer is the `not_found` an unknown id gets; an `externalId` the link sends as itself is
resolved against every origin naming the peer's instance and refused when two principals match,
while one sent on behalf of a customer is resolved against the customer's own origin. Keeping the
login of a customer as a call of the link was the other choice for a handover: its trail names the
link alone without an actor, and the link would need `auth.key.issue` over every customer of the
peer.

The browser navigates to `/login?key=…`. That request is a `GET` and does not redeem the key: it
returns a page which, from the installation's own origin, performs `POST auth.key.redeem`. The
detour is required by the CSRF policy: every request without a Bearer token is checked by
`Sec-Fetch-Site` and `Origin` ([10-contracts.md](10-contracts.md)), and a navigation arriving
from a peer of another domain would fail that check if the navigation itself created the session. The key
is consumed at first use, with one conditional update so that two concurrent redeems end with
one session, and is bound to the `redirect` given at issue time; the redeem answers `{ redirect,
principal, issuedBy }`. The session that results is an ordinary `ks_` session; the audit record
of the key's issue names the issuer and the target and the row keeps `issued_by`, so opening a
DNS installation from a hosting installation on another host is traceable to that installation.
Between products of one installation there is nothing to redeem: they share the session.

A link does not change who is signed in without a word. When the redeem arrives with the live
session of a person other than the one the key is for, it answers `409 auth.error.key_other` with
the params `login`, whose key it is, and `current` and `holder`, the login and the id of the person
whose session it is. The refusal rolls back, so the key stays usable, the session stands and no
cookie is set. The same call with `replace` set to `holder` is the consent: it ends that session
with the reason `replaced`, a session under another user opened in it included, and opens the new
one. Consent is to one person, so a `replace` that names anybody else, such as the person who was
there before the browser changed hands, gets the same `409` with the names of now. Under `auth.su`
the holder is the person who entered, never the user they work as, because it is their session that
ends. The key is checked first: an expired, spent or unknown one answers `401 auth.error.key` and
names nobody. Without a session cookie, with a Bearer token or with a session of the same person the
redeem asks nothing and `replace` changes nothing. The question leaves a `failed` audit row and the
consent a `committed` one with `replace` among its params. Both name whoever was signed in and lie
in the account of that principal, under `auth.su` the account of the user they work as, where its
people may read them. So neither names the person of the link nor keeps the result: whose session
opened is told by the new session and by the key, with its `principal_id` and `issued_by`, and by
the audit row of its issue.

The `auth` module keeps issued keys as `auth_login_key(key_hash, principal_id, issued_by,
redirect, expires_at, used_at, created_at, link_principal_id)`. A credential minted through a link
dies with it: an API token, a login key and the session such a key opens keep the principal of the
link they came through in `link_principal_id` of `auth_token`, `auth_login_key` and
`auth_session`, the link's principal for a call as the link and its actor for a call on behalf of a
customer, and an `su` session takes it from the session it starts in; an API token or a login key
minted with an API token that carries a link carries that link too, since only the peer ever held
that token, so no chain of tokens outlives the link. `peer.rotate` and `peer.delete` retire them
with the link's own credentials, so the session a handover key or `svc.<kind>.login` opened ends
too. Minting under a link takes a shared transaction lock on the link's principal and checks under
it that the credential the call came with is still live, the link still holding the token of the
call or the API token unrevoked and unexpired, and answers `401 keel.error.unauthenticated`
otherwise; retiring takes that lock exclusively before it revokes anything and revokes login keys
before sessions, so a credential minted while its link rotates or is deleted is either retired with
the link or refused, and a key redeemed meanwhile ends with the session it opens. To know which of
its tokens a call came with, `auth` reads `token` of the hidden `Authenticated` and `Client`, the
hash a module keeps the bearer token of the call under, and asks `PeerReach::holds(link, token)`
([05-modules.md](05-modules.md)). One-time keys serve the first administrator as well: the
installer prints a one-time `kok_` link for `keel.setup.admin` ([09-operations.md](09-operations.md)).

## Shared customer identity

The unit of ownership is the account and the person is a principal in it
([03-access.md](03-access.md)). Both rows carry `(origin, external_id)`: a stable identity assigned
by whoever created the record. `keel.account.upsert { origin, externalId, kind?, parent? }` and
`keel.principal.upsert { origin, externalId, login, level, role?, lang?, account: { origin,
externalId, kind?, parent? } }` are idempotent by that pair, which is the basis of synchronisation
from a billing system: the same customer pushed twice yields one account, and a service opened for
a customer already known yields no duplicate. Both are kernel actions at the `reseller` level under
`keel.account.manage` and `keel.principal.manage`, answering `{ id, created }` and `{ id,
accountId, created }`; the principal upsert upserts its account first through `call.invoke` of
`keel.account.upsert`, whose field errors come back under `account`. Their origins and external
ids are 1 to 256 characters of the alphabet of the on-behalf header, `EXTERNAL_PATTERN` of
`keel-types`, so every synced customer stays addressable on behalf. Products of one installation
share these rows directly; the pair matters only between installations. The rules of an existing
record, the reach of the caller and concurrency are in [03-access.md](03-access.md).

The origin of a peer is bound to that peer: the upserts refuse an origin naming an instance,
`<name>:<instance id>`, to every caller below `admin` but the principal of the link to that
instance, whether it calls through its peer token, a token minted under it or as the actor of a
call on behalf of a customer, with `403 peer.error.origin`. `peers` checks it in hooks inside the
transaction of both upserts, so a record under the origin of a peer was placed by that peer or by an
administrator; origins of any other shape stay open to resellers.

A peer link can carry the role `identity`. The identity peer, the billing instance, is the source
of truth for its accounts and principals. Changes on its side are emitted as standard events
through the outbox: `keel.account.created`, `suspended`, `resumed` and `deleted`, and
`keel.principal.created`, `renamed` (a change of the login) and `deleted` (a principal removed alone,
or with its account before its account's event). An account carries no name, so
`keel.account.renamed` is not emitted and `on_rename` keeps no caller; no function suspends a
principal, so `keel.principal.suspended` and `resumed` are not emitted either. The subjects are `{
keel.account, id, accountId: id }` and `{ keel.principal, id, accountId }`, and the data carries no
admin-only member: `{ id, kind, state }` for a created account, `{ id, login, accountId }` for a
created principal, `{ id, login }` for a rename, `{ id, state }` for an account suspended, resumed
or deleted, and `{ id }` for a principal deleted.

Only the initiator receives the events of a link, and one link joins two installations, so the
role is chosen by the initiator, the side that receives the customers: `peer.create { identity:
true }` stores it in `peer_product.identity` and adds `keel.account.*` and `keel.principal.*` to the
subscription, skipping exact duplicates within the 64 masks. For billing to be the identity source
of a DNS installation, the DNS side is the initiator and grants billing the upserts through the
`scopes` of `peer.create`, which reverses the example of "Pairing":

```
On A (KeelBill): keel ctl peer.pair_code scopes='[]' level=admin ttl=600   → PAIR-…
On B (dns):      POST /api/v1/call/peer.create
{ "url": "https://bill.example", "code": "PAIR-…", "identity": true,
  "scopes": ["svc.*", "auth.key.handover", "keel.account.upsert", "keel.principal.upsert"],
  "level": "admin", "onBehalf": true }
```

The account events reach the initiator only when the receiver's code granted a level whose account
scope covers those accounts, that is `admin`. On the receiving side the `peers` module applies them
from its inbox after relaying them onto the bus, and only for events whose module is `keel`:
`keel.account.suspended`, `resumed` and `deleted` and `keel.principal.renamed`. `created` events
are not applied, since records arrive on demand through the upserts, nor is a principal's `deleted`:
one removed with its account follows the account's event, one deleted alone stays on the receiver
until it is deleted there. An event names its record by its id on the identity peer, and the receiver
finds the record whose `external_id` is that id under an origin naming the peer's instance, a
principal's account's origin naming it as well; no match is skipped, several are skipped with an
error in the log. The change is applied through the `Caller` as the link's principal raised to
`admin` with a full scope, calling `keel.account.suspend`, `resume` and `delete` and
`keel.principal.update`, so their guards, audit, events and the after-commit walk of every enabled
product's `AccountLifecycle` run as for a local change, a delete runs as the task of M4 and an
account already `deleting` is not deleted again. `peer_identity(peer_id, subject_kind, subject_id,
seq, applied_at)` keeps the outbox `seq` of the last event applied to each record of the link, so a
delayed older event never brings back an older state; it goes with the link. A refusal is logged and
final, while an internal, unavailable or rate-limited error is tried again within the five attempts
of the inbox.

Single sign-on between products is a sign-in method of kind `oidc` of the `auth` module, the same
kind that serves corporate installations ([05-modules.md](05-modules.md)). Every installation adds
its own methods, with its own application at the provider and its own return address; a peer link
carries no method, link or passkey, so a secondary server signs its people in by its own. The
identity provider may later be the billing product itself; the design states this as a direction,
not as a decided component.

Account membership is one principal to one account at M0; membership of one person in several
accounts, which a billing customer that is a company with several employees needs, is listed as an
open question ([11-decisions.md](11-decisions.md)). The session, token and envelope already carry
the account explicitly so that this can be added without changing the protocol.

## Event delivery

Every change that a neighbour may care about is written to the outbox inside the transaction of
the call that made it ([02-functions.md](02-functions.md)). Delivery reads the outbox at-least-once:
each consumer keeps its own cursor, and retention never discards what has not been delivered.
The event has one form everywhere, on the in-process bus, in the outbox, in a webhook body and in
the pull feed:

```
{ "id": "01J9EV5K…", "seq": 8812, "type": "dns.zone.created", "at": "2026-09-12T10:00:00.000Z",
  "instanceId": "01J9B", "module": "dns",
  "actor": { "kind": "peer", "id": "01J9L…" },
  "subject": { "kind": "dns.zone", "id": "01J9Q3…", "accountId": "01J8A…" },
  "data": { "name": "a.org" } }
```

`module` names the module that emitted the event; together with the prefix of `type` and
`instanceId` it identifies the source. `actor` is `{ kind: principal, id }` for a call of a local
principal and `{ kind: peer, id }` for a call made through a peer link, `id` being the principal of
that link whether the link calls as itself or on behalf of a customer; a guest's call emits no
actor, and a change an identity link applies through the `Caller` names the link's principal with
`kind: principal`. An installation carries several products, so an event names no product.
`subject` names the row the event is about, and is what the webhook consumer and the browser stream
scope an event by: a handler names it through `call.emit_about(type, subject, &data)`; a plain
`call.emit` gets a subject the dispatcher derives — `kind` is the function name without its verb,
`id` the key parameter when it is a single id, `accountId` the account the handler last resolved
through `resolve_account`, the caller's account when it resolved none — and a call whose key is not
a single id, a create or a batch over `ids`, gets no derived subject, so its events reach admins
alone unless the handler names one.

There are two ways for an event to reach a peer.

**Webhooks.** The `webhooks` module is the single owner of outbound deliveries, for peers and for
user integrations alike; the subscription for a peer is created at pairing, a user-level
subscription is created from the UI, and the signature format is the same. A delivery is signed
with HMAC-SHA256 over the timestamp and the body using the link's secret; the acceptance window
for the timestamp is ±300 s, `t` being the time of the attempt so a retry carries a new signature,
and the check compares in constant time:

```
POST https://bill.example/api/v1/x/peer/hook
X-Keel-Event-Id: 01J9EV5K…
X-Keel-Peer: 01J9B
X-Keel-Signature: t=1757671200,v1=<hmac_sha256(secret, t + "." + body)>
```

Failed deliveries are retried at 1m, 5m, 30m, 2h and 12h; after the last attempt the delivery is
dead-lettered and surfaced as a problem in the `notify` registry ([05-modules.md](05-modules.md)).
The subscription and delivery state live in the webhooks module's own tables,
`webhook_subscription` (`url`, the sealed `secret`, the event masks, `account_id`, `enabled`, and
for a link `peer_id`, `level` and `floor_seq`) and `webhook_delivery` with `attempt`, `next_at`,
`status` and `last_error`; a delivery of a link carries `X-Keel-Peer`, the instance id of the
sender, beside `X-Keel-Event-Id` and `X-Keel-Signature`. The subscription of a peer belongs to its
link: it is named `peer-<link id>`, owned by the link's principal in the root account, addressed to
`<url>/api/v1/x/peer/hook` of the address the initiator gave, carries the level granted to the link
(at most `admin`), whose account scope the consumer applies, starts after the outbox `seq` of the
pairing, refuses `webhook.subscription.set`, `.toggle` and `.delete` with `409 webhook.error.peer`
and goes with `peer.delete` and its deliveries not yet sent. It obeys `webhook.private_targets` as a
user's subscription does, so a delivery to an address resolving to a private network fails with
`webhook.error.url_private` at each attempt while the setting is off. The receiving side keeps the
secret in this subscription alone and the initiator in its link, so the hook of the side that signs
refuses whatever the other side signs.

**Pull feed.** An instance behind NAT, which cannot receive a webhook, reads the same outbox from
the other side:

```
GET /api/v1/x/peer/feed?after=8812&types=dns.zone.*&limit=500
→ { "data": [ … ], "next": 9020 }
```

`after` is the outbox `seq`; the consumer stores the last `seq` it processed and asks for what
follows. `peer.create` with `pull: true` sends the receiver no address, so no subscription is
created and the initiator reads the feed with the token of its link; an initiator without an address
of its own (`auth.shell_url` unset), or one whose hook address the receiver refused, reads it too.
The feed answers the peer token of a link alone: a session, an API token, a token minted under a
peer token and a call on behalf of a customer get `403 peer.error.feed`, a guest `401`. It serves
this installation's events after the greater of `after` and the `seq` of the pairing that match the
masks the link subscribed to and the optional `types` masks (comma separated or repeated), admitted
by the account scope of the level the link's token was granted; `limit` defaults to 100 and stops at
500, one request scans at most 5000 rows, and `next` is the last `seq` scanned, so a page the masks
emptied still moves the cursor. A malformed `after` or `limit` answers `422 peer.error.query` on its
name and a malformed mask `peer.error.mask`. The pull consumer of the initiator runs every five
seconds, reads each pull link's feed with the outbound token from `pull_seq`, 100 events a page and
up to 50 pages a round, checks the instance and the `seq` range of every event, puts them into the
inbox and moves `pull_seq` only when it still holds the value it read. The feed lives on its own
path so that it is not confused with the browser event stream at `GET /api/v1/events`, which is
filtered per principal and resumed by `Last-Event-ID` ([08-frontend.md](08-frontend.md),
[10-contracts.md](10-contracts.md)).

**Inbox.** Whichever way an event arrives, the receiver deduplicates it per link by event `id` in
`peer_inbox(peer_id, event_id, event_json, received_at, processed_at, attempts)`: an insert that
conflicts is ignored, the hook answers `200 { data: { eventId, duplicate } }` at once, and
processing happens asynchronously from the inbox, which keeps the event as `event_json` until then.
The hook looks the link up by `X-Keel-Peer` and checks the signature before it reads the body: a
missing header, an unknown link, a link without a secret, a malformed header, a stale time and a
wrong signature all answer the same `401 peer.error.signature`. A refused signature spends one
request from a bucket the hook keeps per address, apart from the guest bucket of `auth` and
refilled each minute to `auth.rate.guest_per_minute`, and an address with none left is answered
`429 auth.error.rate_limited` before its link is looked up or its body hashed; a signed delivery
spends nothing. After the signature the body must be an event whose id equals `X-Keel-Event-Id`,
whose `instanceId` is the instance of the link that signed it and whose `at` lies in the years 0 to
9999 a timestamp holds, or the hook answers `422 peer.error.event` naming the reason, `body`, `id`,
`instance` or `at`; the pull consumer skips such an event with a warning rather than refusing the
page. A link whose inbox holds 10 000 unprocessed events is answered `429 keel.error.rate_limited {
pending }`, which the sender retries along its ladder, and the pull consumer reads no page for it
until the inbox drains below that.

The processor drains the inbox on a wake or every five seconds and relays each event onto the bus
through the kernel's hidden `EventRelay`, which inserts it into `keel_outbox` under its own id with
its `instance_id`, in its own transaction under the outbox lock, answers a repeat as nothing new and
refuses an event of this installation (`keel.error.relay_local`) and an id the outbox holds for
another installation (`keel.error.relay_taken`). Module subscribers on the receiving side get the
event through the same bus as local events, under its own id and `instanceId`. A repeated delivery
therefore never creates a duplicate; the M6 acceptance in [../plan.md](../plan.md) tests exactly
that. An event the bus refuses is dropped with an error in the log; one the bus fails to take is
tried again five seconds later, up to five attempts, before it is dropped the same way, so no single
event holds the inbox, and rows may reach the bus out of order. A delivery, pushed or pulled,
carries only events the sending installation emitted, so an event of a peer never travels on to a
third installation or back.

On the receiving side the account ids of such an event name nothing, since every installation's
root account has the same nil id, so the browser stream and a user subscription carry it only to an
admin or owner whose credential is not narrowed: neither a call through a peer nor a token scoped to
functions, which is all a peer can mint. A user subscription remembers in `local_only` whether the
credential that saved it was narrowed, a peer's subscription is always `local_only`, and the notify
consumer leaves such events alone, since its message events refer to its own rows. The rows of a
link go with `peer.delete`, rows of a link that is gone never enter the bus, and the daily check
prunes processed rows after seven days.

The account scope of a link's level is not the whole rule for the events of a service: an event
about a service of another peer's customer must not reach a link either. The hidden `peer_sees` of
the SDK lets an event whose subject is `keel_sdk::svc::SUBJECT`, `svc.service`, through to a
principal only when `PeerReach::admits` that principal for the origin of the event's account, read
when the event is delivered; the pull feed, the webhook consumer for every subscription with a
principal and the kernel's event stream ask it after their account scope. The feed, the hook and the
stream of a link therefore carry no event about a service of another peer's customer or of an
account no peer owns, and an event whose account is deleted before it is delivered reaches no link;
events about other subjects keep the scope of the link's level.

## Services for a billing product

Billing is not in this project; it will be built on the same kernel later. The providing side of
the contract is built now, so that a service can be sold, opened, suspended and measured through
one API regardless of which product provides it.

The `svc` module, a system module rather than a kernel component, collects `ServiceKind`
contributions from product modules and registers for each kind the functions
`svc.<kind>.open`, `.suspend`, `.resume`, `.close`, `.set_params`, `.stat` and `.login`. A module's
`init` runs before the contributions of the modules after it are known and functions are fixed at
the freeze, so `svc` registers them through the hidden `derive::<ServiceKindDef>(hook)` of the
registrar: after every `init` the loader hands the hook the contributions of every module, and the
hook registers into the `svc` module's own registrar, where the prefix and duplicate checks apply
([05-modules.md](05-modules.md)). A service kind declares three JSON Schemas, `Params`, `State` and
`Account`, a schema version and the i18n key of its title. The name of every kind is published in
`serviceKinds` of `/api/v1/instance` through `InstanceInfoSource`. The contribution is a trait of
`keel_sdk::svc`:

```rust
#[async_trait] pub trait ServiceKind: Send + Sync + 'static {
    const KIND: &'static str; const TITLE: &'static str; const SCHEMA_VERSION: u32;
    type Params: JsonSchema + DeserializeOwned + Serialize + Send; type State: JsonSchema + Serialize + Send; type Account: JsonSchema + DeserializeOwned + Send;
    async fn open(&self, call: &Call<()>, req: OpenRequest<Self::Account, Self::Params>) -> keel::Result<Opened<Self::State>>;
    async fn suspend(&self, call: &Call<()>, svc: &Service, reason: Value) -> keel::Result<()>;
    async fn resume(&self, call: &Call<()>, svc: &Service) -> keel::Result<()>;
    async fn close(&self, call: &Call<()>, svc: &Service) -> keel::Result<()>;
    async fn set_params(&self, call: &Call<()>, svc: &Service, params: Self::Params) -> keel::Result<Self::State>;
    async fn stat(&self, call: &Call<()>, svc: &Service, period: Period) -> keel::Result<Value>;
    async fn login(&self, call: &Call<()>, svc: &Service) -> keel::Result<LoginTarget>;
}

r.contribute(ServiceKindDef::new(ZonesKind));
```

What a module contributes is `ServiceKindDef::new(kind)`, which erases the kind's types and
computes the schemas of its functions. The start refuses, with `svc.error.kind` naming the reason,
a kind whose name is not lowercase segments joined by dots, whose version is not 1 or more, whose
`Account` does not require `origin` and `externalId`, or which two modules contribute. The account
object is the SDK's `ServiceAccount { origin, externalId, kind? }` or a type of the kind that
requires both identity members; a customer's principal is not part of it but synced by
`keel.principal.upsert`, which the pairing example grants.

A consumer reads the catalogue of kinds with their schemas from the function `svc.kinds`, an
`admin`-level read rather than a raw route, so it keeps the guards, the audit, the descriptor and
the OpenAPI entry. Its entries are sorted by kind, each schema without its `$schema`:

```
{ "data": [ { "kind": "dns.zones", "schemaVersion": 1, "title": "dns.service.zones.title",
  "account": { "type": "object", "required": ["origin", "externalId"], "properties": { … } },
  "params": { "type": "object", "required": ["zoneLimit"], "properties": {
      "zoneLimit": { "type": ["integer", "null"], "minimum": 0, "maximum": 100000, "x-ui": { "control": "slider" } },
      "template": { …, "x-keel": { "options": "dns.template.options" }, "x-ui": { "control": "select" } } } },
  "state": { "type": "object", "required": ["zonesUsed"], "properties": { "zonesUsed": { "type": "integer" } } },
  "functions": { "open": "svc.dns.zones.open", "suspend": "svc.dns.zones.suspend", "resume": "svc.dns.zones.resume",
                 "close": "svc.dns.zones.close", "setParams": "svc.dns.zones.set_params",
                 "stat": "svc.dns.zones.stat", "login": "svc.dns.zones.login" } } ] }
```

A kind of a component that is off ([05-modules.md](05-modules.md)) is not sold. The catalogue
leaves it out, asked on every call, and `svc.<kind>.open` answers `403 forbidden` with the key
`keel.error.component_off` and the params `component` and `name`, whoever calls, a linked peer
included. `suspend`, `resume`, `close`, `set_params`, `stat` and `login` go on serving what was
already sold. A component covers a kind by the name of the kind itself, not by the names of its
`svc` functions, so one whose prefix does not reach it by whole segments, as `hosting.site` does
not reach `hosting.sites`, names the kind in `covers`.

### Semantics of the service functions

Every function but `open` names its service by `externalId` within the kind. The functions are
`admin`-level without a permission key and without an ownership guard; `stat` is a read and the
others are writes, and `open` and `close` require an `Idempotency-Key`. They answer `{ serviceId,
accountId, status, state, retainUntil? }`, except `stat { externalId, from, to }`, which answers `{
serviceId, from, to, usage }`, and `login`, which answers `{ url }`.

| Function | Semantics |
|---|---|
| `open` | upserts the account by `(origin, externalId)` through `call.invoke` of `keel.account.upsert`, so its guards and hooks, the origin binding of `peers` among them, apply and its field errors land under `account`, a new account going under the caller's account; then inserts the service and runs the kind's `open`; two services of different kinds for one customer land in one account; a second `open` of one external id under another key answers `409 svc.error.exists`, since the external id is unique per kind across peers, which tells any caller that the id is taken and nothing more |
| `suspend`, `resume` | hand the service to the kind's handler; a suspend of a suspended service or a resume of an active one answers it unchanged without calling the kind; the effect on the product's objects is defined by the kind |
| `close` | calls the kind's `close`, marks the service `closed` and keeps it for `svc.retention_days` (1 to 3650, 30 by default) as `retainUntil`, which nothing acts on; suspends the account through `keel.account.suspend` only when no other service of the account remains open, so closing one of two services keeps the other working; nothing is deleted |
| deletion | a separate explicit call, never a side effect of `close`; the account path is `keel.account.delete`, which runs as a task through the lifecycle hooks ([03-access.md](03-access.md)), and the account's deletion forgets its services |
| `set_params` | replaces the `Params` whole, raises the stored schema version to the kind's and returns the current `State` |
| `stat` | returns usage for a period that ends after it starts (`422 svc.error.period` on `to` otherwise), the input for billing; it also answers on a closed service |
| `login` | returns the login target for the service |

The statuses are `active`, `suspended` and `closed`. A closed service refuses every function but
`stat` with `409 svc.error.closed`, and an unknown external id answers `404 svc.error.not_found`.

The account's suspension belongs to whoever made it. When `close` suspends the account and the
suspend changed its state, the closed row carries `suspended_account`; `open` undoes that
suspension and no other: it resumes the account through `keel.account.resume` when the account is
suspended and one of its services carries the mark, so a customer who buys again within the
retention period gets an account that works, and otherwise never changes the account's state. `svc`
hooks `keel.account.suspend` and `keel.account.resume` inside their transaction and drops the
account's marks on every call, its own included, before the kernel switches the state, so the
suspension an administrator or an identity peer makes, before the last close or after it, and a
resume followed by a new suspension, all take the suspension from `svc`: the account stays
suspended, the new service answers `active` on it, and a peer whose token lacks
`keel.account.resume` cannot lift such a suspension by closing the last service and opening
another. `open` and `close` hold a transaction lock keyed by the account's `(origin, externalId)`,
`open` before the upsert and `close`, which reads the pair through the hidden `AccountSource`,
before anything touches the account, and the hook takes the same lock before it touches the marks,
so the three take the lock and then the rows in one order: an `open` and a `close` cannot both miss
the last open service, and a suspend or resume of the account waits for them instead of
deadlocking.

A call that comes through a peer link, its principal or its actor being the principal of a link,
reaches only the services whose account's origin names that link's instance; any other answers
`404 svc.error.not_found`, as an unknown one does, so one billing peer can neither act on nor read
another's services. `svc` asks it of `PeerReach::admits(principal, origin, db)`, which `peers`
answers by the rule of its origin binding, and asks only when `peers` provides it. The module emits
`svc.service.opened`, `suspended`, `resumed`, `closed` and `updated` about `{ svc.service, id,
accountId }` with the data `{ id, kind, externalId, status }`, and the same rule holds where those
events leave the installation ("Event delivery").

`Idempotency-Key` is required on `open` and `close`. A billing system that retries an order after a
network failure gets the same service back, not a second one; M6 in [../plan.md](../plan.md) is
accepted only when `svc.dns.zones.open` sent twice with one key yields one service.

```
POST /api/v1/call/svc.dns.zones.open   Idempotency-Key: bill-9912-open
{ "externalId": "bill-svc-9912", "account": { "origin": "bill:01J9A…", "externalId": "acc-7" },
  "params": { "zoneLimit": 50, "template": "01J9T…" } }
→ { "serviceId": "01J9S…", "accountId": "01J8A…", "status": "active", "state": { "zonesUsed": 0 } }
```

Services are kept in `svc_service(id, kind, external_id, account_id, status, params_json,
state_json, schema_version, peer_id, retain_until, suspended_account, created_at, updated_at,
UNIQUE(kind, external_id))`: a service is unique per kind and external id, remembers the link a
call came through, set for a peer token and an on-behalf call and not for a token minted under a
link, and the schema version its params were written under.

### The kinds of the first products

`dns-zones` contributes `dns.zones` (title `dns.service.zones.title`, version 1, account
`ServiceAccount`) with `Params { zoneLimit, template }` and `State { zonesUsed }`, and `hosting-web`
contributes `hosting.sites` (title `hosting.site.service.title`) with `Params { siteLimit }` and
`State { sitesUsed }`. A limit member is required and nullable, an integer from 0 to 100000 or
`null` for unlimited, with `x-ui.control: slider`, whose unlimited switch the forms library reads
from the nullability. `template` is the id of a template of `dns.template.options`, and leaving it
out clears the default, since `set_params` replaces the parameters whole. The kinds store the
account's `dns.zones` or `hosting.site.max` limit through the hidden `LimitSource::store`, the
effective limit staying the tightest along the path ([03-access.md](03-access.md)). `dns-zones`
keeps `dns_account(account_id, template, updated_at)`, the account's default template, which
`dns.zone.create` applies to a zone created without one, an explicit template winning; `open` and
`set_params` accept a template only when the account itself sees it, a platform template or one of
its own, through `ZoneTemplates::exists`, and answer `422 dns.service.error.template` on
`params.template` otherwise; a default deleted later fails a zone creation on `template` like a
chosen one. The form of `dns.zone.create` offers `ip` and `ip6` whether or not a template is picked,
since the account's default may apply to a zone created without one, and a record of the applied
template whose placeholder has no value is left out.

Each service keeps a row of its kind, since `svc` lets one account hold several services of a kind
and keeps the account active while one of them stays open: `dns-zones` keeps
`dns_service(service_id, account_id, seq, zone_limit, template, held, closed, updated_at)` and
`hosting-web` `hosting_site_service(service_id, account_id, seq, site_limit, held, closed,
updated_at)`, `seq` numbering the rows in the order the services were opened. `open` inserts the
row unheld with the service's parameters, `set_params` replaces them, `suspend` holds the row,
`resume` releases it and `close` holds it and marks it closed. After writing its row each of the
five settles the account from the rows: the account's limit and default template are those of its
newest active service, or, while none is active, of its newest suspended one, and when every
service of the kind is closed the account keeps what it last had. Closing or suspending the newer of
two services thus gives the account back the terms of the older, and a change of package that opens
the new service before it closes the old one moves to the new terms at once; the sum or the maximum
of the limits would count an old package alongside the one replacing it and leave the template
without a rule. A row is written and the account settled under a lock per account of the kind's
own, `dns_service:` or `hosting_site_service:`, so calls on two services of one account settle one
after the other.

An account's zones and sites are switched off while the account is not active or while it has rows
of the kind and every one of them is held, so suspending or closing one of two services keeps the
objects of the other on, resuming one service brings them back whatever another holds, and an
account no service was ever sold to stays on; refusing a second open service of a kind would break
a change of package. The `on_suspend` and `on_resume` of both modules apply the same rule, so
resuming the account keeps the objects of a suspended service off and resuming the service keeps
those of a suspended account off, and a zone or site created meanwhile starts off. A suspended zone
leaves the index of `named` while its zone file and include stay, in the backup too, `apply` skips
it, and switching it on marks it `pending`, puts every zone of the account back into the index as it
was last published and applies them one by one, each keeping its own error; `dns.zone.list` shows it in the
column `suspended`. A kind's switch runs after the `svc` call commits, in a transaction of its own
as the lifecycle handlers do, under the lock per account that the limit hook of `dns.zone.create`
or `hosting.site.create` takes, reading the account's state and the holds under it, since inside
the call it would deadlock with a creation waiting for the account row that `open` holds for update
and with a lifecycle handler holding that row while `close` goes on to suspend the account.

`stat` answers `{ zonesUsed }` or `{ sitesUsed }`, the highest sample `stats` holds for the account
in the period, 0 without one, through `keel_sdk::svc::peak`, which counts no bucket reaching outside
the period: it reads the day buckets lying wholly inside it, the hour buckets lying wholly inside
the edges the days leave and the raw samples of what remains, and reads the time after the last
bucket an answer holds at the next finer resolution, since `stats` aggregates a key incrementally
from its last bucket; a window `stats.series` refuses for its size is halved until it answers, and
the edges of a period older than the raw retention are read from the aggregates that fit inside
them. `hosting-web` contributes the hourly per-account collector `hosting.site.count` for it.
`login` answers, through `keel_sdk::svc::login`, the URL of a one-time key that `auth.key.issue`
issues for 60 seconds to the oldest principal of the account carrying the account's origin, landing
on `/f/dns.zone.list` or `/f/hosting.site.list` and absolute through a peer, and `409
svc.error.no_principal` when there is none; a malformed answer of `auth.key.issue` or
`stats.series` is `svc.error.answer`. Deleting the account drops its rows of `dns_account`,
`dns_service` and `hosting_site_service`. No kind emits events of its own; `svc.service.*` covers
its changes.

### How billing refers to a service

A tariff in the billing product references a service by `(peerId, kind, schemaVersion)`. The
form in which an operator fills in the parameters of that tariff is rendered by
`@globalart/keel/forms` from the foreign `Params` schema ([08-frontend.md](08-frontend.md)); the
descriptor and schema vocabulary is the same on every product, which is what makes rendering a
neighbour's form possible. The consumer caches the schemas it has seen; compatible changes to a
schema are additive, and anything else needs a new `schemaVersion`.

## Hosting to DNS: `DnsProvider`

The hosting product needs DNS for the sites it creates, and it must work whether DNS is enabled
on the same installation or runs on another host. The `hosting-web` module therefore declares
the trait it needs, `DnsProvider`, in its `api` and requires an implementation at freeze; the
panel bundle's bridge `Bridge { to: "dns", local: &keel_dns_local::MODULE, remote:
&keel_dns_peer::MODULE }` chooses which one at start ([05-modules.md](05-modules.md)):

```rust
#[async_trait]
pub trait DnsProvider: Send + Sync {
    async fn add_zone(&self, invoke: &Invoke<'_>, after: &AfterCommit<'_>, site: &Id, zone: &SiteZone, ip: Option<Ipv4Addr>) -> Result<()>;
    async fn foreign(&self, invoke: &Invoke<'_>, zone: &SiteZone) -> Result<bool>;
    async fn add_records(&self, invoke: &Invoke<'_>, zone: &SiteZone, records: &[ZoneRecord]) -> Result<bool>;
    async fn place(&self, invoke: &Invoke<'_>, zone: &SiteZone, records: &[ZoneRecord]) -> Result<Vec<Placement>>;
    async fn withdraw(&self, invoke: &Invoke<'_>, zone: &SiteZone, records: &[ZoneRecord]) -> Result<u64>;
    async fn holding(&self, invoke: &Invoke<'_>, site: &SiteZone) -> Result<Option<HeldZone>>;
    async fn holder(&self, invoke: &Invoke<'_>, scope: &Scope, site: &SiteZone) -> Result<Option<ZoneHolder>>;
    async fn add_addresses(&self, invoke: &Invoke<'_>, site: &SiteZone, zone: &HeldZone, addresses: &[IpAddr]) -> Result<Placed>;
    async fn open(&self, db: &Db, zone: &SiteZone) -> Result<String>;
}
```

`SiteZone { name, account, own_account }` names the zone and the account of the site; `Invoke`
is the closure through which a local provider runs `dns.zone.*` inside the call's transaction, and
`AfterCommit` the one through which a provider registers an after-commit hook; `hosting-web`
generates the site's id before the insert so that `add_zone` can name it. `add_zone` creates the
zone of a site the create wizard asks for, with the address of the wizard or the main one of the server
([06-host.md](06-host.md#the-addresses-of-the-server)) as its `ip`; `foreign` answers whether a zone enclosing the name
belongs to another account of this installation, and a site, an alias or a mail domain inside such
a zone is refused (`hosting.site.error.foreign_zone`, `hosting.mail.domain.error.foreign_zone`),
since the name would otherwise pass the site's ACME challenge and receive the mail this host sends
there; `add_records` puts records into the zone of that exact name within the account and answers
`false`, without an error, when there is none; `open` answers
the address the zone of a site opens at. `place` adds each record of its list only where nothing
claims it and answers per record `Added`, `Same`, `Taken` or `NotOurs`: a record of the same type
at the name claims it, a `CNAME` there does, an `NS` does below the apex, and an SPF or DMARC
policy is claimed only by a policy of its own kind, so other TXT records stand beside it. It never
changes a record. An SPF that holds nothing but what the wanted one holds, short of some of its
addresses, is `Same`: it was written when the server had fewer. `withdraw` removes the records of exactly the given type, name and value and
answers how many. A mail domain places its MX, its SPF and `_dmarc` = `v=DMARC1; p=none` when it
is created and again by the action "publish records" (`hosting.mail.record.publish`);
`hosting.mail.record.list` shows the same records to copy into a zone that is not here, and names
in `zone` the zone of this server that has the exact name of the domain, null when there is none;
`zoneHidden` is true, and `zone` null, when the caller may not ask about zones.
`hosting.mail.domain.create` answers `needsRecords` when the zone is
elsewhere or a record did not get in. The SPF is
`v=spf1 mx`, an `ip4:` or `ip6:` for every public address of the server and `-all`; an address
behind NAT that nobody has named adds nothing. A zone at `dns.record.max` goes without its DMARC
record and the mail domain is created all the same; the action goes on with the other records and
zones and counts the refused ones as `full`. `hosting.mail.domain.check` compares what DNS answers
with the public addresses of the server. When the system resolver is the server itself, on loopback
or on one of its addresses, its good answers prove nothing outside: the reverse record is then
`unknown`, and so are the others when the zone is held here. A truncated answer is `unknown` as
well. The DKIM record of a key is placed when the key is made and withdrawn with its domain, listed and
published with the others ([06-host.md](06-host.md#what-the-panel-signs)). Its row of the check is good
only when DNS holds this very key, the server says that it signs with it and the table in force names the
domain. It is an error when the record is missing, differs or is not alone, with the right value beside,
when the signer is down or when the table leaves the domain out, and `unknown` when DNS or the server does
not answer, or the mail goes through a filter of root. A DMARC policy stricter than `none` is warned about
as long as the domain is not signed. The reverse record is compared with the `myhostname` of postfix, and
is `unknown` while the server does not say it. `holding` and `add_addresses` serve a site whose zone is
there already, "The record of a published site" below.

`holder` names the longest zone around the name that is not of the site's account, and the account
of that zone, to a caller who may see both. A refusal then says so,
`hosting.site.error.zone_of_account` in place of `hosting.site.error.foreign_zone` or
`hosting.site.error.no_zone`, on the same field, with the account's label of `keel.account.options`.
It takes `dns.zone.list` and `keel.account.options` with the caller's rights and its token's masks,
which a nested call does not check by itself. When either refuses or shows nothing, when a longer
zone around the name is of the site's own account, when KeelDNS is turned off, or with `dns-peer`,
the refusal stays the plain one and names neither.

Two rules keep one customer from taking the names of another on an installation. They compare
accounts only and prove nothing about who registered a domain. Let T be the account a zone or a
mail domain is created for, and a non-root ancestor a proper ancestor of T that is not the root
account, since the root account is the operator and its zones do not open to customers.

- `dns.zone.create` and `dns.zone.check` refuse a zone whose name lies inside a zone of an account
  other than T, unless a non-root ancestor of T owns that zone (`dns.zone.error.inside_foreign_zone`).
  A zone of T itself is fine. A parent of an existing foreign zone may still be created. An
  administrator or an owner is exempt and takes the responsibility.
- Below administrator level `hosting-mail` admits a mail domain only if its name equals a zone of T
  or lies strictly inside a zone of T or of a non-root ancestor of T. The apex of the zone of an
  ancestor and a name covered only by a zone of the root account are refused with
  `hosting.mail.domain.error.unproven`, also when the installation has no `dns` module. A name
  inside a zone of an account that is neither T nor an ancestor of T is refused with
  `hosting.mail.domain.error.foreign_zone`. An administrator or an owner adds any name, subject to
  `foreign` as before.

`hosting-mail` asks `dns.zone.claim` for the second rule: `covered` answers the admission and
`contested` a zone of an account outside the line of T and its ancestors; `foreign` keeps its
meaning for sites.

| Implementation | Where DNS lives | How it reaches it |
|---|---|---|
| `dns-local` | the `dns` product enabled on the same installation | `call.invoke` of `dns.zone.create`, `dns.zone.list`, `dns.record.list`, `dns.record.create` and the read `dns.zone.claim { name, account? } → { foreign, covered, contested }` inside the hosting call's transaction, under the same principal, so the site and its zone commit together and the zone's after-commit apply runs after the outer commit; the account is passed only when the site belongs to another account than the caller's own (`own_account`), since that parameter of `dns.zone.create` is reserved to resellers and admins; a field error of the zone lands on the hosting form, the zone name on `domain` and any other zone field on `dnsZone`; `open` answers the path `/f/dns.zone.list?search=<domain>` of the installation |
| `dns-peer` | a paired installation offering `dns` | `keel-client` calls to the neighbour with the link's token and `X-Keel-On-Behalf-Of` of the site's customer: a pre-check before the transaction, the zone itself after commit in a task, so the zone is owned by the same customer on both sides; `open` hands the customer over with a one-time key |

A hosting installation always has one of the two, because the bridge falls to `remote` when
`dns` is not enabled; the bridge still picks its side at start by that alone. `keel product
disable dns` on an installation whose `panel` bridges to it locally is refused unless the operator
passes `--switch-remote`, which accepts that hosting DNS operations go to a peer: over the control
socket `keel.product.disable` takes `switchRemote` and otherwise answers `conflict` with
`keel.product.error.bridged`, and on a stopped service the facade refuses with
`ProductsError::Bridged` inside `Error::Products`. Only a bridge with `remote_needs_peer` asks for
that consent; the bridge of `containers` to `panel` has a remote side that waits for no neighbour.

**The neighbour.** `dns-peer` finds its neighbour on every call through the hidden
`PeerLinks::offering(product, db)`, which `peers` answers, when it provides it, with the oldest
active link by creation whose peer published the product in its handshake (the products the daily
check refreshes) and which carries an address, as `PeerLink { id, instance, url, token }` with the
outbound token opened. Without one a zone answers `503 dns_peer.error.unpaired` naming the zone,
which says why where the generic `keel.error.unavailable` could not, a link paired after start
serves without a restart, and of several neighbours the oldest wins. `dns-peer` is a product module
crate that reaches `keel-client`, a library of L4 like `keel-host`, through `keel::client`, depends
on the `api` of `hosting-users` and on the `notify` api of `keel-system`, and requires
`hosting_site`, `hosting`, `task` and `notify` ([01-overview.md](01-overview.md)).

**The customer.** The customer of a site is its account. Before each call on its behalf `dns-peer`
calls `keel.principal.upsert` on the neighbour as the link itself, with the origin `panel:<instance
id>` of the installation and the account's id as the external id of both the account and one
principal, the login `panel-<instance id>-<account id>` in lower case (unique across panels, the nil
root account included) and the level `user`, then calls with `X-Keel-On-Behalf-Of` naming that
principal, so the zone lands in the customer's own account on the neighbour whoever created the
site. A pair code for a panel therefore grants `keel.principal.upsert`, `dns.zone.check`,
`dns.zone.create` and `auth.key.handover`, a level of `reseller` or above and `onBehalf`:

```
On the dns side:   keel ctl peer.pair_code scopes='["dns.zone.*","keel.principal.upsert","auth.key.handover"]' level=reseller onBehalf=true
On the panel side: keel ctl peer.create url=https://dns.example:8443 code=PAIR-… subscribe='["dns.zone.*","svc.*"]'
```

**The pre-check.** `dns-zones` adds `dns.zone.check { name, account? }`, a read action with the
access of `dns.zone.create` that answers `{ name }` in lower case or the refusals the creation would
answer for that name and account (the schema and the `domain` check, `dns.zone.error.exists` on
`name`, the `dns.zones` limit) and creates nothing. The pre-check is a `before` hook of `dns-peer`
on `hosting.site.create`, the stage outside the transaction that may wait on the network: when
`dnsZone` is set and the caller sees the hosting user, it syncs the customer and calls
`dns.zone.check` on behalf, unless the handler is certain to refuse anyway, for a hosting user still
pending or a domain or alias a site already holds, which `Sites::taken(db, names)` of `hosting-web`
answers with the handler's own query; the handler's other refusals, an alias named twice and the
`hosting.sites` limit of its within hook, come after the check, and a name freed between the hook
and the handler skips the check and leaves the zone to the task. The hook's client makes one attempt
with 2 seconds to connect and 4 for the whole check, inside the kernel's 5 seconds for a hook, so a
silent neighbour answers `peer` rather than `keel.error.hook_timeout`.

**Refusals.** A refusal of the neighbour answers `peer` (`502`) with its params and its field
errors moved onto the site form, `name` on `domain` and any other on `dnsZone` as `dns-local` moves
them, so no site commits. Its keys travel as they come, but for the two of `dns` a customer meets,
which a panel-only installation, where `dns` is not loaded, has no text for:
`dns.zone.error.exists` and `dns.zone.error.template` become `dns_peer.error.exists` and
`dns_peer.error.template` with the same params, and a field keeps the neighbour's key as its
`code`; the keys of the kernel and of the system modules, which both installations carry, pass
unchanged, and any other key of `dns`, an internal fault of the neighbour, reaches the panel as the
key itself. A transport failure answers `502 dns_peer.error.unreachable { url, reason }`, an answer
outside the contract `502 dns_peer.error.answer { url, status, reason }` and a request the client
refuses `500 dns_peer.error.client`.

**After commit.** `dns-peer`'s `add_zone` registers an after-commit hook that spawns its internal
read task `dns_peer.zone.create { site, ip }` (class `dns_peer.zone`, not resumable) as the caller with
its scope widened to full, since the task continues a call its credential was admitted to, so a
token narrowed to `hosting.site.create` still gets its zone. The task reads the site through
`hosting.site.get` under that principal, ends without a zone when the site is gone, syncs the
customer and calls `dns.zone.create { name, ip }` on behalf with the key
`dns_peer.zone.create:<site>:<request id of the task>`, so the client's retries create one zone. A
failure after commit is reported three ways: the task fails with the mapped error; the site row's
column `zone_error`, `zoneError` in the site's answers and a column of `hosting.site.list`, holds
the key of the error as relayed (its first field's key, else its own), written through
`Sites::zone_failed(db, site, error)` and cleared by a success, apart from `state` and `error`,
which the apply of nginx owns; and `dns-peer` contributes the critical problem source
`dns_peer.zone.failed` about the site, for its account, with the zone and the error, over
`Sites::zone_failures(db)`, so the problem stands while the row carries the error and clears with
the site or its account. The column and the problem show that key as text, as the column `error`
shows the detail or the key of a failed apply, since neither a `Text` column nor a param is
translated. No function retries a zone; recreating the site or creating the zone on the neighbour
are the remedies. Through a peer `foreign` and `add_records` keep their answers of M5, `false`, and
`place` answers `NotOurs`, so the zones of the neighbour stand behind neither the foreign-zone rule
of sites and mail domains nor the MX, SPF and DMARC records of a mail domain. For the same reason a customer adds no mail domain on an
installation paired to a neighbour, since none of its zones stands on this installation.

**Opening the zone.** `hosting-web` owns `hosting.site.open_zone { id }`, a read action with the
access of `hosting.site.get` that answers `{ url }` as a `once` member and stands behind the row
action `open_zone` of `hosting.site.list`, of the role `external` and labelled
`hosting.site.action.open_zone` ("Open in KeelDNS"). The action stands on every site whichever side
the bridge picked: `dns-local` answers the local path; `dns-peer` syncs the customer as for a zone,
calls `auth.key.handover` on its behalf for 60 seconds with that path as the landing, answers the
absolute `url` of the neighbour, joins a path the neighbour answers without a public address to the
address of the link, refuses any other answer with `502 dns_peer.error.answer`, and answers `503
dns_peer.error.unpaired_open` without a link offering `dns`, a refusal of the neighbour as `peer`
with its key and an outage as `502 dns_peer.error.unreachable`. The panel opens the neighbour as
its customer rather than as its link ("One-click login"). The function is a read, so the panel
waits on the network inside no transaction, and its own trail does not record which of its
principals opened the neighbour. The answer may be a full browser session on the neighbour, which
no scope short of full grants, so the function opens for full scope only — a session, a token of
full scope, the CLI: before it loads the site, and whichever side the bridge picked, the handler
answers a read-only token `403 keel.error.token_read_only`, and a token scoped to functions, a mask
such as `hosting.site.*` included, or the principal of a link, on behalf of a customer or not, `403
keel.error.token_scope`, both with the function in `params`, and nothing is written on the
neighbour. How the shell follows the answer is in [08-frontend.md](08-frontend.md).

Inside dns the same abstraction fronts the name server: the `dns-zones` module provides a
provider of its own that applies zones to bind ([10-contracts.md](10-contracts.md)), and
`dns.zone.edit` calls it from `after_commit` ([02-functions.md](02-functions.md)).

Calls to a neighbour, like operations on the host, run outside the transaction: in a `before` hook,
after commit or inside a task, never while the transaction of a call waits
([02-functions.md](02-functions.md)). A failure reported by the neighbour through `dns-peer` maps
to the error code `peer` (`502`) in the caller's envelope. Because errors travel as i18n keys with
field paths, a validation error from the DNS side is shown on the matching field of the hosting
form; M6 is accepted only when a DNS error reaches the hosting form as a key on a field.

## An application to hosting: a published site

A module that runs applications gives one of them a domain through `hosting-web` and never writes a
server block itself. It calls `hosting.site.publish`, `hosting.site.retarget` and
`hosting.site.unpublish` ([05-modules.md](05-modules.md)) through `call.invoke_internal`, in the
transaction that writes its own row and under the principal of the person who asked, whose level,
permissions, token scope, account and limits therefore apply; the functions are `internal`, so the
same person cannot call them. The calling module answers for what the functions cannot see:

- the component of the sites is on. A nested call does not pass the switch of a component
  ([02-functions.md](02-functions.md)), so the module refuses by itself when it is off or missing;
- the address belongs to an application of that account. `hosting-web` knows which networks and ports
  are admitted and not who listens there;
- the token admits `dns.record.create` when a record is asked for with `ip` or `ip6`, since a nested
  call does not look at the scope, and the component `dns` is on;
- an address that was given up is not handed to another application while a server block may still
  name it. After `hosting.site.unpublish`, which answers `{ state: "removing" }` before the block is
  replaced, the port is free when the row of the site is gone, and not before; after
  `hosting.site.retarget` the old port is free when the site is `active` with the new address. The
  processes nginx had before the reload still finish the requests they have begun, so the port goes to
  another application no sooner than 60 seconds after the answer that showed it free.

`origin` ties the site to the application: a call with another `origin` does not find it. One
application may have several domains, each a site of its own.

A zone asked for with `dnsZone` goes through `DnsProvider` as for any site. With `dns-peer` its
pre-check before the transaction is a hook of `hosting.site.create` alone, so what the neighbour
refuses for a published site shows as the DNS error of the site after the commit.

**The record of a published site.** `hosting.site.publish` with `ip`, `ip6` or both adds an A and an
AAAA record for `domain`, not for the aliases, to a zone that is there already. The caller names the
addresses: those of the interfaces are wrong behind NAT, and the root of the zone may lead elsewhere.
Together with `dnsZone`, which asks for a new zone, they are refused:
`hosting.site.error.zone_and_address` on `dnsZone`.

- `holding` answers the longest zone of the site's account that holds the name by whole labels, the
  name of the zone itself included. When any zone around the name belongs to another account there is
  none, and the refusal, `hosting.site.error.no_zone` on `domain`, is the same as for no zone at all,
  except to a caller `holder` answers.
- `add_addresses` looks at the A, AAAA and CNAME records of the name. An address that stands already
  is left alone. Any other address or a CNAME is never overwritten and gives
  `hosting.site.error.record_taken` on `domain` with the `type` of that record; its value is not
  told, since the token may have no mask for `dns.record.list`. An NS record at the name or at a
  parent of it below the root of the zone gives `hosting.site.error.delegated` with the delegated
  name: a record added there would not be served. What is missing is added by `dns.record.create`,
  with its checks, its limit, the serial of the zone and its event. That call locks the zone, and
  the addresses and the delegation are read once more after it, so a record written in between is
  seen too.
- The site and its records commit in one transaction, the records before the certificate is asked
  for, and an error of one leaves neither. The zone is locked after the site, and nothing in `dns`
  reaches for a site. A repeat adds what is missing. Withdrawing the site leaves the records, as it
  leaves a zone.
- `dns-peer` adds no records: both answer `dns_peer.error.elsewhere` on `domain`.

## DNS to DNS: secondary servers

An installation with `dns` enabled, KeelDNS alone or KeelPanel with its own `dns`, may hand its
zones to other installations with `dns`, which serve them as secondary servers, and may serve the
zones of others the same way; one installation may do both. Both roles belong to `dns-zones` on
bind and nothing of `panel` takes part: a panel without `dns` reaches DNS through `dns-peer` above.
The two installations are paired; the link carries the list of zones and the transfer key, and bind
carries the zones by zone transfer signed with TSIG ([RFC 8945](https://www.rfc-editor.org/rfc/rfc8945)).
A secondary that is a node of the same installation stays the cluster's of M8
([../plan.md](../plan.md)). The whole ships as a beta with `peers`. A server whose link is gone loses its key at the next
run of the job `dns.secondary.tick` below.

**The link, not catalog zones.** A catalog zone ([RFC 9432](https://www.rfc-editor.org/rfc/rfc9432))
would let bind add member zones by itself, and nothing on the secondary could refuse a name, tell
which installation a zone came from or show it. The secondary therefore learns the list through its
link, judges every name against what it already serves and writes the zone statements itself; bind
only transfers.

**Pairing.** The primary issues the code and the secondary pairs, so the secondary is the only side
that calls: a secondary behind NAT or without `auth.shell_url` works, and the primary needs no
address of the secondary's Keel.

```
On the primary:   keel ctl dns.secondary.add
                  (peer.pair_code scopes='["dns.secondary.pull"]' level=service onBehalf=false)
On the secondary: keel ctl dns.primary.add url=https://panel.example:8443 code=PAIR-…
```

`dns.secondary.add` without `peer` invokes `peer.pair_code` with exactly that grant, keeps an invite
naming the id of the code, and answers the address of this panel (`auth.shell_url`, or a text saying
to type the address the panel is opened at), the code and the time it is valid until in the
caller's time zone, all three `once`. `dns.primary.add` on the secondary pairs with `peer.create`
and creates the primary for the new link with `dns.primary.create`, and the primary's tick adopts
the link that consumed the code, below. Only a link created by consuming a code of an invite is
adopted: not a link from an ordinary code, not an older link and not the link of a deleted server.
The four steps of before keep working, and an older secondary that runs `peer.create` and
`dns.primary.create` with a code of an invite is adopted as well:

```
On the primary:   keel ctl dns.secondary.pair_code
On the secondary: keel ctl peer.create url=https://panel.example:8443 code=PAIR-…
On the primary:   keel ctl dns.secondary.create peer=<link id>
On the secondary: keel ctl dns.primary.create peer=<link id>
```

`dns.secondary.pair_code { ttl }` invokes `peer.pair_code` with the same grant and answers its
`{ code, expiresAt }`; it keeps no invite, so its link is never adopted. One read at level `service` is the narrowest grant a link has, so none of the
open points about the level of a link in "Threat model and review notes" widens, and the secondary
grants nothing back. Two installations already paired the other way, a panel without `dns` and its
neighbour, pair again, since one link joins two instances and its scopes are fixed at pairing. The
forms list links through two hidden methods `peers` adds to `PeerLinks`: `listed(db)`, every active
link oldest first as `{ id, instance, url, products }` with `url` optional and no token, and
`link(id, db)`, one active link with an address as `PeerLink` with its outbound token opened. The
`peer` field of `dns.secondary.create` is a select over the options function `dns.secondary.peers`
(admin): the active links that offer `dns` and have no server row, the link id as the value and its
address, or its instance id when it has none, as the label that `search` filters.

**On the primary.** `dns_secondary(id, peer_id, nameserver, addresses, key_enc, state, seen_at,
behind, created_at, updated_at)` keeps one secondary server per link (`peer_id` unique): the name it
serves under, which primary zones list in `NS` while the setting `dns.nameservers` is empty, or `''`
for a server without a name, which no zone lists; one to eight IP addresses NOTIFY goes to; the
TSIG secret, 32 bytes from the operating system's generator sealed under the data key; `state`,
`active` or `removing`; and the stamps of its last pull. The key is named `keel-<id in lower case>`
with the algorithm `hmac-sha256`, both fixed by the id and never stored or sent apart from it.

`dns_secondary_invite(id, code_id, expires_at, created_by, created_at, used_by, error)` is a code
`dns.secondary.add` issued and no server took yet: `code_id` is the id of the code in peers, unique,
and neither the code nor its hash is kept; `used_by`, unique, and `error`,
`dns.secondary.error.unresolved`, name the link that consumed the code while no address of it is
known: `used_by` after the first run that found none, `error` after the second in a row. An invite lives while it is pending: the adoption deletes it in the transaction that creates
the server, and so do `dns.secondary.create` and `dns.secondary.add` with `peer` for its link; the
tick prunes an invite unused a day after the code expired, one whose `used_by` link is gone and one
whose link has a server, which also covers an invite a restore brought back.

The tick `dns.secondary.tick` adopts after the settle and the reapply of the zones, so a lookup
never holds back a key or a zone. Outside any transaction it lists the links whose code matches an
invite and offer `dns`, takes at most sixteen of them a run, those without `error` first and then by
the age of the invite, and resolves the host of each link's address, the secondary's
`auth.shell_url` sent at pairing, all sixteen at once: an IP literal stands for itself, a name is
looked up with a 5 s timeout, and the
addresses kept are those the address rule of a server admits, also without link-local addresses
(`169.254.0.0/16`, `fe80::/10`), `0.0.0.0/8` and `240.0.0.0/4`, without repeats and at most eight;
private networks and `100.64.0.0/10` are kept. Addresses an administrator types follow the rule of
a server alone. With addresses it calls the internal admin write
`dns.secondary.adopt { peer, addresses }` as the owner of the job, which is audited and emits
`dns.secondary.created`; in one transaction under the lock `dns.secondary.create` takes, it deletes
the invite of the link's code with `DELETE … RETURNING` and finds the link still listed with that
code and without a server, or does nothing, and inserts the server without a name, so it never
reaches `NS`, with a fresh key, settled after commit. Two ticks or two processes adopt once: the
second waits on the lock and finds no invite, and `peer_id` is unique. A link created in the last
second of its code is adopted, since the match is by the code's id and the invite outlives the
expiry by a day. Without an address, or without an address of the link at all, the first run
records the link in `used_by` alone, so one failed lookup raises nothing; the second in a row adds
`dns.secondary.error.unresolved`, the problem `dns.secondary.unaddressed` names the panel, and
every run tries again until `dns.secondary.add` with `peer` and addresses ends it. A failing step of the tick, `drop_unlinked` or the adoption, does not stop the settle and the
reapply: the run goes on and ends failed with the first error.

| Function | Access | Does |
|---|---|---|
| `dns.secondary.list`, `dns.secondary.get` | admin | the servers with their link's address, their `panel` (the host of the link's address, else the nameserver, else the link's instance id), `seenAt` and `behind`; never the secret. The screen shows `panel`, `addresses`, `state`, `seenAt` and `createdAt`, the default sort. The notes of the list name each pending invite: a code waiting until its expiry, a code a link used, and a link whose address is unknown; the list is invalidated by `dns.secondary.*` and by `peer.created`, so the note of a waiting code turns into the used one by itself |
| `dns.secondary.add { peer?, addresses }` | admin | the main button of the list. Without `peer` it issues a code and keeps an invite, above, and refuses `addresses` (`keel.schema.additionalProperties`); with `peer`, a select over `dns.secondary.peers`, it is `dns.secondary.create` without a name and deletes the invite of the link. `dns.secondary.create`, the adoption and this function each emit `dns.secondary.created` once, from the one insert they share |
| `dns.secondary.adopt { peer, addresses }` | admin, internal | the adoption above; answers `{ server }`, the new id or null |
| `dns.secondary.pair_code { ttl }` | admin | the code of the four steps, above; no button opens it |
| `dns.secondary.peers { search }` | admin | the links a server can be created for, above |
| `dns.secondary.create { peer, nameserver?, addresses }` | admin | refuses a link that is gone or does not offer `dns` (`dns.secondary.error.peer` on `peer`), a link with a server (`dns.secondary.error.exists`), a nameserver failing the `domain` check or equal to `dns.nameserver` or to another server's (`dns.secondary.error.nameserver`); without a nameserver the row stores `''` and the uniqueness check is skipped; empty `addresses` are what the nameserver resolves to at creation, or without a nameserver what the host of the link's address (the secondary's `auth.shell_url`) resolves to, and a name or a host resolving to nothing usable is refused (`dns.secondary.error.unresolved`, on `nameserver` or on `addresses`), a link without an address with `dns.secondary.error.no_address` on `addresses`; an address that is unspecified, loopback, multicast, broadcast or repeated, or a ninth one, is refused on its own index (`dns.secondary.error.address`), and a name that resolves only to such addresses is unresolved |
| `dns.secondary.edit { id, nameserver?, addresses }` | admin | the same checks; without `nameserver` the stored one, a name or `''`, is kept, and empty `addresses` are what the stored name resolves to, or the host of the link for a server without a name. The forms show `peer` and `addresses` only |
| `dns.secondary.rotate { id }` | admin | a new secret under the same name |
| `dns.secondary.delete { ids }` | admin | `removing` in one transaction; the key leaves bind after commit |
| `dns.secondary.pull { digest, behind, records? }` | `service`, a link alone | the read the secondary syncs from and, with `records`, reads one page of a zone's records from, below |

A primary zone's include never names a key or an address: while at least one server is active it
names the one list `keel-secondaries` the index defines, and `allow-transfer { none; }` without the
two notify lines when there is none, which also closes the transfer of every zone to anyone that
bind 9.18 of Debian 12 and Ubuntu 24.04 allows by default and keeps the include readable by a
version without secondary servers:

```
zone "a.org" {
    type primary;
    file "/etc/bind/zones/keel-dns-a.org.zone";
    check-names warn;
    allow-transfer { "keel-secondaries"; };
    notify explicit;
    also-notify { "keel-secondaries"; };
};
```

`check-names warn` lets an address or a mail exchanger stand at a name with an underscore, `my_host A`
or `gc._msdcs A`, which bind refuses in a primary zone by default; a secondary only warns by default,
so its replica needs no such line. An apply writes the include before the zone file, so the records are
checked under the statement of this version.

The index `keel-dns-zones.conf` alone knows the servers, and always defines the list, with no server
too, before any zone:

```
include "/etc/bind/keel/keel-dns-key-01jx….conf";
acl "keel-secondaries" { key "keel-01jx…"; };
primaries "keel-secondaries" { 198.51.100.7 key "keel-01jx…"; };
include "/etc/bind/keel/keel-dns-a.org.conf";
```

Without a server the two lines read `acl "keel-secondaries" { none; };` and
`primaries "keel-secondaries" { };`.

**Name servers of the zones.** Three admin settings at the root account, written by the form
`dns.settings.edit` (the Settings button of the Zones list) through `settings.set` and read by
`dns.settings.get`, decide the `NS` and `SOA` of every primary zone:

| Setting | Value | Empty means |
|---|---|---|
| `dns.nameservers` | zero to eight different lower-case domain names, none `localhost` or under it | `dns.nameserver` of the configuration, then the nameservers of the active servers by creation, a server without a name adding none |
| `dns.hostmaster` | `""` or an e-mail `local@domain`, the local part `[a-z0-9_+-]` in dot-separated pieces of at most 63 octets | `dns.hostmaster` of the configuration, already in `RNAME` form |
| `dns.soa_name` | `""` or a lower-case domain name | the first of `dns.nameservers`, or `dns.nameserver` while that list is empty |

A set list is exactly the `NS` of every zone in its order, and no server name is added, so a secondary
cannot put itself into `NS`. The e-mail becomes `RNAME` with every dot of the local part written `\.`
(`first.last@globalart.dev` → `first\.last.globalart.dev`), so nothing but letters, digits, `_`, `+`,
`-` and dots reaches `bind/zone.j2` from the form. The schema of every setting repeats the check for
`settings.set`, and the render checks every stored name again and skips one that fails; a list left
empty by that counts as empty. The form requires one to eight names
(`dns.settings.error.nameservers` on `nameservers[i]`); `hostmaster` and `soaName` are optional, a
field left out keeping what is stored and an empty one resetting it, and otherwise an address
(`dns.settings.error.hostmaster`) and a name (`dns.settings.error.soa_name`); returning to
the configuration is `settings.set dns.nameservers []`. `dns.settings.get` answers the values in
effect rather than the stored ones, what the zones carry: the list in `NS`
without `localhost` and anything the form refuses, the configured `RNAME` turned back into an e-mail
when it turns back into the same `RNAME`, and `soaName` as stored; saving that unchanged reapplies no
zone. The form does not load it yet, since a form reads its values only by a key and this one has
none, so it opens empty. It adds `warnings`, one per name that lies inside a zone of this server without an `A` or
`AAAA` record at that name, asking for one and for glue records at the registrar; a warning never
refuses. A hidden primary is a list without this server's name and `dns.soa_name` naming it.
`bind/key.conf.j2` renders `key "keel-…" { algorithm hmac-sha256; secret "…"; };` into
`keel-dns-key-<id>.conf` of the root `named` with mode `0640`, owner `root` and group `bind`; a
zone's include cannot share that name, since a zone name has a dot and an id has none.

**Settling the servers.** One operation under the lock every render of bind takes: it renders the key
file of every active server, then the index with the active servers alone, then for every server in
`removing` removes its key file and deletes its row. It waits for no zone, since no zone names a key.
It runs after the commit of `create`, `edit`, `rotate` and `delete`, at the start of every run of the
job below, and before every apply of a zone, so the index on disk defines the list before any include
names it and holds every served zone before the files of one of them change; an index that is as it
was costs neither a check nor a reload. A settle that fails, a refused check or the host unreachable, leaves the previous
files in place and the next run repeats it. A server taken out of the index stops transferring at the
reload that follows, so a deletion and a server whose link is gone, which the job treats as deleted,
need no fresh secret: both only set `removing` in their transaction, and the pull refuses the server
at once. A rotation renders the new secret after commit and the secondary takes it with the answer to
its waiting question, a second or two later, or at its next sync, within a minute; transfers in
between fail and are retried while both servers keep answering.

**A zone the check refuses.** `named-checkconf -z` reads every zone of the server, so one refused zone
refuses the whole list, and no zone may carry the error of another. The check prints
`_default/<zone>/IN: <reason>` for each zone it could not load and for no other; only such a line, and
never a warning, blames a zone. When a settle or an apply fails on a served zone that is not the one
being applied, the files of that zone are written again from the database, which mends a damaged
file. If the check refuses them too, the zone leaves the index with its own error and history line and
the rest is published; an `active` zone becomes `pending`, so the job tries it again, and the apply
after its records are mended puts it back. A zone `named` still answers for is never taken out, and
neither is any zone while `named` gives no answer: the apply then waits as any failure that is not its
own does. A refusal that names no zone, such as a second definition of a zone in the configuration of
the administrator, takes nothing out either.

A `CNAME` stands alone at its name and never at the zone itself, since one that does not keeps the
whole zone from loading: `dns.record.create`, `dns.record.edit` and the records of a template answer
`dns.record.error.cname_beside` or `dns.record.error.cname_apex` on the name, a zone created from a
template stored before this rule answers `dns.zone.error.template`, and the import reports the record
and carries the rest. Records of an earlier release stay as they are, and the error of their zone
starts with each such name, since the output of the check is cut at 4 KiB and the line that names the
record may lie past it.

**Existing zones and the reapply.** `dns_zone.transfer_digest` holds the SHA-256 over the text of
the two built-in templates `bind/zone.j2` and `bind/zone.conf.j2`, the `RNAME` in effect,
`dns.zones_dir`, the nameservers in effect in their order, and the line `soa <MNAME>` only when the
`MNAME` differs from the first nameserver, as the zone was last applied; with none of the three
settings set every line is what it was before them. A changed setting, and a version that changes the
text of either template, reapplies every active zone through the job below, and `dns_zone.transfer_serial` the serial that apply wrote; a
zone is stale when its digest differs from the current one or its `transfer_serial` from its `serial`.
Keys and addresses are not part of it. Whether the include names the list is the line
`transfers open` or `transfers closed`, written only when it differs from what the nameservers imply
(open exactly when there is more than one), which is never the case while every server has a name and
no setting is set; so a rotation, an edit of the addresses and a key never reapply a zone, and a
server added, removed or given another nameserver does, a server without a name or under a set list
too when it is the first or the last active one. The job `dns.secondary.tick`, every minute, settles
the servers and then takes the zones that are not suspended and are either `pending` with
`updated_at` older than two minutes, an apply that a crash or a failed after-commit left behind, or
`active` and stale, ordered by `updated_at` and then by name. It applies a pending zone as it stands,
without a new serial, and gives a stale one the next serial and the state `pending` and applies it as
an edit does, until 50 seconds have passed; cron skips a run that would overlap. A failure whose output
names the zone puts it in `error` with its history line and problem, as an edit does, and the run goes
on and ends failed. A failure that names no zone, a key file or the index refused or the host
unreachable, `named` stopped, says nothing about the zone: it stays `pending` with a fresh
`updated_at`, without history or problem, and the run stops at once and ends failed, so the next run
starts with other zones and comes back to this one after two minutes. The apply after a create or an
edit judges a failure the same way, so a zone saved while the host was unreachable waits for the job
instead of standing in `error`. The job writes the history line `applied` when the serial
it applied is not one it raised itself, an edit having landed between the two or a pending zone taken
as it stood. A zone created before the update has no digest, so the first runs reapply every zone once
and close its transfers; a server added or removed reaches every zone within as many runs as that
takes, and a zone in `error` or suspended takes it at its next successful apply, naming the list in
the meantime, which stays defined. The price is plain: the first run makes two checks and two reloads
per zone, and a check reads every zone, so on thousands of zones the closing takes hours. A
`bind/zone.conf.j2` an operator overrides without `allow-transfer` stays open.

**Restore and rollback.** The settle renders every key file again, which costs neither a check nor a
reload while it is unchanged, and restores one after a backup is restored. A backup older than a
server leaves includes naming the list and a key file whose row is gone: the index still defines the
list, now empty, so every zone applies and the reapply closes it, and the key file, which the index no
longer includes, is harmless and left where it is. Before rolling back to a version without secondary
servers, delete them and let the job reapply the zones: the older index does not define the list, so
an include still naming it, of a zone in `error` too, would fail its check. A version before the name
server settings refuses a server row whose nameserver is `''` and ignores the three settings: before
rolling back to it, give every server without a name one through `dns.secondary.edit` or delete it.

**The pull.** `dns.secondary.pull { digest, behind }` is a read that answers a call whose `via` is a
link, as itself and not on behalf of anyone (`403 dns.secondary.error.link`), and whose link has a
server in `active` (`404 dns.secondary.error.unknown`), or, without one, whose link waits for the
adoption, its code matching an invite (`409 dns.secondary.error.pending`, which stamps nothing):

```
→ { "digest": "9f2c…",
    "key": { "name": "keel-01jx…", "algorithm": "hmac-sha256", "secret": "…" },
    "zones": [ { "name": "a.org", "serial": 2026122201 }, { "name": "b.org", "serial": null } ] }
```

`zones` names every primary zone of the installation, of every account, that is served, or has been
published once, and is not suspended, with the serial bind serves when the zone is `active` and
`null` while it is pending or failed; a restore forgets whether a zone is served but not that it was
published, so a secondary keeps its copies until the next tick publishes the zones again. Replicas
are never listed, so a zone never travels on to a third installation and two installations that
copy each other copy only their own. The server row is the grant: the account scope of the link's
level does not bound the list. `digest` is the SHA-256 over the key name, the
SHA-256 of the secret and the sorted lines, and when the caller sends the digest it holds the answer
is `{ digest }` alone; `secret` is a `once` field. More than 10 000 zones answer
`409 dns.secondary.error.too_many`, which keeps the answer under the 8 MiB `keel-client` reads
before it parses (10 000 names of 253 characters come to less than 3 MiB).
Every pull that is answered, with `{ digest }` alone too, makes one write, the bookkeeping of its own
row: `seen_at`, now, and `behind`, the names the secondary reports behind, in one statement on its
connection outside any transaction, with no event and no audit record, since a heartbeat a few times
a minute is not a change of the configuration. `behind` comes from another installation: the schema
takes at most 100 names passing the `domain` check, and the handler, before it reads or writes
anything, refuses more than 100 or a name that is not in lower case as a validation error on
`behind` or `behind[i]` (`dns.secondary.error.behind`); a refused pull stamps nothing.

Every answer carries `panel` too, `{ digest }` alone included, so the name reaches an existing pair
without a new digest: the host of the primary's own `auth.shell_url` (`keel-panel.globalart.hu`), in
lower case, a domain or an IP literal of at most 253 characters, and no `panel` while the setting is
unset or holds no such host. It is a name to show and nothing else: no one follows it.

**The question that waits.** The primary cannot push, since the secondary may stand behind NAT, so the
secondary holds a question open. With `wait`, 1 to 25 seconds (`422`), and the digest it holds, the
pull answers `{ digest }` not at once but as soon as the digest changes, with the whole list, or after
`wait` seconds; with another digest, or with none, it answers at once, and `wait` beside `records`
means nothing. What answers it is a wake-up in the process, given after the commit of everything the
list or the key is read from: a zone published, whatever the outcome (a creation, an edit, a change of
records, a resumed account, a reapply), zones removed, zones of an account suspended, a server created,
edited, rotated or removed, and every settle of the tick. The state of the wake-up is taken before the
digest is read, so a change in between is not lost; a wake-up nothing gives, a row changed by hand,
costs waiting until `wait` ends, since the list is read once more then. After a wake-up the pull
gathers for 300 ms and reads once, so an import of a thousand zones is not a thousand answers. An
edited zone answers once, when it is published again, and not at its commit, when its serial is still
unknown.

While it waits the pull holds no connection of the pool, no transaction, no secret and no list, only
the digest and the panel it will answer with. One question of a link waits at a time: a newer one
answers the older with the unchanged digest at once, so the questions waiting are never more than the
links. A question whose server was removed or whose link is gone when it is woken, or when its time
ends, answers `404 dns.secondary.error.unknown` and no key. `seen_at` is written when the question
comes and when it is answered, `behind` only when it comes, so a question does not undo what a later
pull reported; one released by a newer question or by the stop of the module writes nothing more.

With `records { zone, page, pageSize }` the pull reads one page of the records of one zone and does
nothing else: no stamp, no digest, no key and no list; no table of `dns` changes, and the link's
`last_seen_at` is updated as on any call of a link, so a page asked from a screen leaves the
bookkeeping of the sync as it was.

```
→ { "records": { "zone": "a.org", "serial": 2026122401, "total": 8,
                 "data": [ { "name": "@", "type": "SOA", "ttl": 3600,
                             "value": "ns1.example.net. hostmaster.example.net. 2026122401 3600 600 1209600 3600" },
                           { "name": "@", "type": "NS", "ttl": 3600, "value": "ns1.example.net." },
                           { "name": "www", "type": "A", "ttl": 3600, "value": "192.0.2.1" } ] },
    "panel": "keel-panel.globalart.hu" }
```

`data` is what the zone file renders, line by line and in its order: the `SOA` of the zone with the
MNAME and RNAME of the name server settings and the five numbers of the zone, the `NS` of
`Transfers::nameservers()`, both at the apex `@` with the zone's `minimum` as TTL, then the records
as the zone file writes them, ordered by name, type, creation and id, so pages neither lose nor
repeat a row; `total` counts all of them and a page past the end is empty. `serial` is the one of the
list, the zone's while it is `active` and `null` otherwise. `page` is 1 or more and
`pageSize` 1 to 200 (`422`). The zone is found as the list names it: a primary zone, served or
published once, not suspended, by its name exactly as sent; any other name, a zone deleted,
suspended, still unpublished, of another case or not a domain at all, answers the same
`404 dns.secondary.error.zone`, so the answer tells nothing the list does not. The grant is the one
of the list, the link with a server in `active` (`404 dns.secondary.error.unknown`): the same token
already receives the key that transfers every listed zone, so the page reveals nothing new.

**On the secondary.** `dns_primary(id, label, peer_id, addresses, key_name, key_algorithm, key_enc,
digest, synced_at, failed_at, error, error_params, created_at, updated_at, panel)` is a server this
installation copies from. `panel` is the name the primary sent, written by `dns.primary.apply` when
it differs and cleared when an answer comes without one; a `panel` that fails the rule above is
taken as none and does not refuse the answer, so its key and zones still apply. The shown name of a primary, in the source
of the list of zones, in the explanations of a received zone and in problems, is `panel`, else
`label`, so an older primary and a manual one show their `label`. A
linked primary has `peer_id`, unique, and takes its key from the pull; a manual primary, a primary
server that is not Keel, has no `peer_id` and the key an administrator entered, or none. `addresses`
are where bind transfers from, one to eight IP addresses under the address rule of a secondary
(`dns.primary.error.address`): for a linked primary, when left empty,
what the host of the link's address resolves to at creation, and a separate address when that host
is a reverse proxy or the two servers talk over a private network.
`dns_replica(id, primary_id, name, serial, loaded, behind_since, state, error, created_at,
updated_at)` is one zone served as secondary, `name` unique, `serial` the primary's as last pulled,
`loaded` what the local bind serves, `state` among `pending`, `active`, `held` and `error`; it goes
with its primary. A replica belongs to the operator: it has no account, its lists are the
administrators', and the rules of zones count a replica that is not held as a zone of the root
account, so `dns.zone.create`,
`dns.zone.check` and `dns.zone.claim` refuse a name equal to a replica (`dns.zone.error.exists`) and,
below administrator level, a name inside one (`dns.zone.error.inside_foreign_zone`); the creation of
a zone, the creation of a replica and the sync take a transaction lock on every name they write and
on each of its parent names, a `pg_advisory_xact_lock` on one of 1024 buckets of the name's hash so
that an answer of 10 000 names stays inside the lock table, all of them once per transaction in one
statement in the order of the buckets and before the first write, so none races another and a zone
inside a copy and the copy itself cannot pass each other. A replica
has no records, no template and no edit, and the `dns.zones` limit does not count it.

| Function | Access | Does |
|---|---|---|
| `dns.primary.list`, `dns.primary.get` | admin | the servers with their replica counts, `syncedAt` and `error`; never the secret. A linked primary that never synced and has no error shows `dns.primary.error.pending` |
| `dns.primary.add { url?, code?, peer?, addresses }` | admin | the main button of the list, a read like `peer.create` that refuses a read-only token itself before it calls. With `url` and `code`, a `secret` field, it calls `peer.create` and then `dns.primary.create` for the new link through `Caller` as the caller; an already linked panel is refused on `code` (`dns.primary.error.paired`), and a pairing that passed with a creation that did not answers `409 dns.primary.error.partly` with the link's `url` and the reason, the link committed and offered under `peer`. With `peer`, a select over `dns.primary.peers` that hides `url` and `code`, it is `dns.primary.create`; `url` or `code` beside it are refused (`keel.schema.additionalProperties`), and without `peer` both are required (`keel.schema.required`) |
| `dns.primary.create { peer, label, addresses, key }` | admin | the API, the import and the CLI, with no button in the list, since the zones of a manual primary are not added on its screens: a linked primary from an active link offering `dns` (`dns.primary.error.peer`), one per link (`dns.primary.error.exists`); or a manual one from `addresses` and `label`, with an optional `key { name, algorithm, secret }`: a name of one label or more of lower-case letters, digits, `-` and `_` with dots between them, at most 63 characters a label and 253 in all, unused by another primary (`dns.primary.error.key_name`), `hmac-sha256` or `hmac-sha512`, a `secret` field of base64 for 16 to 64 bytes |
| `dns.primary.edit { id, label, addresses, key }` | admin | the same checks under the lock of the row alone; `key` for a manual primary alone |
| `dns.primary.delete { ids }` | admin | remove with the replicas |
| `dns.primary.sync { id }` | admin | sync now: a read that calls the primary outside any transaction and writes through `dns.primary.apply`, so it refuses a read-only token itself before the call (`403 keel.error.token_read_only`) |
| `dns.primary.peers` | admin | the options of `peer` in the creation: the active links offering `dns` without a primary |
| `dns.primary.options` | admin | the options of `primary` in the creation of a replica: the manual primaries by label |
| `dns.replica.list`, `dns.replica.get` | admin | name, primary, `serial`, `loaded`, state, error; the list has no actions, because the zones of a linked primary come by themselves, and a replica of a manual primary is created and deleted through the API or the CLI |
| `dns.replica.records { scope: { id } }` | admin | one page of the records of a received zone, read from its primary, below; no search, sort or filter (`422 keel.error.list.not_filterable`, `not_sortable`), since the order is the primary's; an id that is not a replica answers `404 keel.error.not_found` |
| `dns.replica.create { primary, name }`, `dns.replica.delete { ids }` | admin | for a manual primary alone (`409 dns.replica.error.linked`); a name equal to or inside a zone or a served replica of another primary is refused on `name` (`dns.replica.error.taken`, `dns.replica.error.inside`) rather than held |

**The zones of the server in one list.** `dns.zone.browse` (user) lists the own
zones and the received replicas through the view `dns_zone_listing`, a `UNION ALL` of `dns_zone`
(`kind = 'zone'`, with its `account_id`) and `dns_replica` (`kind = 'replica'`, `account_id` and
`primary_id` as they are, the first null), so search, filters, sort and pages of the list are those of one
entity. The view is read-only, carries no secret and is rebuilt by the migration, so a backup, which
dumps tables alone, and a restore leave it as it is. Replicas show to an administrator alone, guarded
twice: the account filter never matches a null account, and a scope below `All` adds `kind = 'zone'`.
The order ends in the id, so rows of one name keep their place from page to page. A row is
`{ id, name, received, state, source, accountId, serial, error, updatedAt }`; `source` is the shown
name of the primary for a replica and "This server" otherwise. The zone functions keep their ownership guard
over `dns_zone` and answer `404` to the id of a replica, and `dns.zone.list` answers the zones alone
as before. The zones widget and the series `dns.zones.total` count zones and replicas for an
administrator; the series per account count zones.

**A zone changes its account.** `dns.zone.move { ids, account }` hands up to 500 zones to another
account and answers `{ moved }`, in one transaction that moves all of them or none. It takes the
level reseller and `dns.zone.manage`; the zones and the new account both lie in the scope of the
caller, and an account under deletion is refused. The button "Change account" of the zone list opens
its form with the selected zones in `ids`, and a parameter that takes `$selected` is not the key of
its form, so the function is declared `unowned` and checks the owners itself, before it takes a lock
and again under the locks: one zone outside the scope refuses the batch with the `not_found` of a
zone that does not exist. It takes the lock per account of the old accounts and the new one in the
order of their ids, then the rows of the zones in the order of theirs, and answers `409
dns.zone.error.changed` when a zone changed hands before it held them; the deletion of an account
takes the same lock before it drops the zones. Since a zone can change hands, `dns.zone.edit` and
`dns.zone.delete` hold the rows the same way and check the owners under the lock, a delete taking
the whole batch or nothing, and the stream `dns.zone.log` asks for the owner with every read of new
lines and ends once the zone is outside the scope of its reader. A zone already on the account is
passed over and not counted. The limit `dns.zones` of the new account must hold the whole batch, and
below administrator level a zone inside another zone, or inside a replica, is refused as on creation
unless that zone belongs to the new account or to a non-root ancestor of it, a parent left on the
old account being refused like one of a third; the zones moved with it count as the new account's.
Both refusals stand on `account`. The records go with their zone, through the trait `ZoneHandover`
that `dns-records` implements. A zone takes the switch of the new account: it leaves the name server
under one whose zones are off, and is marked `pending` and applied again under one whose zones are
on; a zone whose switch stays the same is not applied again, its files naming no account. A template
the new account does not see is forgotten, and the serial stays. `dns.zone.moved` is emitted once
about the old account and once about the new one, naming neither in its data, and an open problem of
the zone passes to the new account at the next poll ([05-modules.md](05-modules.md)).

**The sync.** The job `dns.primary.sync`, every minute, calls the pull of every linked primary with
its digest and the names behind, outside any transaction, through `PeerLinks::link` and
`keel-client`, and writes what changed through the internal write `dns.primary.apply`, so the change
is audited and emits `dns.replica.*`. The list of zones is a secret parameter of the write, so the
audit keeps `***` for it and the number of zones in `count` of its own, not up to 3 MiB at every
edit on the primary. The write carries the digest its answer was asked with, or none, and does
nothing when the row holds another one by now, so of two answers fetched under one digest, by the
job and a `dns.primary.sync` at once, the later is dropped and the next run asks again. A
`key_name` or `peer_id` another primary took in between fails the write, as the creation and the edit,
with the module's own error on its field, `dns.primary.error.key_name` or `dns.primary.error.exists`,
which the row keeps in `error`. An answer is taken whole or not at all: every name must pass
the `domain` check in lower case, the key name must match `^keel-[0-9a-z]{26}$`, the algorithm must
be `hmac-sha256` and the secret base64 of exactly 32 bytes, or the answer is refused with
`dns.primary.error.answer` naming the value and nothing changes. A pull answering
`dns.secondary.error.pending` is kept as `dns.primary.error.pending`, and `unknown` to a primary that
never synced as `dns.primary.error.not_added`, so a primary waiting for the adoption, or an older
primary where the server still has to be created under Existing connection, says so. A new name becomes a replica
`pending`, or `held` with `dns.replica.error.taken` when a zone or a replica of another primary has
that name, or `dns.replica.error.inside` when the name lies inside one; a held replica is judged again
at every sync and served once the other is gone, so of two primaries naming one zone the first keeps
it. A name gone from the answer, deleted, suspended or of an account gone on the primary, loses its
replica: the primary is the authority on its list, and an answer with fewer zones, even with none, is
followed.

**The change at once.** Beside the job a worker of the module keeps one question open per linked
primary: the pull with `wait` 20 and a client timeout of 30 seconds, whose answer takes the same way
through `dns.primary.apply` and is followed by the same render of the replicas, so a zone created or
removed on the primary reaches the configuration of the secondary in one to three seconds. The job
stays what it was, the safety net that measures the copies, retries and records why a primary fails:
the worker stamps `synced_at` and never a failure. The two at once are harmless, the write carrying
the digest its answer was asked with. Between two questions passes at least a second; after a failure
5 seconds, doubling to a minute, with up to a fifth more at random. Every five seconds the worker
compares its questions with the linked primaries, so a primary linked or deleted and a link gone
start and end a question without a restart; the stop of the module ends them all.

A primary that stops releases the questions it holds when its modules stop, which is after its
listener has drained. Until then a waiting question counts as an open request, so the stop of a
primary with a linked secondary may take up to the 5 seconds the listener gives open requests, after
which the connection is cut and the secondary asks again as after any failure. This is accepted: the
drain of the listener is not told to modules.

**The records of a received zone.** `dns.replica.records` reads one page from the primary of the
replica: a read on the pool, outside any transaction, through `PeerLinks::link` and `keel-client`
with the 10 s and the one attempt of the sync, its answer cut at 4 MiB before it is parsed (200 rows
of a 255-character name and a 4096-character value at four bytes a character come to 3.5 MB). It sends the primary's
current `digest` and the same `behind` the sync would, with `records { zone, page, pageSize }` of
the list's own page. The answer is untrusted and taken whole or not at all: `zone` must be the one
asked, `serial` a `u32` or `null`, `total` at most 1 000 000, `data` at most `pageSize` rows and no more than
`total`, every `name` at most 255 and `value` at most 4096 characters of printable ASCII,
`type` matching `^[A-Z][A-Z0-9]{0,9}$`, `ttl` a `u32`; anything else refuses the page with
`502 dns.replica.error.records` naming the field and never its value. The rows are shown as text
only, and the `panel` of this answer is not read: the name changes through the sync alone. A manual
primary answers an empty page; so does an answer without `records`, which is an older Keel, and so
does a primary that refuses, does not answer or sends records out of contract: the page is empty and
its `notes` give the reason of the sync, `dns.primary.error.refused` with the key it sent or
`dns.primary.error.unreachable` with the reason, never the token. A link that is gone still answers
`409 dns.primary.error.peer`. The rows are shaped for the screen on the receiving side, the pull
keeps its format: a row is `{ host, type, value, ttl }`, `host` is the name of the zone where the
primary says `@`, and the final dot of the value of `NS`, `CNAME`, `MX`, `SRV` and `PTR` records and of
the two names of an `SOA` goes, a lone `.` staying. The texts of the page, where the zone comes from, the serial on the
primary and here, the last change and why no row shows, are written by `notes` and `heading` of
`replica.rs` and reach the screen with `Page.notes` and `Page.heading`.

**Versions in a pair.** Every new field is optional both ways. An older primary ignores `wait` and
answers `{ digest }` at once: after three such answers in a row, each in less than half of the wait,
the worker leaves that primary to the job for ten minutes and then tries again. A primary that
refuses the member `wait` is left to the job for an hour. An older secondary sends no `wait` and is answered at once. An older primary ignores `records` and
answers the pull as before; since the call carries the digest and `behind` of the sync, it answers
`{ digest }` and stamps what it already had, and the missing `records` reads "an older Keel". An older
primary sends no `panel`, so its primaries show their `label`. An older secondary never asks for
`records` and ignores `panel`. Before rolling the secondary back to a version without the column, the
migration's down drops `dns_primary.panel`; nothing else depends on it.

Every run then renders `bind/replicas.conf.j2` into `keel-dns-primary-<id>.conf` of `named`, mode
`0640`, owner `root`, group `bind`: the key and one statement per replica that is not held, in name
order, the file included from the index after the keys.

```
key "keel-01jx…" { algorithm hmac-sha256; secret "…"; };
zone "a.org" {
    type secondary;
    file "/var/cache/bind/keel-dns-01jy….db";
    primaries { 203.0.113.5 key "keel-01jx…"; };
    allow-notify { key "keel-01jx…"; };
    allow-transfer { none; };
    notify no;
};
```

The run renders the file of every primary with a replica that is not held before the index, so a
restored row never leaves the index naming a missing file; the index includes a file once one of its
replicas has passed a check while included, a new file being tried with an index naming it first;
the index stops naming a file before the file of a primary that is gone or has no such replica is
removed. One file per primary makes a first sync of a thousand zones one check and one reload. A check that
fails rolls the file back, so the replicas served stay served, and the lines of the check about the
file or its replicas, never the lines of a zone that loaded, reach the primary's `error` and turn its
pending replicas to `error`; a refusal naming none of them stops the run. What an `error` of a
primary, a replica or a zone keeps of an output is at most 4 KiB, cut at a character, and when the
lines would run past that the lines naming the primary's own file come first.
A file that turns bad later,
after an upgrade of bind for one, fails every check while the index includes it: when a refusal names
the file or a replica of a primary the index includes, that primary is refused, its replicas that are
not held turn to `error`, the index is written without its file and what was being applied is tried
again, the zone that was being published or the run of the job. The publication of a local zone
does so only when the refusal names nothing of the zone itself. The file of a refused primary is
tried again at every run as a new one is, with an index naming it first, and served again once the
check passes. A block left open at the end of a file is reported by bind at the include that
follows, so the refusal names the next file and refuses its primary instead; Keel writes its files
atomically, so this happens only after an edit by hand. The file bind keeps a replica in is named
after the replica's id
under `dns.replica_dir`, `/var/cache/bind` by default, where named may write on Debian; a zone that
comes back from another primary therefore never inherits an older copy with a higher serial. Keel
never reads or removes that file, and the copy of a removed replica stays behind.

A transport failure, a refusal and an answer out of contract keep every replica served and set
`failed_at`, `error`, the key of the error, and `error_params`, its parameters, such as `url`,
`status`, `reason`, `key`, `field` and `value`, which never hold the token of the link or a transfer
key and which neither `list` nor `get` answers; bind keeps a zone until the expire of its `SOA`.
That holds for
`dns.secondary.error.unknown` too, the primary's administrator having removed the server: the
replicas, the file, the key and the digest stay, `dns.primary.failed` is raised at once, and an
administrator ends the copy by deleting the primary or the link here. A primary restored from a
backup older than the server answers `unknown` as well, and the copies are what a secondary exists
for. A link deleted on the secondary removes its primary with its replicas at the next run. Suspending a zone on the primary removes its replica, as the primary stops serving it
too.

**Addresses and NAT.** Transfers are admitted by key and never by address, so the primary's named
does not care which address a secondary behind NAT comes from, and `allow-notify` admits a NOTIFY
signed by the key from any source. The primary notifies `dns_secondary.addresses`, the secondary's
public address, and the secondary transfers from `dns_primary.addresses`; both are set apart from the
names in the link when the HTTPS address and the DNS address differ.

**Health.** Every run of `dns.primary.sync` asks the local bind for the `SOA` of every replica in
`active` over UDP at `dns.query_address`, `127.0.0.1:53` by default, sixteen at a time, each query
from a fresh ephemeral socket with a random id from the operating system's generator, recursion not
desired, and one second to be answered, starting at a random place of the list and going round
it; no query starts later than 20 seconds after the asking began. The binary carries no DNS
library, so the reader is a parser
of one answer, bounded and covered by a property test. A datagram with another id or one that is not
a response is skipped until the second is over; the first response with the id is the answer, and it
gives a serial only when its opcode, `TC` and response code are zero, `AA` is set, its question is
exactly the one asked (the name without regard to case, type `SOA`, class `IN`) and its first answer
record is the `SOA` of that name with data of two names and five numbers ending where its length
says. A name follows compression pointers only backwards, at most 127 of them, and is at most 255
octets long; nothing is read past a datagram of at most 4096 octets. `loaded` is that serial, or null
after any other outcome: `SERVFAIL`, `REFUSED`, an answer that is not authoritative, silence, a
refused port or a socket that could not be opened. Sixteen queries in a row without any answer stop
the asking as well. A replica left behind by either stop was not asked, which is not the same as
unanswered: its `loaded` and `behind_since` stay as they were, and the random start lets the next
run reach another part of the list. Only a run in which no query got any answer takes bind as
stopped and gives every replica in `active`, asked or not, a null `loaded`. So a stopped bind costs
about a second of the run, and a bind that answers some queries and not others at most the 20
seconds and the last second of the queries still waiting. A stored replica whose name or serial
does not parse is skipped, the others are written, and the run ends failed with the first such
error. A replica is
behind while `loaded` is null or, `serial` being known, before it in serial arithmetic
([RFC 1982](https://www.rfc-editor.org/rfc/rfc1982)), the undefined distance of 2^31 counting as
behind; a loaded copy whose `serial` is unknown, of a manual primary or of a zone pending on the
primary, is not behind. `behind_since` keeps the moment a replica fell behind and is cleared when it
catches up; a replica not in `active` has `loaded` and `behind_since` null. The run writes them in
at most two statements, one over asked replicas whose `loaded` or behind changed, guarded by the
`serial` it compared against, and one clearing the replicas that are not in `active`; neither moves
`updated_at` nor emits an event, since `loaded` follows every edit on the primary, so the list shows
a new `loaded` when it is next read, which a `dns.replica.*` event such as a new serial triggers.
The next pull of a linked primary carries the names of its replicas behind for 15 minutes or longer,
the oldest first and at most 100, so a zone edited a minute ago raises nothing on the primary.
All problems are about the root account, and
there is one per server rather than one per zone, so a stopped bind on a secondary of a thousand
zones raises one warning:

| Problem | Severity | Raised while |
|---|---|---|
| `dns.replica.behind` | warning | replicas of the primary have been behind for 15 minutes; `label`, `count` and the first five names by name |
| `dns.replica.conflict` | warning | replicas of the primary are held; `label`, `count` and the first five names by name |
| `dns.primary.failed` | critical | the last sync failed and the last success, or the creation when there was none, is older than 10 minutes; at once when the primary removed the server after a sync or the check refused the file, while `pending` and `not_added` wait the 10 minutes; `label`, `error` and the parameters of the error from `error_params` |
| `dns.secondary.unseen` | warning | an active server has not pulled for 10 minutes since its last pull or its creation; `nameserver`, which carries the server's panel |
| `dns.secondary.behind` | warning | the last pull of an active server reported names behind; `nameserver`, the server's panel, `count` as a string, `100+` when the pull reported the 100 it may, and the first five names by name |
| `dns.secondary.unaddressed` | warning | a link used the code of an invite and no address of it is known; `panel`, the host of the link's address or its instance id |

A sync that succeeds after one that failed clears `error` and `error_params`, so an `error` without
`failed_at` is the check's.

The menu group `dns` reads as one section: the section `dns/zones` is the area "DNS" of the menu
(icon `network`), whose entries are `dns/zones/list`, which
opens `dns.zone.browse`, `dns/zones/templates`, `dns/zones/secondary` (`dns.secondary.list`),
`dns/zones/report` and `dns/zones/nameservers`, the form `dns.settings.edit` under the label
"Name servers". A user and a reseller see Zones, Templates and Report. The Zones list carries the
buttons Settings (`dns.settings.edit`), Secondary servers (`dns.secondary.list`) and Primary servers
(`dns.primary.list`) above the table, each opening its screen as a child with a back arrow, and the
projection drops the ones the caller cannot call, so a user and a reseller see none. `dns.replica.list` and `dns.replica.get` stay as API without a menu
node; the received zones are rows of the Zones list.

**The Zones and records screens.** The list is full width, without a detail panel. The name of an own
zone links to `dns.record.list` with the scope `zone_id` and `nameservers = "1"`; the name of a
received zone links to `dns.replica.records` with its `id`, and a received row is fixed: no checkbox,
no row actions. `dns.zone.list` carries the same layout, so a deep link looks like the menu screen,
with `suspended` and `error` columns left in. The records page answers a `heading` ("DNS records:
{zone}") whenever its scope names a zone the caller may see, and its `type` column is a tag with one
hue per type (A 1, CNAME 2, NS 3, MX 4, SOA 5, TXT 6, SRV 7, CAA 8, AAAA 9, one constant of the
`dns` crate). Its columns are name, TTL, type, value and additional information; the last one shows
`details`, a text the server writes in the caller's language: the priority of an `MX`, the priority,
weight and port of an `SRV`, and no field for any other stored record. The numbers stay fields of
the row in the API. The records of a received zone keep the same order: host, TTL, type and value.
With `nameservers = "1"`, on the first page and without a search or a filter, it
puts one fixed row first for every name of `Zones::nameservers()`: `type` `NS`, the name of the zone,
the `minimum` of the zone as TTL, id `ns:<i>`, `fixed` true and `details` "from Settings". The
fixed rows and the stored records are one list: the total is their sum, a page holds at most
`pageSize` rows of it whatever the page, and no record is lost or shown twice. Under that scope the
name `@` of a record shows as the name of the zone; the record keeps `@` in the API and in its form.
The Zones list orders its columns name, account, state, source, serial and update. A call without that scope returns the stored records alone, with `fixed` false on each,
so the API keeps its rows. The caller's reach over the zone is checked through the module trait
`ZoneHeads`, so a zone of another account gives neither a heading nor an `NS` row. An empty Zones
list of an administrator with a linked primary says in `notes` when the link was last checked, or that
the last check failed, and that zones created there appear within a minute. The zones widget notes
"received from other servers: {count}" when an administrator has received zones.

**Threats.** A server that is not a registered secondary gets no zone: a transfer needs a key that
only the link of a server row received, the pull needs that link, its scope and the row, and every
other zone says `allow-transfer { none; }`, replicas included, so a secondary is no open source of
transfers either. A primary that names a zone it should not is bounded by the `domain` check, by the
hold of a name equal to or inside a zone of another source, by replicas never travelling on and by
the 10 000 names of an answer; what remains is that a primary makes the secondary answer for a name
nobody holds there, which reaches a resolver elsewhere only where the parent zone delegates to the
secondary. The clients that use this named as their resolver, the host itself and its local
networks, get the copied names without any delegation, so a paired primary can answer them for any
name nobody holds here. Pair only primaries you run. No value reaches a template unparsed: names pass the `domain` check
again, addresses are rendered from parsed IP addresses with the port fixed, key names match their
pattern, a secret is decoded and encoded again, the algorithm comes from a fixed set and file names
come from ids; a property test renders accepted inputs and finds one statement per zone and nothing
else. The agent still renders what the kernel sends unchecked, the point the M7 review takes up. No
template touches the options of named, so recursion stays as the installer left it, limited to the
host and its local networks. Secrets are sealed in the database, readable by root and bind alone on
the host, answered only as the `once` field of a pull whose digest differs and never by a list or a
get. The pull rides the link and its open point: a server relaying at the primary's address learns
the key and the names of the zones, as it learns the token. The records of a zone over the pull need
no new grant and give nothing beyond what the transfer key gives; their answer is bounded before it
is parsed, validated whole and shown as text. `panel` from the primary is a validated host to show,
never a URL that is followed.

Not designed here: paging past 10 000 zones, a secondary that is not
Keel pulling from a primary by key alone, removing the copies of removed replicas, a list of suffixes
a primary may name.

## Boundaries and sequence

Nodes of one installation are not peers, and neither are products of one installation. A second
server managed by the same installation is a cluster node reached through the host agent over mTLS
([06-host.md](06-host.md)); pairing and `kpt_` tokens are for installations on different hosts.
So a secondary DNS server that is an installation of its own is a peer ("DNS to DNS: secondary
servers"), and one on a node of the same installation waits for M8.

The ecosystem is deliberately late in the plan: no peers before there is a product to pair
([../plan.md](../plan.md)). M6 delivered the `peers` module (handshake with a proof of the instance
key, pairing by code, mutual `kpt_`, scopes, on-behalf by origin, TOFU, rotation), outbox delivery
with signatures and retries, the pull feed and inbox, `Idempotency-Key` end to end, the `svc`
module with the kinds `dns.zones` and `hosting.sites`, `keel-client`, the full conformance suite,
`keel.account.upsert` and `keel.principal.upsert` by origin and external id with the identity
events, and `panel` reaching `dns` on another host through `dns-peer`. Its acceptance: two
installations on two hosts paired by code; `panel` on one host creating a zone in `dns` on the
other on behalf of the customer with the DNS error shown on the hosting form field; the `dns`
installation opened from the hosting installation by a one-time key with the actor in the audit;
`svc.dns.zones.open` twice with one key giving one service; an event arriving signed and a repeat
creating no duplicate; conformance green against an installation with `dns` alone, with `panel`
alone and with both enabled; a revoked token failing calls with `401`. `hack/peers-e2e.sh` proves it
on two binaries of one machine in CI, through relays on plain HTTP, and `hack/peers-vm.sh` on two
machines that trust each other's certificate through the trust store of the system
([09-operations.md](09-operations.md)). The same-host case, one installation with both products
enabled and `dns-local`, is accepted at M5.

`keel-conformance` runs against the started `keel` binary with any set of products enabled and
covers, among other areas, idempotency, webhooks, `svc.*` and peers, a listener of the suite
playing the neighbouring installations with Ed25519 keys of their own; it is a mandatory CI job,
run over `dns` alone, `panel` alone and both ([05-modules.md](05-modules.md)).

## Threat model and review notes

A paired neighbour holds a token that runs functions on the installation, may act for the customers
it synced and receives its events, so the link is an attack surface of its own: the token and its
scope, the origin binding, the key a link pins, the hook any caller reaches, and the credentials a
link mints. The review of M6 went over `peers`, `svc`, idempotency and `keel-client` as an adversary
would, and every finding it fixed carries a named test in the crate it concerns: a server repeating
a copied instance key passed the comparison of trust on first use and received the live token of a
rotation, which the proof of possession now stops; a credential minted through a link outlived the
link; a stranger could make the hook look links up and hash bodies without bound, and a link could
fill its inbox without bound; a link's subscription and pairing delivered to private networks
without the guard of user subscriptions; and an idempotency key replayed an answer stripped for
another level to a credential of the same principal at a lower one, since the request hash now
covers the caller's level beside the body. Reviewed without a finding: the parameters of a service
reaching zone templates (`dns.zones` checks a template within the service's own account),
`keel-client`, the replay window and the constant-time comparisons of the hook, and the feed serving
events of its own installation alone.

Left open, and recorded in the M6 exit checklist of [../plan.md](../plan.md):

- The proof binds no channel: a server at the address that reaches the neighbour can relay the
  challenge, which only the certificate pinned in the link or a token sealed to the instance key
  would stop. The calls of a link, the pull feed and `dns-peer` send its token to the address
  without a proof, a refused daily check keeps them going, and a pulled event is authenticated by
  TLS alone where a pushed one carries the link's signature.
- A level granted to a link bounds the functions it reaches, not the accounts: its principal sits in
  the root account and a reseller's scope is the subtree of its account, so a link granted
  `reseller` reaches every account through every function its masks admit, `dns.zone.*` with an
  `account` parameter, the events of its subscription and feed and the records of its origin
  wherever they sit included, though a panel needs that level only for `keel.principal.upsert`; a
  principal of each link in an account of its own, under which its upserts place their accounts,
  would bound it and moves where synced customers land.
- The inbox bounds how many events of a link wait, not how large they are: an event may be as large
  as a request body. The bucket of the hook counts by address alone, so a paired installation
  sharing the address of a refused sender waits along its ladder with it.
- The receiving administrator approves no event masks, and an identity link applies its peer's
  account and principal events as an administrator; an administrator may place a record under a
  peer's origin, and the peer's later upsert adopts it wherever it lies, bounded by the account
  scope of the link.
- An instance id is bound to no key: the records of a deleted link stay under origins naming its
  instance, and the next pairing presenting that id under any key reaches them, while keeping the
  key of a deleted link would refuse the re-pair that recovers from a lost key.
- The receiving side of `peer.renew` checks the token alone, so a stolen token can rotate the link
  away from its peer; a proof by the caller's instance key there would need the kernel to sign for
  the peers module.
- The daily check, `peer.rotate` and `PeerLinks` reach the address a code holder gave without the
  private-targets guard, on fixed paths whose answers are read as a handshake or an envelope.
- A token scoped to functions grants `onBehalf` in a pair code, since containing a peer scope in a
  function scope compares masks alone, so a token a link mints may issue a code with `onBehalf` its
  link lacks.
- Every other change a link makes stays as the customer's own act: a password or an address it sets
  on behalf of a reseller for a principal below it, and a token created, a key issued or a password
  set inside a session a link's key opened, outlive the link, so a peer that redeems its own handover
  key keeps the customer's access; a session passes its link to no credential minted in it, since a
  token a customer makes for itself there would otherwise end at every rotation.
- `auth.key.handover` turns a call on behalf into a full browser session of the customer whatever
  else the masks of the link hold, and any principal of the panel who sees a site, a reseller or an
  administrator above its account included, opens the neighbour as the customer of that site; the
  session now ends with the link.
- `PeerLinks` hands the outbound token of a link to any module compiled in, the pre-check of
  `dns-peer` writes the customer on the neighbour before the local transaction decides, and its task
  runs with a widened scope: modules compiled into the binary are trusted code, and the review of M7
  takes up plugins.

## Left open

These points are within the scope of this document and not decided by the design:

- Whether external integrators get a REST facade such as `GET /api/v1/dns/zones/{id}` on top of
  the dispatcher, or `/api/v1/call/{func}` with the generated OpenAPI is enough
  ([11-decisions.md](11-decisions.md)).
- One-to-many versus many-to-many account membership, which decides how a billing customer with
  several employees is represented on an installation ([11-decisions.md](11-decisions.md)).
- Pinning the certificate of a neighbour in its link, and a link to several DNS neighbours for one
  panel; until then an installation reaches a neighbour whose certificate the trust store of the
  system admits ([09-operations.md](09-operations.md)).
- The zone of a site is spawned after commit, as the certificates of `hosting-ssl` are, so a stop
  between the commit and the spawn leaves the site without its zone; and translating a key held in
  a column or a param, such as `zoneError`, is the shell's.
