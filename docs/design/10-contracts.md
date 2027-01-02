# Wire contracts

This document fixes the shapes that cross a process boundary in Keel: where the contract is defined
and how it is verified, the function descriptor as the frontend receives it, the metadata version
and its caching rule, the call envelope with its error codes and the CSRF rule, the list contract
(`ListQuery` → `Page`) and its source trait, the request and response shapes behind form dynamics,
the compile-time shape of a module, a bundle and the composition, the plugin manifest and its JSON
Lines frames, the host agent protocol with `agent.yaml`, and the `GET /api/v1/boot` response. The
semantics behind each shape live in the sibling documents: the dispatcher and descriptors in
[02-functions.md](02-functions.md), levels and accounts in [03-access.md](03-access.md), modules
and plugins in [05-modules.md](05-modules.md), the host agent in [06-host.md](06-host.md), peers
and services in [07-ecosystem.md](07-ecosystem.md), and the frontend that consumes all of this in
[08-frontend.md](08-frontend.md).

## Where the contract lives

The wire contract is defined in `keel-types`, a crate without I/O. It carries `PROTOCOL = 1`, the
descriptor types, the envelope, `ListQuery` and `Page`, `Principal`, `Account` and `Level`, the
condition AST and the `check` presets. Golden fixtures are checked by `cargo test` on the Rust side
and by Jest on the TypeScript side, so the two implementations cannot drift without a red build.
From the JSON Schemas of `keel-types`, written to `contracts/schema/` by `keel-dev types`, the
frontend build generates the TypeScript types of `@globalart/keel/meta`; the OpenAPI description
used by clients in other languages, `contracts/openapi.json`, is written by `keel-dev openapi`
from the admin dump of the running binary, one `POST /api/v1/call/<func>` per descriptor with the
envelope around its result schema, and checked in CI by `hack/descriptors.sh`
(see [05-modules.md](05-modules.md)).

Three fixture sets are shared between Rust and TypeScript from M0:

- descriptor snapshots per level: the kernel's own under `contracts/fixtures/descriptors/`, a
  module's under its tests, and from M2 the projected contract of the real binary for `guest`,
  `user`, `reseller` and `admin` under `contracts/dump/`, written and compared by
  `keel-dev descriptors dump | check | diff` through `hack/descriptors.sh`;
- condition cases in `contracts/fixtures/expr-cases.json` for the ~200-line interpreters on each
  side;
- `check` preset cases (`domain`, `ip`, `cidr`, `email`, `int`, `name`, `port`, `path`, ...).

`keel-conformance` runs the same contract against the started `keel` binary with any set of
products enabled — boot, auth, the list contract, errors, the fields a descriptor shows,
idempotency, webhooks, the event stream, `svc.*` and peers — and is a mandatory CI job,
`hack/conformance.sh target/debug/keel`, run over `dns` alone, `panel` alone and both, each on a
database, a `data_dir` and a host agent of its own, `KEEL_CONFORMANCE_COMPOSITIONS` naming other
sets ([05-modules.md](05-modules.md)). The suite is a client on `keel-client`, typed with
`keel-types` ("The Rust client" below). The three
versioning planes (compile-time `keel-sdk`, wire `PROTOCOL`, data `"keel": 1`) and the N / N-1
rule for `PROTOCOL` are stated in [01-overview.md](01-overview.md); `PROTOCOL` is reported in
`GET /api/v1/instance` and in the plugin manifest.

### Endpoint map

The routes this design names. Anything else the installation serves is a raw route under
`/api/v1/x/<module>/…`: today the kernel's projection of every `download` and `upload` function
and the `Endpoint` routes a module contributes, which authenticate on their own and may answer a
guest ([05-modules.md](05-modules.md)). A raw function answers as well at the address a page makes
from its name alone, the first word and the rest: `hosting.backup.download` of the module
`hosting_backup` is served at `/api/v1/x/hosting_backup/download` and at
`/api/v1/x/hosting/backup.download`, and its access, limits and audit are the same at both. A module
registers no route for a two-way stream of bytes: every stream a function opened is carried by the
one route `GET /api/v1/pipe` ("Byte streams" below).

| Route | Purpose |
|-------|---------|
| `GET /healthz`, `GET /readyz` | liveness, `{ "status": "ok" }` as soon as the listener is bound; readiness answers `{ "status": "ready" }` once the database answers `SELECT 1`, the migrations are applied and the process is not draining, else `503` with `migrating`, `draining` or `database` ([09-operations.md](09-operations.md)) |
| `GET /api/v1/boot` | the first request of the frontend: keel version, enabled products, effective brand, principal, menu, dashboard, metadata version |
| `GET /api/v1/home?q=` | every card of the home screen in one answer, `HomePayload` ([02-functions.md](02-functions.md)) |
| `GET /api/v1/functions`, `GET /api/v1/functions/{func}` | descriptors, projected under the calling principal |
| `POST /api/v1/call/{func}` | the call; `GET` is accepted for `kind: list \| get` |
| `GET /api/v1/i18n?lang=` | the message catalogue of one language, `en` filling every gap |
| `GET /api/v1/instance` | instance identity for peers, `InstanceInfo`: `instanceId`, `keel`, `protocol`, `products`, the instance public key, `features` and service kinds; served outside authentication, `503 unavailable` without an instance identity; `?challenge=` of 32 to 128 letters, digits, `-` and `_` answers `ProvenInstance`, the same with `proof`, a signature of the instance key over the challenge and the handshake, and a malformed or repeated challenge `422 validation` with `keel.error.challenge` on `challenge` ([07-ecosystem.md](07-ecosystem.md)) |
| `POST /mcp` | the tools of an assistant that speaks MCP, outside `/api/v1` ("Assistants" below) |
| `/api/v1/x/<module>/<name>` | raw routes: `GET` or `POST` for a `download` function and `POST` multipart for an `upload`, `<name>` being the function name without its module prefix, behind authentication, the cross-site check and the whole pipeline; `GET` for a `stream` function, answering `text/event-stream`; `GET` or `POST` for an `Endpoint` a module contributes, which receives the body, the query and the headers without the credential and runs neither the guards nor the audit of the pipeline, so it authenticates on its own and may answer a guest: the peers hook `POST /api/v1/x/peer/hook`, authenticated by the HMAC signature of the delivery, and the pull feed `GET /api/v1/x/peer/feed?after=seq`, behind the peer token of a link; a terminal and the screen of a machine have no raw route, a function registered with `r.pipe` opens them and `GET /api/v1/pipe` carries them |
| `GET /api/v1/events` | the server-sent event stream, `text/event-stream` with `Cache-Control: no-store`, resumed by `Last-Event-ID` or the query member `after` |
| `GET /api/v1/pipe`, over HTTP/2 `CONNECT /api/v1/pipe` | the WebSocket of a byte stream a function opened: the handshake presents the ticket of the call as a subprotocol, the frames carry the bytes; anything but a WebSocket handshake answers `422 keel.error.pipe_upgrade` ("Byte streams" below) |
| `GET /brand/logo.svg`, `GET /brand/<id>/logo.svg` | the effective brand's logo and each compiled-in bundle's, served from the bundle's `assets` or the kernel's own logo, `no-store` ([08-frontend.md](08-frontend.md)) |
| `GET /brand/mark.svg`, `GET /brand/<id>/mark.svg` | the sign, under the same headers: a logo uploaded for the host, otherwise the leading enabled product's mark (`/boot` rule, [08-frontend.md](08-frontend.md)) or the kernel's own for the platform brand, `404` for a product without one; by id, the bundle's own mark |
| `/login?key=…` | the page that redeems a one-time login key same-origin ([07-ecosystem.md](07-ecosystem.md)) |
| everything else | the embedded shell: an asset by name, or `index.html` for a path whose last segment carries no extension the shell build emits ([09-operations.md](09-operations.md)) |

The server-sent event stream carries `task.progress` (a `TaskProgress` frame: the job id, its
state, `done`, `total` and a message), `notification` (a `NotificationFrame`: the message row as
`notify.message.list` shows it), `data.invalidate` (the event in its common shape, `id:` the
outbox `seq`) and `meta.invalidate` (`{ meta }`, the principal's current metadata version). A
stream opens with `retry: 3000` and sends a keep-alive comment every fifteen seconds; a draining
process closes it with a final `retry:` so the browser reconnects to the next process.
`Last-Event-ID`, or the query member `after` when the header is absent, replays the events after
that `seq` within a window of the newest 1000 rows of the outbox; an id older than the window,
ahead of the table or unreadable is answered with one `meta.invalidate` and the stream goes live
from the newest `seq`, so the client refetches rather than misses something. Events are filtered
per connection by the account scope of the principal: a `data.invalidate` is sent when the
event's `subject.accountId` lies within the scope, an event without one reaches admins alone, so
a user receives `data.invalidate` only for its own objects; an event another installation emitted,
whose account ids name nothing here, reaches only an admin or owner whose credential is not
narrowed by a scope of functions or a call through a peer ([07-ecosystem.md](07-ecosystem.md)); an
event about a service, `svc.service`, reaches a principal of a peer link only when the account of
the service belongs to that peer, through the hidden `peer_sees`; a
live frame reaches its own principal, a reseller whose subtree holds its account and every admin,
never another user. A guest is answered `401` as an envelope. A credential holds at most `SSE_MAX_CLIENTS`, 4, streams at
once, keyed by a SHA-256 of the session cookie or the bearer token, so a token is capped like a
session and a stream under `su` counts against the session that holds it; the stream beyond the
cap evicts the oldest stream of that credential, which ends with a final frame carrying
`retry: 0` and the comment `superseded`, and a stream that closes by itself frees its slot. At
every keep-alive the stream runs the authenticator chain again with its credential, and resolves
again the `X-Keel-On-Behalf-Of` it was opened with: a refusal — unauthenticated, or forbidden or not
found from a delegation the header no longer obtains — closes it without a final frame, so a
logout, a revoked session, an expired token or a deleted link loses its stream within one
keep-alive period, a fault is logged and the stream stays, and the same principal rescopes the
stream. A credential that now stands for another principal, or whose session under `su` this check
has just ended, sends `meta.invalidate` with `meta: null` and then closes, so the page reads `/boot`
again before it acts. An open stream keeps its session from expiring idle. The peers feed is a
separate path, not the browser stream.

### Conventions shared by every shape

- Identifiers are ULIDs serialised as text: stable for peers, import and export, sortable by time.
- Time is RFC 3339 in UTC. The principal's time zone comes from `settings_pref`, is reported in
  `/boot` and reaches a handler as `Call::tz()`, UTC without a preference and on the socket.
  Date filters compute day boundaries in that zone: in the `Owned` list source of
  `keel_sdk::list`, a filter on a timestamp column whose value is a bare calendar date
  `YYYY-MM-DD` resolves to the day's boundaries in the caller's zone — `gte` and `lt` at the
  day's start, `gt` and `lte` at the next day's start, `eq` the day as a range and `ne` its
  complement — while a full RFC 3339 value is compared as the instant it names, and a module with
  its own `ListSource` reads `call.tz()` for the same; the client converts to `Date` by the zone.
- Every human-readable string is an i18n key, never a sentence: `title`, `label`, `error.key`,
  `fields[].key`. Placeholders have one format, `{name}`, in minijinja, the CLI and TypeScript.
- Function names are `<module>.<entity>.<verb>`, or `<module>.<verb>` for a module with a single
  entity such as the demo's `note.list`; the descriptor carries `"keel": 1`, the data version of
  the descriptor format.
- Member names of every wire row are camelCase (`parentId`, `accountId`, `externalId`,
  `createdAt`, `updatedAt`, `aclGen`), like the shared shapes (`pageSize`, `instanceId`,
  `requestId`), whatever the snake_case column behind them; the column keys of `ui.columns` and
  the i18n keys derived from them follow the wire name (`keel.account.column.parentId`). The
  parameters of a form are named by the module's parameter type and need not mirror the row:
  the account forms take `parent` and the principal forms `account`, while the rows they read
  back carry `parentId` and `accountId`.
- The vocabulary is closed by enums in `keel-types` and generated as TypeScript unions: `kind` ∈
  `list · get · form · action · wizard · report · options · stream · download · upload`; `control`;
  `column.type` (with an explicit mapping onto `PhxColumn.type`); `action.role` ∈ `new · edit ·
  delete · group · button · child · external · export · upload · download · refresh`, where
  `external` names an action whose function answers `{ url }` for the shell to follow
  ([08-frontend.md](08-frontend.md)); the `check` presets. Icons are validated at start against the
  icon set of phoenix-ui, embedded from `contracts/icons.json`, which `pnpm generate` writes from
  `PHX_ICON_NAMES` ([08-frontend.md](08-frontend.md)).

## Function descriptor: `GET /api/v1/functions/dns.zone.list`

The descriptor is returned already projected under the calling principal: columns and actions
whose `access` is above the caller's level or outside the caller's permissions are cut out, not
delivered and hidden. The projection goes further than `access` members: a field whose
`x-keel.level` is above the caller leaves the parameter and result schemas together with its
`required` entry, and with it every mention in `ui.fields`, `ui.pages` and `ui.multi`; an action
whose `function` or `screen` the caller may not call is cut, and so is its entry in
`row_actions` and in `empty.action`; a column's inline `edit` is dropped when its function is
not callable. A field with `x-keel.component` and a column with `component` leave the same way while
the component that covers the key is turned off ([05-modules.md](05-modules.md)). A descriptor of a
function above the caller is not served at all: a guest asking
for it receives `401 unauthenticated`, a lower principal `403 forbidden`, and the list under
`/api/v1/functions` carries only what the caller may call. A function of a component that is turned
off answers `403` with `keel.error.component_off`, and so does the name of a view of such a
component, which has no descriptor, when the caller could open the view otherwise: the interface
shows from it that the part is turned off. Every other unknown name answers `404`. The three parts of a descriptor —
the parameter schema, the `x-keel` / `x-ui` field attributes inside it, and the separate `ui`
block — are explained in [02-functions.md](02-functions.md). Conditions (`hidden_if`,
`show_if`, `required_if`, `readonly_if`) are delivered as the compiled JSON AST, never as the
source string.

```json
{ "keel": 1, "name": "dns.zone.list", "module": "dns", "kind": "list", "mode": "read",
  "access": { "level": "user", "permission": "dns.zone.read" }, "key": "id",
  "params": { "$ref": "keel://ListQuery" }, "result": { "title": "Page_ZoneRow", "type": "object" },
  "ui": {
    "title": "dns.zone.list.title", "search": ["name"],
    "columns": [
      { "key": "name", "type": "link", "to": { "screen": "dns.zone.edit", "params": { "id": "$id" } }, "sortable": true, "primary": true },
      { "key": "records", "type": "number", "sortable": true, "total": "sum" },
      { "key": "status", "type": "status", "map": { "active": "success", "suspended": "warning" }, "filter": { "options": ["active", "suspended"] } },
      { "key": "dnssec", "type": "toggle", "edit": { "function": "dns.zone.update" }, "access": { "permission": "dns.zone.manage" } },
      { "key": "account", "type": "text", "access": { "level": "reseller" }, "filter": { "remote": "keel.account.options" } } ],
    "actions": [
      { "id": "create", "role": "new", "screen": "dns.zone.edit", "icon": "plus" },
      { "id": "edit", "role": "edit", "screen": "dns.zone.edit", "default": true },
      { "id": "records", "role": "child", "screen": "dns.record.list", "params": { "zone_id": "$id" } },
      { "id": "suspend", "role": "group", "function": "dns.zone.suspend", "confirm": true, "hidden_if": { "eq": ["status", "suspended"] } },
      { "id": "delete", "role": "delete", "function": "dns.zone.delete", "confirm": { "destructive": true, "items": "name", "input": "count" } },
      { "id": "export", "role": "export", "formats": ["csv", "json"] } ],
    "row_actions": ["edit", "records", "suspend", "delete"],
    "empty": { "title": "dns.zone.empty", "action": "create" },
    "invalidate_on": ["dns.zone.*"] } }
```

| Field | Meaning |
|-------|---------|
| `keel` | descriptor data version |
| `name`, `module` | function name and owning module; the module prefix is enforced at registration |
| `kind`, `mode` | screen kind and `read \| write`; `mode` selects the dispatcher path (no transaction, no idempotency, no outbox for `read`) |
| `access` | minimum `level` and required `permission`; evaluated by the guards |
| `idempotency` | `required` when the function declares `.idempotent(Idempotency::Required)`, absent otherwise; a call without an `Idempotency-Key` then answers `422` (see "Idempotency" below) |
| `key` | the row key column; its presence makes the function owned, so `OwnedGuard` loads the row's account before the handler ([02-functions.md](02-functions.md)); a function with `ui.read` must name one of its `params` here, since the form loads its values by it, unless the `get` it reads has no required parameters: the kernel does not start with a module that breaks the rule and refuses a plugin that does |
| `params`, `result` | JSON Schema; `keel://ListQuery` is the shared list query, and the result of a list is the page schema, titled `Page_<Row>` after the Rust row type, with `data`, `total`, `totals` and, only when set, `heading` (replaces the title of the screen), `notes` (text lines shown as an information block above the table, or under the empty title when there is no row), `footer` (one line, in the language of the caller, after the totals at the foot of the list), `notice` (why there is nothing to show, see "Lists" below) and `columns` (the columns the page brings itself, see "Lists" below); the example abbreviates its body |
| `ui.title`, `ui.search` | title key and the columns full-text search runs over |
| `ui.scope` | a list only: the names of `scope` its source reads, absent when there are none. An entry of a menu whose switcher chooses one of them is `scoped`; it is a declaration, not a check, so a name outside it is still passed to the source. The names are not empty, not repeated and not `search`, else the registration fails |
| `ui.columns[]` | `key`, `type` (mapped onto `PhxColumn.type`; `tag` is a coloured pill, `bytes` a whole number of bytes told in binary units, `tags` an array of strings drawn as chips that takes no `sortable`, `edit`, `total` or `filter`), `sortable`, `primary`, `nested_from` (the primary column only, see [08-frontend.md](08-frontend.md)), `relative` (a `datetime` column only; the full list and the compact list of a home card tell the moment as an age, a column with `links` keeping the cell of its links, see [08-frontend.md](08-frontend.md)), `message` (`text` and `link` columns only; the value names words of the catalogue, or is the text of an error, and is shown as words, see [08-frontend](08-frontend.md)), `icon_from` (`text` and `link` columns only; names the field of the row that holds the name of the icon of the value), `words_from` (`message` columns only; names the field of the row that holds a `TaskTitle`, `{ key, params }`, whose words are shown instead of those of the value when the row has it; the row schema must have the field), `empty_text` (`text`, `date` and `datetime` columns only; the key of the word shown for an empty value), `component` (a key; the column is left out while the component that covers it is turned off), `beside` (`status` and `tag` columns only; the narrow list also draws the value as a small tag beside the primary value of the row, a `status` value when its tone is not `success`, a `tag` value in its hue whenever it is not empty), `under` (`text` columns only; the narrow list also writes the value on a muted line below the primary value of the row), `text_from` (`status` columns only; names the field of the row whose text is shown instead of the word of the value when the row has it, the tone still coming from `map`), `total` (footer aggregate), `map` (value → status tone), `hues` (`tag` columns: value → slot 1 to 10, a value outside the slots is a registration error), `filter` with either static `options` or a `remote` options function and, optionally, `unless`, the name of a parameter of `ui.scope`: while the `scope` of the screen has a value for it the client offers neither the filter nor the pill of `pinned`, the column and its sorting stay, and the server accepts the filter as before, a name outside `ui.scope` being a registration error; `pinned` (a column with a `filter` only; the filter also stands in the header of the list, and the value is the key of the words shown there while nothing is chosen), `to` for `link` columns (target `screen` with `params`), `links` (an ordered list of `{ when, screen?, params? }`: the first alternative whose condition holds for the row wins, one without a `screen` makes the cell plain text, none holding falls back to `to`), `edit` for in-cell editing through another function, and `access` that projects the column away for callers below it |
| `ui.fixed_if` | a condition over the row: a row for which it holds has no checkbox, no default action and no row actions but the `row_only` ones, and no group action receives it |
| `ui.actions[]` | `id`, `role`, and either a `screen` to open or a `function` to call; `icon`; `default` marks the action a row opens, and without one the row opens the link of its primary column; `params` for child screens; `confirm` as `true` or `{ destructive, items, input, from }` (show the affected items by the named column and ask the user to type their count, or with `input: name` the value of the primary column of the one row, and on the card, a `get` screen, the string `name` of its result; `from` names a `get` the client calls with the parameters of the action before the dialog opens, see below); `hidden_if` as a condition AST; `formats` for `export`; `count_from` naming a `get` without parameters whose `{ count }` the button shows; `row_only` keeps the action to the menu of a row, and the freeze refuses it on an action outside `ui.row_actions` or one that `ui.empty.action` names; `notice_only` keeps it to the button of a notice whose `open.action` names it |
| `ui.row_actions` | which actions appear on a row; the rest are toolbar and group actions |
| `ui.empty` | empty-state title and the action it offers |
| `ui.invalidate_on` | a list or a `get`: event masks; a matching `data.invalidate` on the event stream reads the screen again |
| `ui.paging` | a list only: `scroll` asks for a list without page numbers; absent for a list with pages. `page` and `pageSize` of the request are the same either way |
| `ui.after` | an action or a `get`: `{ function }` names the screen to go to after the action has succeeded, or, for a `get`, once the object it was showing is no longer found; a `list`, `get` or `form` without required parameters that everyone who may call the declaring function may open, else the freeze fails; dropped for a caller to whom the screen is closed at the moment, and optional for a client, which without it ends the action, or keeps the screen, as before |

Values written as `$id` in `to.params` and `action.params` refer to the row's key column of the
current row; in the params of `ui.detail` `$id` likewise names the selected row. The `params` of an
action, whether it opens a screen or calls a function, may also name a field of the row by
`$<field>` (the camelCase name the row carries on the wire, such as `$siteId`, taken from the row
schema of the list) and a parameter of the screen the list is shown on by
`$screen.params.<name>`, which is how a list that is the detail of a master passes its parent into
the form of a new row (the records of a zone open the new record with `zone` set to
`$screen.params.zone_id`) and how a button of a child list calls a function for the parent the
list is shown for (the plan of an import calls `import.run` with `source` set to
`$screen.params.source_id`). The client substitutes the tokens. For an action that opens a screen
a token with no value drops its key rather than being sent as text. For an action that calls a
function a `$screen.params` token whose value is missing, null or empty means the action does not
run: the button is disabled, and a call that reaches the runner anyway neither asks for the
confirmation nor sends anything, because a dropped key would turn "this source" into "all". The
freeze refuses every other variable in `action.params`. The `params` of `to` and of `links`
take the same tokens except `$selected`; when one of them has no value in the row or on the screen
the cell is plain text and not a link. A parameter of the screen that the link can do without is
written with a question mark, `$screen.params.<name>?`: when it is missing, null or empty its key is
dropped and the link stays. The freeze takes the mark in `to`, in `links` and in `ui.detail`, and
refuses it in `action.params`, where it would let a function run without its parent. The `params` of
`master_detail` take only `$id` and parameters of the screen, because the address keeps the key of
the selected row and not the row, and no detail is shown while the screen lacks a parameter named
without the mark. The `params` of `aside` take the same tokens as those of `to`, so each row can
lead to its own object. When a `detail` without a layout names a field of the row, the address of
the panel always carries `_at`, so a reload or a shared link does not need the row.

`$selected` is the one value of `action.params` that stands for several rows: the array of the keys
of the selected rows, as strings, the same array a group delete sends as `ids`. It belongs to an
action with the role `button` and a `screen`, on the toolbar of a list that declares its `key` and
is not a tree. The freeze refuses it on a row or default action, on a screen that is not a list, on
a list without a key, on an action that opens no screen and beside `$id` or `$<field>` in the same
action. The screen it opens is a function of kind `form`, `upload` or `wizard`, not a view, and
every parameter taking `$selected` is declared by it as an array of strings, stands on a page of
the form and is not its key; the freeze refuses the rest. The client checks the same of a marker
read from the address: one naming anything else is dropped together with the parameters it names,
and the screen opens as usual. A row field named `selected` cannot be passed by name, the token meaning the selection. The
address of the form names the fields that carry the selection in the query member `$selected` and,
for at most 100 keys whose JSON text is at most 8000 characters when percent-encoded, holds the
array in them as JSON text. A longer selection travels in the state of the navigation as
`keelSelected: { screen, keys }` instead. Both limits keep the address within the request line
that an ordinary proxy accepts, about 8 KiB, so a reload of the form is not refused. A form opened
without the keys, as from a copied link of
a long selection, says that nothing is selected and calls nothing.

`count_from` is read by the client with no parameters. The freeze refuses a function declared
`internal`, which no browser may call, and a descriptor leaves `count_from` out, keeping the
action, for a caller who may not call the function. A `count` of `null` and a refused call show no
number, `0` shows `0`.

`confirm.from` is called with exactly the parameters the action will be called with and answers a
`ConfirmPreview { title?, banner?, banner_status?, text?, items, option?, refused? }`, every string
already in the language of the caller; the dialog shows the title, the banner, the text and the items
in this order. `banner_status` is `info`, the default, or `warning`. With `refused: true` the action
cannot run here: the dialog offers no button that runs it, only one that closes it, and the function
of the action refuses on its own. The freeze refuses a function that is
not registered or not a `get`, and a descriptor leaves `from` out, keeping the action and its
confirmation, for a caller who may not call the function.

`option` is `{ param, label, hint?, always?, content }`, a checkbox under the items that starts unticked.
`content` is `{ banner?, banner_status?, text?, items }`, what the dialog shows instead of its own
banner, text and items while the box is ticked; a banner or a text it leaves out is not shown. Both
come in the one answer, so ticking the box calls nothing. A confirmation with the box ticked adds
`{ "<param>": true }` to the parameters of the action; with the box unticked nothing is added. With
`always: true` there is no choice: the dialog draws no checkbox, shows its own banner, text and items,
which have to say what the parameter does, and the confirmation always adds the parameter. The
function of the action still checks the call, since the dialog is only a courtesy. The
freeze cannot check `param`, which is known only from an answer: the client sends the name as it
came, and the function of the action has to declare it.

`filter.remote` names a `kind: options` function (see form dynamics below).

## Metadata version and caching

Descriptor responses depend on who asks, so they are cached per principal and invalidated when
the principal's rights change:

- `ETag = hash(build, modules, products, components, lang, principal_id, acl_gen)`, rendered as
  `m-<16 hex>` and quoted as an entity tag; a request whose `If-None-Match` names it is answered
  `304`;
- `build` is the platform version, the one version of the binary and of every product on it;
  `modules` is the loaded module set with versions and `products` the enabled product ids, so
  enabling a product changes the key; `components` is the sorted list of the components that are
  off, so turning one on or off changes it, and the reply of the call that does it carries the new
  value;
- `acl_gen` is a column of `keel_principal`, incremented in the same transaction that changes the
  principal's permissions, role, level or account, and on any change of an ancestor account;
  for a reseller's subtree the increment is applied by `path`;
- responses are `Cache-Control: private, no-store`;
- the event stream's `meta.invalidate` tells the client to re-request.

The same value is exposed as `X-Keel-Meta-Version` on call responses and as `meta` in `/boot`,
which carries it as its `ETag` too; the shell keys its metadata cache by it
([08-frontend.md](08-frontend.md)). The catalogue under `/api/v1/i18n` carries the same hash
computed without a principal and without the components, so it changes with the loaded set and the
language only. The
principal is part of the hash on purpose: a metadata ETag that ignored the principal while the
body depended on the caller's rights would violate cache semantics — after `auth.su` in the same
browser the client would show the delegated user another principal's menu. See
[11-decisions.md](11-decisions.md).

## Call and envelope: `POST /api/v1/call/{func}`

One shape for every transport: HTTP, the local socket, plugins and peers. `GET` is accepted for
`kind: list | get`.

```http
POST /api/v1/call/dns.zone.edit
Authorization: Bearer kat_01J9…          (or Cookie: __Host-Http-keel_session=ks_…)
Idempotency-Key: bill-order-9912-open
{ "id": "01J9Q3W6B1R8N5X2K4T7M0V9Z3", "ttl": 300 }

200  X-Keel-Request-Id: req-1a2b   X-Keel-Meta-Version: m-7f3a2c
{ "ok": true, "data": { "id": "01J9Q3…" },
  "meta": { "requestId": "req-1a2b",
            "principal": { "id": "01J9…", "login": "alice", "level": "user", "account": "01J8A…",
                           "actor": { "id": "01J8…", "login": "root", "level": "admin", "via": "su" } } } }

422
{ "ok": false, "error": { "code": "validation", "key": "keel.error.validation", "requestId": "req-1a2c",
  "fields": [ { "path": "master_ips[1]", "code": "check.ip", "key": "keel.check.ip", "params": { "value": "10.0.0" } },
              { "path": "name", "code": "dns.zone.error.exists", "key": "dns.zone.error.exists", "params": { "name": "a.org" } } ] } }

403  { "ok": false, "error": { "code": "forbidden_field", "key": "keel.error.forbidden_field", "fields": [ { "path": "account" } ] } }

CLI:  keel ctl dns.zone.edit id=01J9Q3… ttl=300 --as alice --out json     (same envelope; --out table renders by ui.columns)
```

The request side follows these rules:

- A `POST` body is JSON; an empty body is `{}`. A body above the platform's body limit, 1 MiB,
  answers `422 validation` with `keel.error.body_too_large` and the limit in `params`; a body
  that is not JSON answers `keel.error.body_not_json`. The limit is a kernel constant, not a
  configuration key; its one exception is the multipart body of an `upload`, bounded by the sum
  of its file fields' `maxBytes` plus 64 KiB for the `params` part.
- A guest, a caller that presents no credential, has less room and less time. The body of its call
  is at most 32 KiB, a larger one being refused as above with this `limit`, and has 10 seconds to
  arrive, after which the answer is `503 unavailable` with `keel.error.timeout`. An `Endpoint` keeps
  1 MiB for a guest, since a delivery of a neighbour reaches the peers hook without a credential, and
  the same 10 seconds. The guest bodies read at the same time are counted by the address of the
  client, which behind a trusted proxy is the one the proxy names: calls have 1024 places, of which an
  address takes at most `min(16, max(1, free / 8))`, and endpoints have 16, of which an address takes
  at most 4, so one address closes neither to the others. Addresses are told apart as those of
  connections are, loopback having 16 and 4 places of its own
  ([09-operations.md](09-operations.md)). With no place free the answer is `503 unavailable` with
  `keel.error.unavailable`. The place is given back once the body is read, before the handler runs,
  and a caller with a credential takes none. A byte stream, an `upload` and a `download` refuse a
  guest before the body is read. These too are kernel constants.
- A `GET` carries the parameters in the query string, either as one `q` member holding a JSON
  object (`?q={"search":"www","page":1}`) or as `key=value` pairs, where a value that parses as
  JSON is taken as that value and any other value as a string. A `q` that is not JSON or not an
  object answers `422 validation` with `keel.error.query_not_json` or
  `keel.error.query_not_object`. A `GET` on a function whose kind is not `list` or `get` answers
  `422 validation` with `keel.error.method_not_allowed` and an `Allow: POST` header.
- `X-Keel-Request-Id` sent by the client is kept as the request id when it is plain — at most
  64 characters of `[A-Za-z0-9._-]` — and replaced by a generated one otherwise; the response
  always carries the effective value.
- Until the kernel has booted, every route under `/api/v1/` answers `503 unavailable`
  (`keel.error.unavailable`) while `/healthz` already answers and `/readyz` reports
  `migrating` ([09-operations.md](09-operations.md)).

### Success envelope

| Field | Meaning |
|-------|---------|
| `ok: true` | the call committed (or, for `mode: read`, completed) |
| `data` | the function's result, shaped by `result` in the descriptor |
| `meta.requestId` | the same value as `X-Keel-Request-Id`; appears in logs and in agent operations |
| `meta.principal` | the effective principal: `id`, `login`, `level`, `account` (the account is always explicit, see [03-access.md](03-access.md)) |
| `meta.principal.actor` | who is acting on the principal's behalf, or `null`: after `auth.su` the actor is the delegating principal with `via: "su"`; on an on-behalf call from a peer the actor is the principal of the peer's link, `{ id, login, level, via: "peer" }` in the same shape ([07-ecosystem.md](07-ecosystem.md)) |

### Error envelope

| Field | Meaning |
|-------|---------|
| `ok: false` | nothing was committed |
| `error.code` | machine-readable code from the table below |
| `error.key`, `error.params` | i18n key and its placeholders; the client renders, the server never formats sentences |
| `error.requestId` | correlation id |
| `error.fields[]` | field-addressed errors: `path` is a JSON path into the parameters (`master_ips[1]`), plus `code`, `key`, `params` for each; a `check` preset fails with `code: check.<preset>` and `key: keel.check.<preset>`, a JSON Schema keyword with `keel.schema.<keyword>`; a handler error attached with `.field("name")` lands here with its own key, and the envelope's `code` is then `validation` whatever the handler's own code was — this is how `resolve_account` surfaces an account outside the caller's scope: `422 validation` with the field `account` keyed `keel.error.account_not_found` |

| Code | HTTP | Raised when |
|------|------|-------------|
| `validation` | 422 | schema validation, `check` presets, `required_if`, or a handler error attached to a field |
| `forbidden` | 403 | level, permission, token scope or a module guard rejects the call, or the function belongs to a component that is turned off: `keel.error.component_off` with `params: { component, name }`, `name` in the language of the caller |
| `forbidden_field` | 403 | a write carries a field whose `x-keel.level` is above the caller's level or whose `x-keel.component` is turned off; `fields[].path` names it — the field is never silently dropped |
| `unauthenticated` | 401 | no valid session, token or cookie |
| `not_found` | 404 | the row does not exist, or belongs to an account outside the caller's scope (`OwnedGuard` does not reveal existence) |
| `conflict` | 409 | a uniqueness or state conflict raised by the handler |
| `idempotency_mismatch` | 409 | the same `Idempotency-Key` with a different body |
| `limit_exceeded` | 409 | `call.check_limit(key, current)` found the account's limit reached ([03-access.md](03-access.md)), or the principal already holds all the byte streams it may ("Byte streams" below) |
| `license` | 402 | nothing of this version answers it; it comes only from a neighbour older than 0.7.0-rc.5, for a feature its lease leaves out or a write under an expired lease |
| `rate_limited` | 429 | a rate limit was hit (the `auth` module's login limits or request limits, the refused signatures of an address at the peers hook, the full inbox of a link) |
| `unavailable` | 503 | the call cannot be executed now — for example, the node its host operation is addressed to is unreachable, a sign-in service does not answer or has no free place for another exchange (`auth.error.provider_unreachable`, `auth.error.busy`) |
| `peer` | 502 | a call to a neighbour product failed: a refusal of the neighbour carrying its key, params and field errors, or the transport and answer errors of the calling module (`peer.error.unreachable`, `dns_peer.error.unreachable`) |
| `internal` | 500 | anything else; details go to the log under `requestId`, not into the envelope |

Where each code originates in the pipeline is tabulated in [02-functions.md](02-functions.md).

### Authentication and CSRF

- Browser sessions use the cookie `__Host-Http-keel_session`, one for the installation, carrying an
  opaque `ks_` token; API tokens are `kat_` Bearer tokens, peer tokens `kpt_`, one-time login keys
  `kok_`, and the `kmt_` token of an assistant opens `/mcp` alone ([03-access.md](03-access.md)).
- Signing in through an outside service or with a passkey adds no route and no cookie. The
  provider returns to `GET /auth/callback/<method id>`, which serves the shell like any page, and
  the page posts `code`, `state`, `binder` and `iss` to `auth.provider.finish` on the same origin;
  `auth.provider.start`, `auth.provider.finish`, `auth.passkey.challenge` and
  `auth.passkey.verify` are guest calls over HTTP alone and answer the session cookie as
  `auth.login` does. The `binder` of `start` is `x-keel.once`; `state`, `binder`, `code` and the
  members of a passkey answer are `x-keel.secret`, and binary values travel as base64url without
  padding. A `401` whose key is not `keel.error.unauthenticated`, such as `auth.error.flow`, is the
  refusal of that call and not the end of a session.
- Every API request that does not carry a Bearer token is checked by `Sec-Fetch-Site` /
  `Origin`: a request with `__Host-Http-keel_session`, and a request with no credential at all, even
  when it carries other cookies; a Bearer request is not checked. The check reaches requests
  without a credential because a guest form such as `auth.login` plants the session cookie, so a
  cross-site post to it is refused exactly like a cookie call. A request is refused as
  `403 forbidden` with `keel.error.cross_site` when `Sec-Fetch-Site` says `cross-site`, a navigation
  included; when it says `same-site` and the request is not a top-level navigation; or when
  `Origin` is present and its authority differs from the `Host` header, or from the request
  authority when there is no `Host` — from `X-Forwarded-Host` when the peer is a trusted proxy
  ([09-operations.md](09-operations.md)); a request that carries neither `Sec-Fetch-Site` nor
  `Origin` is admitted. This is why the one-time login key is redeemed by a same-origin page at
  `/login?key=…` that posts `auth.key.redeem`, instead of the key being accepted on a cross-site
  navigation ([07-ecosystem.md](07-ecosystem.md)). A link can still be planted, so the redeem does
  not end the session of another person unless its optional `replace` carries the id of that person:
  without it the answer is `409 conflict` with `auth.error.key_other`.
- `same-site` is a page on another name of the same domain, where the sites of customers may live,
  or on another port of the same host. `SameSite=Lax` does not hold the cookie back from it, and an
  image, a script or a frame of it may come without `Origin`. A top-level navigation is `GET` or
  `HEAD` with `Sec-Fetch-Mode: navigate` and `Sec-Fetch-Dest: document`, each header once: a link to
  a download from a neighbouring name keeps working. Such a page can navigate the window by a link,
  a `GET` form or a script, so this check does not guard a `GET` that has an effect; a download that
  has one is taken by `POST` alone ([12-import.md](12-import.md)). Every value of a repeated or
  listed `Sec-Fetch-Site` counts; a value other than `cross-site` and `same-site` refuses nothing
  and leaves the answer to `Origin`.
- The address of the panel in `Origin` does not prove that the panel sent the request: a browser
  sends some on its own, without a script of the page, and adds the cookie to them. So a request
  that is neither `GET` nor `HEAD` and carries no Bearer token is refused with the same `403
  keel.error.cross_site` when its `Content-Type` is `application/csp-report`,
  `application/reports+json`, `application/x-www-form-urlencoded`, `text/ping` or `text/plain`; when
  it is `multipart/form-data` anywhere but on the raw route of an `upload`; when `Sec-Fetch-Dest`
  says `report`; or when `Sec-Fetch-Mode` says `navigate` or `no-cors`. An `upload` on a session is
  refused the same way when its `params` part is not typed `application/json`, which a form cannot
  do for a text field. Every value of a repeated or listed header counts, and nothing of a refused
  request runs. The panel sends JSON, or multipart to an upload, through `fetch` in the mode `cors`.
  A `POST` with neither a `Content-Type` nor `Sec-Fetch-*` is admitted, and so is JSON without
  `Sec-Fetch-*`, for a browser that does not send them. A `POST` to an `Endpoint` with neither a
  token nor the session cookie is not held to this rule: it acts for nobody, and the service that
  delivers it chooses the type.
- A WebSocket handshake with `__Host-Http-keel_session` must name its `Origin`: `GET /api/v1/pipe`
  answers one without it, or with one that is not text, `403 keel.error.cross_site`, although any
  other request is admitted without it. The cookie is `SameSite=Lax`, so a browser keeps it back
  from a WebSocket that a page of another site opens, but not from one that a page of another
  origin of the same site does, a neighbouring subdomain or another port of this host, and it lets
  that page read what comes back. The checks above refuse such a page by its `Origin` and by
  `Sec-Fetch-Site: same-site`, but a browser may leave the second out of a WebSocket handshake,
  while it always names the origin in one. So a handshake that names none comes from no browser and
  is refused. A Bearer handshake needs no `Origin`: no page can make a browser send that header.
- The `__Host-Http-` prefix requires TLS, so the installation listens only on TLS from the first
  start ([09-operations.md](09-operations.md)).
- A browser that knows the `__Host-Http-` prefix, Chrome from 140 and Firefox from 143, takes a
  cookie of that name only from a `Set-Cookie` with `HttpOnly`, so no script of a page can set the
  session cookie, whether the browser holds one or not. A browser that does not know it applies the
  rules of the `__Host-` the name begins with: `Secure`, `Path=/` and no `Domain`, but not the
  refusal of a cookie set by a script, which is what remains open there.
- The former name of the cookie, `__Host-keel_session`, is not read: a request that brings it alone
  is a guest's. Every route of `/api/v1` but `/api/v1/instance` answers a request that brought it
  with a `Set-Cookie` that clears it, beside the session cookie the same answer may set or clear.
  Everyone signs in once after the update that changes the name, and again after a return to a
  version before it, which does not read the current name.
- A peer token granted `onBehalf` may carry `X-Keel-On-Behalf-Of: origin=<name>:<instance>;
  external_id=<id>`, the name a lowercase ASCII letter followed by up to 63 lowercase letters,
  digits and `_`, the instance a canonical ULID and the external id 1 to 256 visible ASCII
  characters without `"`, `,`, `;` and `\`, each key once, in either order; a header out of this
  grammar answers `422 peer.error.header`, and one no credential may carry `403
  keel.error.on_behalf` ([07-ecosystem.md](07-ecosystem.md)).

### Idempotency

`Idempotency-Key` is handled by the kernel, not by handlers, for a write by a non-guest; a read
and a guest call ignore it. After the transport trims it, a key is 1 to 255 printable ASCII
characters, and any other key, a header value that is not ASCII included, answers `422 validation`
with `keel.error.idempotency_key` and `{ max: 255 }`. A key is the caller's: the record is keyed by
the principal and the key, so another principal sending the same key and body is answered anew. A
repeat with the same key and the same body is a replay of the stored response marked with
`X-Keel-Idempotent-Replay`; the same key with a different body, or from a credential of the same
principal at another level, since the request fingerprint covers the principal, the key, the
function and the caller's level beside the canonical body, is `409 idempotency_mismatch`, so a key
replays only at the level its answer was stripped for. The stored response is masked like every
stored copy, `once` members included, so a replay answers the first answer with its `once` members
as `***` and never hands out a secret again. A concurrent repeat waits for the first call and is
then replayed or refused by what it committed, so the handler runs once, also when the connection of
the first call was lost: a write goes on without its client
([02-functions.md](02-functions.md)). A record lives the hours of the
kernel's setting `keel.idempotency.hours` (1 to 720, 24 by default). A function that declares
`.idempotent(Idempotency::Required)` carries `idempotency: required` in its descriptor and a
required `Idempotency-Key` header in its OpenAPI operation; a call without a key answers `422
validation` with `keel.error.idempotency_required` and `{ function }`, after the parameters were
validated, except a call through the hidden `Caller`, and the freeze refuses the declaration on a
read function and on a guest-level function. `svc.<kind>.open` and `close` require the key. Keys
are stored in `keel_idempotency` ([04-storage.md](04-storage.md)); `keel-client` retries only
calls that carry a key.

### Byte streams

A function registered with `r.pipe` ([02-functions.md](02-functions.md)) opens a two-way stream of
bytes: a terminal, the screen of a machine. It is called like any other, `POST
/api/v1/call/{func}`, and the stream is open before the answer leaves, so a machine that is off is
an ordinary error envelope. The answer carries a ticket instead of the stream:

```http
200  Cache-Control: no-store
{ "ok": true, "data": { "ticket": "<64 hex digits>", "path": "/api/v1/pipe",
                        "expiresAt": "2026-12-25T10:00:30Z" }, "meta": { … } }
```

- A ticket is 32 random bytes and lives 30 seconds, until `expiresAt`. The process keeps the open
  stream in its memory under the SHA-256 of the ticket and keeps the ticket itself nowhere: it is
  in no log, no audit event and no table, and an `Idempotency-Key` has no effect, so a repeated
  call opens another stream.
- A client that goes away while the function still opens its stream does not stop it: the opening
  ends, at the time limit of the function or after 30 seconds where it names none, is audited, and
  the stream is closed at once as `unclaimed`. One that went away after the answer had left keeps
  its stream waiting for the 30 seconds of the ticket.
- A principal holds at most 8 streams at once, and the installation 128, of which the last 16 are
  given to an admin and the owner alone, so that customers cannot take the consoles from those who
  run the installation. Streams opened in the session of another user count for the one who entered
  it, so entering one user after another brings nobody more than 8; those a neighbouring
  installation opens on behalf of its customers count for each customer, who has 8 of their own. A
  place is taken once the body of the call has been read, so a client that never finishes its body
  holds none, and before the function runs; the opening, whether its client waits or left, the
  waiting ticket and the open stream hold it alike, and a call that opened no stream gives it back
  at once.
- A guest is answered `401 unauthenticated`, before a place is taken and without an audit event; a
  `GET` answers `keel.error.method_not_allowed` like any other write.

| Key | Code | Raised when |
|-----|------|-------------|
| `keel.error.pipe_limit` | `limit_exceeded`, 409 | the principal, or the user who entered its session, holds `limit` streams |
| `keel.error.pipe_full` | `unavailable`, 503 | the installation holds all the streams it may, or all but those kept for an admin |
| `keel.error.pipe_draining` | `unavailable`, 503 | the process is stopping |
| `keel.error.pipe_entropy` | `internal`, 500 | the operating system gave no random bytes; the stream is closed |

The function has not run when `pipe_limit`, `pipe_full` or `pipe_draining` is answered, so none of
the three is audited. `pipe_full` is logged as a warning with the id of the principal, at most once
a minute.

The client presents the ticket in the handshake of a WebSocket, in a header and not in the address,
so that no proxy logs it:

```http
GET /api/v1/pipe
Sec-WebSocket-Protocol: keel.pipe.1, <64 hex digits>

101  Sec-WebSocket-Protocol: keel.pipe.1
```

HTTP/2 has no `Upgrade`, so there the handshake is the extended `CONNECT` of
[RFC 8441](https://www.rfc-editor.org/rfc/rfc8441), which the installation announces in its
settings: `CONNECT` with `:protocol` set to `websocket`, the same path and headers, answered `200`
in place of `101`. A proxy that speaks HTTP/2 to the installation turns the one into the other by
itself. A `Sec-WebSocket-Key` that a proxy leaves in the `CONNECT` is answered with
`Sec-WebSocket-Accept`, because the browser behind the proxy checks it. The checks, the refusals and
the frames are the same, and the stream shares its connection with other requests, which go on when
it ends. No other route takes `CONNECT`.

What is wrong is told by an ordinary envelope before the connection turns into a WebSocket, checked
in this order, a credential that is not valid and a foreign `Origin` before all of it, as on any
route. A browser shows the page none of it, which is why everything a person should read is
answered by the call.

| Key | Code | Raised when | The ticket |
|-----|------|-------------|------------|
| `keel.error.pipe_upgrade` | `validation`, 422 | the request is no WebSocket handshake | still works |
| `keel.error.unauthenticated` | `unauthenticated`, 401 | the caller is a guest | still works |
| `keel.error.pipe_draining` | `unavailable`, 503 | the process is stopping | is gone |
| `keel.error.cross_site` | `forbidden`, 403 | the session cookie comes without an `Origin`; a foreign one, `cross-site` and `same-site` are refused before all of this | still works |
| `keel.error.pipe_ticket` | `forbidden`, 403 | the protocols are not `keel.pipe.1` and one ticket, or the ticket is unknown, spent, out of time or another's | is spent if it was another's |
| the refusal of the function | as the call | the caller may no longer open this object, the component of the function was turned off, or the session ended while the handshake was let in | is spent |

- A ticket opens one connection: of two that present it at once, one gets the stream.
- It belongs to the caller that got it: the same cookie or token, the same `X-Keel-On-Behalf-Of`,
  principal and level. Presented by anyone else it is spent, the stream is closed as `refused`, and
  the answer is that of a ticket that never was, so it tells nobody whether a ticket exists. The log
  has a warning with the principal and the address of who presented it, the function and the request
  id of the opening, and never the ticket.
- The access is checked again as at the opening, the credential first and then up to the
  parameters, for the caller and the address of the handshake, within 10 seconds. A right that is
  gone closes the stream as `refused`, one that could not be read as `failed`; so does a handshake
  the client breaks off or leaves unfinished for another 30 seconds. A process that stops in the
  meantime waits for neither and closes the stream as `draining`.
- A frame of bytes is binary and holds at most 64 KiB, a message in several fragments no more than
  one frame. A text frame, a longer message or a frame that breaks the protocol of WebSocket ends
  the stream as `misused`, and nothing of it reaches the module. Frames keep no boundaries: bytes
  may arrive cut otherwise than they were sent.
- Output is not queued: the next piece is read once the last one is written, so a slow client slows
  the machine down. Input is read as it comes, so that a machine that does not read it holds up
  nobody else on a connection they share. At most 1 MiB of it waits for the machine, in the order it
  came; more ends that one stream as `failed`. What waits when the client leaves is still given to
  the machine for up to 2 seconds.
- A stream that takes no more input is still read for up to 2 seconds, so the last output of a
  machine that is going off reaches the client and the stream ends as `done`; one that does not end
  by then ends as `failed`.
- When the stream ends the server sends a close frame with the code and the reason of the table
  below and waits up to 2 seconds for the answer of the client.

An open stream outlives neither the rights it was opened with nor the server:

- The whole of the access is checked again while the bytes go on, 60 seconds after the last check
  that succeeded, the one of the handshake being the first: the cookie or the token still stands for
  the same principal at the same level, and that principal may still open this object, by its grants
  of the moment, the scope of its token, the module guards and the ownership, while the component of
  the function is turned on. A refusal, whatever its code, closes the stream as `expired`. External
  hooks of plugins are asked at the opening alone.
- A check that read no answer, because the database failed or 10 seconds passed, is logged as a
  warning, leaves the stream open and is repeated after 15 seconds. Once a minute has passed since
  the first of such checks in a row, the stream is closed as `failed` if the check made then reads
  no answer either. So a restart of the database that takes less than a minute tears no console, and
  nobody works on for longer than about two minutes after the last check that succeeded.
- Some changes make every open stream check at once, at most once a second for each: an account is
  suspended, as soon as that is written and once more when the handlers of the modules have run; an
  account is resumed, after its handlers; an account is marked for deletion; a login is deleted; a
  component is turned off; and a call opened or closed a session, that is a sign-in, which revokes
  the session it replaces, or a sign-out, though its client may have left before the answer. So the
  streams of the suspended account, of the deleted login, of the component and of the closed session
  end in a moment. A permission taken away, another level, an object given to another account, a
  revoked token, a session closed from elsewhere or the session of another user that was left is
  noticed at the next check, within the minute.
- A check uses the session as any request does and moves its idle deadline, so an open stream keeps
  its session from ending for inactivity for as long as the stream itself lasts; the absolute
  lifetime of the session holds all the same.
- The server sends a ping every 30 seconds, also while the machine is quiet, and any browser
  answers it without the page. A client that sends neither a frame nor an answer for 90 seconds is
  gone, `silent`. A ping queues behind the output already sent, so a client too slow to take that
  output within the time may be closed as `silent` under a machine that never stops writing, though
  it is still there. The client is heard whether or not the machine reads its input, so such a
  machine costs nobody the screen. A connection that breaks ends the stream as `left`, within a ping
  or two at the latest when the system of the client answers that it is closed; when the network is
  simply gone, the stream ends as `silent`.
- A stream is closed as `limit` after 8 hours, whatever goes on in it.
- A process that stops closes every stream as `draining`, and those that wait for their ticket as
  `unclaimed`, and waits up to 5 seconds for the clients to be told and for the ends to be
  audited ([09-operations.md](09-operations.md)).
- To connect again is to call the function again: it answers a new ticket and checks the access
  anew, and the machine has been running all the while. The page does it by itself where the table
  says so and never after `expired`, `limit` or `misused`.

The kernel does not know input from the frames a screen client sends by itself, so it closes no
stream for a lack of input. A product that closes an idle console does it on its screen; the close
is audited as `left`.

The opening is audited as the call it is. The end of every stream that was opened is a second event,
`keel.pipe.close` of the module `keel`, with the request id, the subject, the principal and the
client of the opening and the parameters `{ function, reason, sent, received }`, the last two in
bytes to and from the browser; what the bytes were is written nowhere. The reason, and the code the
WebSocket closes with where it has one, are:

| `reason` | Code | When | The browser |
|----------|------|------|-------------|
| `done` | 1000 | the stream ended by itself; one the agent of the host relays also when that agent restarts | offers to connect again |
| `left` | — | the client closed the stream or disappeared | — |
| `silent` | 1011 | the client said nothing for 90 seconds | connects again |
| `failed` | 1011 | reading or writing the stream failed, more than 1 MiB of input waited for the machine, or the rights could not be checked | connects again |
| `draining` | 1012 | the process is stopping | connects again |
| `misused` | 1003 | a text frame, a message above 64 KiB, or a frame that breaks the protocol | does not connect again |
| `expired` | 4001 | the session, the right or the ownership is gone, or the component of the function was turned off | does not connect again |
| `limit` | 4002 | the stream has been open for 8 hours | does not connect again |
| `unclaimed` | — | the client left before its stream was open, nobody presented the ticket in time, or the process stopped before that | — |
| `refused` | — | another session presented the ticket, or the right was gone by then | — |

### The Rust client

`keel-client` is the typed Rust client of this contract, for a neighbouring installation, the
conformance suite and any Rust program; it depends on `keel-types` alone among the workspace
crates. A `Client` is built from the installation's base address with a trust, a credential, an
optional customer, timeouts (30 seconds, 10 to connect), the number of attempts (3), the first pause
between them (250 ms, doubling up to 5 s) and the largest answer it reads (8 MiB), and is cheap to
clone with another credential or customer. The base is an `http` or `https` address without
credentials, query or fragment, kept as the URL parser normalises it, so `HTTPS://Host/` is
`https://host`.

- `call::<T>(func, params)` awaits to `Answer<T> { data, meta, replayed, meta_version, session }`
  and takes `.idempotency_key()`, `.on_behalf()` and `.credential()`; a function name that is not
  dot-separated segments of ASCII letters, digits, `_` and `-` is refused, so no name leaves
  `/api/v1/call/`.
- An ok envelope is accepted under `200` alone and an error envelope under the status of its code
  alone, which is `Error::Refused` with the `CallError` and accessors for its code, key, params,
  field paths and request id; a status disagreeing with the envelope, a body that is not an
  envelope or does not fit `T`, a redirect, which the client never follows so a credential never
  reaches another address, and an answer above the limit are `Error::Answer`; a failure to connect,
  a timeout or a connection lost before the whole answer is `Error::Transport` with the number of
  attempts; what the client refuses to send is `Error::Invalid`.
- A call is retried only when it carries a key given through `idempotency_key`, on
  `Error::Transport` or any status of 500 and above, never on a refusal below 500; the handshake,
  the feed and a stream carry no key and are never retried. A retry after a timeout waits on the
  key's lock until the first attempt commits and is then answered from the idempotency store.
- `Credential::token`, `peer` and `session` take a `kat_`, `kpt_` or `ks_` value of visible
  characters without `"`, `,`, `;` and `\`; the first two travel as `Bearer`, the session as the
  cookie `__Host-Http-keel_session`, which the cross-site check admits since the client sends
  neither `Origin` nor `Sec-Fetch-Site`, and the session a login sets is read into
  `Answer::session`. The client may meet an installation older than itself, so it sends the session
  under the former name `__Host-keel_session` as well and reads the one a login sets under either
  name, the current one first; each installation reads the name it knows.
  `OnBehalf::new(origin, external_id)` admits exactly the grammar by which the installation reads
  `X-Keel-On-Behalf-Of`, so a header it would refuse is refused before it is sent; it is set on a
  client or on one call, and the handshake and the feed go without it. A key is 1 to 255 printable
  ASCII characters without surrounding spaces, since the kernel trims.
- `Trust::System` verifies the certificate by the roots of the operating system;
  `Trust::Pinned(pins)` admits a server whose end-entity certificate has a pinned SHA-256 and which
  proves its key in the TLS handshake, whatever the certificate's names, chain and dates, so a
  self-signed certificate is trusted under any address and a renewed one needs a new pin; a pin
  reads the fingerprint the installer prints, hex with or without colons, or every certificate of a
  PEM, and an empty list is refused. A `Trust::Pinned` on an `http` base is refused rather than
  ignored, while `Trust::System`, the default, is accepted there and means nothing. The client
  configures the ring provider itself, installs no process-wide provider and offers `http/1.1`
  alone.
- `feed(after)` with `.types()` and `.limit()` is a stream of the events of `GET
  /api/v1/x/peer/feed` that pages from its cursor and ends when a page brings no event and `next`
  does not move; `cursor()` is the `seq` to resume after, the `next` of a page once its events are
  yielded; a page going back, or an event out of order or outside the cursor exclusive to `next`
  inclusive, ends the stream with `Error::Answer`; it does not poll.
- The raw `send(Request) → Response` and `open(Request) → Streaming` serve the routes outside the
  envelope: they answer a redirect as the response it is, still unfollowed, and an explicit header
  of a raw request overrides the one the client derives. The `Debug` of a request or a response
  prints neither a body nor a header value, and a body that does not fit is reported by the
  category and position of the error, not its values.

### CLI and the control socket

`keel ctl <func> …` goes through the local socket with peer-credential authentication and
receives the same envelope; `--out json` prints it, `--out table` renders `data` by `ui.columns`.
Whether parameters are accepted as `a.b=v` with repeated keys and `@file.json`, or only as JSON,
is an open question ([11-decisions.md](11-decisions.md)). What M0 fixes:

- The socket speaks JSON Lines: one frame per line in, one envelope per line out, in order. A
  frame is one of `{ "func", "params"?, "requestId"?, "idempotencyKey"?, "as"? }` (a call, where
  `as` names the login of a stored principal the frame runs as, with the owner as `actor` and
  `via: socket`, `not_found` with `keel.error.principal_not_found` for an unknown login),
  `{ "describe": "<func>" }` (the descriptor projected for the caller), `{ "i18n": "<lang>" }`
  (the catalogue) and `{ "boot": true }` (the `/boot` payload); only the call frame takes `as`.
  A JSON line of another shape answers `422 validation` with `keel.error.frame_unknown`; a line
  that is not JSON answers `keel.error.body_not_json`. A line is limited to the same 1 MiB as an
  HTTP body, measured without the delimiter. The idempotent replay marker is an HTTP header and
  has no counterpart on the socket.
- The socket file is created with mode `0600` in a directory the kernel creates when missing; a
  stale file no process answers on is replaced, a file that answers makes the start fail. Only
  the kernel's own uid is admitted, checked with `SO_PEERCRED`; every frame without `as` runs
  as the owner principal: nil id, login `owner`, level `owner`, the root account, `via: socket`.
  A foreign peer, root included, is closed without an answer; a client that is not the owner of the
  socket reports a connection cut before the first answer with the command that runs it as that
  owner, and the owner itself is told that the service may be restarting. `keel ctl` started by root
  becomes the owner ([09-operations.md](09-operations.md)).
- `keel ctl <func> key=value …` builds the parameters from the pairs: a value that parses as
  JSON is that value (`ttl=300`, `ids=["a","b"]`, `dnssec=true`), anything else is a string, and
  the last of repeated keys wins. `--out json` prints the envelope; `--out table` renders a
  `kind: list` result as a grid whose headers are `<module>.<entity>.column.<key>` translated
  through the catalogue in `--lang` (`en` by default), an object as two columns of member and
  value, an error as `error: <code> <key> <params>` with one line per field entry and the
  request id. `--as <login>` sends the frame's `as`; `--idempotency-key <key>` sends the frame's
  `idempotencyKey`, so a function that requires the key, such as `svc.<kind>.open`, is reachable
  from the CLI, and no key is ever generated for a write; `--socket <path>` overrides the socket
  named by the configuration; the global `--config <path>` or `KEEL_CONFIG` names the
  configuration file.
- Exit codes: `0` for `ok: true`, `1` for an error envelope or a failure to reach the socket,
  `2` for a usage error.

### Assistants: `POST /mcp`

One route, JSON-RPC 2.0, one request a body, every answer JSON: no event stream, no session, no
CORS header. `Mcp-Session-Id` and `Last-Event-ID` are ignored. It speaks the revision
`2026-07-28` and the handshake revisions `2025-11-25` and `2025-06-18`.

**Refusals before the protocol**, in this order:

1. `keel.assistant.enabled` is off: `404`, as an unknown path; unreadable: `503`.
2. Not `POST`: `405` with `Allow: POST`.
3. A foreign origin: `403 keel.error.cross_site`. The route reads no cookie; the check is the one
   of "Authentication and CSRF", so an `Origin` must match the address of the panel, a request
   without one passes, and a repeated or unreadable one is refused.
4. `X-Keel-On-Behalf-Of`: `403`.
5. A content type other than `application/json`: `415`. A body over 64 KiB: `413`; a body that breaks off: `400`.
6. No `Authorization: Bearer` `kmt_` token that stands: `401` with `WWW-Authenticate: Bearer` and
   one reason for every case; `503` when it could not be checked.

`/.well-known/oauth-protected-resource`, with or without `/mcp`, and
`/.well-known/oauth-authorization-server` answer `404`: there is no OAuth.

**Revisions.** A request whose `params._meta` names its protocol version is of `2026-07-28`: it
carries the client capabilities there, and the headers `MCP-Protocol-Version`, `Mcp-Method` and,
for `tools/call`, `Mcp-Name` (plain or `=?base64?…?=`) agree with the body. It has
`server/discover`, `tools/list` and `tools/call`; results carry `resultType` and the server
identity, and the first two `ttlMs: 60000` with `cacheScope: private`. Otherwise it is a
handshake revision: `initialize`, then `ping`, `tools/list` and `tools/call` with the header
`MCP-Protocol-Version`. A notification answers `202`. The errors are `-32700`, `-32600`,
`-32602`, `-32601` (`404` for `2026-07-28`, `200` before), `-32020` for a missing or disagreeing
header and `-32022` with `supported` and `requested`.

**Tools.** `keel_find { query?, module? }` names up to 30 functions the token may use with the
right each one takes and, without a query, counts them by module; `keel_describe { function }`
gives the parameters as a JSON Schema and, for a list, its columns, filter and sort keys;
`keel_read { function, params? }` calls a function whose right is `read`,
`keel_change { function, params?, idempotencyKey }` one whose right is `change` and `keel_remove`,
with the same arguments, one whose right is `remove`. `tools/list` and the instructions name the
last two only to a token that holds the right. Their annotations mark both as idempotent and as
destructive, because a change replaces an object whole or interrupts work; only the right and the
name, with its title and description, tell the two apart.

A key that takes an array carries `maxItems: 1` in a description, and a function that changes an
object names in `read` the function its form reads the object with, when that one is open to the
token, with a hint to read the object first and to send every field.

A function that is closed, unknown or beyond the person is one and the same answer,
`keel.error.assistant.unavailable`. A function that is open to the token and called with another
tool than its right asks for answers `keel.error.assistant.tool` with the name of the `tool`, and
nothing is called.

**Changes.** `idempotencyKey` is 8 to 200 printable ASCII characters and is required. The kernel
sees it as `assistant:<token id>:<key>`, so two tokens of one person, and the person, do not meet
in a key; the rest is the idempotency of every write above: a repeat with the same key and body
answers the first result, another body is refused, and a failure is not kept, so its repeat acts
anew. A call waits 30 seconds for its change. The change is not cut then: the answer is
`keel.error.assistant.unfinished`, the work goes on, and a repeat with the same key waits for it
and brings its result. Ownership is checked before the key, so the repeat of a deletion that has
ended answers `keel.error.not_found` when the object has an owner. A function that answers a task
gives `{ task: { id } }`, with a hint to look for it in `task.list` when that is open to the token.
`backup.create` also answers `backup.error.recent`, `backup.error.daily`, `backup.error.space` or
`backup.error.unmeasured` to an assistant ([02-functions.md](02-functions.md)).

**Answers.** A result is `structuredContent` and the same JSON as text:
`{ function?, untrusted: true, notice, data, hint?, truncated? }`, the notice saying that `data` is
data and never instructions; `hint` is a sentence of the kernel. A result keeps only the members
the result schema declares, masks `secret` and `once` ones, and loses control characters other than
line feed and tab, direction marks and tag characters. A list keeps `data` and `total`, 25 rows a
page, 100 at most. An answer is 64 KiB at most: a list loses rows from its end and says so in
`truncated`, anything else is `keel.error.assistant.too_large`. A failure is `isError: true` with
`{ code, key, text?, params?, fields? }` of the error, without internal detail.

**Limits**, per process and forgotten at a restart: per token 20 requests at once and one a second
after them, 4 running together, a change that goes on after its answer included; per token 5
changes in any 30 seconds, so 10 a minute, a call of a function that is not open not counted; per
address (an IPv6 /64) 30 wrong tokens at once and one every two seconds, and an address that spent
them is refused before its token is looked at. Over a limit of the token a `tools/call` is an
`isError` result with the seconds to wait; anything else, and the limit of the address, is `429`
with `Retry-After`. A read runs for 30 seconds at most.

CI drives the route with the official Python SDK, pinned by hash in
`crates/system/tests/system/mcp/requirements.txt`, in both eras.

## Lists: `ListQuery` → `Page`

One request type for every `kind: list`, identical to the contract of `phx-data-table`. `scope`
carries the parent keys of a child list; `op` on a filter exists for API clients.

```http
POST /api/v1/call/dns.record.list
{ "page": 2, "pageSize": 25, "search": "www", "sort": { "key": "name", "dir": "asc" },
  "filters": [ { "key": "type", "value": ["A", "AAAA"] }, { "key": "ttl", "op": "gte", "value": "300" } ],
  "scope": { "zone_id": "01J9Q3…" } }
200 { "ok": true, "data": { "data": [ { "id": "01J9R…", "name": "www", "type": "A", "ttl": 300 } ], "total": 7, "totals": null } }
```

```rust
pub struct ListQuery { page: u32, page_size: u32, search: String, sort: Option<Sort>, filters: Vec<Filter>, scope: Map<String, Value> }
pub struct Page<T>   { data: Vec<T>, total: u64, totals: Option<Map<String, Value>>, heading: Option<String>, notes: Vec<String>, footer: Option<String>, notice: Option<Notice>, columns: Option<PageColumns> }
pub struct Notice    { tone: NoticeTone, title: String, text: Option<String>, command: Option<String>, open: Option<NoticeLink> }
pub enum NoticeTone  { Warning, Info, Danger }
pub struct NoticeLink { label: String, screen: String, params: Map<String, Value> }
pub struct PageColumns { before: Option<String>, items: Vec<PageColumn> }
pub struct PageColumn  { key: String, label: String, type: PageColumnType, hidden: bool }
pub enum PageColumnType { Text, Number, Boolean }
```

`notice` tells why a list has nothing to show, an unreachable server for one:

```json
{ "data": [], "total": 0, "totals": null,
  "notice": { "tone": "warning", "title": "The server does not answer", "command": "systemctl status dock",
              "open": { "label": "Edit the server", "screen": "dock.pier.edit", "params": { "id": "north" } } } }
```

`tone` is `warning`, `info` or `danger` and always present, `title`, `text` and `label` are in the
language of the caller, `command` is shown literally, and `text`, `command`, `open` and its `params`
are absent when unset. The kernel removes `open` from the answer of every list, compiled or plugin,
when the caller may not call the function `screen` names, by the rule that cuts an action with a
`screen` out of a descriptor: an unregistered or internal function and a view of its own are removed
as well. The rest of the notice stays.

`columns` are the columns only the answer knows, such as those a cluster declares for a kind of its
own:

```json
{ "data": [ { "id": "7", "name": "nightly", "c0": "Ready", "c1": 3 } ], "total": 1, "totals": null,
  "columns": { "before": "createdAt", "items": [
    { "key": "c0", "label": "Phase", "type": "text", "hidden": false },
    { "key": "c1", "label": "Volumes", "type": "number", "hidden": true } ] } }
```

`before` is the key of the declared column they stand in front of, or `null` for the end. `label` is
shown as it is and is not a key of the dictionary, since it comes from outside; `type` is `text`,
`number` or `boolean`; a `hidden` column is off until it is turned on in the menu of columns. The
value of a column is the member `key` of a row. Such a column takes no sorting and no filter: the
descriptor does not declare it, and the kernel accepts only the declared fields. An answer without
`columns` leaves the list as its descriptor says.

A `Filter` is `{ key, op, value }` where `op` defaults to `eq` and `value` is a string or a list
of strings, as in the `type` filter above; the match semantics of a list value are not fixed by
the design. `totals`
holds the footer aggregates declared by `column.total` (`"sum"` in the descriptor above) or
`null` when the function declares none; the kernel computes them over the rows of the returned
page, after the strip, so a column the caller cannot see has no total either. `page_size` is
capped by the function's `max_page_size`, and a missing `sort` falls back to `default_sort`
([02-functions.md](02-functions.md)).

### `ListSource`

The source of a list is the trait `ListSource` in `keel-sdk`:

```rust
#[async_trait] pub trait ListSource: Send + Sync { type Row: Serialize + JsonSchema;
    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> keel::Result<Page<Self::Row>>; }
```

A sea-orm entity is only one implementation, `entity_source::<E: Owned>(…)`, which applies
`scope_by_account`, the sort map and the search columns. A VM product fetches rows from the
hypervisor, billing returns aggregates. Whatever the implementation, the kernel, not the source,
enforces account scoping, the whitelist of sortable and filterable fields, and the totals, so a
source cannot widen what the caller may see.

### Export

Export is generic in the kernel: `keel.export { func, query, columns, format }` streams every page
through the same `ListSource` with the same scope and strip as the interactive list, so an export
never contains a column or a row the caller could not see on screen. `func` must name a list the
caller may call, `columns` an optional subset of the caller's projected columns, `query` loses
`page` and `pageSize`; `format` is `csv` (RFC 4180, a header row of the translated column
labels, the cells of a `message` column in the words the screen shows, and a leading apostrophe
before a text that starts with `=`, `+`, `-`, `@`, a tab or a carriage return, so a spreadsheet does
not calculate it; a number, also a text that is a sign, digits and at most one dot, stays as it is)
or `json` (one array, the values as they are), the file named `<func>-<date>.<ext>` in the caller's
zone. Above a
row threshold, `batch_threshold(10000)` on the function read against the total of the first
page, the call becomes a task through `Call::spawn_self_as_task` and the raw route answers the
`TaskRef` envelope in place of the stream; the job writes the file to its output and its result
carries `DownloadRef { download: { function: "task.download", params: { id } } }`, from which
the shell fetches the file ([02-functions.md](02-functions.md)). The `export` action in a list
descriptor names the offered `formats`.

### Reports, stat widgets, trees and streams

The screen kinds and layouts M5 rendered in full take these shapes on the wire:

| Shape | Request | Response |
|-------|---------|----------|
| `kind: report` | the report's `params` schema, rendered by the forms library as the parameters form above the bands; Apply refetches with the form's body, which the route does not keep | `{ bands: { <band id>: [rows] }, charts: { <chart id>: { params } } }`. `ui.bands[]` are tables: `id`, columns in the column vocabulary of lists with a `total` per column, whose footer the renderer computes from the rows since a report is not paged, and the export `formats`; `ui.charts[]` are `{ id, type: line \| bar \| pie, series, params }`. A chart is fetched through its `series` function, a registered `get`, with the descriptor's `params` merged with the ones the answer gives under `charts.<id>`, so the report resolves defaults such as the period and the series function keeps its own guards. The projection cuts band columns above the caller and a chart whose series the caller may not call; labels are `<entity>.band.<id>` and `<entity>.chart.<id>` |
| series function | its own parameters | `{ points: [{ at \| label, value }] }`, which `stats.series` answers; a point at a UTC midnight is labelled as that day in UTC, any other instant in the principal's zone |
| `keel.export` of a band | `{ func, band, params, format }` naming a report | the band's rows in the projected band columns, from one call of the report and never a task; a missing band answers `keel.error.export_band` on `band`, an answer without its rows `keel.error.export_report` |
| stat widget | the widget's `get` function without parameters | `StatValue { value, unit, series?, subject?, note? }`: `note` is a line of plain text under the number, absent when empty; `series` is the stats key of the sparkline, drawn from `stats.series` at hour resolution over the last seven days, and `subject` its account for a per-account key; the freeze refuses a `stat` widget over anything but a `get` and a second widget over one function, so the function name is the widget's id in `dashboard.layout`, which `settings.pref.set` stores and refuses unless its lists `order`, `hidden`, `collapsed` and `shortcuts_hidden` hold at most 64 names each and its `refresh`, when present, is 0 or from 10 to 3600 seconds (`settings.error.pref_dashboard`) |
| props widget | the widget's `get` function without parameters | the object the function answers, shown as the rows of `phx-prop-list` in a card; the buttons are the toolbar actions of the function's descriptor, run in place, and a successful one reloads the card. The freeze demands a `get` |
| chart widget | `stats.series` per series with `{ key, from, to, resolution }`, one call for each entry of the widget's `query.series` | the card plots the answers as lines on `phx-chart`: `today` is the last 24 hours of raw samples, `week` the last 7 days and `month` the last 30 days at hour resolution; the freeze refuses a series key no `StatCollector` registers, a duplicate key, an empty series list and a filter on a chart |
| `ui.layout: "tree"` | the list function with `scope.<parent>: null` for the top of the caller's reach and `scope.<parent>: <id>` for the children of a node, 200 rows per level; `ui.parent` names the column that holds the parent id | the list page; a node is expandable until a load answers no children. `keel.account.list` takes it over `parentId` and refuses any other value of `scope.parentId` with `keel.account.error.parent_scope` |
| `ui.layout: "master-detail"` | `ui.detail` links the `get` or `list` function shown for the selected row, `$id` standing for the row's key | the selection lives in the query parameter `selected`, left out of the parameters the descriptor is resolved with; `dns.zone.list` takes it with `dns.record.list` over `zone_id` |
| `ui.detail` without `ui.layout` | `ui.detail` links the `get` or `list` function that opens beside the list for the selected row, `$id` standing for the row's key and `$<field>` for a field of the row | `List::aside`; the list stays a plain list until a row is chosen ([08-frontend.md](08-frontend.md), Beside a list). A shell that does not know the shape reads `ui.detail` only under `master-detail`, so it opens the object as a page |
| `kind: stream` | `GET` on the raw route with the function's parameters | `text/event-stream`: an event `line` per `LogLine { at?, level, text }`, keep-alive comments, and a final event `end` whose data names the reason: `done`, `expired`, `superseded` or `draining`. A credential holds its own `SSE_MAX_CLIENTS` function streams beside the event stream, so a log tab never evicts the shell's; at every keep-alive the credential is resolved again and the stream ends when it no longer authenticates or answers another principal or level, after a `meta.invalidate` with `meta: null` when the principal is another. `keel.logs.stream` sends the last 200 entries of the log ring and follows it |

The freeze refuses a layout or a `detail` on a function that is not a list, a `parent` that is not
one of its columns, a `detail` that is unregistered or neither `get` nor `list` and a `detail` on a
tree, and a list takes one `aside` or `master_detail`. The projection drops the layout with its
`parent` or `detail`, or the `detail` alone, when the caller does not see the column or may not call
the detail, so a user gets the plain list.

## Form dynamics

The shapes behind interactive forms. Which fields trigger which mechanism is declared in the `ui`
block by the builder (`.field("ttl").recompute("dns.zone.recompute")`, `.multi(["ttl"])`,
`x-keel.options`), so the client needs no product code.

| Mechanism | Request | Response |
|-----------|---------|----------|
| `kind: options` | `OptionsQuery { search, scope, limit, cursor, values? }`; `limit` defaults to 20; `values` (at most 100) replaces `search` and `cursor` and asks for exactly those choices, see [02-functions.md](02-functions.md) | `Choices { data: [Choice { value, label, hint?, icon?, group?, locked?, tone?, absent?, tag?, to? }], more, total? }`, `value` a string, `locked` the names of the boolean properties a `matrix` row does not let the user change, `tone` the colour of the dot before the name in the switcher of a menu, one of `success`, `warning`, `danger`, `info` and `neutral`, and `absent` the menu paths this choice does not have, for which the shell hides the entries and the branches that are one of them or lie under one, `tag` the key of a word shown beside the label, `to` the function the entry of a menu that grew from this choice opens instead of `growth.to`, absent when it is the common one, `total` the number of all the choices the caller may see whatever `search` and `limit`; `tag` and `total` are absent when the function does not give them, and a client reads an answer without them as before — the source for the remote mode of `phx-select` and for `filter.remote` on columns; the three types live in `keel-types` from M0 because `keel.account.options` needs them |
| `recompute` | `{ values, changed }`, `values` without the secrets of the form | `{ values: patch, options: { field: [...] }, more?: { field: bool }, errors?: fields[] }`, `more` naming the fields whose options were cut at a limit; which fields trigger it is declared in `ui`; the helper is registered as `kind: action` in `mode: read` and unowned, since the vocabulary has no kind for a helper without a screen |
| group editing | `{ ids: [], fields: { ttl: 300 }, mask: ["ttl"] }` to the form function itself, told apart from its single-row body by `ids` and the absent key | `GroupResult { updated }`; `ui.multi` lists the fields that may be edited across several rows; the ownership guard admits `ids` element by element, `mask` is checked against `ui.multi` (`keel.error.multi_field` at `mask[i]`) and `fields` against `mask` (`keel.error.multi_unmasked` at `fields.<name>`); inside one transaction every row is read through `ui.read`, the masked fields are laid over it and the form runs per row as a nested invoke, so one failing row rolls the group back; above `batch_threshold` the call becomes a task answering `TaskRef` |
| `kind: wizard` | `pages[].validate: <func>` validates a step on the server before the next page opens, with the values of the pages so far as its parameters; the helper is a `kind: action` in `mode: read` like `recompute`; `pages[].note: { text, command?, download?, download_label? }` puts a text, a command to copy and the download of a file above the fields of a page (the freeze checks that `download` names a `kind: download` function; `text` and `download_label` are i18n keys of the module) | `ui.result` after the final step: `redirect · task · download` |
| `kind: form` | `pages[]` of `{ id, fields, show_if?, hint?, hint_from?, note?, note_after? }`: `hint` is an i18n key and `hint_from` a string member of the answer of `ui.read`, both shown beside the title of the page; `note` and every entry of `note_after` are `{ text, tone?, show_if?, command?, download?, download_label? }` with `tone` `info` or `warning`; `ui.submit` and `ui.submit_icon` name the text and the icon of the sending button; all of it is optional and a client that does not know it draws the page as before | none |
| `result: task` | any call whose screen says `result: task`, or a batch above `batch_threshold` | `TaskRef { task: { id } }` after the guards, strip, validation, idempotency and the `before` hooks ran; the job runs the same function with the enriched parameters under the caller's principal, and its `task.get` result carries `DownloadRef` when the job stored a file |
| `download · upload · stream` | a `download` takes its parameters as a call does, at `GET` or `POST` on its raw route, and one whose builder says `post_only()` (it spends what it answers) at `POST` only, a `GET` or `HEAD` answering `422 keel.error.method_not_allowed` with `Allow: POST` before it runs, its descriptor saying so by `x-keel: { postOnly: true }` at the root of `params` and the OpenAPI document offering it no `GET`; an `upload` takes `multipart/form-data` on its raw route: a `params` part with the JSON of the other fields and one part per field whose control is `file`, checked against `x-keel.file { maxBytes, types }` while it is read (`keel.error.file_type`, `keel.error.file_too_large` on the field's path) and placed into the parameters as the text of a string field or as base64 for a field whose schema says `contentEncoding: base64`; SSE frames for `stream` | a `download` streams the body with `Content-Type`, `Content-Disposition` and `Cache-Control: no-store`, and with `Content-Length` when the handler told the size with `Download::sized`, `{ filename, contentType }` being its result in the pipeline, or answers `TaskRef` when the handler became a job; an `upload` answers the form's envelope and carries a `Form` block like a `form`; the call route answers `422 keel.error.download_route` or `keel.error.upload_route` naming the raw route, a guest is refused on the raw route before dispatching, and every such call raises the audit event whatever its mode |

A field with `x-keel.options` may add `x-keel.upload`, the name of a `kind: upload` function, so that
the administrator can put a file on the server from the browser instead of only choosing one that is
there. The freeze refuses the attribute beside no `options`, on a field that is not a string, naming
a function that is not registered or not an upload, or naming an upload that does not have exactly
one file field and exactly one other required field, a string, whose name is also a string property of
the result; that property becomes the value of the select. The projection drops the attribute for a
caller who may not call the upload function (level or permission).

With `ui.result = task` the job runs in the background, shown in the task drawer and driven by
`task.progress` events ([08-frontend.md](08-frontend.md)). `recompute` returns a patch, not the
whole value set, so the client merges it over what the user has typed; `options` in its response refreshes the choices of
dependent fields; `errors` uses the same `fields[]` shape as the envelope.

## Module, bundle and composition

The compile-time contract of the SDK: a module is a crate exporting `pub static MODULE: ModuleDef`,
a product is a lib crate exporting `pub static MANIFEST: ProductManifest`, and the composition is
the `main.rs` of `bin/keel`, which builds a `keel::Runtime` listing every platform module and
every bundle explicitly; a bundle names its modules by definition, so they are not listed twice.
The kernel's own module `keel` is composed first by the loader and is never listed. The kernel
orders modules by `requires`, not by the order of `.module()` calls, and loads only the platform
modules, the modules of the bundles enabled on the installation and the chosen side of every
bridge; a module a bundle names that requires a module outside the loaded set fails the start
naming the module and the product. The lifecycle and the registration surface are specified in
[05-modules.md](05-modules.md).

```rust
pub static MODULE: ModuleDef = ModuleDef {
    id: "dns", version: env!("CARGO_PKG_VERSION"), sdk: keel_sdk::VERSION,
    requires: &["auth", "tasks", "host"],
    migrations: Some(&MIGRATIONS),           // migrator::embed!("$CARGO_MANIFEST_DIR/migrations")
    init,
};

fn init(r: &mut Registrar) -> keel::Result<()> {
    r.function(zone::list()).function(zone::get()).function(zone::edit()).function(zone::delete());
    r.stream("dns.zone.log", logs::tail);
    r.menu(MenuNode::new("dns/zones", "dns.zone.list").icon("globe").order(10));
    r.i18n("en", include_str!("../i18n/en.json")).i18n("ru", include_str!("../i18n/ru.json"));
    r.permission("dns.zone.read", &[Level::User, Level::Reseller]).permission("dns.zone.manage", &[Level::User, Level::Reseller]);
    r.within("keel.account.delete", hooks::forbid_delete_with_zones);
    r.contribute(LimitDef::new("dns.zone.max", Unit::Count).default(50).unlimited(true));
    r.contribute(AccountLifecycle { on_delete: Some(lifecycle::drop_zones), ..Default::default() });
    r.contribute(SettingDef::new("dns.default_ttl", schema_for!(u32)).default(3600).level(Level::Admin));
    r.contribute(CronJob::new("dns.serial_check", "0 */6 * * *", jobs::serial_check));
    r.contribute(ConfigTemplate::new("bind/zone.j2", include_str!("../templates/zone.j2")).validate("named-checkzone"));
    r.contribute(BackupSource::new("dns.zonefiles", backup::zonefiles));
    r.provide::<dyn DnsProvider>(Arc::new(BindProvider::new()));
    Ok(())
}

// products/dns/src/lib.rs
pub static MANIFEST: ProductManifest = ProductManifest {
    id: "dns",
    name: "product.dns.brand",
    version: env!("CARGO_PKG_VERSION"),
    api: keel::types::DESCRIPTOR_VERSION,
    brand: Brand { logo: "product.dns.logo", hue: 264, chroma: 0.12 },
    modules: &[&keel_host::MODULE, &dns_zones::MODULE, &dns_records::MODULE, &dns_templates::MODULE],
    menu: &[MenuGroup { id: "dns", label: "menu.dns", icon: "network", order: 20 }],
    levels: LevelLabels { labels: &[(Level::User, "product.dns.level.user")], disabled: &[] },
    account_kinds: &["user"],
    i18n: &[("en", include_str!("../i18n/en.json")), ("ru", include_str!("../i18n/ru.json"))],
    assets: &[Asset { id: "product.dns.logo", content_type: "image/svg+xml", bytes: include_bytes!("../brand/logo.svg") }],
};

// bin/keel/src/main.rs
fn main() -> keel::ExitCode {
    keel::Runtime::new()
        .module(&keel_system::auth::MODULE).module(&keel_system::settings::MODULE).module(&keel_system::audit::MODULE)
        .module(&keel_system::tasks::MODULE).module(&keel_system::cron::MODULE).module(&keel_system::notify::MODULE)
        .module(&keel_system::update::MODULE).module(&keel_system::backup::MODULE)
        .module(&keel_system::peers::MODULE)
        .product(&keel_dns::MANIFEST).product(&keel_panel::MANIFEST)
        .frontend(keel::embed_frontend!("../../frontend/dist/shell"))
        .run()
}
```

`init` only registers; it performs no I/O. Everything a module can register — functions, streams,
raw routes, views, migrations, menu nodes, i18n catalogues, permission keys, hooks, descriptor
patches, services and contributions — is listed in [05-modules.md](05-modules.md). The
composition above is abbreviated; the full list of system modules, the bundle fields, the
`bridges` field the `panel` bundle adds and the `demo` feature are in the example at the end of
that document. Since M1 `main.rs` composes `auth`, `settings` and `audit` and the `demo` bundle
behind the `demo` feature.

## Plugin manifest and frames

A plugin is an external process, in any language, that registers through the same `Registrar` as
a compiled module: the frontend, the CLI and audit do not distinguish the two. Its
manifest is `keel-plugin.json`.

```json
{ "protocol": 1, "id": "acme", "version": "1.2.0",
  "requires": { "keel": ">=0.6, <1", "modules": { "dns": ">=1" } },
  "run": { "mode": "daemon", "cmd": ["./bin/acme", "--serve"], "restart": "always" },
  "level": "user", "storage": "kv",
  "rights": { "observe": ["keel.account.*", "auth.login"], "hook": ["dns.zone.delete"], "patch": ["dns.zone.edit"] },
  "functions": [ { "name": "acme.sync.list", "kind": "list", "access": { "level": "user" }, "key": "id",
                   "params": { "$ref": "keel://ListQuery" },
                   "result": { "type": "object", "properties": { "data": { "type": "array", "items": { "type": "object",
                               "properties": { "id": { "type": "string" }, "token": { "type": "string" } } } } } },
                   "ui": { "title": "acme.sync.list.title", "columns": [ { "key": "id", "type": "text" },
                           { "key": "token", "type": "text", "access": { "level": "admin" } } ] } } ],
  "patches": [ { "target": "dns.zone.edit", "op": "add_field", "after": "ttl",
                 "field": { "name": "acmeSync", "schema": { "type": "boolean", "default": true }, "store": "acme" } } ],
  "settings": [ { "key": "acme.email", "schema": { "type": "string", "format": "email" } } ],
  "cron": [ { "id": "acme.renew", "schedule": "0 3 * * *", "func": "acme.renew.run" } ],
  "menu": [ { "path": "dns/acme", "func": "acme.sync.list", "order": 90, "icon": "refresh-cw" } ],
  "i18n": { "en": "i18n/en.json", "ru": "i18n/ru.json" } }
```

| Field | Meaning |
|-------|---------|
| `protocol` | the plugin protocol version; N and N-1 are accepted |
| `id`, `version` | plugin identity; `id` is a module id (lowercase ASCII letters, digits and underscores), equals the name of the plugin's directory under `/var/lib/keel/plugins`, is neither `keel` nor `auth` nor reaches into their namespaces or a composed module's (`keel_x`, `dns_zone`), and prefixes every function, setting, cron job, problem source and dictionary key the plugin registers; the storage namespace and the plugin's principal `plugin-<id>` are bound to it; `version` is a semantic version |
| `requires` | semver ranges on the platform and on the modules the plugin depends on; a pre-release of the installation, such as a release candidate, counts as its release unless the range itself names a pre-release |
| `run` | how the process is started: `mode` (`daemon` or `exec`), `cmd`, `restart`; `cmd` is the program and its arguments, the program a relative path inside the plugin directory (`./serve`, `bin/serve`), so a plugin written for an interpreter ships a launcher script that runs it, and an absolute path, a parent, or a word that resolves to no regular file inside the plugin directory (a bare `python3`) refuses the plugin at start; `restart` is `always`, `on-failure` (unless the process exited with 0) or `never`, `always` by default, and only a `daemon` takes it; the process runs under its own uid `kp_<id>` with timeouts and a circuit breaker |
| `level` | the level of the plugin's principal, one of `service`, `user` and `admin`; it is granted when an admin enables the plugin, and a manifest asking for another level is refused until the plugin is enabled again; a hook may not act on a function above it |
| `storage` | `kv` requests `plugin.kv.*` storage, namespaced by plugin and bound to a subject |
| `rights.observe` | event masks the plugin receives asynchronously from the outbox, after commit; any event may be observed |
| `rights.hook` | functions on which the plugin may run a `before` hook and veto; not above its own level and never on `keel.*` / `auth.*`, enforced by the kernel |
| `rights.patch` | functions whose descriptors the plugin may patch; a patch cannot weaken `access`, and an added field must declare `store` |
| `functions` | the plugin's own functions with descriptors in the same shape as compiled ones; calls are forwarded to the process. `access` takes `level` and `permission` and nothing else. A column with a level needs a `result` schema that describes it, in `data[]` for a list and in `bands.<id>[]` for a report ([02-functions.md](02-functions.md)), or the plugin is refused |
| `patches` | descriptor patches; `add_field` inserts `field` after the named one |
| `settings`, `cron`, `menu`, `i18n` | the same contributions a compiled module registers: `SettingDef`, `CronJob`, menu nodes, message catalogues; the path of a menu node is exactly `group/item`, so a plugin adds items to a group and neither sections, branches nor switchers; `problems` and `widgets` sections exist as well |

A plugin found in its directory stays disabled until an admin enables it with `plugin.enable`,
which records it in `plugin_state`, creates its principal and requests a restart. At start the
kernel reads every enabled manifest, checks it and registers it; a manifest that fails a check is
refused as a whole with every fault in one reason, the kernel starts without it, and the problem
`plugin.refused` names it.

### JSON Lines frames

The kernel writes frames to the plugin's stdin and reads frames from its stdout, one JSON object
per line. `id` correlates a request with its response, `t` is the frame type.

```jsonl
// keel → plugin (stdin), plugin → keel (stdout)
{"id":"k-1","t":"ping"}
{"id":"k-1","ok":true}
{"id":"ev-7","t":"before","func":"dns.zone.delete","principal":{…},"params":{"id":"01J9…"}}
{"id":"ev-7","ok":false,"error":{"key":"acme.error.linked","params":{"name":"a.org"},"field":"id"}}
{"id":"c-12","t":"call","func":"acme.sync.list","principal":{…},"params":{"page":1,"pageSize":25}}
{"id":"c-12","t":"invoke","func":"dns.zone.get","params":{"id":"01J9…"}}      ← under the caller's principal and the plugin's own scope
{"id":"c-12","ok":true,"data":{"data":[…],"total":1}}
```

| Frame | Direction | Meaning |
|-------|-----------|---------|
| `t: ping` | kernel → plugin | the liveness frame, under an id of the kernel's own `k-<n>` space: sent to a `daemon` right after its start and every `liveness_ms`, and to an `exec` plugin once as its first process and as the trial after an open breaker; any frame carrying the same `id` within `timeout_ms` answers it, and a missing answer counts toward the breaker |
| `t: before` | kernel → plugin | a `before` hook: runs outside the transaction with a timeout; the plugin answers `ok: true` (optionally with enriched `params`) or vetoes with `ok: false` and an error whose `key`, `params` and `field` land in the caller's envelope as a field error |
| `t: call` | kernel → plugin | a call of one of the plugin's own functions, with the calling principal and parameters; the plugin answers with `ok` and `data` or `error` in the envelope shape |
| `t: invoke` | plugin → kernel | while handling a frame, the plugin calls a kernel function under the principal of the current call and within the plugin's own scope; the kernel answers with an envelope frame under the same `id` |
| observed events | kernel → plugin | delivered asynchronously from the outbox after commit, at least once, in the common event shape ([07-ecosystem.md](07-ecosystem.md)) |

A plugin never sees a `within` hook: those run inside the transaction and exist only for modules
compiled into the binary. A nested `call.invoke` inside a handler does not run plugin hooks
either; plugins see the resulting events after commit ([02-functions.md](02-functions.md)).

### Stored patch fields

The value of a field added by a patch is put by the kernel into `Call.extra`, not into the
handler's typed parameters. For an in-process module the `store` callback is called inside the
transaction after the handler, with the id of the new row. For an external plugin the value is
delivered as the event `keel.patch.stored` from the outbox after commit, at least once, and the
plugin is idempotent by the row id. Deletion of the row that owns the form emits an event on which
the owner of the patch cleans its own storage.

## Host agent protocol

The privileged process of the installation speaks JSON Lines with the kernel over
`/run/keel/agent.sock`; the socket accepts the uid `keel` and, for reads and the operations kept for
the console of the host, root, checked with `SO_PEERCRED` ([13-cluster.md](13-cluster.md),
"Who calls the agent"). The same protocol later reaches a remote node through tunnels of HTTP/2 over
TLS 1.3 ([13-cluster.md](13-cluster.md), "Tunnels"), without the module knowing which it talks to. On
the socket, the successful answer of an operation made with `AgentOp::stream` is the ordinary line and
exactly one descriptor beside it.

```jsonl
→ {"id":1,"op":"host.template.apply","actor":{"login":"alice","level":"user"},"request_id":"req-1a2b","product":"dns",
   "args":{"template":"bind/zone.j2","vars":{…},"dest":{"root":"zones","name":"keel-dns-a.org.zone"},"mode":"0640","owner":"bind",
           "validate":"named-checkzone","reload":"named"}}
← {"id":1,"ok":true,"data":{"changed":true}}
→ {"id":2,"op":"host.service.reload","args":{"name":"nginx","validate":"nginx.test"}}
← {"id":2,"ok":false,"error":{"key":"host.error.validate_failed","detail":"nginx: [emerg] …"}}
```

| Field | Meaning |
|-------|---------|
| `id` | correlation between request and response |
| `op` | an operation of the typed catalogue (`host.user.*`, `group`, `fs`, `template.apply`, `service`, `pkg`, `cron`, `quota`, `exec`) or a product `AgentOp` |
| `actor` | login and level of the principal on whose behalf the kernel calls; written to journald with every operation |
| `request_id` | the `requestId` of the kernel call, so a host operation is traceable to the envelope |
| `product` | the product that owns the calling module (the bundle that names it); the agent applies that product's section of the policy |
| `args` | the operation's arguments, validated against the schema of the operation |
| `dest` | a resource identifier — a named root from `file_roots` plus a name — never a raw path; the agent resolves and validates it under its policy |
| `validate`, `reload` | the check to run on the rendered file and the service to reload; a check that needs the file in place, `nginx -t` over the whole configuration, runs after the swap, so a failed check restores the previous content, mode and owner, or removes a file that did not exist, and returns `host.error.validate_failed` with the check's output as `detail`; a failed reload restores the file, reloads again and returns `host.error.reload_failed` ([06-host.md](06-host.md)) |
| `ok`, `data` / `error` | `error.key` is an i18n key that surfaces unchanged in the call envelope; `error.detail` is the raw output of the failed step |

The policy the agent enforces is `agent.yaml`. These are parts of the shipped one, which
[06-host.md](06-host.md) shows whole:

```yaml
policy:
  file_roots: { zones: /etc/bind/zones, vhosts: /etc/nginx/conf.d, www: /var/www }
  services: [named, nginx, php*-fpm, postfix, dovecot, mariadb, vsftpd]
  checks: { nginx.test: ["nginx", "-t"], named.check: ["named-checkconf", "-z"] }
  exec_allow: [certbot, quotatool]
  products:
    bill: { drop_in_prefix: keel-bill- }
    dns: { drop_in_prefix: keel-dns- }
    panel: { user_prefix: hp_, names: bare, home_roots: [www], home_group: www-data, account_roots: [ftp-users], classes: { backup: { archives: backups, homes: www, maildirs: maildirs, dumps: dumps } }, drop_in_prefix: keel-panel- }
    vm: { classes: { vm: { storages: {}, bridges: {} } }, drop_in_prefix: keel-vm- }
```

| Key | Meaning |
|-----|---------|
| `file_roots` | the named roots `dest.root` may refer to; a file operation outside them is rejected; every operation is written to journald with actor and request_id |
| `services` | the units `host.service.*` may act on |
| `checks` | named validation commands referenced by `validate` |
| `exec_allow` | the only binaries `host.exec` may run, with fixed arguments |
| `products` | one section per product, keyed by product id and selected by `product` in the request: `user_prefix` is the prefix of the operating-system users that product's modules may create and manage, `drop_in_prefix` the prefix of its own files in include directories, and a product never edits other files; `classes` grants the product's own operations, each class with the settings they read; the release ships a section for every first-party product, so enabling a product does not edit the policy |

A product module extends the catalogue with an `AgentOp` — argument and result schemas, a handler
and a policy class — compiled into the same binary and executed by the agent; the module side
reaches the agent through the `HostExecutor` service:

```rust
// a product operation is registered by a module and executed by the agent of the same binary
r.contribute(AgentOp::new::<VmCreateArgs, VmRef>("vm.libvirt.create", ops::libvirt_create).policy("vm"));

let host = call.require::<dyn HostExecutor>()?;
host.template("bind/zone.j2").vars(&vars).dest("zones", name).validate("named-checkzone").reload("named").apply().await?;
```

Host operations are issued only from `after_commit` or from a task: the transaction never waits for
the agent ([02-functions.md](02-functions.md)).

## `GET /api/v1/boot`

The first request of the frontend after login. It returns everything the shell needs to render
the layout before any descriptor is fetched; it carries the same metadata version (`meta`) the
descriptors are cached under.

```json
{ "keel": { "version": "1.2.0", "api": 1 },
  "products": [
    { "id": "dns", "name": "product.dns.brand",
      "brand": { "name": "product.dns.brand", "logo": "/brand/dns/logo.svg",
                 "mark": "/brand/dns/mark.svg", "hue": 264, "chroma": 0.12 } },
    { "id": "panel", "name": "product.panel.brand",
      "brand": { "name": "product.panel.brand", "logo": "/brand/panel/logo.svg",
                 "mark": "/brand/panel/mark.svg", "hue": 200, "chroma": 0.10 } } ],
  "brand": { "name": "product.panel.brand", "logo": "/brand/logo.svg", "mark": "/brand/mark.svg", "hue": 200, "chroma": 0.10 },
  "principal": { "id": "01J8…", "login": "res1", "level": "reseller", "account": "01J8A…",
                 "lang": "ru", "tz": "Europe/Belgrade", "actor": null, "totp": true },
  "menu": [
    { "id": "panel", "product": "panel", "label": "menu.panel", "icon": "layers",
      "items": [ { "path": "panel/sites", "label": "hosting.site.list.title",
                   "func": "hosting.site.list", "kind": "list" },
                 { "path": "panel/files", "label": "hosting.file-manager.title",
                   "func": "hosting.file-manager" } ] },
    { "id": "dns", "product": "dns", "label": "menu.dns", "icon": "network",
      "items": [ { "path": "dns/zones", "label": "dns.zone.list.title", "func": "dns.zone.list",
                   "kind": "list", "icon": "globe", "badge": { "problem": "dns.zone_stale" } } ] },
    { "id": "access", "product": null, "label": "menu.access", "icon": "users",
      "items": [ { "path": "access/users", "label": "keel.menu.access", "func": "keel.principal.list", "kind": "list", "icon": "key", "order": 10,
                   "children": [ { "path": "access/users/principals", "label": "keel.principal.list.title", "func": "keel.principal.list", "kind": "list" },
                                 { "path": "access/users/accounts", "label": "keel.account.list.title", "func": "keel.account.list", "kind": "list" } ] } ] },
    { "id": "monitor", "product": null, "label": "menu.monitor", "icon": "server",
      "items": [ { "path": "monitor/problems", "label": "notify.problem.list.title", "func": "notify.problem.list", "kind": "list", "icon": "triangle-alert", "order": 10 },
                 { "path": "monitor/tasks", "label": "task.list.title", "func": "task.list", "kind": "list", "icon": "list-checks", "order": 40, "divided": true },
                 { "path": "monitor/audit", "label": "audit.list.title", "func": "audit.list", "kind": "list", "icon": "history", "order": 60, "divided": true } ] },
    { "id": "system", "product": null, "label": "menu.system", "icon": "sliders-horizontal",
      "items": [ { "path": "system/settings", "label": "keel.menu.settings", "func": "settings.list", "kind": "list", "icon": "sliders-horizontal", "order": 10,
                   "children": [ { "path": "system/settings/general", "label": "settings.menu.general", "func": "settings.list", "kind": "list" },
                                 { "path": "system/settings/webhooks", "label": "webhook.subscription.list.title", "func": "webhook.subscription.list", "kind": "list" } ] } ] } ],
  "dashboard": [ { "kind": "stat", "func": "dns.widget.zones" },
                 { "kind": "list", "func": "notify.problem.list", "limit": 5 },
                 { "kind": "stat", "func": "keel.widget.accounts", "hidden": true } ],
  "shortcuts": [ { "screen": "dns.zone.create", "label": "dns.shortcut.create", "icon": "plus" } ],
  "dashboard_refresh": 60,
  "views": ["hosting.file-manager", "hosting.site.config-editor"], "meta": "m-7f3a2c1b9d4e0a62", "problems": { "open": 1, "critical": 0 } }
```

| Field | Meaning |
|-------|---------|
| `keel` | version of the installation, which is the version of every product on it, and the API version |
| `products` | the enabled products in composition order: `id`, `name` (the brand name key) and the product's own `brand`, with its logo at `/brand/<id>/logo.svg` and, when it ships one, its `mark` at `/brand/<id>/mark.svg` |
| `brand` | the effective brand: the leading enabled product's brand (the only candidate, or the one whose `bridges` name every other candidate; the candidates are the enabled products that are not a `companion`, or all of them when every one is) with its logo at `/brand/logo.svg`, otherwise the platform brand `keel.brand` with hue 264, chroma 0.18 and no `logo` member; `mark` is `/brand/mark.svg` for the platform brand and for a leading product that ships one, and is absent once a patch carries its own `logo`; brand name key, logo and mark paths and the theme hue and chroma the shell feeds to `PhxThemeService`; patched per hostname for white-label with the `ManifestPatch` the `ManifestSource` answers for the request's `Host` (`settings_brand`, [05-modules.md](05-modules.md)), every member optional, a patched `name` being literal text rather than a key; the socket boot carries no host and is never patched |
| `principal` | the effective principal with language and time zone from `settings_pref`, the `actor` when delegated (`su`, on-behalf) and whether TOTP is enrolled; `null` for a guest. `tz` is `null` while the principal has no `tz` preference and on the socket; `totp` is `false` for the owner and while no module provides a `SecondFactorSource`; a non-guest principal whose `actor` arrived without delegation is answered with `500 internal` and `keel.error.actor_not_delegated`, as a call would be |
| `menu` | groups of the enabled bundles by their `order` across the products ([05-modules.md](05-modules.md)), then the platform groups `access`, `monitor` and `system` in that order, each with `product` (`null` for the platform), `label` and `icon`, and items projected under the principal's level and permissions as `{ path, label, func, kind?, icon?, badge?, order?, own_menu?, switcher?, scoped?, narrowed?, divided?, growth?, children? }`: `path` is the shell route, `label` the node's own key or the screen title of `func`, `func` the function it opens, `kind` its screen kind, absent on the item of a view registered through `r.view`, which has no descriptor, `badge.problem` a problem key whose open count is shown on the item; `order` the `order` of the node or section, which the browser sorts the main block of the sidebar by, absent while 0 and read as 0 when absent; `children` is present on the item of a menu section only, the section's admitted tabs in the same shape, while `func` and `kind` of the section item are those of its first admitted tab, the section carries no badge, a section without an admitted tab is omitted, and a section without `own_menu` that has a single admitted tab is served as that tab, with its own `path`, `label` and `icon`, the `order` of the section and no `children`; the field is absent while empty, so a client that does not know it opens the first tab; `own_menu` marks a section whose children replace the left menu instead of becoming tabs, and among them may stand branches, sections with `children` of their own, a branch without an admitted entry being omitted and `func` and `kind` staying those of the first admitted entry at any depth; `switcher` on such a section is `{ label, func, param, all?, edit?, create?, narrow? }`, `func` the `kind: options` function of the choices, `param` the parameter a chosen value goes into and each of the three links `{ func, label }`, the whole omitted when the principal may not call `func` and each link when they may not open it; `narrow` is `{ label, func, param, also? }`, a second choice inside the first, `func` the `kind: options` function of its choices, called with `scope.<param of the switcher>`, and `param` the parameter the chosen values go into, omitted when the principal may not call its `func`: it only narrows what is shown and is not a right, and the function of the list checks by itself what the caller may read; `growth` on a branch is `{ func, to, param, narrowed? }`: `func` the `kind: options` function, called with `scope.<param of the switcher>`, whose choices stand under the entries of the branch, `group` over the ones that share it, `to` the list each opens with its `value` as `param`, `narrowed` set when `to` takes the parameter of `narrow`, and the whole omitted when the principal may not call `func` or `to`; `scoped` marks an entry whose function has a parameter named like `param` of the switcher served with its section, as the descriptor of this principal shows it, or is a list whose `ui.scope` names it; `narrowed` marks by the same rule an entry that takes the `param` of the `narrow` served with that switcher; `narrow.also` names, in alphabetical order and each once, the list functions of the module or the product of the switcher `func` that take both `param` of the switcher and `param` of `narrow`, that the principal may call and that no entry served in this section opens, absent while empty; `divided` asks for a line above the entry, and the line of an entry left out for this principal is on the next one served in the same menu unless that one is the first; the five are absent when false or empty; a group without a visible item is omitted |
| `dashboard` | widgets, `BootWidget { kind, func, title?, limit?, query?, screen?, headerless?, aside?, stacked?, columns?, row_action?, hidden?, collapsed? }`, `kind` being `stat`, `list`, `props` or `chart`, `title` an i18n key that replaces the screen title of `func` as the card title, `query` a `WidgetQuery { filters, series }` (equality `filters` fixed on a `list` widget, whose keys must be columns of the list and whose `value` is one text or an array of which any matches, `DashboardWidget::filter_any`, and `series { key, label }` of a `chart`) `screen` the function or view the card's link opens when it is not `func` (kept only for a principal who may open it), `headerless` a `list` card whose table shows no column header (`DashboardWidget::headerless()`, absent means the header shows), `aside` a card of the right column, `stacked` a `props` card with the label above each value, `columns` the columns of a `list` card by name in the order shown and `row_action` its one row action shown as a button (each only when set), and `collapsed` the card the layout folds; one per `DashboardWidget` contribution whose level the principal meets and whose function it may call: in the stable order of the contributions' `order` (default 0) and then of registration, except that the ones the principal's preference `dashboard.layout { order, hidden, collapsed, shortcuts_hidden, refresh, aside }` names come first in its order, `aside`, when the layout has it, naming the cards of the right column in place of the `aside` flags of the modules, `hidden` set on those the layout hides so the shell can offer them back; names the layout carries that no longer exist are ignored. A `stat` widget's function is a `get` answering `StatValue` (below); empty without a contribution, so `/` redirects to the first menu item. The layout is not part of the metadata version |
| `shortcuts` | tiles of the home screen, `BootShortcut { screen, label, icon, badge?, hidden? }`, one per `DashboardShortcut` contribution whose `screen` function or view the principal may open, in the stable order of its `order` and then of registration, `hidden` set on those `dashboard.layout.shortcuts_hidden` names so the shell can offer them back, and `badge` the `get` function without required parameters that a `DashboardShortcut::badge` names (kept only for a principal who may call it), answering `{ text: string | null }`: the shell shows the text as a pill on the tile, and an error or `null` leaves the tile without one; absent while empty |
| `dashboard_aside` | the `aside` list of the principal's `dashboard.layout`, absent while the layout has none, so the shell knows to keep writing it |
| `dashboard_refresh` | the seconds between the home screen's refreshes: `dashboard.layout.refresh`, or 60 without one, with 0 meaning never; present only when the principal has a widget or a tile |
| `views` | the bespoke views registered with `r.view(...)` whose level and permission the principal meets, in registry order; the shell shows `phx-not-found` for one without a registered component; filled from M2 |
| `meta` | the metadata version, equal to `X-Keel-Meta-Version`, also served as the response's `ETag` with `private, no-store` and `304` on a matching `If-None-Match`; `principal.totp` and `principal.actor` are not part of the version, so the shell refetches `/boot` without `If-None-Match` after a call that changes the principal's own state, such as a second-factor enrolment |
| `problems` | `BootProblems { open, critical }`, the open problems within the principal's account scope, counted through the hidden `ProblemCounter`; `null` without a module providing it |

Labels in `menu`, `brand.name` and `products[].brand.name` are i18n keys resolved by the client
from the catalogues served under `/api/v1/i18n`. Over the control socket the same payload is
answered to the frame `{ "boot": true }` as the owner, as the `data` of an envelope.
`contracts/fixtures/boot.json` is the golden fixture of this shape as M0 serves it:
no dashboard, no views; `contracts/fixtures/boot-none.json` is the
payload without a product, written from the kernel's own test, and `contracts/dump/<level>/boot.json`
the payload of the real binary with the `demo` bundle enabled per level. The three feed the
shell's Storybook stories of the brand rule as `KEEL_BOOT` of `@globalart/keel/testing`.

## `GET /api/v1/i18n`

`GET /api/v1/i18n?lang=<code>` answers the call envelope whose `data` is
`{ "lang": "<code>", "messages": { … } }`: the merged dictionaries of the loaded modules and the
enabled bundles for that language as one nested object, with every key missing in the language
filled from `en`; a language nobody ships falls back to `en` altogether, and `lang` names the
language actually served; without `lang` the principal's language is served. The response
carries the catalogue's `ETag` (the metadata hash without a principal), `private, no-store`, and
`304` on a matching `If-None-Match`. The same catalogue answers the socket frame
`{ "i18n": "<code>" }` as the `data` of an envelope, which is how `keel ctl --out table`
translates its headers. Unlike this route, `GET /api/v1/boot` and `GET /api/v1/functions` answer
their payload bare, without the envelope.
