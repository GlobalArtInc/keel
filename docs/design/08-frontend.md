# Frontend

This document describes the browser side of Keel: the single Angular library `@globalart/keel` and
what each of its entry points contains, the one shell application the `keel` binary embeds, the
boundary between Keel and the phoenix-ui design system with the additions requested from phoenix-ui
per milestone, the registry of custom views and the ceiling placed on their share, and the
conventions for translation keys, placeholders and bundles. The wire contracts the frontend
consumes are specified in [10-contracts.md](10-contracts.md); descriptors, field attributes and the
`ui` block are specified in [02-functions.md](02-functions.md).

## Position in the architecture

The frontend is layer L6 of the dependency graph described in [01-overview.md](01-overview.md). It
consists of the npm library `@globalart/keel` with its entry points and of one shell application,
`frontend/apps/shell`, whose build the `keel` binary embeds. Both are built on Angular 21 and
phoenix-ui, with zone.js change detection, which `keelProviders` provides. phoenix-ui comes from the
public npm registry and `@globalart/keel` is published to Astrum; the shell application is
not published, it is built in the repository and embedded (see "Embedding").

Two things are explicitly outside this layer:

- the design system itself. phoenix-ui is an external library with its own repository and release
  cycle; Keel consumes it, pins its version in `peerDependencies` and requests additions to it, but
  does not contain it;
- runtime loading of UI plugins. A plugin registers its functions, menu entries and dictionaries
  through the same registrar as a compiled module (see [05-modules.md](05-modules.md)), so the
  frontend, like the CLI and audit, does not distinguish a module from a plugin: plugin
  screens are rendered from descriptors by the generic renderers, and no code is ever loaded from a
  plugin into the browser.

The frontend is one client of the dispatcher among several: the CLI, the external API, plugins and
neighbouring products call the same `POST /api/v1/call/{func}` and read the same descriptors from
`/api/v1/functions`. The library carries no product knowledge; a product without custom screens
has no TypeScript of its own.

The major version of `@globalart/keel` equals the descriptor version: descriptors carry `"keel": 1`
and are served under `/api/v1`; a breaking change to the descriptor is published as `/api/v2` next
to `/api/v1`, and the library takes a new major with it (see the versioning planes in
[05-modules.md](05-modules.md)). The rule applies from SDK 1.0 in M7; until then the `0.x`
releases of the library carry the binary's version, stamped from the workspace version of
`Cargo.toml` by `tools/stamp.mjs` before `publish-npm.yml` publishes them, so the library and the
binary a release ships are one number.

## One library, several entry points

`@globalart/keel` is one Angular library with secondary entry points. The entry points are
boundaries inside a single package: they keep `/meta` free of Angular and make the dependency
direction between the parts explicit, without paying the tax of publishing, versioning and
cross-bumping six to eight separate npm packages. The whole library is released with one tag.

| Entry point                | Contents                                                          | Angular |
|----------------------------|-------------------------------------------------------------------|---------|
| `@globalart/keel/meta`     | wire types, condition interpreter, client-side validation         | no      |
| `@globalart/keel/client`   | `call()`, list adapter, download and upload, SSE, notifications and problems, auth and idempotency, dates | yes  |
| `@globalart/keel/forms`    | schema + `ui` to a reactive form; pages, conditions, wizard       | yes     |
| `@globalart/keel/renderer` | renderers by `kind`, the object renderer; view registry with generic fallback | yes |
| `@globalart/keel/shell`    | `bootstrapKeel()`, layout, navigation, login, theme, system screens | yes   |
| `@globalart/keel/testing`  | mock client, principal fixtures, Storybook decorators, Playwright | yes     |

### `/meta`

Everything the other entry points and any non-Angular consumer need to understand the wire format,
with no Angular dependency, so the same code is exercised under Jest against the fixtures shared
with Rust.

- TypeScript types for descriptors, the call envelope, errors, `ListQuery` and `Page`, the
  principal and events. They are generated from the JSON Schema of `keel-types` by
  `keel-dev types`, not written by hand. The closed vocabulary of the descriptor — `kind`,
  `control`, `column.type`, `action.role`, the `check` presets — arrives as TypeScript unions
  generated from the `keel-types` enums, so the renderer switches over a union rather than over
  free strings.
- The interpreter of the condition AST. Conditions such as `kind == 'slave' && !dnssec` are
  compiled by the server at start into a JSON AST with the operators `eq`, `ne`, `in`, `gt`, `lt`,
  `truthy`, `empty`, `matches`, `and`, `or`, `not`; the variables are form fields, `$mode`,
  `$principal.level` and `$screen.params.*`. The TypeScript interpreter is about 200 lines, mirrors
  the Rust one, and both run against `contracts/fixtures/expr-cases.json`. Field names used in
  conditions are validated by the server at start, so the client never meets a misspelled field.
- Client-side validation: a subset of JSON Schema (`type`, `required`, `min`, `max`, `pattern`,
  `enum`, `format`) plus the `check` presets (`domain`, `ip`, `cidr`, `email`, `int`, `name`,
  `port`, `path`, ...), verified by the same fixtures as the Rust implementation. Client validation
  is a convenience for the user; the server validates every call regardless and answers `422` with
  `fields[]`.

Two implementations of conditions, checks and validation (Rust and TypeScript) can drift. The
measures are the shared fixtures from M0 and a conformance test stating that a field is shown if
and only if the server accepts it (see [11-decisions.md](11-decisions.md), risks).

### `/client`

The HTTP and SSE client.

- `call(func, params)` performs `POST /api/v1/call/{func}` and returns the envelope: `ok`, `data`,
  `meta` with `requestId` and the effective principal, or `error` with `code`, `key`, `params`,
  `requestId` and `fields[]`. Error codes map to HTTP statuses as listed in
  [10-contracts.md](10-contracts.md). `GET` is permitted for `kind: list | get`.
- The list adapter turns a function name and a `scope` into a fetch callback for
  `PhxDataTableFetch`. `ListQuery` and `Page` are one type for every `kind: list` and coincide with
  the contract of `phx-data-table`: `page`, `pageSize`, `search`, a single `sort`, `filters[]` with
  `key`, `op`, `value`, and `scope`; the response carries `data`, `total` and optional `totals`.
- Export. `role: export` on a list is a toolbar dropdown of the action's `formats` in the
  renderer, `csv` when it names none; the client posts the generic `keel.export { func, query,
  columns, format }` to its raw route through `download(func, params)`, with the table's current
  search, sort, filters and scope as the query and the visible columns in their order. A file is
  handed to the browser; a `TaskRef` envelope on the raw route, the server's answer above the row
  threshold, is followed in the background like any task, and its result carries the `download`
  the client then fetches; an error envelope becomes a toast. A composition without `keel.export`
  hides the button, since the function is absent from the descriptor index.
  `upload(func, params, files)`
  posts the multipart body of an `upload` function to its raw route, a `params` part and one part
  per file field, with the `Idempotency-Key` in the header ([10-contracts.md](10-contracts.md)).
- SSE. `KeelEvents` opens `GET /api/v1/events` with credentials once `/boot` answers a principal,
  closes it when the boot loses one and reopens it when the principal changes, so the stream
  always belongs to the principal the shell shows. The four frames — `task.progress`,
  `notification`, `data.invalidate`, `meta.invalidate` — are typed from the wire types and a
  frame that does not parse is dropped and counted. The last event id is kept from every frame;
  the browser resends it as `Last-Event-ID` on its own reconnects, and a reconnect the client
  makes after a closed stream, with a doubling backoff, opens `?after=<id>`, which the server
  reads like the header. `meta.invalidate` drops the descriptor cache and revalidates `/boot`
  with `If-None-Match`, the same path a changed `X-Keel-Meta-Version` takes; a stream that opens
  again after a break revalidates `/boot` too, since the session may have changed hands meanwhile;
  `data.invalidate` reaches the lists through `invalidations()`, debounced at 250 ms so a burst of
  frames on one list is one refetch. The server filters the stream by the principal's account scope:
  a `user` receives `data.invalidate` only for objects of their own account.
- The end of an entered session. The server may end a session entered through `auth.su` at any
  request ([03-access.md](03-access.md)), and the next action of the old page would then run as the
  caller. So a `403 auth.error.su_ended` on any call, a `meta.invalidate` on the event stream or on a
  function stream, and a stream opened again all read `/boot` again, and `/boot` itself is asked a
  second time when it answers `su_ended`. When the principal acted for another before and answers for
  itself after, `KeelBoot.suEnded` fires: the shell closes the open dialogs and drawers of the old
  page, leaves for the home page, as it does after `auth.su.exit`, and shows the text of
  `auth.error.su_ended` as an error toast, once, unless the refused action has already shown it. A
  return through `auth.su.exit` or a logout in this tab says nothing. `auth.logout` refused with `su_ended` is sent once more, so that the caller's own session
  is signed out too.
- Restarts. Enabling or disabling a product and an update restart the service, so for some seconds
  every call fails, often with the 502 of a proxy. `KeelRestart` decides when the shell covers the
  page: at once when the answer of an action, or the result of its task, holds `restart: true`; after
  two seconds without `GET /readyz` when the event stream drops, so that a proxy that closes an idle
  stream shows nothing. The cover ends when the stream or `/readyz` is back: `/boot` is fetched again,
  the open list reloads, and a screen whose function no longer exists leads home. The words come with
  the menu: a `/boot` of another meta version, after a restart or otherwise, is held only once the
  catalogue of the current language has been read again, and a catalogue that does not load leaves the
  held payload in place. An announced restart
  that never comes ends it after a minute; after a minute of silence it offers a retry, and then any
  answer of `/boot`, an error envelope included, counts as the return. The cover is a native modal
  dialog, above the overlays of phoenix-ui and with the typed values left alone behind it; error
  toasts are not shown meanwhile, since each would repeat the same loss.
- Notifications and problems. `KeelNotifications` keeps the messages and the unread count over
  `notify.message.list`, prepends `notification` frames and marks through `notify.message.mark`;
  `KeelProblems` keeps the open problems by key over `notify.problem.list`, refreshed on a
  `notify.problem.*` invalidation, from which the sidebar fills its badges.
- Authentication and safety. A `401` with `keel.error.unauthenticated`, the transport's answer
  when no credential is valid, sends the shell to the login route with the screen it came from;
  a `401` a function answers on its own, such as `auth.error.credentials` for a wrong current
  password on the security page, is returned as its envelope and shown in place. Every request
  without a `Bearer` token, the cookie session and the guest login form alike, is checked by the
  server against `Sec-Fetch-Site` and `Origin`, so a call from another
  site, or from a neighbouring name of the same domain, is refused unless that name only opens the
  address as a page ([10-contracts.md](10-contracts.md));
  `Bearer` requests are not checked, so the same client serves both the browser session and
  integration tokens. Writes may carry an `Idempotency-Key`; a retry with the same body is replayed
  with `X-Keel-Idempotent-Replay`, a retry with a different body gets `409 idempotency_mismatch`.
  A form keeps its key until a call succeeds, so that refusal means the earlier save went through:
  the form says so and asks to be opened again (`keel.form.saved_before`).
- Response headers. `X-Keel-Request-Id` is kept for error display and support; `X-Keel-Meta-Version`
  is watched on every response, and a changed value tells the shell that its descriptor cache is
  stale.
- Dates. The wire carries RFC3339 UTC; the client converts to `Date` using the principal's `tz` from
  `/boot`. Date filters are computed by the server with the day boundary taken in the principal's
  time zone. While the principal has no `tz`, `KeelDates.zone()` is the zone the browser names, and
  UTC when it names none or one `Intl` cannot format in. The shell then writes that zone once per
  page and principal with `settings.pref.set { key: "tz" }`, so that the server takes the same day
  boundary, and puts it into the held `/boot` payload when the server accepts it; calls answered
  before that are computed in UTC. Nothing is written for a guest, for the owner, who keeps no
  preferences, or in a session entered with `su`, and a chosen zone is never overwritten. A refused
  or failed write is not reported and not repeated until the page is reloaded.
- In-flight calls are counted into the global progress indicator of phoenix-ui
  (`PhxGlobalProgressService`).
- Byte streams. `KeelPipes.open(func, params)` gives a screen such as a remote display or a serial
  port a `KeelPipe`: it calls the function, dials the address of the answered `PipeTicket` through
  `KEEL_WEB_SOCKET` with the protocols `keel.pipe.1` and the ticket, and hands out on `sockets`
  every socket that is already open, with `binaryType` `arraybuffer`; a late subscriber gets the
  current one. The screen must start its protocol over on each new socket, since a reconnect is a new
  stream. Close codes `1012`, `1011` and `1006`, a call that throws and an `unavailable` envelope
  lead to `waiting`: after a delay that doubles from `MIN_BACKOFF_MS` to `MAX_BACKOFF_MS`, and
  starts over only after a connection that lasted ten seconds, `KEEL_READY_PROBE` is asked and, once
  it says ready, the function is called again for a new ticket. Three sockets in a row that closed
  or failed before they opened, as behind a proxy that lets no WebSocket through, end in `closed`
  with the error `keel.error.pipe_unreachable`, since every attempt opens a stream on the server; a
  socket that opens and `retry()` start the count over. Any other close code ends in `closed` with
  the reason of the close frame, and any other error envelope in `closed` with `error`; after `done`
  the screen offers to connect again through `retry()`. The screen calls `close()` when it is
  destroyed, and closing a console that has had no input is its job too, through `close()`.
  `open(func, params, { once: true })` is for what only a person may start, such as a shell in a
  terminal: the pipe never connects again by itself. A refusal of any code, a call that throws and a
  socket that closed before it opened end in `closed` with `error` at the first attempt, and an open
  socket that closes with any code ends in `closed` with the reason of the close frame, or with none.
  `retry()` works as before, so such a terminal never opens without a press.

### `/forms`

Turns the parameter schema and the `ui` block of a descriptor into an Angular reactive form on
`phx-form-sheet`, `phx-form-section` and `phx-form-row` with phoenix fields: input, password with
`generate`, select with remote options from a function, toggle, switcher, slider with `unlimited`,
date, time, file, list field, code field, tags, transfer list, matrix, multiline text. The `control` value from `x-ui` is a closed enum and
maps to a component; `x-ui` attributes (`control`, `placeholder`, `help`, `order`, `unlimited`, `clearable`, `beside`) are
presentation only and may be ignored without breaking anything, while the `x-keel` attributes (`level`, `secret`,
`once`, `check`, `options`) carry protocol semantics that the server enforces.

An optional number is offered with the switch that sets it to unlimited, null; `x-ui.unlimited: false`
says that the number is plain and the field draws no switch (the priority, weight and port of a
record), and no value is an empty field, sent as null.

`x-ui.clearable: true` asks for a cross that takes a chosen value back to null. It is drawn on a
`select` of one that takes its options from a function, may be null and is not required; a choice
from an `enum` has none. Without the attribute there is no cross, since on a form that edits, null
may mean "leave as it is". The freeze refuses the attribute on a parameter that cannot be null or
is required.

`x-ui.beside: "<field>"` on a checkbox puts it on the row of the named one, to its right, the row
wrapping when the boxes do not fit. The row has the label of the named field; the field that stands
beside has no label of its own, is named by its `x-ui.caption` and needs no label text in the
catalogue. `show_if`, `readonly_if`, the error of the server and the reset work per field, and the
errors and help of all of them stand under the row. The named field is a checkbox of the same page
or section, declared earlier and not beside another itself; the freeze refuses anything else.

A form with a `ui.read` loads its values when it opens: by its key when its parameters have one, and, when it has none or the key is not among its parameters (a form that only creates), by calling the reader once without parameters (`loadValues` in `forms/src/load.ts`); the form is not shown, and so not savable, until the answer arrives, and a failed read lands on the same error state in both cases. A form without a `ui.read` loads nothing.

A form opened to create something takes the initial value of every field whose name is a parameter
of its screen, not only the key, unless the form already has a value for it, so a link such as
`/f/dns.record.create?zone=<id>` opens the form with the zone set; the field may be read-only by
`readonly_if("$screen.params.zone")` and the server checks every value as it would a typed one. A
select with remote options that starts with a value its loaded options do not hold asks the
function once for that value, which the function finds by its exact key, so a preset or read-only
select shows the label of its value. A form of one page is drawn without the collapsible header of
that page, and the simple controls of a page stop at 640 px (`--keel-form-control-max`) while the
list, key-value, transfer and matrix controls and the group of an object keep the width of the
sheet.

The help of a field (`x-ui.help`, `x-ui.helpFrom`, the `checkBy` variant) is muted text of 14 px, plain
text and never markup, with no question mark and no popover. When the form is 880 px wide or more,
measured by the page container and not by the window, it stands in a third column to the right of
the control, level with the first line of the control, and wraps there; the control column has the
same width with and without help, so the right edges of the controls make one line. A control that
keeps the width of the sheet gives up a column of `--keel-form-help-width` (260 px) only when it has
help. Below that width the help goes under the control, at the full width of the control. A control
that draws its own caption (the toggle, the transfer list, the matrix) has its help in the same place. The
control is tied to the help with `aria-describedby`, next to the message of an error, which stays
under the control.

The control mapping is one table in `mapping.ts`, from the closed `control` enum onto phoenix
components, with the schema deciding what the descriptor leaves open:

| `control` | Component | From the schema |
|-----------|-----------|-----------------|
| `input` | `phx-input` | `type` `email` or `url` from `format`, `text` otherwise |
| `password` | `phx-password` | forced by `x-keel.secret` over every control but `textarea` and `code`, which a secret of several lines keeps; `generate` from `x-ui.generate` |
| `select` | `phx-select` | the `enum` as local choices, or the remote mode when `x-keel.options` names a function; on an array of strings a choice of several shown as chips, its choices from the options function or the `enum` of the items, a value the source does not know shown as it is and kept; the freeze refuses it on an array without either |
| `toggle` | `phx-toggle` | |
| `checkbox` | `phx-checkbox` | a `boolean` only; the box and the text of `x-ui.caption` stand in the control column, the label of the field stays in the first one, the caption falling back to the label when it is absent |
| `switcher` | `phx-switcher` | the `enum` as choices |
| `slider` | `phx-slider` | `minimum` and `maximum`, 0 and 100 without them; `unlimited` for a nullable field |
| `date` | `phx-date-field` | the value stays the wire's `YYYY-MM-DD`; it is shown and typed in the order of the language of the panel, not of the browser, and so is the day of a `phx-datetime-field` |
| `time` | `phx-time-field` | |
| `file` | `phx-file-field` | |
| `list` | `phx-list-field`, an empty one on a phone naming it first and offering a plain Add button under the words | the columns from the properties of `items`, headed by `<module>.<entity>.column.<property>`; an `enum` is a select whose labels are `<module>.<entity>.<property>.<value>`, the value itself without one; an `integer` or `number` is a number cell with `minimum` and `maximum` that stays a number and can be emptied; a new row takes each `default`, the first value of a required `enum` and an empty required string, leaving the rest out; `maxItems` stops the Add button |
| `code` | `phx-code-editor` of `@globalart/phoenix-ui/code`, inside a `@defer (on immediate)` block so CodeMirror stays in its own lazy chunk | the language stays plain: the vocabulary has no attribute for it, and the configuration editor of `panel` is a custom view that sets its own |
| `key_value` | `phx-key-value-field` | an object; the key pattern from `propertyNames.pattern`, the field keeping the control invalid while a key is empty, refused or repeated; an untouched map is submitted as `{}` |
| `transfer` | `phx-transfer-list` | an array of ids, its items from the choices a recompute served, else from the options function of `x-keel.options` (the first page of 20, loaded once and searched locally), else from the `enum` of the items |
| `matrix` | `keel-matrix`, built from `phx-checkbox`, `phx-searchbar` and the tokens of the theme | an array whose items are an object with one string property marked `x-ui.key` and one or more booleans; its rows from the choices a recompute served, else from the options function of `x-keel.options`, every page of it, with `hint` after the label muted and `locked` naming the boxes of that row that stay disabled and keep what the form holds; the value holds only the rows with a box set and the body sends the same; a property that has `x-ui.implies` sets what it names when it is set and is cleared when one it implies is cleared, a locked box never moving; the header carries the `<field>.title` key and the short label of each column (`<field>.<property>`, the full one `<field>.<property>.full` as the tooltip and the name of the box with the row's label); more than 200 rows put a filter above the table; at 640 px and below a row wraps, the name above and the boxes below with their short labels; an error at `field[i]` or `field[i].property` shows at the i-th row of the body |
| `tags` | `phx-tags-field` | |
| `textarea` | `phx-input` with `multiline`, never lower than three rows, also with a short text, and growing with the text | a string; the limits of the schema (`minLength`, `maxLength`, `pattern`) work as for the input |
| none, an object | `keel-object`, a group of fields, one for each property | inferred for an `object` that declares `properties` and asks for no control and is not secret; a map without `properties` is not one |
| none | inferred | a `boolean` is a toggle; an array of strings with `x-keel.options` a transfer list; an `enum` or `x-keel.options` a select; an `integer` or `number` a `phx-number-field` with the bounds, `unlimited` for a nullable field; a `string` with `format: date` a date and with `format: date-time` a `phx-datetime-field` that shows the zone of the browser and keeps the value an RFC 3339 instant in UTC, null when empty; an array of strings the tags field; anything else an input |

- Objects. The group is inferred and has no `control` of its own. Each property is a field like
  any other, mapped by the same table from the property's schema, `x-keel` and `x-ui`, shown and
  read-only as the whole object is; it takes no options function and no upload. The group has no
  row of its own: it is a `role="group"` named by the label of the field, drawn as a small heading
  over the rows, the heading left out when the group is the only row of its page. The label of a
  property is `<module>.<entity>.<field>.<property>`, of a value of its enum
  `<module>.<entity>.<field>.<property>.<value>`. A secret property is never filled from the values
  of the form, and while empty it is not sent. An object is blank while every declared property is
  empty or holds its initial value (the `default` of the schema, `false` for a boolean). A blank
  object has one finding at most, that the field is required; otherwise what is sent is checked
  against the schema, so the required properties of an optional object are required once it is
  filled in. Only declared properties are sent, an empty nullable one as null and any other empty
  one not at all; a blank object of a field that is nullable and not required is sent as null. A
  finding at `<field>.<property>`, or under it, stands under that property, any other under the
  group.
- Pages. `ui.page(...)` groups fields into pages; a page or a field may carry `show_if`,
  `required_if` or `readonly_if`, evaluated by the `/meta` interpreter with `$mode` set to the
  screen mode (for example `$mode == 'edit'` makes the zone name read-only). A form of one page
  draws its fields with no head. A form that declares more than one page draws every visible page
  as a `phx-form-section` with the label of the page, open at the start and folding on its head;
  there are no tabs in a form, and a page that holds only a note is a section too. The wizard
  keeps its steps and draws one page at a time.
- Section words. `pages[].hint` (an i18n key) is muted text after the title of a section in the
  slot `phxSectionExtra`, and `pages[].hint_from` names a string member of the answer of `read`
  that takes its place while it is not empty, like `helpFrom`; both are plain text, never markup,
  and a page drawn without a head shows neither. A page has a note before its first field
  (`note`) and any number under its last (`note_after`); a note is drawn as `phx-banner` of its
  `tone`, `info` unless it says `warning`, and shows only while its `show_if` holds over the
  fields. Its `text` and `download_label` are plain text as well.
- Notes of the answer. `pages[].notes_from` names a member of the answer of `read` that holds
  `Notice` objects, the ones a list shows above its rows. Each is drawn before the fields of the
  page, after `note`, with its `tone` (`warning`, `info` or `danger`), title, text and command, all
  plain text; a notice with an empty title has none. An empty or missing member draws nothing, and
  the link `open` of a notice is not drawn in a form.
- Sending. The button that sends a form is "Save", or the text `ui.submit` names with the icon
  `ui.submit_icon`; a "Cancel" button beside it closes the form as the cross does and is absent
  where the cross is. A submit that fails validation or is refused with errors opens every
  section that holds a field in error and focuses the first such field, in a group the first
  property in error.
- Level. A field whose `x-keel.level` is above the caller's level is already stripped from the
  descriptor the server serves, so the form never shows it; writing such a field anyway yields
  `403 forbidden_field` with the field path, which the form reports by path like a validation
  error.
- Secret. Fields marked `secret` use the password control, with generation when `x-ui.generate`
  is set, unless they ask for a textarea or the code editor; the same flag masks the value in audit, logs and the support bundle.
- Once. A result field marked `once` is shown by the form the one time the call answers it, with
  a copy control, since no replay and no later read answers it again. While such a value is on
  screen, after a form or an action, the screen counts as unsaved input: the shell keeps it across
  the workspace tabs and asks before it is lost. The screen of an action counts as unsaved already
  while the call that answers such a value is out. A token of an assistant issued after its form was
  closed is not shown; a toast says so and that it can be revoked in the list, and it goes away when
  the session ends or the principal changes. The end of a session closes the open dialogs, except the
  one that shows the recovery codes of a second factor: it stays until it is closed by hand.
- Notice. A result field of a `form` or an `action` marked `x-ui.notice` holds lines that say what
  the call did not do. After a successful call, or the task it started, a non-empty field shows one
  warning toast that stays until it is closed: the lines one under another, five at most, then
  `keel.notice.more` with the count of the rest, always as plain text. It takes the place of the
  message of success; the form still closes and the list still refreshes. A form, the screen of an
  action and an action of a list, row, object or home card do the same; an action of a screen reads
  the descriptor of the function it called.
- Help from data. A field whose `x-ui.helpFrom` names a string member of the answer of the `read`
  function of the form takes its help from that member, plain text and never markup; an empty or
  missing member shows the static `help`, and a recompute that returns the member in its `values`
  changes the text, though no control holds the member.
- Remote options. A field with `x-keel.options` names a `kind: options` function. The form calls it
  with `{ search, scope, limit, cursor }` and receives `{ data: [{ value, label, hint?, icon?,
  group?, locked? }], more }`, which is exactly the remote mode of `phx-select`. A submit the server answered
  with an error asks every such field for its options again, with the search it holds, since the
  failed call may have created what the list should now offer (a link made before a later step
  failed); the typed values, the picked options and the errors stay as they are, and a form with
  no such field makes no extra request. A submit the browser refused for an empty required field
  never reached the server and asks for nothing.
- Typed field. A single remote select whose `x-keel` also has `check` or `checkBy` takes a value of
  one's own, so it is drawn as a text field with a button that lists the suggestions
  (`keel.form.choices` names the button). Opening asks the options with no search and shows all of
  them whatever is typed; choosing one writes its value. The field shows the value itself, so
  nothing is asked before the list is opened: no lookup by `values`, and no new request after a
  refused submit. While the suggestions are asked again the list stays and the loader is in the
  field; a loader stands under the list only for the next page asked with "Load more", and that
  button is disabled during any load.
- Upload beside the options. A `select` whose field also carries `x-keel.upload` shows a secondary
  button "Upload a file" beside the select, below it on a narrow screen. The button opens the file
  picker with the types of the upload function's file field, refuses a file above its `maxBytes`
  with `keel.error.file_too_large` before sending it, and otherwise calls `KeelClient.upload` with
  the file and its name in the other required field. While it runs the button is busy and the form
  cannot be submitted (`pending`); on success the options are asked again and the select takes the
  same-named property of the answer, on failure the message shows under the field and the former
  value stays.
- Recompute. A field marked `.recompute(<func>)` in `ui` triggers a call with `{ values, changed }`
  and applies the answer
  `{ values: patch, options: { field: [...] }, more?: { field: bool }, errors?: fields[] }`.
  `values` never holds a secret: a property marked `x-keel.secret` or drawn as a password is left out
  at any depth. Options an answer names stay the options of the field until the next answer: opening
  and typing filter them in the browser by their label; a field no answer names searches as before,
  and a refused submit asks its options function again. A form asks each such function once on
  opening when a visible field that triggers it has a value, and that answer patches only fields
  whose options it names. A refused submit asks again, by the same rules, each function whose
  answers named options, unless a call of it is on its way; an answer asked so leaves a value it
  does not change untouched, with the error the submit put on it, and keeps the messages of the
  form. A value changed while an answer was on its way is not overwritten; when the answer names
  options of that field, the function is asked again with the new value. An answer older than the
  one a field already took is dropped for that field. A field whose list was cut (`more`) says
  `keel.form.cut` under its control; the rest cannot be searched, as the request carries no search.
- Server errors. A `422` carries `fields[]` entries `{ path, code, key, params }`; the form maps
  them onto controls by path, including array indices such as `master_ips[1]`, and translates
  `key` with `params`. A `conflict` raised by a handler with `.field("name")` lands on that field
  the same way.
- Group editing. `ui.multi([...])` lists the fields allowed for editing several rows at once; the
  request is `{ ids: [], fields: { ttl: 300 }, mask: ["ttl"] }`. Above `batch_threshold` the call
  becomes a task. The multi-row form of `/renderer`, `KeelMultiFormComponent`, is opened from the
  selection bar when the list's edit action names a form with a non-empty `ui.multi`: one row
  per field with a toggle that is the mask and the field's own control, built from the descriptor
  with its pages and field conditions stripped; a `422` at `mask[i]` lands on the i-th masked
  field, at `fields.<name>` on its field, a `TaskRef` closes the modal and leaves the task to the
  background, and a `GroupResult` closes the modal, toasts the count and reloads the table.
- File control. `control: file` renders `phx-file-field` with `accept` from `x-keel.file.types`
  and `maxSize` from `maxBytes`; a form whose descriptor is of kind `upload` submits through the
  client's `upload`, the envelope handled as a submit's.
- Scoped labels. A nullable number field says "from the product" when empty through the
  convention `<module>.<entity>.<field>.empty`: the field component provides `PHX_LABELS` at its
  element injector with `unlimited` replaced by that key when the catalogue has it, by
  `phx.unlimited` otherwise.
- Wizard. A `kind: wizard` function walks its `pages`; `pages[].validate: <func>` checks a step on
  the server before the next one opens, and `ui.result` after the last step is `redirect`, `task`
  or `download`. The form model of the wizard is this entry point's; the step container, next and
  back navigation and per-step validation are the wizard renderer of `/renderer`, since the
  container navigates after the last step; `phx-wizard` supplies only the step indicator.
- Custom controls. `provideKeelWidgets` registers product widgets such as money, CIDR or CPU/RAM
  pickers; they are handed to the shell through `bootstrapKeel({ widgets })`.

The same code renders a form from a schema that did not come from this product: the future billing
product draws the parameter form of a service from the `ServiceKind` schema published by a
neighbouring installation (see [07-ecosystem.md](07-ecosystem.md)).

### `/renderer`

Generic screens, one renderer per screen kind. The renderer set is not identical to the descriptor
`kind` enum of [02-functions.md](02-functions.md): `tabs`, `dashboard`, `tree` and `master-detail`
are layouts chosen by the descriptor's `ui` block, not kinds of their own.

| Milestone | Renderers                                                                    |
|-----------|------------------------------------------------------------------------------|
| M2        | `list`, `form`, `action`, `wizard`, `tabs`, and the object renderer of a `get` reached through a link or a row action |
| M3        | the `list`-widget slice of `dashboard`: the home screen at `/` renders one card per `list` widget of `/boot.dashboard` with the first rows of the list renderer in a compact mode and a link to the screen, a route without a function, so it counts for neither `views.json` nor the custom-views share; the multi-row form; the progress modal following a `TaskRef` |
| M5        | `report`, `dashboard` in full (`stat` widgets, widget order), `tree`, `master-detail`, `stream` |

Every page header is `compact`: the heading and the tools of a page stand in one row, except on the
object pages of a product shown beside a list, which lay their header out themselves. A screen that
stands in a branch of the menu has the label of the nearest branch before its title
(`Workloads › Pods`), found by `pathKeyOf` in the menu of `/boot`; a first level entry, a screen
with a back arrow or a close cross, a title equal to that label and a viewport under 768 px show
none. A list passes the number of rows its current query found to `count`, and nothing while it
loads, after a failure or when there are none.
The toolbar of a header holds controls only: a sentence that describes a screen stands under the
header, in the slot `keelListAbove` on a list.

The list renderer composes `phx-page-header`, `phx-data-table` as rows of cards, the toolbar pill,
filter chips, row actions, child screens and export (with `keel.export`) from the `ui` block: `search` fields; `columns` with a
`type` from the closed enum that maps explicitly onto `PhxColumn.type`, `sortable`, `primary`,
`total`, `status` maps, `filter` with static options or a remote options function, and inline `edit`
through the toggle the table renders and the cell editor of phoenix-ui for `status` (a select over
the filter options and the map keys), `number` and `text` cells, the other types with `edit` staying
read-only; the column order is bound to the preference `columns.<function>`, read through
`settings.pref.get` at load and written on a header drag or a change of the column menu as
`{ order, hidden, widths }`, `widths` being one `<column>:<pixels>` string for each column a person
resized, saved after the drag settles and forgotten when the order or the visibility is reset, the
older `{ order }` form being read as before, a composition without `settings.pref.*` keeping the
declared order; a long primary value takes the width the other columns leave free; `actions` with a `role` from `new`, `edit`,
`delete`, `group`, `button`, `child`, `external`, `export`, `upload`, `download`, `refresh`,
whose caption is the key `<entity>.action.<id>` or, when the action has a `label`, the key it names,
so that several actions of one list can read the same,
`confirm` (plain or `{ destructive, items, input, from }`, `input` being `count` for the number of rows or
`name` for the value of the primary column of the one row: the dialog names what to type, the button
stays off until the typed text equals it, Enter before that sends nothing; an action with the role
`delete` and `name` asks for the name when one row is selected and for the count when several are;
`from` names a read function that is called with exactly the parameters of the action before the
dialog opens, and the `ConfirmPreview` it answers fills the title, the banner (in the tone
`banner_status`, `info` unless it says `warning`), the text and the items, the first six of them in
sight and the rest one press away, the button keeping the label of the action; an answer with
`refused` opens a window with the title, the banner, the text, the items and one button, Close, and
the action does not run; an `option` in the
answer is drawn as a checkbox with its hint, or without one when it is `always` and its parameter
goes with every confirmation, as described in [10-contracts.md](10-contracts.md); when the call fails the failure is shown as
a failed action's and the action does not run, and while it is pending no other confirmation
opens), `hidden_if`, `default`; `row_actions`; an `empty` state, a title and nothing else when the action it
names is in the panel of actions (a `new` action always is), a plain button when it is not, never an
icon; `invalidate_on` patterns that trigger a refetch when a matching `data.invalidate` event
arrives. Column access is not decided in the browser: the descriptor is already projected under the
principal by the server, so a column or action above the caller's level never reaches the renderer.
A list opened with a `search` screen parameter takes it as the search text of its table and keeps it
out of the scope, which is how a custom view opens a list narrowed to a value; the name is reserved
for lists, being the member of `ListQuery` a scope key never carries.

The actions of a list sit in the header, not in a bar over the table. A round search button
(shown when `ui.search` is not empty) and a round sort button over the sortable columns come first,
then one segmented pill: the action with the role `new` is the primary segment (when several
actions carry it, every one comes first and only the first is primary), then the actions that make
sense over a selection (the roles `edit`, `delete`, `group`, `button`, `child`, `download`, and
every row action or bulk action with a `confirm`), icon-only when the role has an icon, then the
remaining actions (`upload`, `external`, `refresh`) with a label, with a divider between the
groups. A single-row action is enabled when exactly one row is selected and its `hidden_if` does
not hide it for that row; a bulk action is enabled when at least one row is selected, and one of
the role `group` only while its `hidden_if` hides it for none of them, staying in the bar disabled
otherwise. Actions over a selection whose captions are the same key stand as one button: the first
of them that is enabled, or the first of them, disabled, when none is, and a press runs the one
shown, while the menu of a row keeps each of them under its own `hidden_if`. The `export`
formats, "Refresh" and "Copy link" live in the header's "⋮" menu; each export format is a menu
item, so the menu carries no `data-format` attributes. The selection bar stays in `tree` only. The
`data-action` attribute moves onto the pill segment, so the end-to-end specs find an action by it.

An action whose `params` carry `$selected` stands with the remaining actions, with its label and
icon and the number of selected rows after the label ("Take over 18"); it makes the list
selectable, is off with nothing selected, and is the primary segment when the list has no `new`
action. The form it opens gets the array in the named field and draws it read-only, as the chips
of a disabled tags field; the client sets `readonly_if` and the default of that property in its copy
of the descriptor (`selected.ts`). The chips show the keys themselves, so a list that passes its
selection needs a key a person can read. How the keys travel is in
[10-contracts.md](10-contracts.md).
Leaving for the form destroys the list, so the selection is empty when it is shown again. A button
with `count_from` draws the number after its label in the style of a menu badge; the list reads it
once when it opens and again whenever it refreshes. An action that is `row_only` stands in the menu
of a row and nowhere else, the toolbar and the actions of a selection included.

Active column filters show as chips under the actions (`chipsOf` in `list/chips.ts` maps the
filters and the static options of a column onto chips; a removed option shows its stored value);
removing a chip drops the column's filter, the reset chip clears all of them, and a round reset
button with the count of active filters appears in front of the pill only while a filter is
active.

A column with `pinned` keeps its filter in sight: after the search and sort buttons stands a pill
"<column>: <words>", the words of the `pinned` key while nothing is chosen, else the label of the
chosen value, else the first label and the number of the others ("memo +2"). A press opens the same
choice of values as the header of the column, `phx-column-filter` over the same filters of the table,
so both show one state, which is kept with the tab as every filter is; its reset button clears it
and Escape closes it with the focus back on the pill. At 640 px and below the pills take a line of
their own under the search and sort buttons. The pill stands for the chip of its filter, so there is
none beside it. A column cut from the descriptor has no pill.

A filter with `unless` gives way to a choice made elsewhere: while the `scope` the list was opened
with has a value for the parameter it names, the header of the column offers no filter and the pill
of `pinned` is not drawn. The column and its sorting stay, and a list opened without the parameter
has its filter as any other.

A filter whose options come from a function, in the pill and in the header of its column alike, has a
search field and loads further pages; a chosen value that is not among the options shown stays in
the popup, ticked, under its value when the popup has no name for it, so that it can be unticked,
while the pill and the chip keep its name when the function tells it. Options that failed to load or came back empty are asked for again
when the popup opens and when the person reloads the list, never by a refresh that events set off.
The filter stays such a choice while its options are missing and does not turn into a text field.

A list with `ui.paging: "scroll"` is read by scrolling: no page numbers and no choice of the page
size. The table asks for the first page with a `pageSize` of 200 and grows it by 200 as the end of
the shown rows comes near, up to 1000; with more rows than that the foot of the list says how many
are shown of how many there are and asks to narrow the search. The cap of the function on
`pageSize` still holds, 1000 unless the list declares `max_page_size`; under a smaller one no more
rows are read. A refresh asks for as many rows as are shown and keeps the scroll, the selection and
the current row, and the rows stay when it fails. "Select all" takes the loaded rows, and while not
every row is loaded the foot tells how many of the total are selected. The search field stands open
among the actions of the header; on a narrow screen it fills its line and leaves room for the sort
button beside it; `/` puts the cursor into
it unless the focus is in a field or a window is open, Escape clears it and a second Escape leaves
it. No page number is saved with the tab or restored from it. Beside a panel, walking down loads
further rows up to the limit, and there are none above the first. The compact list and the picking
list ignore the member, and a shell that does not know it draws the paginator.

A page with a `notice` draws it where the table stands: the title, search and actions of the header
stay, and the table with its totals, footer and paginator is not shown. The panel is the one a
note of a form with a command is drawn in (`KeelNoteBodyComponent`): icon and colour by `tone`,
title, text, the command with its copy button and the button of `open`, which opens the screen as an
action with a `screen` does, or, when `open` names an `action`, runs that action of the list as its
button in the header would, window included; an action marked `notice_only` has no other button. A notice wins over `empty`; the notes of such a page stay above it.
When the answer has rows as well, they are drawn and the notice stands above them. The compact list
of the home screen draws the notice in the place of its rows. The panel is a status for a screen
reader. A failed load drops the notice, so the
table shows its failure: a title, a line of explanation and a plain Retry button, at every width.

The table renders each row as a card of its own (the default `appearance` of phoenix-ui) with the
column menu: a column the user hides is written to the preference of the function, the primary column
and the last visible column cannot be hidden, and the export still carries every column. It names the
columns of the descriptor alone, the only ones the server knows: a column a page brings is never
exported. A table that stands inside a panel or a card keeps the single sheet (`appearance="sheet"`):
the compact list of the home screen, the bands of a report and the file manager.

The header of the table carries the toggle of the row height, labelled with `keel.list.rowHeight`.
The choice is one for all lists and is kept in the browser (`KeelTableDensity`, the key
`keel.density.v1`); any other stored value is the default height.

In a list whose rows can be selected, a click with a mouse selects the row and drops the rest of the
selection, Cmd or Ctrl adds or removes that row, and Shift takes the rows from the one picked last to
this one in the order they are shown, without marking text of the page. A fixed row is neither
selected by a click nor part of such a range. A double click does what a click does elsewhere: it
opens the row. Links, buttons and checkboxes inside a row act as they do in any list. A click means
opening, and a double click adds nothing, when it comes from the keyboard (Enter on a row) or from a
touch, and in a list without selection, in one that opens a panel beside it, in the master of a
master-detail screen and in the narrow list of cards.

A list restored in a workspace tab takes back only what it still offers: a saved sort by a column
that is no longer sortable and a saved filter of a column that no longer has one are dropped.

A column with `icon_from` draws before its value the icon whose name the row holds in that field,
and a column with `empty_text` shows the word of that key, muted, where a row has no value.

The primary column, of type `text` or `link`, may carry `nested_from`, the name of a boolean member
of the row. A row where it is `true` is drawn under the row above it: its main value is indented, in
the normal weight and without the icon, and while the loaded page holds such a row the main values
of the other rows are bold. The narrow list shows the same on its cards. The order of the rows is the
server's, so a list that nests rows answers them in the order they are read; nothing is added to the
value itself, which search, sorting and the export see as it is. The compact list of the home screen
draws no indent. The freeze refuses `nested_from` on a column that is not the primary one and a name
the row schema does not have as a boolean.

A `message` column with `words_from` takes the words of its cell from that member of the row, a
`TaskTitle`: the key of the dictionary with its parameters filled in, always as plain text. A row
without the member, or with a key the dictionary does not have, shows what the column showed before.
The registration fails on `words_from` without `message`, and the freeze refuses a name the row
schema does not have.

A `message` column is left out while no row of the loaded page has a value in it and comes back with
one, on a narrow screen and in the card of the home screen too; the decision is made on loaded rows
and kept while a page loads or fails, and a column the list is sorted or filtered by stays. The
column menu lists it unchecked meanwhile; switching it on there shows it empty for as long as the
list is open, a column the person switched off stays off, and only what the person chose is written
to the preference.

A column of the full list that shares the free width (a `text`, `link` or `tags` column and the
primary column of any type) is as wide as what it shows (`list/widths.ts`): the longest shown value
is remembered while the list is open with these columns and never shrinks, so a refresh does not
move them. Up to 16 characters the column holds its value whole, at 8 px a character plus the cell
padding and what stands beside the value, and takes one share of the free room; a longer one takes
two shares up to 32 characters, three up to 48 and four beyond that, and asks for 160 px, but never
for less than a value of 16 characters with the same beside it would. The primary column holds its
value whole up to 24 characters. A list view that draws a cell of its own may tell the text the
column is measured by (`keelListCellText`), which stands in for the value. The pill
of a `tag` and the pills of `tags` are measured with their padding. The header does not count
towards the length: it only sets the width the column never goes below, measured glyph by glyph with
room for the sort and the filter. A column of a set width, a width set by the person and the card of
the home screen are not measured this way. The primary column stays on one line with an ellipsis; a
text column that is not sortable, filtered, edited or remote wraps to two lines; on a narrow screen
both wrap up to six. The
whole text is in the title of the cell. A text cell prints a non-empty array of strings and numbers as its items
separated by commas (`host, dns`) and any other object or array as compact JSON, and a text column
with static filter options prints the same label as its filter, the raw value when there is none. A
text column whose filter is remote prints the label of its options function the same way: after
each loaded page the list asks every such function once with the distinct non-empty values of the
page as `values` (batches of 100), keeps the answers for the life of the list and asks again only
for values it has not asked before; until the answer, for a value without one and after an error
the cell shows the raw value, which the title of the cell holds in every case, and the export
carries the raw value. The list renderer resolves the labels in its compact mode and under a
master-detail layout too, since both render through it; the report and tree renderers print the
raw value.

A list in the full view whose screen has `ui.detail` and no `ui.layout` takes `KeelAside` from its
injector when a panel provides one. A click on a row, and on any link of the row,
goes to `KeelAside.open`, which opens a tab for a screen that cannot stand beside; with Ctrl, Cmd, Shift or the middle button it opens a browser tab. The row
named by `KeelAside.row` is marked with `aria-current` and scrolled into view. The list attaches
`KeelAsideRows`: the target of a row is the detail filled from the row and the parameters of the
screen, none while a value of the row is empty, and such a row does not look openable; `beside` walks
the shown order past those rows, loading the next or the previous page when the shown one has no
other; a walk that finds none on any page answers only once the page it started from is shown again;
`has` answers from the shown rows, the page number and the total without a request.

A root list, the one at depth 0 of the screen tree (`KEEL_SCREEN_DEPTH`), keeps its search, sort,
filters and page in the workspace tab it was opened in (`KeelWorkspace.listState` and
`saveListState`, reached through the `KEEL_WORKSPACE` token so the renderer never imports the
shell). The state is kept under the function, and in a section with a growing branch under the
function and the value of `growth.param` (`KeelWorkspace.listName`), so every kind has its own and
another kind starts afresh or comes back as it was; the switcher and the second choice do not part
it, and the column choice stays per function. A `search` screen parameter wins over the saved
search and the saved sort, filters and page are then left out. Scroll and selection are not saved.
A refresh of the tab strip refetches a root list.

The column mapping is `COLUMN_TYPES` in `columns.ts`: `text`, `number`, `link`, `status` and
`toggle` map onto the `PhxColumn.type` of the same name; `date` onto `date`, formatted in UTC so
the calendar day stays as written; `datetime` onto `date`, formatted in the principal's zone and
language; `boolean` onto `icon`, labelled through the shared `keel.value.true` and
`keel.value.false`; `tag` onto `text`, drawn through its own cell template; `bytes` onto `number`,
drawn through its own cell template in B, KiB, MiB, GiB and TiB (the units are `keel.unit.b` to
`keel.unit.tib`; one decimal below a hundred of a unit and none from there on or for bytes, as the
summary of the server does), with the raw number in the title of the cell, the same text in the card
of the home screen and in the sum, average, minimum and maximum of the column, a count staying a
count, and the raw number in an export; `tags` onto `chips`, joined by a comma into plain text in
the card of the home screen and on a narrow screen, with no sorting, editing, total or filter; a `datetime` column that is `relative` is told as an age, as
described below. A `status` value is mapped through `map` onto the tone and labelled through
`<module>.<entity>.<column>.<value>`; on a narrow screen a `status` column with `beside` whose tone
is not `success` also draws its value as a small tag beside the value of the primary `text` or
`link` column, and stays among the unfolded details; a `tag` column with `beside` draws its value
there too, in the pill and hue of its cell, whenever the value is not empty; the values of the `text`
columns with `under` are written on a muted line below the primary value, joined by ` · ` and cut
after two lines, an open card dropping the line and keeping every value whole among its details; a
tag stands on the line of the primary value and goes below it when the two do not fit, and the
`under` line takes the whole width of the card below both, so a long tag never narrows it; a
`beside` column whose cell the screen draws itself is drawn beside the primary value by the same
template; a wide screen and the card of the
home screen show neither; a `status` column with `text_from` takes the
word of a cell from that member of the row when it is a non-empty string, the tone still coming from
`map` by the value and the tag showing the same word; a `link` column opens its target as an object tab through
`PhxTabsService`, the anchor of the cell carrying the address of that screen so that a click with
Ctrl, Cmd or Shift and a middle click open a browser tab, and a column with a `total` shows the
page's footer aggregate.

A `datetime` column that is `relative` is told as an age (`now`, `4 hr. ago`, `3 days ago`, by
`Intl.RelativeTimeFormat` in the language of the page) in the full list and in the card of the home
screen alike, the full moment being the title of the cell and the text a screen reader reads.
Sorting, filtering and the export keep the moment. The age is drawn by `phx-age` and renewed every
30 seconds by its one timer of the application, which asks the server for nothing and does not run
while no age is shown. The age is counted from the clock of the browser, and a moment ahead of that clock shows `now`. The
width of the column is measured by an age, not by the full moment. A column with `links` keeps the
cell of its links.

An empty cell of a list, in the table, in the card of a narrow screen and in the card of the home
screen, is a muted dash; a flag, the actions of a row and the totals of the footer are not. A cell
of the wide table that wraps to several lines breaks at spaces only: a word longer than the cell
ends in an ellipsis, the whole value being in the title of the cell. A word of 48 characters or
more, a key or a fingerprint, breaks between characters instead and takes no more lines than the
cell has. A card of a narrow screen, where a touch screen has no tooltip, never ends a wrapped word
in an ellipsis: collapsed or open, it breaks a long word wherever it has to, so two long names that
differ only at their ends stay apart, and the open card shows every wrapped value whole. The primary
value of a card breaks the same way when it is a link or a plain line of text.

A collapsed card of a narrow screen says one `status` value of its row, the dot and the word, on a
line of its own under the primary column, which keeps the width of the card; the open card shows it
among the other fields. The column is the `status` column with the key `state`, else the first
`status` column, so a kind or a way of signing in standing first does not take the place of the
state. The `state` column has the line in every row that holds a value. A first `status` column
standing in for it has the line only in a row whose tone is not neutral, since a grey "Cluster" or
"Memo" says nothing about a state and only lengthens the list; a row without the line shows the
value in the open card, as any other column. The word is the one of the table cell, `text_from`
included. A list with a `beside` status
column has no such line: what is not a success is said there by the small tag beside the primary
value, and a list without a primary `text` or `link` column has neither the line nor the tag. A
`beside` `tag` column and an `under` column leave the line where it is, and a list without a primary
`text` or `link` column draws neither of them.

A `message` column (`text` or `link`) holds keys of the catalogue, as the rows of the errors and
the names of the task functions do. A key is a dotted word without spaces, resolved as every label
is, the shared keys included; when a whole value has no words of its own, the words of
`<value>.title` are taken, without the shared keys. A value is read in one of three forms: a key;
a key, `: ` and a reason; or the text of an error, `<code>: <key>[ at <field>][ <parameters>]`, the
code being one of the error codes and the parameters a JSON object that fills the placeholders of
the words. A reason follows the words after `: `, or takes the place of their placeholder when they
have exactly one. Words with a placeholder still unfilled are cut at the last `: ` or ` (` before
it, provided that two words remain, a reason of such words following the cut. In every other case
the value is shown as it is. The cell of the list and of a home card, the width of the column and
the CSV export take the same words; the JSON export keeps the value. The cases both sides are
tested against are `crates/kernel/src/export/message-cases.json`.

A `tag` column prints its value, always the value itself and never a translation, in a coloured
pill. The `hues` of the column map a value onto a slot from 1 to 10 and a value without a hue, or
with one outside the slots, wears the neutral slot 10. The pill is a cell template of the list
(`phxTableCell`) on a `text` column of phoenix-ui: 14 px text in the heading weight, a height of
22 px that sits inside the 34 px row, the same minimum width of 62 px for every pill so the column
does not jump, an ellipsis with the whole value in the `title` when the column is narrower than
the text, and the colours from the theme tokens `--keel-tag-<n>-bg` and `--keel-tag-<n>-fg`. The
tokens are written once, in `list/tag.ts`, as OKLCH values (light background `L 94% C .04`,
foreground `L 40% C .12`; dark background `L 38% C .085`, foreground `L 90% C .07`; a per-slot hue,
slate and neutral with a lower chroma), and the component styles take them from there as
`light-dark(light, dark)` pairs, so the pill follows the `color-scheme` that phoenix-ui sets for
the theme. The spec `list-capabilities.spec.ts` computes the contrast of every pair of the
same table in both themes and requires 4.5 : 1. `Status` is a different thing: its dot means
health and has five tones.

A `link` column may carry `links`, an ordered list of alternatives `{ when, screen?, params? }`.
For each row the list takes the first alternative whose `when` holds against the row (`linkOf` in
`list/links.ts`, the same evaluator as `hidden_if`, with the row fields, the screen params and the
principal level in scope); an alternative with a `screen` opens that screen, one without a `screen`
makes the cell plain text, and when none holds the column's own `to` applies, or plain text without
one. The cell of such a column is a template of the list: an anchor where the row links and a text
span where it does not, both with the whole value in the `title`. The server already cut an
alternative whose screen the caller cannot call down to a plain one, so the browser never has to
guess permissions.

A list that declares `fixed_if` has rows the user cannot pick. A row for which the condition
holds has no checkbox, no default action and no part in a selection, and its row menu and context
menu hold only its `row_only` actions; with none of them it has no menu. The list drops its key from every change of the selection, so "select all" takes the
other rows and a toolbar action never receives it. phoenix-ui has no per-row switch for the
checkbox and the kebab yet, so the list marks the row element with `data-fixed` after each render
(`markFixedRows` in `list/fixed.ts`, run after every render of the list and on every change of the
table's DOM), sets `inert` on the checkbox and hides it with a style; a
`rowSelectable` input in phoenix-ui would replace the marking, and the header checkbox stays
unchecked while a fixed row is on the page.

A row whose every action is hidden has no row menu and no context menu, and it keeps its checkbox
unless it is fixed: the same pass marks it with `data-bare` and sets `inert` on the menu button.

A click anywhere on a row runs the default action. A list without a default action, and a fixed row
of any list, opens the link of the primary column instead, the same one the click on the cell opens;
a row whose primary column links nowhere does nothing, and a fixed one among them carries
`data-idle` and keeps the plain cursor. The list of zones works this way: the row opens the records,
the form of the zone is Edit in the menu of the row, and a received zone opens its records too.

The list takes two more things from the page it fetched, through `listFetch`: `heading`, which
replaces the title of the descriptor in the page header, and `notes`, plain text lines (never
HTML) shown as an information block (`phx-banner`, `info`) between the header and the table; when
the page has no row, the notes go under the title of the empty state instead, one line each
(`white-space: pre-line` on the text of the empty state), and the block stays away. Both are absent from a page that does not carry them, and then nothing changes.
`footer`, one translated line of the page, stands muted after the totals at the foot of the list and
wraps on a narrow screen; it is drawn without totals too and not on an empty list. The `stat`
widget of the home screen prints the `note` of a `StatValue` under its number when it is not
empty.

A page may bring columns of its own, for a list whose columns only the answer knows:
`columns: { before, items: [{ key, label, type, hidden }] }`, with the values of a row under
`key` (`c0` to `c31`) and `type` one of `text`, `number` and `boolean`. They stand before the
column of the descriptor that `before` names, or at the end when there is none. A `label` is drawn
as the text it is, never looked up in the dictionaries, and does not widen its column past 240 px.
A value is drawn as in any column of its type, and these columns have no sorting and no filter.
`hidden` switches a column off and leaves it in the column menu. What the user does to them with
the menu or a drag lives no longer than the set itself, a resized width no longer than the open
table, and none of it is written to the preference, since under the same key another view has
another column; the preference keeps the choice about the columns of the descriptor alone. `listFetch` takes the set from the first page of
a query (search, sort, filters and scope) and keeps it over its further pages, and it changes
together with the rows, so columns of one query never stand over rows of another. The compact list
of the home screen draws none of them.

A root list whose workspace tab can be left (not the tab of a menu section, not pinned) shows the back
arrow (`leading="back"` of `phx-page-header`) before its title, and the arrow leaves the tab the way
the cross of a form does: `KeelNavigation.leave()` closes the tab and returns to the opener. A list
in the tab of a menu section, one nested in a screen and one without a workspace show none.

The object renderer shows a `get` from its result schema on `phx-prop-list`: the properties in
schema order, nested objects flattened to dotted paths, a date-time in the principal's language
and zone, a plain date as the wire text, a boolean through the shared value labels, an enum through
`<module>.<entity>.<field>.<value>`, an absent value as a muted dash, a list of several values as a
column with one value on a line, a list of one as plain text, and anything without a shape as
JSON. A row is labelled by the column key `<module>.<entity>.column.<path>`, since a `get`'s result
mirrors the row of its list and the dictionaries already carry the column headers, and, when that
key has no entry, by `<module>.<entity>.<path>`, which is the label of a form field and often a
longer sentence or the text of a problem. A text value of several lines is shown whole under its
label across the full width, with its line breaks kept.

On a phone the title of a page header gives way to what stands beside it: a long one is cut short,
and the menu button stays on its line.

A page of an object that a product writes with tabs of its own, such as a container, a stack or an
object of Kubernetes, has one page header in front of the tabs, and the library gives the look:
`appearance="header"` on the tab group and `tabbed` on the header draw the tabs as its last strip,
while `appearance="inline"` draws a plain strip under the header in the panel beside a list.

The report renderer draws the report's parameters form above the bands, maps each band to
`phx-list-table` with footer totals computed from its rows and each chart to `phx-chart` fed by
its series function; Apply refetches the report and the charts follow the new answer, and the
applied parameters are not written to the route. The home screen is a page titled Home with a settings menu, a row of tiles
(`/boot.shortcuts`), a row of `stat` tiles and a grid of cards in two columns, one on a narrow
screen. A `stat` tile shows its number with the unit (`keel.shell.home.unit.<unit>`), its note
and a `phx-sparkline` of the points of `stats.series`; a missing series leaves the number alone and the
sparkline goes on a narrow screen. On a tile that is short of width the sparkline shrinks first, so the
words beside the number are not broken inside. A card is a `phx-widget-card` with a `phx-skeleton` of its final
height while it loads and its own error with a retry when its call fails, so one card never takes
the page down: a `props` card shows the rows of a `get` on `phx-prop-list` with the toolbar actions
of the function as buttons, a `list` card the first rows of the list renderer in its compact mode
with the fixed filters of the widget's `query` and a link to its screen (or to the widget's `screen`, named by that screen's title), a `chart` card the series
of `query.series` as lines on `phx-chart` with a Today, Week and 30 days switch (a radio group
the arrow keys move through) and a text alternative that gives each series' last, lowest and
highest value. The settings menu holds the refresh period, a check for every tile and a check for
every card, and the item that shows every hidden card again; a card collapses on its chevron and
a drag reorders the cards. The cards flagged `aside` fill a right column and the others a left one, the two columns one drop group, so a card can be dropped in the other column; a drop in the same column writes the new `order`, a drop in the other writes `order` and `aside` (the cards of the right column), and a layout without `aside` leaves the column to the flag of the module; without cards on both sides, and below 960 px, the cards flow in one column, the left ones first and then the right ones, with the open problems on top. A `list` card with `columns` shows those columns alone, in that order, and one with `row_action` shows that row action as a button; a headerless card draws a status column that comes first as a dot. The list of a card is a small table at every width, without expandable rows and without a kebab: each column takes the width of its content and the first text column the rest. When the table does not fit the card, measured on the rendered table, the statuses lose their word and keep their dot (the word stays as the title and the label of the dot), then the last column that is neither first nor a status leaves, one at a time, and last the text of the first text column ends with an ellipsis. A `tag` column stands in the cell of the column before it. Its empty state is that of the list; loading and failure are those of the card. A `props` card gives the label 36 % of its width and keeps label and value side by side at every width unless it is `stacked`, which puts the label of each value above it, and one whose only value is a list of lines shows the lines over the whole width. Every change is written to the preference `dashboard.layout` through
`settings.pref.set`, after which the shell refetches `/boot` without `If-None-Match`. The page
refreshes its data cards every `/boot.dashboard_refresh` seconds, skips a tick while the tab is
hidden and runs one when the tab is shown again, and never starts a refresh while the previous
one runs.

The data of the home screen comes from one request, `GET /api/v1/home`
([02-functions.md](02-functions.md#the-home-page-in-one-request)). The page asks it once when it
opens, without parameters, and its cards appear together. The descriptors in the answer go into
the cache of `KeelDescriptors`, and the compact list of a `list` card is handed the page and the
labels (`compactData`), so it sends nothing of its own: not the rows, the labels, the options of
filters, the column preference or the descriptor index; what would make it reload, it says to the
page (`compactStale`). A card answered `late` keeps its skeleton and is asked for once more with
`only` and `wait` while the others stay as they are; a `stat` without points or a `list` without
labels is drawn as it is and the next refresh completes it. A retry, another period of a chart, a
row action in a card, `data.invalidate` for a list and showing a hidden card, or a hidden tile
with a badge, ask with `only` and `wait`; that card or badge is asked for only after
`settings.pref.set` has answered, and a card goes back to hidden when the write fails. The timed
refresh asks once for the visible cards and the badges of the shown tiles with
`descriptors: false`, keeps the chosen periods and the old content until the answer comes, and
keeps it when the request fails. A newer request for a card replaces the older one, and leaving
the page drops what is in flight. When the opening request itself fails, one message with a retry
stands in place of the cards.

`keel-tree` loads one level at a time through the list function and
draws `phx-tree` with the primary column as the node label, the list's toolbar actions above it
and the row actions of the chosen node in a selection bar. A `notice` of the first level stands in
the place of an empty tree and above a tree that has nodes; `keel-master-detail` shows the list in
a picking mode, where a row click selects instead of running the default action, beside the
detail through `keel-screen` and showing by default only the primary and the status columns of
the list, the others staying in the column menu, the selection kept in the query parameter `selected` when the
screen is routed. The stream renderer opens the raw route through `KeelClient.stream`
(`EventSource`), shows the lines in `phx-log-view` with pause and a level filter, and closes on
the `end` event or an error instead of letting the browser reconnect and replay the backlog,
offering a reconnect button. On a phone the filter and the level list take a line each and Pause
stands under them on the left. The wire shapes are in [10-contracts.md](10-contracts.md).

Function results are handled uniformly: a `TaskRef` answered by an action, a form or a wizard is
followed in the background by the root service `KeelTasks`, through
`follow(ref, { title, func })`, and the screen is free from the moment the task is accepted:
nothing covers the page. A task still going after a second is announced by a toast,
`keel.shell.tasks.background`, that closes itself after five seconds. A task has one toast, so its
outcome takes that place:

- done says the text of `<prefix>.done.<id>` of the called function when the result fills it, and
  `task.state.done` otherwise. A notice in the result takes the place of that message. A result
  carrying `download` first fetches the raw route and hands the file to the browser, and no success
  is told when that fails;
- failed shows the error with the request id and stays until closed;
- cancelled says `task.state.cancelled`;
- interrupted without resumption says `task.state.interrupted` and stays until closed.

While the page is hidden the toast of an outcome stays until closed. The announcement and the toasts
of a failed or an interrupted task offer the details, which open the task drawer; progress, the log
and cancellation live there. The follow hears of its task from the `task.progress` frames and asks
`task.get` when a frame ends the task or when five seconds pass without one. A tab keeps the tasks
it follows in `sessionStorage`, per user, and takes them up again after a reload; a change of user
stops the follow without a word, and the return of that user takes it up again. A restart announced
by the result covers the page only when this page saw the task going and the server never fell
silent meanwhile, so an old outcome covers nothing. `redirect` navigates, `download` hands the file
to the browser.

Whoever started a task goes on from the moment it is accepted and says nothing of its success. A
list, a tree and a card are read again when a task of a function ends, however it ends, if they name
that function in `invalidate_on` or in their actions. Nobody waits at the screen for the outcome, so
a function that answers with a task shows no `x-keel.once` value, which a contract test holds.

A `get` screen with `invalidate_on` also reads again when a matching `data.invalidate` arrives, and
puts the new values in place without the loader. With `ui.after` it goes to that screen when the
object it was showing is no longer found; a tab that is not shown goes when it is shown again. A
confirmation with `input: name` on such a screen asks for the `name` of the result.

The outcome of a form, an upload or a wizard on the screen a route opened (depth 0, no `params`
given by a host) is handled by `keel-screen`: a saved envelope shows the success toast
`keel.action.done` with the title of the screen, unless the result carries a notice, and then
leaves, unless the result carries a
`x-keel.once` value, which keeps the screen open so that the person can copy it; the X of the form
or the wizard leaves without a toast, after the question about unsaved input when there is some,
while the Cancel button of the form leaves without asking. Leaving is `KeelNavigation.leave()`: with a workspace
`leaveChild()` closes the tab and returns to the tab that opened it (`opener` of the tab data, kept
by id), or behaves as closing the tab when that one is gone, and does nothing on the tab of a menu
section, a pinned tab or `home`, where `canLeave()` is false and the X is not shown; without a
workspace it goes back in the history. A host that passes `params` receives the outputs only. A submit that
answers a `TaskRef` leaves in the same way as soon as it is accepted, without a toast of its own,
and what was typed is not kept: after a failed task it is entered again.

An action whose descriptor has `ui.after` names in `after.function` the screen the shell goes to once
the action has succeeded, or as soon as the task it starts is accepted; that screen takes the place of
the address of the action, so a reload of the page does not ask to run the action again. The success
of an action without a task is told by the toast described below, unless the result carries a notice;
that of a task is told by `KeelTasks`. Without `after`, the screen of an action that started a task
leaves for the screen that opened it; where it cannot leave, it says `keel.shell.tasks.background`
with "Details", and shows the button of the action again when the task ends. Such an
action runs only when it was opened from inside the panel, by a navigation of the router from the
home screen or from another screen: on a first load, a reload, a move through the history or the
return from signing in it neither asks nor runs, and the address is replaced with that of
`after.function` at once. Going back to the tab of such an action, by a click on it or by the closing
of a neighbour, asks and runs nothing either: the screen waits with the button of the action, unless
the task of the action still runs, and then it leaves for `after.function` as on a reload. A result
with a `x-keel.once` value keeps the screen open, so that the person can copy it. With a workspace
the screen after it is shown in the tab that already holds it or in its own, and once it is shown the
tab of the action is closed, unless it is the tab of a menu section, so no second tab appears. All of this holds on the screen a route opened; a host that passes `params` keeps the
action as it is. `update.apply` and `update.rollback` name `update.check`. The projection drops the
member for a caller who may not open the screen, a component turned off included, and without it, or
in a shell that does not know it, the action ends as described above.

The message of success an action screen shows is the text of `<prefix>.done.<action id>`, the prefix
being that of its confirmation key, filled with the string and number members of the result; without
the key, or when the result lacks a member the text names, it is `keel.action.done` with the label of
the action.

A toolbar, row or group action of a list that calls a function says the same text, the prefix being
that of the list and the action id that of the action, when the answer is not a task and carries no
notice. Such an action has no words of its own for success: without the key, or when the result lacks
a member the text names, it says nothing.

A button of a `get` screen or a row action of a list that opens a screen looks up
`<confirmation key>_known` of that screen, and hands it, in the state of that router navigation and
never in the address, only the string and number members of its data, or of its row, that the text
names; without the key, or without any such member, the state is left alone, since the browser keeps
it in its history. The action screen gives them to its confirmation: when every placeholder of that
text is filled it is asked, otherwise the usual one. They word the
question and nothing else, and they are drawn as text. `update.confirm.apply_known` and
`update.confirm.rollback_known` name the two versions this way.

A follow does not take silence for failure: a `task.get` that gets no answer, or a 502, 503 or 504
that is not a call envelope, is repeated every five seconds without a limit, and it is
`KeelRestart` that tells the person the server is gone. An interrupted task that is `resumable` is
not over, since the server goes on with it after the restart. An error the server answers ends the
follow with that error on a toast; a follow taken up after a reload drops the task without one, and
an ended session ends the follow without a word and keeps the record. A connection lost while the
action is being started is shown at once.

The role `external`, named in the vocabulary since M2, is an action whose function answers `{ url
}`, as `hosting.site.open_zone` answers the address the zone of a site opens at
([07-ecosystem.md](07-ecosystem.md)): the action runner calls the function and navigates inside the
shell to a path starting with a single `/`, leaves for an `http` or `https` address in the same tab
through the injection token `KEEL_OPEN_EXTERNAL`, since a window opened after an asynchronous call
is blocked by browsers, and on any other answer opens nothing and shows `keel.error.target`; a
refusal shows its toast as any action's. A key held in a column or a param, such as the `zoneError`
of a site whose zone the neighbour refused, is shown as text, as the column `error` of a failed
apply is; translating it is left to the shell.

`provideKeelViews([{ func, component }])` registers a component for a function name; anything not
registered falls back to the generic renderer for its `kind`. The registry is a first-class
mechanism, not an escape hatch (see "Custom views" below).

A screen whose function belongs to a component that is turned off (`keel.error.component_off`) is
an empty state, not an error: `keel.screen.component_off` with the component's `name`,
`keel.screen.component_off_text` and the button `keel.screen.component_off_open` to
`keel.component.list`. A principal whose descriptor index lacks that function gets the message of
the refusal as the text and no button. The tab takes the component's name as its title. When the
meta version changes, a live screen asks for its descriptor again: it becomes this state if its
component went off and comes back once the component is on, and nothing else reloads it. A form or
a wizard with unsaved input is kept, so a save shows the server's refusal like any other. A custom
view is judged by `/boot.views`: a link to a view that is not listed asks for its descriptor and
shows the same refusal, and an open view is checked again when the refetched boot stops or starts
listing it; unsaved input inside a view is not kept.

#### Beside a list

A list whose descriptor has `ui.detail` and no `ui.layout` (`List::aside`) opens the object of a row
in a panel over itself. The panel stands at the right edge of the window, from its top to its bottom,
and the whole window behind it is dimmed and does not work: the list, the line of the namespaces
shown, the menu with its strip of areas, the header with its tabs, the right rail, the banner of
acting as and the top bar of a phone. Menus, confirmations, toasts and tooltips open over the panel.
The query parameter `selected` holds the key of the chosen row and `_at` the step shown inside the
panel. A shell built before the panel does not read a `detail` that comes without a `layout` and
opens the object as a page.

The panel is the place a list is handed through `inject(KeelAside, { optional: true })`. The list
gives it `KeelAsideRows` with `attach` and calls `open(row, target, label?)` for a link of a row. A
core screen of a `get` or a `form` descriptor stands beside, and so does a custom view registered
with `aside: true`; an action, any other target and one whose `_at` would be longer than 2048
characters get a tab named `label`. `open` answers `false` only when the person chose "Stay". The
arrows of the header walk the rows: `has` answers without a request, `beside` may load another page,
and `null` from it keeps the row and turns that arrow off until the row changes. When the walk ends
without a new row, on "Stay" for one, the list goes back to the page it was on. A screen inside the
panel may say what it shows with `about(name, kind)`: the header then shows the kind, and the
region, the announcement and the crumb take the name, until the row or the step changes.

The address has `_at`, `function?params`, when the panel shows something else than the row gives by
default. When `ui.detail.params` name a field of the row the address always has it, so a reload or a
link needs no list; without it the panel waits for the list and drops `selected` when the row is not
there. `_at` is external input: a name that is not a function, more than 2048 characters, a screen
that does not exist, is not open to the person or cannot stand beside, or a blank param taken from
the row drops `selected` and `_at`. Neither of the two is a param of a function, a part of the id of
a tab, or a reason to take a kept screen for another one.

Inside the panel `KeelNavigation` is its own. `screen` and `object` to a screen that stands beside
are a step, anything else is a tab. `leave` goes a step back or closes. `replace` changes the
current step without a history entry, and closes the panel and opens a tab when the target cannot
stand beside. These calls from a content the panel no longer shows do nothing. A screen may move
between its own tabs by the fragment with no `state`: the panel puts its own back.

Opening and stepping push a history entry, another row replaces it, so Back closes the panel from
the first level and returns from a step. The cross unwinds the entries the panel pushed, and
replaces the address of a panel opened by a link. The path of steps and the full width live in
`history.state`: a reload keeps them and a link does not carry them. The screen of a list without
unsaved input is not kept over another tab of the workspace: coming back finds `_at`, without the
path of steps and the full width.

While the panel lives the list is neither made nor loaded again, and it is `inert` under the veil,
as is the rest of the window. Another row, a step, a step back, the cross, Escape, a click anywhere
on the veil, "open in a tab", the browser's Back and any other way to the list itself or to other
namespaces ask the question of unsaved input, once. Another tab of the workspace asks nothing and
keeps the screen with the panel. Another row makes the content anew, 250 ms after the last turn, and
closing destroys it once the panel has left. Other namespaces close the panel as another cluster
does; after "Stay" the old choice is kept.

The panel takes 53% of the working area, from 560 to 880 px. Its edge is a separator that the mouse
drags and the arrow keys move, and Home and End take to its narrowest and widest; it keeps the panel
at 480 px or more and 440 px of the list in sight, and a double click gives the usual width back. It
always shows a grip, and takes the accent color while the mouse is on it or drags it and while it has
the focus from the keyboard.

The chosen share of the area is one for every panel of a person, in other tabs of the browser too, and
is stored under `keel.aside.v1.<principal>` as `{ "share": 0.53 }`; anything else there means the usual
width.
"Full width", and `KeelAside.widen()`, give the panel everything to the right of the menu, the
right rail included, with a link back to the list in its header, and do not make the content anew.
A working area under 1010 px is taken in the same way, with nothing to drag; the area is measured,
not the window. On a phone the panel takes the whole window.

Opening moves the focus into the panel and closing gives it back to the row with
`KeelAsideRows.focus`, unless the person has put it elsewhere; a row that is no longer shown,
deleted or filtered out, gives the focus to the table of the list instead. Escape belongs first to a
field, a menu or a dialog inside, and closes the panel only when none of them has taken it. The panel
is a modal dialog named by the label of the step and the title of the screen, or by the title alone,
and says once that it has opened when the screen is named. Its header shows the same title, with the
icon of the menu entry of the list, until there are steps. It appears with a short movement and
leaves by the same movement back, which `prefers-reduced-motion` turns off. The list and the menu
work at once on closing; what the panel showed stays inert and unchanged until the movement ends, its
unsaved input is not asked about again, and it is then destroyed. A row opened in that time cuts the
movement short.

### The terminal, the log and the comparison

They are widgets of phoenix-ui, not entry points of this package: `phx-terminal` of
`@globalart/phoenix-ui/terminal`, `phx-log-view` of `@globalart/phoenix-ui/log` and `phx-diff` of
`@globalart/phoenix-ui/diff`, labelled by `phx.*`. The renderer of a stream loads the log in a
`@defer` block, and the renderer of a report is loaded the same way, which keeps its chart,
`phx-chart` of `@globalart/phoenix-ui/chart`, out of the first load. The xterm.js packages are
optional peers of phoenix-ui, so the application that shows a terminal depends on them. A screen
gives `phx-terminal` a `PhxPipeDuplex` over `KeelPipes.open` with `once`, and closes it when the
screen is destroyed.

- `phx-terminal` takes a `PhxDuplex`: `input(bytes)`, `resize(cols, rows)`, `output`, a `state`
  signal of `connecting`, `open`, `waiting` and `closed`, `close()` and `retry()`. The transport is
  the host's, and so is the session: the widget never closes it on its own. xterm.js is loaded when
  the first terminal is drawn. What the terminal prints is hostile: the operating system commands
  that set the title, write the clipboard (OSC 52) or hide a link behind other text (OSC 8) are
  swallowed, and a link opens only for `http` and `https`, in a new tab without an opener.

  A session has an xterm.js instance of its own, which speaks to its `PhxDuplex` and to no other. A
  new `duplex` and `retry()` dispose of the instance with its queue of unparsed output and start a
  clean one, and an open question about a paste is withdrawn. A host that restarts a session without
  being asked by `retry()` hands over a new `PhxDuplex`.

  Pasted text loses its control characters except tabs and line breaks. Text with a line break is
  confirmed first: the dialog shows all of it, wrapped and scrolled but never cut, with ↵ after each
  line that runs and with invisible and direction-changing characters spelled out (`<U+202E>`); what
  is shown and what is sent are made from one string, and the focus is on Cancel. More than 200 lines
  or 64 KiB are refused with the reason. Text that a phone keyboard, a composition or a drop brings
  past the paste event meets the same rule when it holds a control character; keys do not.

  A terminal also answers some output with input. The reports of colours (OSC 4, 10, 11, 12, 104,
  110, 111, 112), of settings (DECRQSS), of modes (DECRQM) and of the version (DA2) are swallowed;
  the last one holds `>`, so after Enter a shell would write a file. DSR 5 and 6 and DA1 are
  answered, because editors, shells and inline prompts wait for them. Answering only on the
  alternate screen or under bracketed paste does not help: hostile output switches both on itself,
  while line editors that ask from the main screen without either, the one of BusyBox among them,
  would lose track of the cursor. What remains does not run by itself: printing a file that asks can
  leave text like `[24;80R` at the prompt, but the text is made of the terminal's own numbers and
  holds neither a line break nor an output redirection. Focus reports and mouse reports in the SGR
  encoding (1006), which output can switch on too, are of the same kind. Mouse reports in the old
  encoding are not sent: it writes coordinates as characters, and `>` can be one of them, so the
  mouse works only in programs that ask for SGR.

  Tab and Shift+Tab belong to the shell while the session lives. Ctrl+Shift+Enter moves the keyboard
  to the status line under the terminal, which does nothing by itself, and Tab goes on from there.
  When the session ends under the keyboard, the focus moves to Try again; the rest of a line that was
  being typed does not press it.

### `/shell`

The application frame. The shell application is a call to
`bootstrapKeel({ products, icons, widgets })`: `products` lists the frontend libraries of the
first-party products that have custom views as `{ id, load }`, where `load()` is the dynamic
import that becomes a chunk of its own and answers the providers of the library, its `views` (from
`provideKeelViews`) and `widgets` (from `provideKeelWidgets`); `icons` is the icon set made
available to the shell and `widgets` the shell's own. After `/boot` the shell loads the chunks of
the products `/boot.products` names, and of those alone, in parallel with the catalogue, so a chunk
that does not load fails the startup as a boot that does not answer would; their providers land on
the `/f/:func` route, visible to the screens and to nothing else. Icon names used in descriptors
and menus are checked by the server at start against the icon set of phoenix-ui, embedded from
`contracts/icons.json`, so the shell never receives an unknown icon.

- `/boot` is the first request. It returns the `keel` version and API, the enabled products with
  their brands, the effective brand, the principal with `lang`, `tz`, `actor` and
  `totp`, the menu already cut to the principal's level
  with a `product` on every group, the dashboard, the list of custom views, the meta version and
  the count of open problems. The effective brand is the brand of the leading product, chosen
  among the enabled products that are not a `companion`, or among all of them when every one is: the
  only candidate, or else the one of several whose `bridges` name every other candidate
  (`Bridge::to`); with several and no such product, the effective brand is the platform brand; with
  none, the shell shows the platform brand and the platform groups only. `phx-layout` and
  `phx-sidebar` are built from `menu` by `areasOf`, which cuts it into areas: the menu of the shell is
  a strip of areas and, beside it, the menu of the one that is open. An area is a menu group the
  server already declares, so `/boot` carries nothing new for it. The group of a product is one area,
  and a section with `own_menu` is an area of its own that lists the children of the section, so the
  DNS section `dns/zones` is the area "DNS" and Containers and Kubernetes are areas too; a group that
  holds nothing besides such sections gives no other area. The areas of the products come first, in
  the order of their groups in `/boot` (`MenuGroup.order`, one scale across the products: `panel` 10,
  `dns` 20, `vm` 25, `containers` 30, `kube` 40, `demo` 90), the plain items of a group before the areas of its
  sections. The platform comes last. For `admin` and `owner` the group `monitor` is the area Server,
  and the groups `access` and `system` are the one area Settings, `access` first; the ids and the menu
  paths stay `access/…` and `system/…`, and a platform group of another id goes to Settings, so no
  item is lost. Below `admin` the whole platform menu is one area Account
  (`keel.shell.areas.account`), what would be Server above what would be Settings with a line between
  them, and when there is exactly one area of a product the entries of Account are appended to it
  below a line. With one area there is no strip. An area without a visible item is not there. Inside
  an area the items keep the order the server gives them, a line stands where an item is `divided`,
  and no caption is printed at any width. A `badge` on a menu item is bound to a problem key and shows
  the count of open problems with that key from `KeelProblems`, a branch the sum over its entries. The
  item that opens the list of problems (`notify.problem.list`) and the area that holds it show all
  open problems instead: the number of an area is not summed from the badges of its items, which would
  count the problem of a service twice, and no other area has a number. The level label is
  `product.<id>.level.<level>` while one product is enabled and `keel.level.<level>` otherwise, a
  product key without a translation falling back to the platform key.
- The workspace of open pages is `KeelWorkspace` over `PhxTabsService`, the source of truth of the
  tab strip (`phx-tab-bar`). Every `NavigationEnd` on `/f/:func` opens or activates a tab whose id
  is the path and the query parameters sorted by key, without `selected` and `_at` (the choice of a
  row and the step beside it, not another page); the full last URL, both included, is the tab's
  `url`. The root
  `/` with widgets is the `home` tab, fixed at the left as an icon that cannot be closed, moved or
  pinned, and the login, logout and unknown routes, the modals and the drawers create none. A tab is titled by its menu entry; a function of a menu section, an entry
  of it at any depth or the `all` list of its switcher, lives in one workspace
  tab whose id is the section's
  path (with its `_tab` number, below) and whose title and icon are those of the entry open in it
  (of the branch for `growth.to`, of the list of all for `all`), so moving inside the section
  replaces the route of that workspace tab and renames it at once, Back and Forward included. A name
  a screen gave the tab stays while the function stays; a stored tab of a section that is not
  `failed` takes the name of its entry when it is read. The saved list state of such a screen is
  kept per function, or per kind in a growing branch. A section with `own_menu` is different: every
  function of its menu, the list a growing branch opens included, has a tab of its own, whose id is
  the section's path and the function, `/<path>/<func>` (with its `_tab` number), and whose title is
  the label of the entry (of the branch for `growth.to`, of the list of all for `all`), so a choice
  in the switcher or a kind changes the address inside that tab and the other tabs keep their own.
  An object
  tab is titled by the label `KeelNavigation.object` gives it; a function the menu does not hold is
  titled by its own `ui.title` (the title of its component for a view), without one by the name of
  its list, and by the function name only when there is neither. The list is `<prefix>.list`,
  `<prefix>` being the function name without its last segment, and its name is the label of the
  menu item that opens it (a section headed by the list included), else of the entry of a section,
  at any depth, that opens it, so nothing is requested for it (`titleKeyOf`, the one rule of the screen and the
  workspace); a tab that still carries the function name takes that title (through
  `KeelWorkspaceHost.retitle`) as soon as the descriptor of a root screen is known, a tab with a
  label of its own keeping it. When the function of such a tab is unknown or refused, the tab is
  titled "Not found" (`keel.error.not_found`) or "No access" (`keel.screen.forbidden`, the heading
  of a refusal on the page too), is marked as `failed` in the stored state, and takes the title of
  the screen, by the same rule, once the screen loads. A stored tab that carries the function name
  is renamed on restore by the same rule. A screen of a turned off component renames its tab even
  when it had a label. A tab whose section has left the menu is still the tab of its last URL, so
  activating it does not open a second one. The `home` tab follows the catalogue, so it has its
  words even when it was made before the language arrived.
- Tabs of one product that share a name carry a detail (`PhxTab.detail`, computed by
  `phxTabDetails` and never stored): the first of the narrowing, the name of the choice in the
  switcher, the search and the first filter of the list by which they differ, else a number. A tab
  inside a block gets none.
- The last ten closed tabs are offered again (`closedTabs` and `restore` of `KeelWorkspace` over
  `PhxTabsService.closed`), kept with the workspace of the principal as `closed` without a new
  version: address, function, name, product, place and list state. The cross, closing others, to
  the right or all, and eviction at the limit fill the list; a tab replaced from the menu, left by
  its screen or `failed` does not. A restored tab returns to its place in its product or to the end,
  and an address that is open already is gone to. A record whose function has left the menu or the
  views is not shown; a function neither holds cannot be judged and stays.
- The strip shows `home` and the tabs of one product, a product being an area of the menu
  (`KeelTabAreas`). The product of a block is the area of its first tab: the first function of the
  block, from its first tab to its last, that an area holds, else the area whose functions share the
  longest beginning of the name with the first one, else the first area. So an object of another
  product opened from a list stays in the product of the list. The strip is that of the open screen.
  The home screen is of no product, so `home` stands there alone, without the counter and its list,
  and the tabs of a product come back with a click on it. The order of all tabs stays one list, the strip being a selection of it. The other
  products that have tabs are given to the counter's list as `otherAreas`, in the order of the menu
  column, under their names, and the list searches them all. With one area there is no column, no
  other products and no product name anywhere, the home screen keeps the whole strip, and everything
  is as before.
- A tab is as wide as its whole name, up to 200 px. What does not fit the strip is not squeezed: it
  is only in the list behind the counter at the right end, and the active tab always stays in the
  strip. The counter and its list name the open tabs of the product without `home`,
  a child after its tab (`Zones › example.org`), then those of the other products under their names,
  filter them all by a text field, open one, which moves to its product, close one, which leaves the
  screen where it is when it is of another product, and close all of the product. In a block, the chain of a page and its child, the first tab folds to its icon
  while it is not active, and a child carries none, so the two keep their names apart.
- A block is dragged with a mouse or a pen (Escape cancels), moved by Alt with Left or Right or from
  the tab menu, and pinned from that menu. A pinned block stands behind `home` at the left; its
  first tab is a single icon without a close button (its name when it has no icon), the other tabs
  of the block stay ordinary. A
  tab moves only among the pinned or only among the rest. The order and the pins are the order and
  the `pinned` of the stored tabs, so they survive a reload; `pinned` counts on the first tab of a
  block alone, and a `home` stored as pinned is read as fixed. A drag also works in the list of
  open tabs while it is not filtered, and between the list and the strip: a row dropped on the strip
  lands there, and a tab held over the counter opens the list to be dropped into it. In a row of the
  list Alt with Up or Down moves the block.
- A tab of a menu entry carries the icon of the entry (`home` its own, `house`); in a section it is
  that of the entry open in the tab, else of the nearest branch above it that has one, else of the
  section. A child carries none. A page opened from another page (`KeelNavigation.screen` or `.object`: a child
  action, a link, a row action, announced through `expectChild` just before the navigation) is the
  child of that tab: it has the same `group` and stands right behind it, so the neighbouring tabs of
  one group form a block, a chain with at most one child per tab. Another screen opened from the
  same tab replaces the child in place, which closes the old child, everything behind it and their
  saved list states. The `home` tab has no children: a page opened from the home screen stands alone
  and still keeps its opener, so its arrow or cross leads back home. A page opened from a pinned tab
  joins its block like any other. A screen of a section goes into
  the tab of the section (of its function when the section has `own_menu`), with one exception: the
  section has `own_menu` and the opener, or a tab before it in its block, belongs to that section
  (Settings and Secondary servers pressed inside DNS). Such a screen is a child tab of its own, with the identity and the title (`ui.title`) of any
  other screen, and its arrow or cross returns to the opener, while the menu and the address bar
  still lead to the tab of the function, a click there while the child is on the same address
  included. From the home screen, from another product and inside a section without `own_menu` the
  tab of the section, or of the function, is used. A page opened from the menu,
  the address bar or the history stands alone, except the `edit` and `create` of a switcher: picked
  while the active tab, or one before it in its block, belongs to the section, they are children of
  the active tab, so leaving them returns there. A screen that is already open is activated where it
  stands and is not opened or moved.
- Closing a tab closes everything behind it in its block; when the open screen was among them the
  shell goes to the tab before the closed one in the block, else to the neighbour in the same
  product, and the last one of the product leads to `/`, never to another product. "Close others",
  "close to the right" and "close all" act on the tabs of one product alone: "others" keeps the block
  of the tab, "to the right" closes what stands after that block, and all three keep `home` and the
  first tab of every pinned block.
  Each of them asks about unsaved input once, however many tabs hold it. At most 20 tabs of a product
  stay open outside the pinned blocks and `home`: room for another is made by closing, with its saved
  list states, the whole block of that product used longest ago that is not pinned and holds neither
  the active tab nor the opener; when there is no such block the limit is exceeded.
- `KeelWorkspace.openInNewTab` opens another tab of a menu entry right behind the block of the
  active tab. The second and later tabs of a section carry the reserved query parameter `_tab=<n>`,
  the smallest free number from 2 (`TAB_PARAM` of the renderer). It is part of the tab id and stays
  while the user moves inside the section, in a section with `own_menu` while the function stays the
  same: `KeelWorkspaceHost.address` adds it to the address of a
  screen of the section that the active tab, or a tab before it in its block, belongs to, and the
  menu of an area, `KeelNavigation`, the `redirect` of an action and the link of a notification
  navigate to that address. It never becomes a screen parameter,
  so no function receives it, and "Copy link" drops it; a change of it alone resolves the screen
  again, so each tab keeps its own search, page, sort and filters. A value that is not a number
  from 2 is ignored. The button "Open in a new tab" of a menu item adds a tab.
- A menu item clicked without a modifier key, chosen with Enter or found by the search over the
  panel goes to a tab of its entry when it can, and closes nothing: the active tab when it is one
  (of its function in a section with `own_menu`), pinned or not; else, for an active child, the one
  in its block; else, when the active tab cannot be changed (the home screen, another product, a
  pinned tab), the one used last. Otherwise a tab of the entry takes the place of the active tab, or
  of the unpinned tab of the product used last when the active one cannot be changed, and it and
  what stands behind it in its block are closed once the screen is reached, after the question about
  unsaved input. So a second tab of an entry appears only where the active tab is changed, under the
  next free `_tab`. A tab is added only when the product has none to change. The browser's Back or
  Forward to an address whose tab is gone takes over a tab of the product of the address, chosen the
  same way. A click on a product is not such a click: it comes back to a tab that is open.
- The state of the workspace lives in `localStorage['keel.workspace.v2.' + principal.id]` (a
  principal acting as another has its own), survives a logout, and is read defensively: a value
  that is not JSON, of an unknown version or of another shape is an empty workspace. The current
  version is 2. A tab stored for a whole section with `own_menu` (`/<path>`) takes the id and the
  title of the function of its address, `group`, `opener` and the list states moving with it, and of
  two tabs that end up with one id the one used later stays. Version 1 is still read: a tab stored with a `parent` word whose opener is still
  there joins the block of the opener (the one used last, when several share an opener), and the
  others stand alone. On restore the tab of the current URL becomes the active one. Nothing is
  synchronised between browser tabs and nothing is sent to the server.
- A screen says it holds unsaved input through `unsaved(): boolean`: the form, the wizard and the
  master-detail of the renderer, and the component of a custom view when it has that method
  (`KeelUnsaved`). Switching the workspace tab with such a screen asks nothing: its route is detached
  (`KeelRouteReuse`, the `RouteReuseStrategy` of the shell) and kept in memory under the tab and its
  address, and going back to the tab attaches it as it was, scroll positions excepted. A screen
  without unsaved input is destroyed and loaded again, as before. Nothing of the input is serialised
  or written to storage or the address, since forms hold passwords. A kept screen does not rename
  tabs and its `KeelNavigation` calls do nothing; one that tried to leave, having saved meanwhile,
  is loaded anew when its tab is opened again. It is destroyed when its tab is closed or goes to
  another address, when the principal changes, when the boot is dropped (sign-out, expired session,
  a shell that starts again) and when `/boot.meta` changes.
- The shell asks before unsaved input is lost, with one `PhxConfirmService` question per action
  (`keel.shell.unsaved.*`, naming the number of tabs when it is more than one): leaving for another
  address within the same tab (a menu entry of the section, a link, the browser's back button, the
  choice of the switcher), "close", "close others", "close all", a child replaced by another, a tab
  evicted by the limit, which takes a block without unsaved input while there is one, a kept tab
  sent to another address from elsewhere, the X or the Cancel of a form, the X of a wizard,
  choosing another row of a master-detail while the detail holds input, before the detail is loaded
  anew, and sign-out from the user menu, which asks once about every tab holding input, a kept one
  too. "Stay" leaves the
  address, the active tab, the chosen row and the session as they were. `KeelNavigation.leave()` is
  a leave the screen has agreed to and asks nothing about that screen; a screen that has asked and
  goes elsewhere instead passes `agreed` to `KeelNavigation.screen`. An expired session and a change
  of principal ask nothing. A question asked by a navigation that another one overtakes is closed
  unanswered, so there is one question at a time. The router restores a refused step through the
  history by moving in it (`canceledNavigationResolution: 'computed'`), so the entries and their
  `history.state` survive "Stay". A custom view that would open a dialog after an awaited call opens
  none while its screen is not shown, as Apply of a stack does; the person presses it again. While
  any open or kept screen holds unsaved input, `beforeunload` holds the browser tab.
- On a wide screen a page starts right where the strip ends, so every screen begins with a surface
  block and none carries a top margin of its own. Below 640 px the strip is hidden, the navigation
  goes through the menu, and 16 px stay between the top of the page and its first element. The refresh
  button stands at the end of the strip; only the list renderer is refreshed by it for now; `tree`,
  `report` and `object` follow later. The strip, its context menu and the list of the tabs that do not
  fit close tabs by the rules above.
- The menu of the shell is, from the left, the strip of areas and the menu of the open area. The
  strip, `keel-areas`, is a column of keel's own inside the sidebar slot of `phx-layout`, beside
  `phx-sidebar` and under one wrapper with it: the sign of the panel on top, then the areas as links
  with an icon and a short name, a line above the first area of the platform. The menu of an area is,
  from the top, its name, the switcher if the section of the area has one, then the
  entries and branches, a line standing above an entry that is `divided`.
- The open area is the product of the block of the active workspace tab, by the rule of the strip
  above, so the menu and the strip never part. On the home screen it is
  the product visited last, and after a reload there that of the tab used last. The
  menu shows the open area until the person asks for another. A plain click or Enter on an area opens
  the tab of that product used last, and without one its first screen, with the remembered value of
  its switcher, else the list of all, else the first entry; the menu, the strip and the page change
  together. A click on the area of the open screen opens nothing. On a phone, where there is no
  strip, a click only shows the menu of the area: not the screen, the address or the active tab, no
  tab is added. Every arrival on a screen (a tab, an entry of the
  menu, a link, the address bar, the history, and a click on the active tab too) puts the menu of the
  open area back; `/boot` read again does not. An area whose whole menu is one entry, without a switcher, has nothing to show and
  opens that entry at once on a phone too, as a click on the entry does. An area
  is a link to its first screen, with the remembered value of its switcher, so Ctrl, Cmd, Shift and
  the middle button open it in a browser tab, and an item keeps "Open in a new tab". The highlighted
  entry is that of the active function, else of the nearest earlier tab of the block, in the menu of
  the open area only. The menu of another area highlights nothing; its switcher shows the remembered
  value of the section, else the first choice, and the addresses of its entries are built from it,
  while the address and the tabs of the open screen are not read. Picking a value there opens a
  screen, as on the home screen, and the line "Shown only" above the open screen stays as it is, its
  "Show all" bringing the menu of the screen back.
- The column marks the area whose menu is shown by its background and the colour of its icon. When the
  open screen is of another area, that one has a dot of 8 px in the accent colour at the top right of
  its icon, below the count when it has one, and `aria-current` stays with the open screen. The sign,
  or the name in the header when there is no strip, is a link to `/`. On the home screen the sign has
  `aria-current="page"`, the menu keeps the area shown last and no area is marked, and with a strip
  the menu is folded there. A click on an area slides the folded menu out with that area, there and
  when the pin folds it, and opens the product as above. On a phone the click shows the area in the
  open drawer, which stays open unless an entry is opened. On the home screen, except on a phone, the menu that slides out is that
  of the area under the pointer, and once it is out another area takes it only after the pointer has
  rested 120 ms on it, so a slanted way to an entry changes nothing; pointing opens no address and
  no tab.
- A section without `own_menu` of which the caller sees two or more entries is a branch of the menu of
  its area, and so is a section of a section with `own_menu`; `/boot` serves a section without
  `own_menu` that has one visible entry as that entry. A branch header opens and closes the branch and
  opens no screen. Branches are closed by default and at most one is open: opening another closes it.
  Arriving at a screen opens the branch of its highlighted entry, and a screen outside the branches
  closes them all. The branch of the current screen may be closed by hand, and its header then stays
  marked as the current section. Which branch is open is not remembered, so after a reload it is the
  one of the current screen. When a branch above the clicked header closes, the menu is scrolled by
  the difference, as far as it can scroll, so that the header stays where it was.
  `localStorage['keel.menu.v1.' + principal.id]` keeps per principal and section the choices of the
  two switchers, read as defensively as the workspace; it is read again right before a write, which
  changes the own section only, so two browser tabs do not undo each other, and drops what an older
  version kept there about branches. An entry that is `divided` and hidden hands its line to the next
  one shown.
- A branch may grow: `/boot` then gives it `growth`, the `options` function `func`, the list `to` it
  opens and the parameter `param` of that list. `func` is called with `scope.<switcher.param>` set to
  the present choice, and not at all without one: when the branch is opened, when the screen of `to`
  is shown, and for the shown area when the search over the panel opens. A list older than a minute
  is read again when the branch is opened and stays in place until the answer; each choice of the
  switcher has a list of its own, so a late answer for one never shows under another. Under the
  entries that do not change stand the groups of the choices, as rows of the third level named by
  `group` as it is, and inside them a row for each choice, which opens
  `to?<switcher.param>=<choice>&<param>=<value>`, narrowed when `growth.narrowed`, in the workspace
  tab of `to` like any entry. A choice with its own `to` opens that function instead,
  `scoped` and `narrowed` as the unchanging entry of the section with the same function, whatever the
  choice of the switcher lacks, and without such an entry it is not shown. Following an entry of the
  menu that has no `<param>` drops the one the tab holds. A name that does not fit is cut with an ellipsis and
  given whole on hover. While the first list is on its way a skeleton row stands there; when it
  cannot be read nothing does. Groups are closed by default and at most one is open; the group of the
  kind on the screen opens by itself, and leaving the branch forgets which was open. The highlighted
  row is that of the function and the value of `param` in the address of the active tab, else of the
  nearest earlier tab of its block that is in the menu, so the page of an object opened from a list
  keeps it, and the branch and the group of that row open. Until the list of the choice has been read
  once, an address with `<param>` opens the growing branch and highlights nothing. A value that is
  not in the list, or a list that cannot be read, highlights the unchanging entry of the function,
  and for `growth.to` the first of the branch. Another choice of the switcher keeps the kind when
  the list of that choice is already read and has it, else it opens that entry. The search over the
  panel finds the rows by their name and their group, and names as their place the area and the
  group.
- The menu has no search of its own: the search over the panel looks through the menus of every
  area at once, and through `/boot` and the lists of the growing branches, so the server has applied
  the rights already: the leaves of every area and the `all` list of every switcher. Every word of
  the query must be found in the name, the branch or the area. Names that begin with the query come
  first, then names that hold it, then the matches of the place alone, in the order of the menu
  inside each. Beside the name stands the place, such as "Resources, Databases", without the area
  when there is one area, and the icon is that of the branch, else of the entry. An entry that needs
  a cluster is found and not disabled while none is chosen: following it takes the remembered cluster
  or the first, else goes to `all` or `create`. What the chosen cluster lacks (`absent`) is not
  found, and the lists of clusters are read when the search opens. Following a result closes the
  sliding menu of a phone.
- The strip is a `nav` named "Sections" (`keel.shell.areas.label`) with links in it: the open area
  that holds the screen has `aria-current="true"`, the entry of the screen `aria-current="page"`, and
  the `nav` of the menu is named after the area. The number of open problems on an area is read out in
  words (`keel.shell.areas.problems`) and shown as "99+" above 99. Tab goes from the sign through
  the areas and the pin to the menu and the workspace tabs; the arrows, Home and End walk the areas
  as they walk the menu. An area pressed from the keyboard keeps the focus.
- The switcher names the thing the entries work on, a cluster or a server. Its choices are the
  `options` function `switcher.func`, every page of them up to ten, read when the menu is first
  shown, again when the list opens and on a `data.invalidate` of the entity of that function. A
  choice has a dot in the colour of its `tone`, a `hint` on the right and `absent`, the menu paths
  it does not have: those entries and branches, and whatever lies under them, are left out. The value
  is the query parameter `switcher.param` of the address of the active tab, else that of the nearest
  earlier tab of its block, else the last one this workspace tab had (kept until the page is
  reloaded), else the one remembered, else the first choice. Once the choices are read, a value seen
  in an address is remembered and a remembered one that is no longer among them is dropped. When the active tab is on a scoped entry whose address has no
  such parameter, the shell adds it once the choices are read, replacing the address and keeping the
  rest of the query. An entry is `scoped` when its function has the parameter or its list names it
  in `ui.scope`. A link of a `scoped` entry carries `param=<value>`, so a
  second tab of the section keeps its own value; without any choice the scoped entries are disabled
  and opening its area opens `all`, or `create`, which it also does when the choices cannot be
  read and nothing is remembered. With a remembered value the area opens at once, without waiting
  for the choices. Choosing another value reopens the highlighted
  entry with it, or else the first scoped one, in the tab of that entry, replacing the step in
  history.
  The `all` list belongs to the section: it opens in a workspace tab of its own in the product, highlights no
  entry, and a value chosen there opens the first scoped entry.
  Under a line the list links `all`, `edit` for the present choice (`id=<value>`, `{name}` in its
  label) and `create`, each only when `/boot` names it.
- `switcher.narrow` puts a second choice under the switcher, of any number of values, such as the
  namespaces of the chosen cluster. Its choices are the `options` function `narrow.func`, called
  with `scope.<switcher.param>` set to the present choice; `total` of the answer is the number the
  chosen are counted against and `tag` of a choice the key of the word beside its label. The value
  goes into the query parameter `narrow.param`, and only to the entries marked `narrowed` and the
  screens named in `narrow.also`; on any other screen the choice has no effect. While the choices are
  asked, those already shown stay and the loader is in the search field; the word "Loading" stands
  under the list only when there is none to show. A screen of
  `narrow.also` opened without the parameter takes, before the rest of the order below, what an
  earlier tab of its block showed, so a link followed from a screen without the choice keeps it. It
  only narrows what is shown and is not a right: nothing is hidden from a caller by it, and what the
  caller may read is decided by the function of the screen on every call. The value is that of the
  address, else what the workspace tab had, else that of an earlier tab of its block, else the one
  remembered for the present choice of the switcher, which only an apply by the person changes. What
  a tab showed is kept until the page is reloaded, the default included, so the remembered value
  reaches a tab only when the person goes there through the menu or opens the section in a tab that
  has no value of its own: a change of the memory, another window or a branch of the menu does not
  change the address, and after "back" or "forward" the address is taken as it is. An address and
  the memory are untrusted input, so anything but a DNS-1123 name is dropped. While the address of a
  narrowed screen holds names, a line above the screen lists up to five of them and the number of
  the others, with a button that drops the choice from the address and the memory and moves the
  focus to the second choice in the menu, or to the active workspace tab when the menu is collapsed
  or hidden.
- The sidebar is compact (`density="compact"`, rows of 32 px, item text of 14 px); the names of the
  areas in the strip are 14 px too, never smaller. An icon is 18 px in the menu and 24 px in the
  strip. With a strip it is 300 px wide, 100 of the strip and 200 of the menu; without one it is
  264 px. The width cannot be changed, and only the pin is remembered, in
  `localStorage['keel-sidebar-collapsed']`. With the pin taken out, as on a screen of 900 px, the
  strip stands alone at 100 px and the menu takes no width: it slides over the page while the
  pointer is on the strip or on the menu, or the focus comes into it with Tab, and a press outside
  closes it, a tablet having no hover. Without a strip the collapsed sidebar is the rail of 56 px.
  On `/` with a strip the menu is folded in that way whatever the pin says. Arriving there closes a
  menu that had slid out and drops a focus the mouse left in it, one from the keyboard stays, and a
  pointer reaching an area of the strip slides the menu out again. The header has no pin there and the
  remembered choice is not written, so a screen of an area shows the menu as it was left. Without a
  strip and on a phone the home screen folds nothing.
  On a phone both columns are in the sliding menu, 100 and 222 px: a tap on an area keeps it open,
  a tap on an entry, the sign or the name closes it, a branch and the switcher leave it
  open. While a card covers the page the wrapper of the two columns is `inert`. At this width the
  list of a switcher is as wide as its button.
- The header of the menu is one row of 56 px, drawn by `keel-menu-head` in the logo slot of
  `phx-sidebar`: the name of the area, or the brand when there is no strip, then the pin of
  `phx-sidebar`, a 32 px button; on a phone the name and a button that closes the menu. The brand is
  the 19 px sign, painted through a CSS mask in the accent colour, 6 px from the name in semibold
  14 px; without a sign it is the logo picture, and without either the name alone. A long name is cut
  with an ellipsis and its full text is its `title`. In the rail the header is a column, an accent
  square with the sign, or the initial of the name without one, above the pin. The header belongs to
  `phx-sidebar`, whose sources are not here, so `KeelLayoutComponent` restyles it with `::ng-deep` on
  `phx-sidebar.dense`; in phoenix-ui this is to become a variant of `density="compact"` (a one-row
  header with 32 px controls and a name that shrinks), after which the styles go. The menu says one
  thing once: the section of `access/users` is
  the branch "Access" (`keel.menu.access`, icon `key`) of Settings with Users inside,
  `system/settings` is the branch "General" (`keel.menu.settings`) with Parameters
  (`settings.menu.general`) inside, the system backups are "Panel backups" (`backup.menu.title`, icon
  `save`) beside the hosting "Backups", the group `monitor` is Server (icon `server`) and `activity`
  belongs to Services while Health has `gauge`, and the DNS section `dns/zones` is the area "DNS"
  (icon `network`), where Zones, the zone report and Templates (`dns/zones/templates`) are entries.
- Ctrl+K, ⌘K on an Apple keyboard, and the field "Go to…" (`keel.shell.find.field`) open one search
  over the panel, `phx-command-palette` of phoenix-ui, which owns the window, the keys, the filtering
  and the focus; `keel-find` only hands it the groups and runs the choice. The field is
  `phxPaletteTrigger` among the tools of the workspace tab strip, on the home screen in the same
  place, and gives its room to the tabs, down to a magnifier, when they are crowded. A phone has no
  strip: there the magnifier of the rail, in the top line, opens the search, and on a wider screen
  the rail has none. The groups are the open tabs of every product (before a word is typed the
  latest first, without the one on screen) with what tells equal tabs apart, the tabs closed
  recently, the menu entries of every product, and the tiles of `/boot.shortcuts`; a group shows up
  to eight. A tab is gone to, a closed one comes back where it stood, an entry opens like a click in
  the menu, with Ctrl in a new tab, a tile opens its screen. Typing asks the server nothing. The
  shortcut is left to a terminal and a code editor and is silent while a modal is open.
- The rail carries notifications, tasks, help and the user menu, which fills the width of its sheet
  on a phone: the login and level, the language
  switch between the languages the catalogue serves, writing `settings.pref.set { key: "lang" }`
  and reloading the catalogue in place; the theme switch on `phx-theme-settings`, writing
  `settings.pref.set { key: "theme" }`; "Act as", a dialog searching `keel.principal.list` by login
  and posting `auth.su`, offered while `auth.su` is in the descriptor index (a list action whose function is `auth.su` does the same: the action runner takes the session through the `KEEL_SESSION_SWITCH` token, which the shell provides as `KeelSu.adopt`, reloading the boot data and the descriptor index and opening the home page, so the renderer never imports the shell); the links to the
  sessions, tokens and security screens; and the logout. The three items are alive: tasks
  carries the count of queued and running jobs and opens the task drawer, `keel-task-drawer` over
  `phx-drawer`, listing the recent jobs of `task.list`, a job opening its detail with the prop
  list, the progress bar, the log tail and cancel while it runs; notifications carries the
  unread count and opens the notification centre, `phx-notification-center` over
  `notify.message.list` and the `notification` frames, with a problems section for a principal
  who may list problems, a selected message marked read and a message naming a problem key
  opening `notify.problem.list` searching it; help opens the about drawer over `/boot.keel` and
  `/boot.products`, the smallest target before the support screen of `panel` in M5. An item
  whose function the descriptor index lacks is disabled. The task drawer is the one place where the
  progress of a task is read and the task is cancelled: "Details" on the toast of a task opens it on
  that job, and the rail listens for this only while `task.list` is in the descriptor index, so
  without it the toast has no such button. A done job whose result holds a `download` has a button
  that saves the file, which is how the file is taken after the tab that started the task was
  closed.
- The home screen at `/` renders the tiles `/boot.shortcuts` and the widgets `/boot.dashboard`
  names, a `stat` as a tile and a `props`, `list` or `chart` as a `phx-widget-card`; without a
  widget and a tile `/` redirects to the first menu item.
- A banner is shown while the session runs as somebody else: `su` (a separate session with `actor`
  filled in, see [03-access.md](03-access.md)) or on-behalf from a neighbouring product. It lives
  in the banner slot of `phx-layout` above the strip, where it shows on every width, and offers
  `auth.su.exit`;
  `phx-topbar` is the phone chrome of `phx-layout` and has no slot for it.
- The router addresses every screen by function name: `/f/:func`. Objects open in tabs through
  `PhxTabsService`.
- Login screens on `phx-logon`: password (`auth.login` is a `guest`-level function and goes
  through the ordinary dispatcher pipeline: rate limits, audit and module hooks; plugin hooks on
  `auth.*` are refused at start, see [05-modules.md](05-modules.md)), TOTP, one-time login key,
  and creation of the first administrator. The login-key page at `/login?key=...` performs a
  same-origin `POST auth.key.redeem` itself, because a cross-site navigation would fail the
  `Sec-Fetch-Site` policy; the key is consumed on first use. When another person is signed in, the
  redeem answers `auth.error.key_other` and the page asks "Sign in as …?", naming whose session
  will end ([07-ecosystem.md](07-ecosystem.md)). The key stays in the address, so a reload asks
  again. Only a press of the button repeats the call with `replace`: the question is not a form and
  takes the focus itself, so an Enter kept from the page before does nothing, and neither does the
  second click of a double one. Names that changed meanwhile are asked about again, a session that
  ended meanwhile is worth one repeat, and "Stay" opens `/` and sends nothing. Any other refusal
  drops the key from the address: whoever is signed in is told so and goes on to `/`, and only a
  guest gets the password form. When no answer comes, the question stays with the failure above it
  and its buttons free, and the first call tells whoever is signed in about the failure; both keep
  the key in the address, so a reload tries again. The session may have been replaced by then, so
  the page names nobody until the server does and loads `/boot` anew on the way to `/`. A guest gets
  the password form with the failure. The first-administrator screen is
  `keel.setup.admin`, a `guest` function that exists while the installation has no administrator
  and is reached through the one-time `kok_` link printed at first start. Each of these screens
  is headed by the same brand as the menu, centred, with a 30 px sign and the name in 28 px.
- Below the password form `/login` offers the ways `auth.method.offered` names: the providers of
  one's own as wide buttons, then the first of the ready services, the rest as a row of icon
  buttons, and a passkey where the browser has `PublicKeyCredential`; the password form is drawn at
  once and a failed list shows no buttons. Opened on another origin than the panel's address, the
  buttons are links to `/login` there. A service is left for with a record `keel.signin.<state>` in
  `localStorage` (not `sessionStorage`: a phone may come back in another tab) and returns to the
  route `/auth/callback/:method`, which strips the query before it calls anything, refuses a return
  with no record of its own, and finishes a sign-in with `auth.provider.finish` or a link with
  `auth.identity.confirm`, repeating on `auth.error.busy`. A sign-in that asks for the second factor
  goes on to the code screen with the challenge held in memory, never in the address. When the list
  answers `rememberDays` above zero, a box "Keep me signed in on this device" with those days on a
  second line stands between the password and the button, unticked at first. A ticked box is sent
  with the first step only (`auth.login`, `auth.provider.start`, `auth.passkey.challenge`): the
  server carries the choice through the second factor and the return from a service, and the page
  never stores it.
- The OwnLate to `PHX_LABELS` bridge feeds the labels phoenix-ui components need from the `phx.*`
  namespace of the translation bundles: the shell provides `PHX_LABELS` with a live object that
  reads `phx.*` of the loaded catalogue, so a language switch changes the labels in place without
  re-providing them, which a static value provider at the root could not do after bootstrap; the
  kernel's dictionaries carry every key of phoenix-ui's default labels in `en` and `ru`.
- The theme is derived from the brand: `hue` and `chroma` from `/boot.brand` go through
  `PhxThemeService`, the effective logo is served from `/brand/logo.svg` and each product's from
  `/brand/<product>/logo.svg`, the signs from `/brand/mark.svg` and `/brand/<product>/mark.svg`;
  `/brand/mark.svg` is the icon of the browser tab. A sign has no colour of its own in the shell:
  the theme paints it, so it follows the dark theme and a white-label hue. A white-label logo
  takes the sign away, since a foreign logo does not stand beside it, and is served as the tab
  icon too. The sign is one for the whole line, a slanted K of two shapes; a product differs by the
  name beside it, not by a letter of its own, so that the tab and the strip say Keel whichever
  product leads. The name beside a sign is set in Albert Sans 600, the face the logo files are drawn
  in, and falls back to the interface face for a script it lacks. Every product of the line and the
  platform brand carry the palette
  of the platform applications, hue 264 and OKLCH chroma 0.18 — the defaults of phoenix-ui — so an
  installation looks the same whichever products are enabled; the brand fields exist for
  white-label, not for a colour per product. `chroma` is the OKLCH chroma itself, 0 to 0.4, while
  `PhxThemeService` takes a multiplier of the 0.18 the phoenix stylesheet applies at 1, so the
  shell divides by that base before feeding it. White-label by hostname is a `ManifestPatch` on
  the server side, answered by the `ManifestSource` of `settings` for the request's host
  ([05-modules.md](05-modules.md)), so it changes `/boot`, `/brand/logo.svg` and
  `/brand/mark.svg` and needs no
  product code in the browser.
- Metadata cache keyed by the meta version. Descriptor responses carry an `ETag` computed from the
  build, the loaded module set, the enabled products, the language, the
  principal id and the principal's `acl_gen`, which is incremented in the same transaction that
  changes the principal's permissions, role or account (for a reseller subtree, by path). Responses
  are `private, no-store`; the shell keeps its own cache keyed by `/boot.meta` and
  `X-Keel-Meta-Version`, and drops it on `meta.invalidate` or when a response carries a different
  version. Without the principal in the key, `su` in the same browser would show another
  principal's menu.
- Screens of the system modules ship in the shell: settings, accounts, permissions, tasks,
  scheduler, notifications, problems, channels, webhooks, audit, logs, updates, backups,
  plugins, peers,
  products (enabling and disabling bundles, from the `keel.product.*` descriptors), brand and
  support. Every installation has them, without writing any UI: every screen of a system module
  that exists as a descriptor is rendered generically, reached from the menu nodes the modules
  register — the kernel's `access/users/principals`, `access/users/accounts`,
  `system/install/components`, `system/install/products`, `monitor/health` and `monitor/server-log`, the `auth` tabs `access/users/sessions`,
  `access/users/tokens`, `access/users/assistants`, `access/users/ip-rules` and
  `access/users/grants`,
  `system/settings/general` and `system/settings/brand` of `settings`, `monitor/audit` of
  `audit`, `monitor/tasks` of `tasks`, `monitor/schedule` of `cron`, `monitor/problems`
  and `system/settings/channels` of `notify`, `system/settings/webhooks` of `webhooks`,
  `system/settings/peers` of `peers`, `system/backups` and `system/backup-storages` of `backup`,
  `system/install/updates` and
  `system/install/plugins` of `update` and `plugins`. The
  three sections `access/users`, `system/settings` and
  `system/install` are declared by the kernel. The shell adds a
  screen of its own only where a descriptor cannot say it, and registers it through
  `provideKeelViews` like a product's view, listed in `frontend/apps/shell/views.json` and counted
  in the custom-views share: the settings value form, which replaces the generic form of
  `settings.set` and takes its control from the schema the row of `settings.get` carries, so an
  integer setting is a number field and a boolean a toggle; the form of a sign-in method,
  registered for `auth.method.create` and `auth.method.update`, which draws the service as cards,
  shows the return address with a copy button before the method is saved, asks what happens to the
  existing links only when the client id changes and checks the connection with
  `auth.method.check`; the screen of assistant tokens, registered for `auth.assistant.list` and
  `auth.assistant.create` ([03-access.md](03-access.md), "Assistant tokens"); and the security page
  registered for `auth.totp.enroll` — the ways to sign
  in of `auth.identity.overview` (the password, the passkeys, each linked service, with dialogs
  that ask for the password and, if enrolled, a code), the second factor with the `otpauth://` URI
  as a QR drawn inline, the secret, the confirmation code and the recovery codes shown the one time
  they arrive, and the mail address.
- Components is the kernel's `keel.component.list`, a generic list and the first tab of
  `system/install`, so Installation opens on it. A row is a component with its icon, its state (a
  `beside` status, `on`, `off` for a component whose services were stopped or `hidden` for one that
  only left the screens; it shows `stateText` when only a needed component holds it there, "Off with
  {name}" or "Hidden with {name}", and when a service does not match, does not answer or is on its
  way, such as "Off, {services} is still running" or "Stopping {services}"), the sections it hides
  (the labels of its menu nodes, in menu order) and what is on this server. The programs of a component are rows of their own under it,
  drawn nested (`nested_from`): the name, the state ("Running", "Stopped", "Installed", "Partly installed",
  "Not installed", or nothing when it is not known), under "On this server" the version and the words
  of its link, such as "8.4.29, 6 modules", and under "Covers" what it does for the component. The
  kernel adds to that column one `links` alternative for each screen the programs of the loaded
  components may open. Turn on and Turn off are only for the row of a program that can be turned off
  alone ([05-modules.md](05-modules.md)), while its component is on: Turn off when it is installed and
  not turned off, Turn on when it is stopped by hand or turned off, neither while its services are on
  their way. One that is turned off is `off`, with "Off, {services} is still running" and Turn off
  again when they did not stop, and offers no link and no removal. While no
  program offers Install, Remove or Turn off such a row is fixed (`fixed_if`) and cannot be selected, so
  selecting every row takes the components alone. Otherwise it can be selected, and with one
  such row selected Install opens the installation of a program that is not installed (`openScreen`)
  and Remove calls the function that removes an installed one with the `removeId` of the row, after a
  dialog that takes its text from `keel.component.removal` and asks to type the name of the program.
  The menu of the row holds the same two and Modules, as far as they are for this program; a program
  with none of them has no menu. While the component is off or hidden, its programs have no link and no
  removal, and the words of the link are not shown. While the
  state of every program of a component is known, the row of the component leaves their packages out
  of "On this server". The list counts the rows of programs in its total and offers neither search
  nor sorting, so a program stays under its component. `keel.component.on` and `keel.component.off` are
  `group` actions over `{ ids }`: Turn on is hidden for a row whose needed component is off and for
  one that is on with its services running, Turn off for a row that is off with its services stopped
  and for a hidden one that has nothing to stop or pause; the row says so in `startable` and `stoppable`. Turn
  off is confirmed from `keel.component.preview`. A row whose programs are not ready
  (`installs`) has a second Turn on, `on_install`, in the place of the first: the same function
  behind a window from `keel.component.on_preview`. Its state reads "Installing" with the step, "Not
  turned on" or "On, not finished" and leads to the task. A selection that mixes such rows with
  others takes a third, `on_mixed`, which is in no row menu and opens the same window. All three
  carry one caption, so the bar shows one Turn on. Both functions emit `keel.component.changed`, and
  `keel.component.settled` follows when the services have stopped or started; each refreshes the
  list, and the menu and the descriptors reload through the meta version. A hidden component whose
  service runs gets a note over the list that says so and how to stop it.
  "On this server" is what the `facts` of each component answer, all asked at once with 3 s each; a
  component whose facts fail, panic or do not come reads "Unknown" and the list still arrives. The
  words of a held count are the module's, under the key it passes to `holds`: the key itself with
  `{count}`, `<key>_one` for one and `<key>_zero` for none. A package without a version reads as not installed,
  and the zero counts beside it are left out. A component that is on, has none of its packages and
  holds nothing gets a note over the list. For the dialog a module may add `<key>_kept` and
  `<key>_kept_one`, a clause about what keeps working while the component is off; the clauses of the
  counts above zero make up the banner, and the kernel adds none of its own. The dialog of a
  component that stops services names them and what is kept in a `warning` banner and lists the
  consequences
  under "What this changes": `<key>_lost` and `<key>_lost_one`, such as "4 FTP accounts can no longer
  sign in", with "they need Web server" behind those of a component that goes only because of a need,
  then what leaves the menu, a section by its own name when all of its tabs leave. `<key>_kept` is told
  only of a component that ends up hidden, and not of one whose services are not installed or already
  stopped, because nothing of it works. Under the consequences the dialog offers "Only hide it, keep
  {services} running": ticked, it shows the dialog of hiding and sends `hide: true`. It is not offered
  when a chosen component is already off and its services still run. For a component the panel itself is
  reached through, the dialog says in a `warning` banner why it cannot be stopped and that it will only be hidden, and its
  confirmation sends `hide: true`. The hint under it
  is made of `<key>_hidden`, such as "FTP accounts keep signing in", or of the `_kept` clause when a
  module has none, for everything that would stop or pause. When no service would stop, there is no
  checkbox and the banner has no tone.
- The shell consumes the event stream: the follow of tasks, the task drawer and the notification
  centre above, scope-filtered `data.invalidate` through the lists, and catch-up by
  `Last-Event-ID`; the shell arms `KeelEvents` once and the client binds the stream to the
  principal of `/boot`.

### `/testing`

- A mock client, `KeelMockClient`, over handed fixtures — a `/boot` payload, descriptors, a
  catalogue and canned answers per function — that records every call, and
  `KeelMockClient.fromDump(dir, level)` over a level of the `keel-dev descriptors` dump under
  `contracts/dump/`, so screens can be developed and tested without a running binary.
- Principal fixtures of different levels, `KEEL_PRINCIPALS`, the principals the dump was taken
  with, matching the descriptor snapshots per level.
- Storybook decorators. `withKeel({ level, boot, calls, messages, routes })` hands a story the mock
  client, the loaded boot, the catalogue, a quiet event source, the labels bridge and a router;
  Storybook for `/renderer` and `/shell` runs on the dump and the mock client and serves as
  documentation of the contract and as visual regression without a backend; CI runs the stories
  and their accessibility checks against the static build.
- A harness for Playwright against a built binary, `keelTest` of the nested entry point
  `@globalart/keel/testing/playwright`, with a login through the real screen, the three fixture
  logins and a session over the HTTP API; `hack/e2e.sh` prepares the site and runs the suite under
  `frontend/e2e/` in CI, leaving out the specs tagged `@peers`, which `hack/peers-e2e.sh` runs
  against the two installations it pairs, `frontend/e2e/peers.spec.ts` following "Open in KeelDNS"
  onto the neighbour as the customer of a site ([09-operations.md](09-operations.md)).
- `/boot` fixtures with no product, one product and two products enabled, `KEEL_BOOT`, so the
  brand rule and the product headings are covered by Storybook and Playwright without a second
  installation.

## Embedding

The frontend is compiled into the `keel` binary through `rust-embed`: assets are brotli-compressed
and served immutable by content hash (see [09-operations.md](09-operations.md)). The runtime
builder declares what it embeds in `bin/keel/src/main.rs`:

```
.frontend(keel::embed_frontend!("../../frontend/dist/shell"))
```

`embed_frontend!` expands to a `rust-embed` type over the directory, resolved against the calling
crate's manifest, with `debug-embed` on so the debug binary CI proves carries the assets exactly as
a release does, and answers a `keel::Frontend` the kernel's HTTP transport serves beside the API;
`pnpm build` in `frontend/` must therefore precede `cargo build -p keel-bin`.

There is one frontend build, `frontend/dist/shell`, and it carries the views of every first-party
product. A product with custom views keeps them in an Angular library `frontend/products/<id>` that
exports its `provideKeelViews` and `provideKeelWidgets` providers, built as a chunk of its own,
which the shell loads at bootstrap for the products `/boot.products` names and for those alone;
loading a chunk at the first route of its product is the aim for the milestone that carries the
module-to-product map, since a route names a function and the shell learns the product of a
function only through that map. A product without custom screens has no frontend code at all and
is rendered from descriptors. Which products a running installation has enabled is not a build
question: the shell registers the providers of the products `/boot.products` names and never loads
the chunks of the others. A product whose crates move to their own
repository ([01-overview.md](01-overview.md)) keeps its frontend library in this repository or
publishes it to Astrum as `@globalart/keel-<id>`; which, is decided when it happens. A third-party
composition built from the facade builds and embeds a shell of its own from the same sources.

The `frontend/` directory is a pnpm workspace: `libs/keel` with the entry points, `apps/shell`,
`products/<id>` for each product with custom views, Storybook under `.storybook/`, the Playwright
suite under `e2e/` and the build tools under `tools/`. `pnpm generate` writes what the repository
commits and CI regenerates: the TypeScript wire types from `contracts/schema/`,
`contracts/icons.json` from `PHX_ICON_NAMES` and the `KEEL_BOOT` fixtures of `/testing` from the
three `/boot` payloads.

## Boundary with phoenix-ui

phoenix-ui receives only atomic components; every piece of logic driven by metadata lives in
`@globalart/keel`. The library before M2 had gaps that matter for metadata-driven screens:
`phx-wizard` is only a step indicator, `phx-select` filtered the options it was given locally, the
table had neither column persistence nor a bulk-action panel, and `phx-code-field` is a textarea;
batch 1 closed the remote select and the selection bar, and the M2 renderers recorded what the
next batch owes.

Additions to phoenix-ui are delivered in batches tied to milestones:

| Milestone | Additions to phoenix-ui                                                            |
|-----------|-------------------------------------------------------------------------------------|
| M2        | `phx-selection-bar`; remote mode of `phx-select` (options from `searchChange`, `loading`, `more`); `phx-tags-field`; `phx-number-field` (stepper, unit, unlimited) |
| M3        | `phx-datetime-field`; `select` and `number` types in `PhxCellEditService`; `columnOrder` on `phx-list-table`; a searchable remote mode of `phx-column-filter`; the accessible name of a control inside `phx-form-row`; the heading level of the table's empty state under a page title; `stopPropagation` of the native `search` event in `phx-searchbar` |
| M5        | entry point `@globalart/phoenix-ui/code` (CodeMirror 6 with nginx, bind and ini modes); `phx-log-view` (tail, ANSI); `phx-key-value-field`; `phx-transfer-list`; time axis and tooltips on `phx-chart` |
| 0.5.0     | the workspace chrome: `primary` and `menu` on `phxToolbarButton` with grouped overflow; `appearance="sheet"` and the column menu (`columnsMenu`, `hiddenColumns`) on `phx-list-table` and `phx-data-table`; the `phxTabBarStart` slot, the shortened breadcrumb chain and the context menu of `phx-tab-bar`; `density="compact"` on `phx-sidebar`; `badge` on `phxIconButton`; moving wave background of the full-screen layout; the 13 px secondary text token |
| 0.5.2     | fixes: the mouse wheel scrolls the page over a `phx-form-sheet`; column headers line up with their cells; the buttons of the login screen do not wrap; descenders in field labels and tabs are not clipped |

In both repositories every `:hover` rule stands in `@media (hover: hover)`. A touch screen keeps the
state after a tap, so a row without the condition goes on looking chosen. What appears only under
the cursor is always shown on a device that has none. A tooltip opens under the cursor, for a focus
from the keyboard and for 2.5 s after a tap; it closes at a press of the mouse, when the window loses
the focus and when its element is no longer in sight, also on a page that a tab keeps detached.

What does not go into phoenix-ui, because it depends on descriptors, preferences or the call
protocol, is code of `/renderer` and `/forms`:

- the wizard step container with navigation and per-step server validation;
- persistence of column order, visibility and widths in `settings_pref`, through `settings.pref.set` under
  the key `columns.<function>`;
- the link between table selection and the bulk-action panel;
- export.

What goes into neither is a custom view of the product: the file manager and the permission matrix.
The terminal, the log and the difference of two texts are shared by several products and are entry
points of `@globalart/keel` (above).

Eleven components in another repository sit on the critical path of forms already in M2. The
measures are batches bound to milestones, phoenix-ui versions pinned in `peerDependencies`, and the
rule that a gap is closed in phoenix-ui rather than worked around in the Keel runtime.

## Custom views

A custom view is a screen written by the product in TypeScript instead of being derived from a
descriptor. It is registered on both sides.

On the server a module registers the view without a screen descriptor but with access and a menu
entry, so the menu, the level check and the permission check treat it like any function:

```
r.view("hosting.file-manager", ViewSpec { access, menu })
```

`menu` is an optional `MenuNode` pointing at the view, which goes through the same ownership,
group and label checks as any node and must carry a label of its own, since a view has no screen
title; its item in `/boot.menu` carries no `kind`. A view the principal's level or permission does not
admit leaves `/boot.views` and the menu.

`/boot.views` lists the registered views. On the client the product registers a component for the
name through `provideKeelViews([{ func, component }])`, and the component receives:

```
KeelViewContext { descriptor?, params, client, principal, tabs }
```

A view that takes input implements `unsaved(): boolean`; the shell then keeps it alive across the
workspace tabs and asks before the input is lost.

`descriptor` is optional: a view registered through `r.view` has no screen descriptor, while a
component that replaces the generic screen of a function through `provideKeelViews` (the M2
acceptance criterion replaces one screen of the demo product this way) receives that function's
descriptor. `params` are the screen parameters from the route, `client` is the `/client` instance,
`principal` the current principal, `tabs` the object-tab service. A shell built without a
product's frontend library shows `phx-not-found` with a hint for that product's views.

### The ceiling

Custom views absorb everything metadata cannot express — the file manager, the configuration
editor, the terminal, monitoring — and their share is the measure of whether the
metadata approach is paying off. CI computes the share with `keel-dev views share`, run by
`hack/descriptors.sh` over the admin dump: the numerator counts the views of `/boot.views`
registered through `r.view`, the replacements of generic screens listed in
`frontend/products/<id>/views.json` and, for the composition, the shell's own views of
`frontend/apps/shell/views.json`; the denominator is the functions of the product's modules, or of
the whole composition. A registered view belongs to the product whose module id prefixes its name.
The share is printed per product bundle and for the composition; the alarm threshold is 20 % of
functions. Above it the economics of the platform do not hold.

Measures:

- the metric is in CI from M2;
- registries of widgets and column types on both sides: the enums in `keel-types` on the server,
  `provideKeelWidgets` and the renderer's column types in the browser;
- the rule "a custom screen is cheaper than a new attribute": when a screen needs something the
  vocabulary lacks, the first answer is a custom view, not an extension of the descriptor;
- the `ui` vocabulary is reviewed once per milestone.

Milestone targets: at M5 `panel` has exactly two custom views (the file manager and the
configuration editor) and the share of custom views is at most 10 % of the functions of `panel`
(see [../plan.md](../plan.md)). M5 closed with two views over 66 functions of `panel`, 3.0 %, and
5 over 194 functions, 2.6 %, for the composition. The mail domain screens added two replacements of
generic screens, listed in `frontend/products/panel/views.json`, and `hack/descriptors.sh` fails
unless `keel-dev views share` reports exactly those four for `panel` within that share. The views,
written in `frontend/products/panel` with phoenix-ui components alone:

- `hosting.file-manager` (module `hosting`, menu node `panel/files`) lists,
  uploads, renames, downloads, changes the mode of and deletes files in the home of a hosting
  user through `hosting.file.list`, `mkdir`, `rename`, `delete`, `chmod`, `upload` and
  `download`. Listing and download are read functions; the changes answer a `TaskRef` of the
  internal read-mode task `hosting.file.apply`, since the transaction never waits for the agent,
  and the view follows it through `task.get`. An upload is one part of at most 32 MiB, marked
  secret; a mode is three octal digits; a listing stops at 5000 entries and says so.
- `hosting.site.config-editor` (module `hosting_site`, menu node `monitor/config`, "Config files" under Server, `Level::Admin`) edits the overrides of a site's server block and php-fpm pool in
  `phx-code-editor` beside the installed files, read-only, through `hosting.site.config.get` and
  `hosting.site.config.set`. The plan's names `hosting.config.set` and `hosting.config-editor`
  would not carry the prefix of `hosting_site`, the module of `hosting-web`, and a second module
  in the crate for two functions was not worth its ledger and dictionary. An override is a list of
  directives placed into the compiled template, not a template of its own, checked by a grammar on
  save and at every render ([06-host.md](06-host.md)); a save renders, checks and reloads in a
  `before` hook of its own module, the one stage outside the transaction that can still refuse
  with a field error, and a refused check answers `host.error.validate_failed` with the check's
  output on `server` or `pool`, keeping the edited text.
- the page of a mail domain replaces the screen of `hosting.mail.domain.check`, and is what the
  list of mail domains links a name to. It reads `hosting.mail.record.list` for the records and for
  the zone of this server, and the check for what DNS answers. A missing record of a zone here
  points to the button that runs `hosting.mail.record.publish`; of a zone elsewhere it is shown to
  be copied, and the button that copies all takes the missing records only. Once a publish has put
  every record into the zone the page offers it no more and says that DNS may lag behind. A caller
  who may not see the zones is told nothing about where the zone is. Below `Level::Admin` the
  advice on the reverse record and the outside address of the server are left to the administrator
  and are not counted as something to fix.
- the form of `hosting.mail.domain.create` is replaced by a view that draws the same form and then
  opens the page of the new domain only when the answer says `needsRecords`, since a form has no
  way to choose where it leads from its result.

`vm` has one replacement of its own, listed in `frontend/products/vm/views.json`: the screen of a
new machine stands in for the form of `vm.machine.create`, written in `frontend/products/vm` with
phoenix-ui components alone. It chooses the image by cards, takes memory and disk in GiB against
what is left of the limits of the account, keeps a summary of what will be made beside the fields,
and shows a generated password once in a window before it opens the card of the machine. What it
offers comes from `vm.machine.form`, and the button that creates waits while the addresses of the
chosen network are on their way. `hack/descriptors.sh` fails unless `keel-dev views share` reports
exactly that one view for `vm` within 10 % of its functions.

## Internationalisation

### Key convention

Translation keys are derived by convention from the registry, not written by hand: the function
builder knows the module, the entity, the fields, the actions, the pages and the columns, and the
key for each follows from that. `keel-dev i18n extract` collects the keys from the registry without
a manual list.

| Key                                   | Used for                                  |
|---------------------------------------|-------------------------------------------|
| `<module>.<entity>.<field>`           | field label; derived for every field of the parameter schema |
| `<module>.<entity>.<field>.<enum>`    | label of an enum value; derived for every value of an enum field |
| `<module>.<entity>.<field>.<property>`, `.<property>.<value>` | label of a property of an object field and of a value of its enum; derived by `keel-dev i18n` for every object that is drawn as a group, nested ones too, with the `placeholder` and `help` a property names; the freeze does not check them |
| `<module>.<entity>.action.<id>`       | action label; derived for every action    |
| `<module>.<entity>.page.<id>`         | page or tab label; derived for every page |
| `<module>.<entity>.column.<key>`      | column header; derived for every column, of a list screen and of a `list` field, with `<key>` the wire name (`createdAt`) |
| `<module>.<entity>.<column>.<value>`  | label of a filter option or status value of a column; derived for every value in `filter.options` and `map` |
| `<module>.<entity>.<field>.hint`, `.placeholder` | field hint and placeholder; the schema names them explicitly in `x-ui.help` and `x-ui.placeholder`, and only a named key is checked |
| `<module>.<entity>.<field>.hint.<value>` | hint of a field that depends on another by `checkBy`, chosen by the current value of that field (`dns.record.value.hint.MX` follows the type of the record); a missing key falls back to the general hint, and a dictionary writes it as a flat key beside the label of the field |
| `<module>.<entity>.<field>.empty`   | the label a nullable number field shows for its null in place of `phx.unlimited`; optional, read by the field component, which provides a scoped `PHX_LABELS` with `unlimited` replaced when the catalogue has the key |
| `<patching module>.<entity>.<field>`  | label of a field another module added by a descriptor patch (`storing.item.sync` for a patch of `base.item.edit` by `storing`); a module never writes keys under another module's prefix |
| `menu.<group>`                        | menu group label, declared by a bundle or the platform; `menu.access`, `menu.monitor` and `menu.system` are the kernel's |
| `product.<id>.brand`                  | brand name of a product, the `name` of its manifest |
| `product.<id>.level.<level>`          | a bundle's label of a level, from `levels.labels`, used while it is the only enabled product |
| `keel.level.<level>`                  | platform label of a level, shipped by the kernel, used when several products are enabled |
| `keel.*`                              | shared labels, inherited                  |
| `keel.error.*`, `keel.check.*`, `keel.schema.<keyword>` | the kernel's error, check-preset and schema-keyword messages |
| `phx.*`                               | labels of phoenix-ui components (`PHX_LABELS`) |

Shared labels live under `keel.*` and are inherited: a field, column or action without a
module-specific key resolves to the shared key with the same tail, `keel.<tail>`, so common
names such as `id`, `name`, `state` or `createdAt` are translated once. The shell and the server
find a shared key by one rule: after its own entry a key is asked for as `keel.` and the key
without its first two segments, then without its first one, then without its first three
(`shop.order.line.action.delete` reads `keel.action.delete`). The last depth applies to a key whose
third segment is not a member kind (`action`, `band`, `chart`, `column`, `confirm`, `done` or
`page`, which is a member of an entity of two segments) and whose tail after three segments is not
`title`, so `shop.order.line.title` does not read `keel.title`. The kernel ships the
shared labels `keel.{id,name,title,kind,state,login,role,lang,createdAt,updatedAt}`,
`keel.column.*` for the same names, `keel.action.{create,edit,delete,refresh,export}` and
`keel.page.main`, and a derived key is satisfied by either its own entry or the shared one. Keys
that are not derivable are explicit in the descriptor: `ui.title` (`dns.zone.list.title`), the
empty state (`dns.zone.empty`), menu labels (`menu.dns`; the kernel's menu nodes reuse the
screen titles `keel.account.list.title` and `keel.principal.list.title`), error keys
(`dns.zone.error.exists`, `keel.error.validation`) and check keys (`keel.check.ip`). Shared keys
follow the wire member names of [10-contracts.md](10-contracts.md), so the kernel's rows carry
`keel.account.column.parentId` and `keel.principal.column.accountId`.

At registry freeze the server verifies that every key it will emit has a translation at least for
`en`, that a bundle's dictionaries are JSON objects, and that no message anywhere uses a
placeholder format other than `{name}` (see the module lifecycle in
[05-modules.md](05-modules.md)). A derived key passes by its own entry or by any shared key the
rule of shared labels above finds for it, so `dns.zone.column.name` passes with
`keel.zone.column.name` alone, and the title of an entity of three segments does not pass with
`keel.title` alone. A missing one is reported with `keel.<tail>`, the tail being the key without the
entity prefix, or with the first shared key where the rule does not ask for that one.

### Placeholders

Messages in the envelope are not translated by the server: it sends a key and `params`, and the
consumer formats them. Mail and notification templates are rendered on the server with minijinja.
Placeholders have one format, `{name}`, in minijinja templates, in CLI output and in TypeScript, so
a message key has a single translation that works in all three places. A name is an identifier,
`[A-Za-z_][A-Za-z0-9_]*`; freeze refuses a message with `{{`, `}}`, a printf-style `%s` or
`%1$s`, a positional `{0}`, a padded `{ name }`, an unbalanced brace or an empty `{}`, naming the
offending fragment. A bare `%` (`100%`) is fine.

### Bundles

A module embeds its dictionaries at compile time:

```
r.i18n("en", include_str!("../i18n/en.json")).i18n("ru", include_str!("../i18n/ru.json"));
```

A bundle embeds its own dictionaries through `ProductManifest.i18n`. A plugin ships its own files
and names them in its manifest (`"i18n": { "en": "i18n/en.json", "ru": "i18n/ru.json" }`). The
server merges the dictionaries of the loaded modules and of the enabled bundles and serves them
over `/api/v1/i18n?lang=` as `{ lang, messages }` in the `data` of the call envelope, one language
at a time with `en` filling every gap ([10-contracts.md](10-contracts.md)), so a disabled product
contributes no keys; the shell picks the language from `principal.lang` in `/boot`, and the
user's language lives in `settings_pref`. The products screen of the shell is the kernel's
`keel.product.list` with its row actions `enable` and `disable`, both confirmed, not a screen of
its own; a product's logo is served at `/brand/<id>/logo.svg` from the asset its `Brand.logo`
names.

Translations are managed in OwnLate: one project for the core (the kernel, the system modules,
the frontend runtime, the `phx.*` keys) and one project per product, recorded in
`contracts/i18n.json` with the dictionary directories and the key prefixes each project holds.
The dictionaries `<directory>/<lang>.json` are not in git. Before a build `hack/words.py` fetches
the published release of every first-party project and writes them nested by key, in the order of
the flat keys, asking up to three times when the connection breaks or the answer is 429 or 5xx, and
writing nothing unless every release is good; a key no directory claims is skipped and named. It
also writes the catalogues of `contracts/dump/`, which the frontend tests and stories read. CI runs it once in a run and hands the files to its
jobs. The words are compiled into the binary, because the server Keel is installed on may have no
outbound access and cannot fetch translations at runtime. `keel-dev i18n missing`
derives every key the descriptors of the dump emit by the table above, adds the menu labels, the
product names and every leaf of `en`, and fails CI on any key the dictionaries do not
translate in a served language, a derived key satisfied by its own entry or by a shared key the
rule of shared labels above finds for it;
`keel-dev i18n extract` writes the catalogue of the dump split per project, the file that seeds
a project. OwnLate is the one source of the texts; the freeze's `en` check catches a key without any
entry.
A prefix or a key listed in `retired` left the build or moved to another project; it may lie inside
a prefix a directory still holds, but may not equal one. The download always skips its keys, so
older versions can still be rebuilt.

`phx.*` is the namespace reserved for `PHX_LABELS`: the labels phoenix-ui components render
themselves (table chrome, pagination, dialogs) come through the same bundles and are bridged into
phoenix-ui by the shell.

## Frontend work by milestone

The full plan is in [../plan.md](../plan.md); the frontend-relevant parts are:

| Milestone | Frontend scope                                                                      |
|-----------|-------------------------------------------------------------------------------------|
| M2        | entry points `/meta`, `/client`, `/forms`, `/renderer` (list, form, action, wizard, tabs, the object renderer), `/shell` with the one shell application (`/boot.products`, the brand rule, product headings, the settings value form and the security page as its own views), `/testing` with the `/boot` fixtures, the dump loader, the Storybook decorator and the Playwright harness; `rust-embed` in `bin/keel`; Storybook with fixtures; phoenix-ui batch 1; the OwnLate to `PHX_LABELS` bridge; publication of `@globalart/keel` to Nexus |
| M3        | the real event stream in `/client` with `data.invalidate` through the lists; the progress modal, the task drawer, the notification centre, the about drawer and the home screen in `/shell`; the export dropdown, column order, the cell editor and the multi-row form in `/renderer`; the file control, the upload submit and the scoped labels in `/forms`; download and upload in `/client`; phoenix-ui batch 2 pinned at `0.3.1`; the OwnLate projects with `keel-dev i18n pull`, `missing` and `extract` |
| M5        | renderers `report`, `dashboard`, `tree`, `master-detail`, `stream`; phoenix-ui batch 3 pinned at `0.4.0` with the `code`, `key_value` and `transfer` controls in `/forms`; `KeelClient.stream`; the forgotten-password flow at `/reset` and the address confirmation at `/verify` in `/shell`; one named chunk per product under `frontend/products`, checked by `tools/product-chunks.mjs`; the file manager and configuration editor of `panel` as custom views in `frontend/products/panel` |
| M6        | the role `external` in the action runner, `KEEL_OPEN_EXTERNAL` and `keel.error.target`; the row action "Open in KeelDNS" of `panel` and the column `zoneError` from descriptors alone; `frontend/e2e/peers.spec.ts` against two installations through `hack/peers-e2e.sh` |

M2 is done when the `demo` bundle, enabled on the `keel` binary, is driven entirely from the
browser without any product TypeScript: a list with search, sorting, filters and bulk delete with
confirmation; a form with pages, `show_if`, recompute and a field-level error; a wizard; one screen
replaced by a custom view through `provideKeelViews`; `en` and `ru` switch; Storybook renders the
shell from `/boot` fixtures with one product and with two; and the binary with the frontend inside
is smaller than 40 MB. The cap for the release binary carrying `dns` and `panel` is set at the
start of M5 ([11-decisions.md](11-decisions.md)).
