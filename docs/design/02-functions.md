# Functions, descriptors and the dispatcher

This document specifies the unit of work in Keel — the function — and the two things the kernel
builds around it: the descriptor, which tells every client what a function takes, returns and how
its screen looks, and the dispatcher pipeline, which runs every call in one fixed order regardless
of who is calling. Ownership rules that the pipeline enforces are defined in
[03-access.md](03-access.md); the wire shapes referred to here are printed in full in
[10-contracts.md](10-contracts.md); where functions are registered and how modules hook into them
is in [05-modules.md](05-modules.md).

## The function

Everything a product does is a function named `<module>.<entity>.<verb>`: `dns.zone.list`,
`dns.zone.edit`, `keel.account.list`, `task.list`, `auth.su`. The first segment is the id of the
module that owns it; kernel functions use the `keel` prefix. A module with a single entity may
drop the middle segment, as the demo's `note.list` and `note.edit` do; the i18n prefix of such
a function is then the module id alone. A function declares:

- its parameters as JSON Schema, produced from a Rust type through `schemars`;
- its result, likewise;
- its access: the minimum level and a permission key;
- its mode, `read` or `write`;
- its screen: the `ui` block described below.

The frontend, the CLI (`ctl` over the local socket), the external HTTP API, plugins and peer
products are all clients of the same dispatcher and receive the same envelope. There is no second
code path for any of them: a plugin's `call` frame, a peer's `POST /api/v1/call/{func}` with a
`kpt_` token and a browser's cookie request enter the same pipeline. The only routes that bypass
descriptors are the raw routes `/api/v1/x/<module>/…` for upload, download and a stream of lines;
they are allowed only behind authentication and with an audit event. They are the kernel's
projection of the `download` and `upload` kinds, served through the whole pipeline, and since M5
the `GET` of a `stream` function answering server-sent events. There is no free-form raw route a
module registers itself: a channel of bytes, a terminal or the screen of a machine, is opened by
a function registered with `r.pipe` ([05-modules.md](05-modules.md)).

A module registers its functions in `init` through the registrar (`r.function(zone::edit())`);
the registries are frozen during boot, after every module's `init` and before `start`, and
validated then, so every error a descriptor can carry — an unknown field in a condition, a
missing translation key, a forgotten ownership declaration — is a start-up failure or a CI
failure, never a runtime one.

## The descriptor

A descriptor is the machine-readable description of one function. It is served per principal at
`GET /api/v1/functions/<name>` (already projected: columns and actions above the caller's level
are removed) and carries the top-level fields below. The complete example for `dns.zone.list` is in
[10-contracts.md](10-contracts.md).

| Field    | Meaning                                                                                  |
|----------|------------------------------------------------------------------------------------------|
| `keel`   | Descriptor format version; `1` for `/api/v1`. A breaking change ships as `/api/v2` alongside. |
| `name`   | Function name.                                                                           |
| `module` | Id of the owning module.                                                                 |
| `kind`   | One of the closed `kind` enum, see below.                                                |
| `mode`   | `read` or `write`; decides whether the pipeline opens a transaction.                     |
| `access` | `{ level, permission }`.                                                                 |
| `key`    | Name of the parameter that identifies the owned row (`"id"`); its presence makes the function subject to `OwnedGuard`. |
| `params` | JSON Schema of the parameters; lists point at `keel://ListQuery` through `$ref`.        |
| `result` | JSON Schema of the result.                                                               |
| `ui`     | The screen block; a kind without a screen of its own (`get`, `options`, `download`) omits it, while an `upload` carries a `Form` block like a `form`. A `get` reached through a `link` column or a row action is shown by the object renderer of [08-frontend.md](08-frontend.md) from its result schema, without a `ui` block of its own. |

Titles, labels, hints and error messages inside a descriptor are i18n keys, never strings;
the key convention and the bundle pipeline are in [08-frontend.md](08-frontend.md).

### Three parts of a descriptor

1. **The parameter schema** is pure JSON Schema. Any standard validator, any code generator and
   any peer product that renders a form from a foreign schema can consume it without knowing
   Keel. Nothing the kernel relies on for correctness is hidden in a place a standard tool would
   drop.

2. **Field attributes inside the schema** live in two namespaces with different guarantees:

   | Namespace | Contents                                          | Guarantee                                                                                  |
   |-----------|---------------------------------------------------|--------------------------------------------------------------------------------------------|
   | `x-keel`  | `level`, `secret`, `once`, `check` presets, `options` function, `upload` function beside it, `file { maxBytes, types }` on a field whose control is `file` | Protocol semantics. Part of `keel-types` and `PROTOCOL = 1`; the kernel is obliged to enforce it in the guard and strip stages. |
   | `x-ui`    | `control`, `placeholder`, `help`, `order`, and similar presentation hints such as `generate`; on a field of a `get` result `meter` names the sibling number field (a share from 0 to 1) drawn as a fill bar under the value and `badge` names the sibling string field (`neutral`, `success`, `warning`, `danger` or `info`) that sets the tone of a pill around the value, the two sibling fields leaving the rows; the freeze refuses a sibling that is not there, is the field itself or has the wrong type; `helpFrom` names a string member of the answer of the `read` function of the form that the field shows as its hint, the static `help` standing in when the member is empty; the control `textarea` is a string of several lines; `clearable: true` offers to take a choice from an options function back to null; the control `checkbox` is a boolean drawn as a box with the text of `caption` (an i18n key) beside it; `beside` names an earlier checkbox of the same page on whose row this one stands, the control `select` on an array of strings is a choice of several; `notice: true` marks an array of strings in the result of a `form` or an `action` whose lines, worded by the server in the language of the caller, say what the call did not do, and the interface shows them after a successful call; on a property of the items of a `matrix` field `key: true` marks the string property that names the row and `implies` lists the sibling boolean properties a box sets along with itself | Presentation only. A client that ignores it renders a plainer screen and nothing else breaks. |

   `level` says which principal level may see and send the field; `secret` says the value must
   never come back in a response and drives the same masking in audit records, logs and the
   support bundle; `once` says the value is answered to the call that produced it and is `***`
   in every stored copy — the record an `Idempotency-Key` replays from and the audit event —
   which is the shape of an API token or a recovery code, shown when it is made and never
   again; `check` names a validation preset the kernel applies on top of the schema; `options`
   names a `kind: options` function that supplies the field's choices and `upload` a `kind: upload`
   function beside it that lets the administrator add one; `file` fixes the size and
   the media types of a part of an `upload`, which the kernel checks while reading the part
   ([10-contracts.md](10-contracts.md)). These attributes were
   deliberately placed outside `x-ui`: the two namespaces carry different guarantees, and
   mixing enforced attributes into a namespace a client may ignore would let that client treat
   them as optional. A standard validator ignores both namespaces alike, which is why the kernel
   enforces `x-keel` itself, on every call.

3. **The `ui` block of the screen** holds what the renderer needs and the API does not: columns,
   actions, pages, the conditions `show_if` / `required_if` / `readonly_if`, `recompute`
   triggers and `invalidate_on`. It can change from release to release without breaking a
   client that only calls the function.

What the `ui` block carries, as seen in the two examples in this document set:

| Screen kind | Members                                                                                               |
|-------------|-------------------------------------------------------------------------------------------------------|
| list        | `title`, `search` (fields), `scope` (names), `columns[]` (`key`, `type`, `to`, `links`, `hues`, `sortable`, `primary`, `nested_from`, `total`, `map`, `filter` with `options` or `remote`, `pinned`, inline `edit` naming a function, per-column `access`), `fixed_if`, `actions[]` (`id`, `role`, `screen` or `function`, `icon`, `default`, `params`, `confirm` incl. `destructive` / `items` / `input`, `hidden_if`, `formats`, `count_from`), `row_actions`, `empty` (`title`, `action`), `invalidate_on` (event patterns), `paging` (`scroll` for a list without page numbers) |
| form        | `title`, `read` (the `get` function that supplies current values), `pages[]` with field lists and `show_if`, drawn as sections of one page when there is more than one, each with an optional `hint` (an i18n key) or `hint_from` (a string member of the answer of `read`) shown beside its title, an optional `notes_from` (an array of `Notice` in the same answer) drawn before the fields after `note`, and with notes: `note` before the fields and `note_after` under them, each `{ text, tone?, show_if?, command?, download?, download_label? }` with the tone `info` (default) or `warning`; per-field `readonly_if` / `required_if` / `recompute`, `multi` (fields allowed in group editing); `submit` and `submit_icon`, the text (an i18n key) and the icon of the button that sends the form |
| wizard      | `pages[]`, each with `validate` naming the function that checks the step on the server and an optional `note` (`text` an i18n key, `command` literal text that is not translated and is shown with a copy button, `download` a `kind: download` function without parameters with `download_label` its i18n key, required with it), shown above the fields of the page; `result` after the final step: `redirect`, `task` or `download` |
| action      | `title`; `result` when the call does not answer inline: `task` when the dispatcher answers a `TaskRef` ([10-contracts.md](10-contracts.md)), and the job then runs in the background, shown in the task drawer; `after`, `{ function }`, the screen to go to once the action has succeeded, or as soon as its task is accepted, set by `ActionScreen::after(func)` |

A form is therefore a pair: the `get` function named in `ui.read` supplies the values, and the
form function itself performs the write. A form with a key is read by that key. A form without a key may still name a `ui.read`, when that `get` has no required parameters (the settings form of a server, one per installation): the screen then calls it once, without parameters, when it opens, and the freeze refuses a keyless form whose reader is not a `get` or has required parameters, with the same message as a missing key. The same holds for a form whose key is not among its parameters, the key an owned function that creates a row has for the journal: such a form only creates, so its reader gives the first values and has to answer without the key, and `ui.multi` is refused on it. Parameters that the screen needs from the URL
(`zone_id` of a child list) arrive through `params` of the action and are visible to conditions
as `$screen.params.*`.

An edit function that takes optional fields changes what the call names. A field left out keeps the
stored value, while an empty one, `null`, `[]`, `""` or `false`, is written where the field may be
empty. A function that both creates and edits takes its defaults only for what it creates. The checks
look at the outcome, the given values together with the ones that stay. `notify.channel.set`,
`webhook.subscription.set`, `settings.brand.set`, `auth.method.update`, `backup.schedule.edit`,
`backup.storage.update`, `hosting.backup.rule.edit`, `hosting.backup.database.rule.edit`,
`hosting.backup.schedule.edit`, `hosting.database.server.edit`, `hosting.site.edit`,
`hosting.site.config.set`, `hosting.mail.mailbox.edit` and `hosting.ftp.edit` follow this. A function
to which a field left out means something else says so in its schema.

### Closed vocabulary

Every enumerable member of a descriptor is a closed enum in `keel-types`, serialised by name and
generated into a TypeScript union for `@globalart/keel/meta`:

| Enum          | Values                                                                                                                 |
|---------------|------------------------------------------------------------------------------------------------------------------------|
| `kind`        | `list` · `get` · `form` · `action` · `wizard` · `report` · `options` · `stream` · `download` · `upload`               |
| `control`     | Closed set of form controls (`tags`, `password`, … as used by `x-ui.control`).                                          |
| `column.type` | Closed set with an explicit mapping onto phoenix-ui's `PhxColumn.type` (`link`, `number`, `status`, `toggle`, `text`, …). |
| `action.role` | `new` · `edit` · `delete` · `group` · `button` · `child` · `external` · `export` · `upload` · `download` · `refresh`   |
| `check`       | Validation presets: `domain`, `ip`, `ipv4`, `ipv6`, `cidr`, `email`, `int`, `name`, `port`, `path`, `quoted`, `caa`, and others. `checkBy { field, cases }` picks the preset by the value of a sibling field, as the record type picks the check of a record's value. |

Icons are strings, but every icon named in a descriptor action, a menu node or a menu group is
checked at start-up against the icon set of phoenix-ui, embedded from `contracts/icons.json`, which
`pnpm generate` writes from `PHX_ICON_NAMES` ([08-frontend.md](08-frontend.md)).

The reason the vocabulary is closed rather than documented: descriptor v1 is a frozen contract
guarded by golden fixtures and a snapshot diff in CI. With open strings the diff catches nothing
and the frontend renders by string comparison; with enums a new value is a change to
`keel-types`, visible in review and mirrored in the TypeScript union. `get` and `options` are
members of `kind` so that the functions a form's `ui.read` and a field's `x-keel.options` name
are typed like every other function rather than by convention.

What each kind means for the pipeline and the renderer:

| `kind`      | Semantics                                                                                                          |
|-------------|--------------------------------------------------------------------------------------------------------------------|
| `list`      | Takes `ListQuery`, returns `Page<T>`; `GET` is allowed; scoping, field whitelist and totals are done by the kernel through `ListSource`. |
| `get`       | Returns one object by key; `GET` is allowed; used as `ui.read` of a form and shown by the object renderer when a link or a row action opens it. |
| `form`      | A write with a screen: pages, conditions, recompute, group editing.                                                |
| `action`    | A write invoked from an action of a list or object screen, usually with `confirm`; in `mode: read` also the kind of a `recompute` or `pages[].validate` helper, which has no screen. |
| `wizard`    | A write split into server-validated steps with a `result` after the last one.                                      |
| `report`    | Bands and charts for the report renderer: `{ bands, charts }` with the parameters form above them.                 |
| `options`   | `OptionsQuery { search, scope, limit, cursor, values? }` → `Choices { data: [Choice { value, label, hint?, icon?, group?, locked?, tone?, absent?, tag?, to? }], more, total? }` from `keel-types`, `limit` 20 by default and `value` a string; `total` is the number of all the choices the caller may see whatever the search and `limit`, `tag` the key of a word shown beside the label, and `to` the function an entry of a menu that grew from this choice opens instead of the common one, both given only by a function that has them; the source for remote selects and filters. `values` (at most 100, omitted when empty) asks for the choices of exactly those values as far as the caller may see them, under the same reach and level as the search and without `search` and `cursor`; a value the caller may not see is absent from the answer. Only an options function named by a `filter.remote` honours `values`, the others ignore it, so a client takes from the answer the values it asked for and copes with an answer that lacks them. |
| `stream`    | `LogLine` frames over server-sent events on the raw route, for example a log tail; registered with `r.stream`.     |
| `download`  | Returns `{ filename, content_type }` and streams a body; always behind a guard and an audit event.                  |
| `upload`    | Multipart parameters; always behind a guard and an audit event.                                                    |

A function registered with `r.pipe` opens a **byte stream**: a terminal, the screen of a machine.
It is an `action` in the mode `write` whose result is a `PipeTicket { ticket, path, expiresAt }`,
so a read-only token may not call it and its opening is audited as any other write. It passes the
whole pipeline (level, permission, ownership, module guards, `before` hooks and the hooks of
plugins, whose veto closes the way) before its handler opens the stream, and no stream outlives a
call that failed. Four things set it apart from other writes:

- it runs outside a transaction and the handler sees a read call: `call.tx()` and `call.emit()`
  answer an error, and `within` hooks and patched fields with a store hook are refused at
  start-up;
- it knows no idempotency: every call opens a stream anew, an `Idempotency-Key` has no effect, and
  a function that requires one is refused at start-up;
- it does not start without `.owned()` or `.unowned()`, whether it has a `key` or not, and a guest
  may not be its level; an owned one opens one object, so its key is a required parameter of the
  type string, neither nullable nor an array;
- it is called over HTTP alone, by the caller that can hand out a ticket: a nested `invoke`, the
  local socket, a plugin and a job answer `keel.error.pipe_route`.

The `before` hooks and the hooks of plugins speak at the opening alone; an open stream is not put
to them again. They may change any parameter but the key: a hook that names another object fails
the call with `keel.error.pipe_moved` before the handler runs. Unlike in other calls, what a
`before` hook adds is admitted again as what a plugin adds is, the guards, the levels of the fields
and the schema: a field above the caller's level or a value outside the schema fails the call before
the handler runs, since every later check of the open stream would refuse it.

The request and response shapes for `options`, `recompute`, group editing, wizard steps and
download / upload / stream are tabulated in [10-contracts.md](10-contracts.md); how each kind is
rendered is in [08-frontend.md](08-frontend.md).

### Conditions

Conditions are written in a small expression language, `kind == 'slave' && !dnssec`, and
compiled at start-up into a JSON AST. The AST is what the wire descriptor carries, for example
`"hidden_if": { "eq": ["status", "suspended"] }`.

| Element   | Set                                                                                              |
|-----------|--------------------------------------------------------------------------------------------------|
| Operators | `eq` · `ne` · `in` · `gt` · `lt` · `truthy` · `empty` · `matches` · `and` · `or` · `not`         |
| Variables | Fields of the form or row; `$mode`, the mode of the form (`'edit'` in the example); `$principal.level`; `$screen.params.*` |

There are two interpreters, one in Rust and one in TypeScript, each about 200 lines, and one set
of fixtures, `contracts/fixtures/expr-cases.json`, that both must pass. Field names used in a
condition are resolved against the schema when the registries are frozen: a typo fails the
start of the binary, not a form in production. The remaining risk — the two interpreters
drifting apart — is covered by the shared fixtures from M0 and by a conformance test that a
field is shown if and only if the server accepts it (see [11-decisions.md](11-decisions.md)).

The operator and variable sets above are the whole language in descriptor v1.

Conditions of a list may name any field of the row, not only the columns and parameters: a
`hidden_if` of an action, the `fixed_if` of the list and the `when` of a link alternative are
checked against the parameters, the column keys and the fields of the row type, which is what the
browser evaluates for each row. A condition of a form page or field still sees the form's fields
only.

### List capabilities

The members of the list builder and of its page below are all optional and left out while unused, so
a list that does not use them has the descriptor and the answer it had before:

| Builder | Wire | What it does |
|---------|------|--------------|
| `Column::new(key, ColumnType::Tag).hues([(value, 1..=10)])` | `type: "tag"`, `hues` | a coloured pill with the value as its text; a hue outside 1 to 10, or `hues` on a column of another type, fails the registration |
| `Column::to_if(condition, screen, params)` and `Column::plain_if(condition)` | `links: [{ when, screen?, params? }]` | ordered alternatives to `to`: the first whose condition holds for the row wins, `plain_if` shows the cell as text, none holding falls back to `to`; the screen names are checked when the registries are frozen like `to`, and `params` admit the same tokens as `to`: `$id`, `$<row field>` and `$screen.params.<name>`, but not `$selected`; a field the row schema lacks fails the registration |
| `List::scope(["cluster"])` | `ui.scope` | the names of `scope` the source of the list reads, so that a menu whose switcher chooses one of them passes its value to the list ([05-modules.md](05-modules.md)); a name outside it is not refused, and a source that selects by a column still answers for a caller who is not shown it. An empty name, a name given twice and the reserved `search` fail the registration, a scope on a function that is not a list fails the freeze |
| `MenuSwitcher::narrow(label, func, param)` | `switcher.narrow` of the menu item | a second choice under the switcher of a menu ([05-modules.md](05-modules.md)), of any number of the things inside the chosen one. `func` is a registered `options` function that takes the parameter of the switcher in its `scope`, and `param` is not that parameter, else the freeze fails; what the freeze can see is the schema of the parameters, and the open `scope` of `OptionsQuery` takes every name, so reading it is on the function. **A narrowing only narrows what is shown and is not a right**: the value comes from the address and the caller may write anything there, so a function that takes it checks by itself what the caller may read, exactly as it does without the parameter |
| `MenuSection::grows(func, to, param)` | `growth` of the menu item | entries of a branch that are known only at run time ([05-modules.md](05-modules.md)). `func` is a registered `options` function that takes the parameter of the switcher in its `scope`, `to` a registered `list` that takes that parameter and `param`, and the two differ, else the freeze fails. Every choice is an entry that opens `to`, or the function in its own `Choice::to`, with its `value` as `param`. **What stands in the menu is not a right**: the value comes back from the address, so the list checks it by itself |
| `List::continuous()` | `ui.paging: "scroll"` | the list is read by scrolling, without page numbers; the calls stay the same pages of the list query. On a function that is not a list it fails the freeze, and a shell that does not know the member draws the pages as before |
| `List::fixed_if(condition)` | `ui.fixed_if` | a row for which it holds has no checkbox, no default action and no row actions but the `row_only` ones, and the group actions never receive it; a click on it opens the link of the primary column, if it has one |
| `Action::params([(name, "$selected")])` | `params.<name>: "$selected"` | a button of the toolbar with the role `button` and a `screen` hands the form it opens the array of the keys of the selected rows; it is off with nothing selected and carries their number in its label; the freeze refuses it anywhere else (see [10-contracts.md](10-contracts.md)) |
| `Action::count_from(func)` | `count_from` | the button shows the number `{ count }` that the `get` function answers, drawn like a count of the menu; the function takes no parameters and the button is one of the toolbar of a list (role `new` or `button`), else the freeze fails |
| `Page::new(rows, total).heading(text).notes(lines)` | `heading`, `notes` of the page | `heading` replaces the title of the screen, `notes` are plain text lines shown above the table, or under the empty title when there is no row; both are absent from the answer when empty |
| `Page::footer(text)` | `footer` of the page | one line, translated by the function, drawn after the totals at the foot of the list and not on an empty one; absent from the answer when unset |
| `Page::notice(Notice::new(title).tone(tone).text(text).command(command).open(label, screen, params))`, or `.run(label, list, action)` for a button that runs an action of the list | `notice` of the page | why there is nothing to show: drawn in the place of the table, or above it when the answer has rows as well, and before `empty`. The texts are translated by the function, `command` is shown literally; `tone` is `warning` unless given. The kernel drops `open` for a caller who may not open its screen, as it does an action with a `screen`, and a screen that is not registered is dropped for everyone. With `action` the button runs that action of the list that answers, with its window, and `screen` names the list itself; the kernel also drops `open` when the screen has no such action or the caller may not call it, and a tree does not draw such a button. An action that only a notice offers is `notice_only`: it stands neither in the header nor in a row, and the freeze refuses it outside a list that is not a tree, as a default, row or empty-state action, without a `function` or a `screen`, and, since the button of a notice runs with no rows, with the role `delete`, `group`, `export` or `edit` or a param `$selected`. For the same reason the kernel drops `open` when `action` names a row action, a `delete` or `group` action or one that passes `$selected`, and the button is not drawn while the screen lacks a param the action takes. An export takes the rows alone. A function puts into the title and text of a notice only what every level that may call it may read, and never a raw answer of a cluster or a server |
| `Page::columns(PageColumns { before, items })` | `columns` of the page | columns the descriptor cannot know, because only the answer names them: each has a key of the row, a label shown as it is, a type (`text`, `number` or `boolean`) and whether it is hidden at first; `before` is the declared column they stand in front of. They take no sorting and no filter ([10-contracts.md](10-contracts.md)); absent from the answer when unset |
| `Column::pinned(empty)` | `pinned` of the column | the filter of the column also stands in the header of the list as a pill; `empty` is the key of the words for "nothing chosen", which must exist like any key of the screen. On a column without a `filter` it fails the registration, and a column cut for the caller takes its pill along |
| `Column::filter_unless(param)` | `unless` of the `filter` of the column | the list offers no filter for the column while the `scope` of the screen has a value for that parameter, because the same choice then stands elsewhere, in the menu; the pill of `pinned` goes by the same rule, while the column and its sorting stay. The parameter must be one `List::scope` names and the column must have a filter, else the registration fails. It is a rule of the screen: the server accepts the filter as before |
| `Column::new(key, ColumnType::Bytes)` | `type: "bytes"` | a whole number of bytes, told in B to TiB; sorting and totals use the number |
| `Column::new(key, ColumnType::Tags)` | `type: "tags"` | an array of strings as chips; `sortable`, `edit`, `total` and `filter` on it fail the registration |

`StatValue` carries an optional `note`, a line under the number of a stat widget. The projection
for a caller drops the screen of a link alternative the caller cannot call and leaves the
alternative in place, so the cell is plain text for the rows it covers and never falls through to
`to`.

### How a function is written

There are no project-specific procedural macros. Parameters are an ordinary
`#[derive(JsonSchema)]` struct with `#[schemars(extend(...))]` on fields for `x-keel` and
`x-ui`; the screen is a `ScreenUi` value from `keel-types`, filled through a builder next to the
handler. The only check on the shape of a descriptor is the golden fixture and the snapshot diff
in CI. A derive for the `ui` block will be added only if, after two products, the builder code
proves repetitive.

A module lists `keel-sdk` as its only dependency ([05-modules.md](05-modules.md)), so the
derives are pointed at the SDK's re-exports: `#[serde(crate = "keel_sdk::serde")]` and
`#[schemars(crate = "keel_sdk::schemars")]` on every struct that derives them, and
`use keel_sdk::sea_orm;` in the module that defines an entity.

```rust
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct ZoneEdit {
    pub id: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "check": "domain" })))]
    pub name: String,
    pub kind: ZoneKind,
    #[schemars(extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags" })))]
    pub master_ips: Vec<String>,
    pub ttl: u32,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true })))]
    pub tsig_key: Option<Secret>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    pub account: Option<Id>,
}

pub fn edit() -> FunctionDef {
    function::<ZoneEdit, Saved>("dns.zone.edit")
        .kind(Kind::Form).mode(Mode::Write)
        .access(Level::User, "dns.zone.manage")
        .owned::<zone::Entity>()
        .ui(Form::new("dns.zone.edit.title")
            .read("dns.zone.get")
            .page("main", ["name", "kind", "ttl", "account"])
            .page("transfer", ["master_ips", "tsig_key"]).show_if("kind == 'slave'")
            .field("name").readonly_if("$mode == 'edit'")
            .field("master_ips").required_if("kind == 'slave'")
            .field("ttl").recompute("dns.zone.recompute")
            .multi(["ttl"]))
        .handler(|call: Call<ZoneEdit>| async move {
            let account = call.resolve_account(call.params().account).await?;
            let row = zone::upsert(call.tx()?, account, call.params()).await
                .map_err(|e| KeelError::conflict("dns.zone.error.exists").field("name").source(e))?;
            call.emit("dns.zone.saved", &row)?;
            let dns = call.require::<dyn DnsProvider>()?;
            call.after_commit(move |ctx| async move { dns.apply(&ctx, &row).await });
            Ok(Saved { id: row.id })
        })
}
```

Reading the example against the descriptor parts:

- `name` and `master_ips` carry `check` presets in `x-keel`; the kernel validates them, and the
  frontend pre-validates them with the same fixtures. `master_ips` additionally asks for the
  `tags` control in `x-ui`.
- `tsig_key` is `secret`: it is typed `Secret` (encrypted at rest, see
  [04-storage.md](04-storage.md)), never returned, masked in audit; the `password` control with
  `generate: true` is presentation only.
- `account` is visible and writable only from level `reseller` upward and takes its choices
  from `keel.account.options`. A `user` never sees the field in the descriptor and gets
  `forbidden_field` if they send it.
- `.access(Level::User, "dns.zone.manage")` fills `access`.
- `.owned::<zone::Entity>()` binds the function to an entity with an account column, which
  turns on `OwnedGuard` for the row named by `id`.
- `Form::new(...)` builds the `ui` block: two pages, the second shown only for slave zones;
  `name` read-only once the object exists; `master_ips` required for slave zones; changing
  `ttl` calls `dns.zone.recompute`; `ttl` is the one field allowed in group editing.
- The handler receives `Call<ZoneEdit>` and uses only what the SDK exposes on it:
  `principal()` and `resolve_account` (see [03-access.md](03-access.md)), `params()`, `tx()`
  — the transaction the kernel opened; a read call has none, so `tx()` answers an error there
  and `db()` is the accessor that works in both modes — `emit` into the outbox,
  `require::<dyn Trait>()` for a service another module provides — `dyn Clock` among them,
  the kernel's clock from which every stored time is stamped, so that a test can freeze it —
  and `after_commit` for work that must not run inside the transaction.
  `KeelError::conflict("dns.zone.error.exists").field("name")` becomes a field error keyed for
  translation, an entry of `fields[]` with `path: name`, and the envelope's `code` is then
  `validation` (`422`) whatever code the error was built with; the status codes are listed in
  [10-contracts.md](10-contracts.md).

Other members of `Call` used elsewhere in the design: `invoke` for a nested function call,
`check_limit(key, current)` for account limits, and `extra` for values of fields added to the
descriptor by a patch.

### Validation at start-up and in CI

When the registries are frozen during boot, after every module's `init` and before `start`,
the kernel:

- applies patches to descriptors of other modules and plugins, refusing a patch that weakens
  `access` and requiring `store` on every added field;
- compiles every condition and checks each field name against the schema;
- validates every descriptor (enum membership, icons against the embedded icon set of
  `contracts/icons.json`, every function, action and permission it names is registered, `ui.read`
  is a `get`, `x-keel.options` and every case of `x-keel.optionsBy` an `options` function, a function with `ui.read` names a key
  among its parameters to call that `get` with, or reads a `get` without required parameters, `settings.set`, which a view of its own opens,
  being the one exception) and checks that i18n keys exist at least for `en`;
- checks the task rules: a `result: task` function needs a module providing the `TaskRunner`, a
  function that can become a job — `result: task`, or a `batch_threshold` — carries no `secret`
  parameter, since a job stores its parameters, the one exception being a form with `ui.multi`
  and a `batch_threshold`, whose job parameters are `ids`, `fields` and `mask` alone; `ui.multi`
  names parameters of the form that are neither its key nor `secret`, and a form with `ui.multi`
  has a key and a `ui.read`; every field whose control is `file` carries `x-keel.file`, and an
  `upload` carries a `Form` block; every field whose control is `matrix` names an options
  function, is an array of objects with exactly one string property marked `x-ui.key` and one or
  more boolean properties and nothing else, and its `x-ui.implies` entries name another boolean
  property of the items; every field whose control is `textarea` is a string; every `x-ui.helpFrom`
  names a string member of the result of the `ui.read` function, which the form must have, as does
  every `hint_from` of a page, and every `notes_from` of a page names a member of that result which
  is an array of `Notice`; every field whose control is `checkbox` is a boolean and every
  `x-ui.caption` belongs to a `checkbox`; `x-ui.clearable` stands on a parameter that may be null and is not required; every `x-ui.beside` stands on a checkbox with a caption and names an earlier checkbox of the same page that is not beside another; every `select` on an array of strings has an options function or an `enum`; `x-ui.notice` stands only in the result of a `form` or an `action`, outside any list, on an array of strings, and on no parameter; `submit_icon` is in the icon set; `ui.after` stands on an `action` or a `get` and names a `list`, `get` or `form` function that has a screen, is not internal, has no required parameters and asks for no higher level and no other permission than the function that declares it, so whoever may call that one may open it (from the level `admin` up every permission is held); `ui.paging` stands on a list; and the condition of a
  note names fields of the form only; an
  action whose confirmation has `input: name` is not `group` and belongs either to a list with a
  primary column, where it is a row action or has the role `delete`, or to a `get` screen whose
  result has a string `name`.

`keel-dev check` adds what needs the source: every function with a `key` is either `.owned()` or
explicitly `.unowned()`, and module prefixes are respected; the subcommand arrives with the
milestone that needs it. `keel-dev descriptors dump | check | diff` produce and compare the
projected snapshots per level that CI keeps under `contracts/dump/` through `hack/descriptors.sh`,
and `keel-dev openapi` writes `contracts/openapi.json` from the same dump
([10-contracts.md](10-contracts.md)).

## Functions open to assistants

An assistant that speaks MCP ([10-contracts.md](10-contracts.md), "Assistants") reaches only the
functions a module declares for it in its `init`; everything else is closed.

```rust
r.for_assistants(AssistantRight::Read, &["dns.zone.list", "dns.zone.get"]);
```

The right belongs to the `FunctionDef`, not to the descriptor, so no projection and no contract
carries it. Registration refuses a name the module does not register, a function that comes from
an extension and a name declared with two rights.

The freeze, and with it the start of the server, fails when a declared function:

- has a name that starts with `auth.`, `peer.`, `plugin.`, `update.`, `cluster.`, `settings.`,
  `webhook.`, `cron.`, `import.`, `keel.setup.` or `keel.restart`: these are closed for good;
- is given `Read` and is not `mode: read`, or its kind is none of `list`, `get`, `report` and
  `options`;
- is given `Change` or `Remove` and is not `mode: write`, or its kind is neither `action` nor
  `form`;
- is internal or opens a byte stream;
- may hold a `once` value in its result or a `secret` one in its parameters, looked for in every
  branch of the schema; what cannot be followed counts as marked;
- is given `Change` or `Remove` and may take a list at the top level of its parameters beside its
  `key`; a parameter whose type the schema does not tell counts as a list;
- is given `Change` while an action of the interface with the role `delete` or a destructive
  confirmation calls it or opens it, or while the last part of its name is one of `delete`,
  `remove`, `revoke`, `purge`, `clear`, `restore`, `rebuild`, `forget`, `disable`, `close`,
  `reset`, `drop`, `destroy`, `uninstall` and `prune`. Such a function takes `Remove`.

These rules judge what the module of the function declares, its own patches and actions included.
When the patch or the action of another module, an extension among them, makes the function break
a rule, the server starts, the function loses its right and the log carries a warning.

Besides its scope the principal of an assistant carries a mark, `Principal.assistant`, with the
rights of the token. The mark stays when a function hands a nested call or a task a narrower
scope, and a task stores it with its principal. For a marked principal the token-scope guard reads
no mask: the scope must be the token's own `Scope::Assistant` or `Scope::Functions` naming the
function letter for letter, so `Full`, `ReadOnly`, `Peer` and `x.*` are refused; the name must not
be on the closed list; and the function must either declare a right that the token holds and
`mode` agrees with, or be a step. The check stands on the entered call, on `call.invoke_internal`
and on `keel.export`, and a group call is refused whole. An array of more than one id in the `key`
of the function answers `keel.error.assistant.one`. Level, permission, component, module guards
and ownership apply as they do to the person.

A step is an internal function that finishes the work of an open one:

```rust
r.steps_for_assistants(&["containers.container.operation.run"]);
```

It is a function of the declaring module, without a right of its own, that opens no byte stream
and is not on the closed list, or the server does not start. It stays unreachable from outside. A
write step runs for a token with `change` or `remove`, a read step for any.

The task runner asks the same question before it stores a task of a marked principal, so a
refusal there cancels the whole call instead of leaving an operation that waits for a task which
may never run. An open function therefore queues its task with `enqueue`, inside its transaction;
a `spawn` after the commit only logs the refusal. No rule catches a function that builds a
principal of its own and calls as that one, so every function given `Change` or `Remove` has a
test that lists what grew from its call without the mark. The only such calls today are
`containers.publication.behind` and `containers.publication.follow`, which the panel makes for
itself after a container operation; the request id ties them to the call.

The functions given today:

| Right    | Functions                                                                                                     |
|----------|---------------------------------------------------------------------------------------------------------------|
| `Change` | `dns.record.create`, `dns.record.edit`, `dns.zone.create`, `dns.zone.edit`, `containers.container.start`, `containers.container.stop`, `containers.container.restart`, `hosting.service.restart`, `backup.create` |
| `Remove` | `dns.record.delete`                                                                                           |

The steps are `containers.container.operation.run`, `containers.container.operation.close` and
`containers.container.polled`.

`backup.create` fills the disk and nothing removes an archive made by hand, so a marked caller is
refused, before the task is queued, when:

- the newest archive of the panel is an hour old or younger: `backup.error.recent`;
- a task of an assistant, whatever its token, tried a backup an hour ago or less, or is queued or
  running: `backup.error.recent`;
- three or more archives were made by hand, not by the schedule, in the last 24 hours:
  `backup.error.daily`;
- assistants tried three or more backups in the last 24 hours: `backup.error.daily`;
- the free space of the backup directory is less than ten times the size of the newest archive:
  `backup.error.space`. A backup first writes the dump of the database and copies of its sources
  there uncompressed, and nothing records how much they take;
- there is no archive yet, or an archive, the free space or the tasks of assistants cannot be read:
  `backup.error.unmeasured`.

A try counts from the start of its task, or from the moment it was queued when it never started, and
in any state: a backup that failed or was cancelled, or was refused when it started, is a try too. A
call refused before it was queued is not.

The same is checked again when the task starts. The task passes over itself and over those that have
not started, and backups run one at a time, so of two tasks queued close together the first is tried
and the second one fails. A repeat with the key of a queued backup is answered from the stored result
before the check. A person is not held to any of this.

A container that its engine deletes once it stops (`HostConfig.AutoRemove`, the option `--rm`) would
take its anonymous volumes along, so `containers.container.stop`, `.restart` and `.start` of a marked
caller never reach it, whatever rights the token has: `containers.failed.gone_when_stopped`. Starting
is refused as well because the engine deletes such a container when its start fails. The panel puts
`keep: true` into the arguments of the operation, and the agent checks it against the container under
its lock, right before it acts; a container whose `AutoRemove` cannot be read is refused too. An agent
that does not know the member refuses the request.

Every call of an assistant that reaches the dispatcher raises an audit event, reads and refusals
included, and its `via` column reads `assistant:<token id>`, whatever the transport of the nested
call; `audit.list` searches it. `keel_find` and `keel_describe` call no function, and a name that
does not exist, a function asked for with the tool of another right, a change without a proper key,
a page over the limit and a call over the rate end before the dispatcher, so none of those leaves
a row. A replay of a change leaves none either, as for everyone.

## The home page in one request

`GET /api/v1/home?q=<json>` answers every card of the home page at once. It is served beside
`/boot`, for the same callers; a guest gets an empty payload. `q` is a `HomeQuery`, every member
optional and an unknown one refused with `validation`:

| Member        | Default | Meaning                                                                       |
|---------------|---------|-------------------------------------------------------------------------------|
| `only`        | every card and every badge | the cards to read, by their function, and the badges, by the screen of the shortcut; one name can be both; at most 100 names |
| `ranges`      | `today` | `today`, `week` or `month` per `chart` card, by its function; at most 100     |
| `descriptors` | `true`  | whether the answer carries the descriptors of the cards                        |
| `wait`        | `false` | whether to wait for every card instead of answering the slow ones as `late`    |

The cards, their order and their hidden flags are those of `/boot.dashboard`, the badges those of
`/boot.shortcuts` without the hidden ones, computed by the same code; a name in `only` that is
neither, and a name in `ranges` that is not a `chart` card, is a field error, so nothing `/boot`
would not show can be asked for. The answer is a plain `HomePayload { cards, badges, descriptors }`,
`Cache-Control: private, no-store`, with `X-Keel-Meta-Version` as on a call:

- a card is `{ func, title, target, state }`: `title` is the i18n key of the card, `target` that of
  the title of the screen it opens. A `state` is tagged by `phase`: `hidden` (no data is read),
  `late`, `failed` with the `error` of the call, or `ready` with a `body` tagged by `kind`;
- a `stat` body holds the `StatValue` and the `points` of its sparkline, `stats.series` over seven
  days by the hour; a `props` body the object the function
  answered; a `list` body the first page under the fixed filters and the limit of the widget (5
  without one) and the `labels` of its remote columns, the choices per options function for the
  values of those rows; a `chart` body the `range` and a line per entry of `query.series`, over one
  day of raw samples, seven days or thirty days by the hour; an `offer` body the `HomeOffer` the
  `get` function answered: an optional `text`, the `items` (each an `id`, a `name`, a `note`, an
  `icon` with its `hue`, the label of its button as `action`, the `screen` and the `params` it opens,
  and the flags `main` and `disabled`) and an optional `more`, the label of the link to the screen of
  the widget, all words already in the language of the caller;
- `badges` maps the screen of a shortcut to its text; a badge that failed, is late or has no text is
  absent;
- `descriptors` holds the projection of each card's function, as `/functions/<name>` answers it.

Every read is a call of the dispatcher under the principal, the client and the zone of the request,
so the guards, the limits and the scope are those of `/call`, and only `get` and `list` functions
of the mode `read` are called, beside the `options` functions that resolve labels. A card whose call
fails, or panics, is a `failed` card and never a failed answer; the reason of a panic goes to the log
alone. At most 6 calls of one request run at once, the badges first in the queue. Without `wait`,
a card without its value 1500 ms after the request arrived is `late`, whether its call runs or still
waits in the queue, and the work is dropped as when a browser closes the connection; the page asks
for it again with `only` and `wait`, where only the limits of the functions bound it. A sparkline or
labels that fail or do not make it in time leave a `ready` card with empty `points` or `labels`.

## The dispatcher pipeline

The order of stages is fixed in the kernel, not left to the conventions of handlers. Conventions
are what reproduce worst when modules are written quickly: three modules would open the
transaction three different ways, one would emit an event before commit, one would call the host
agent inside the transaction. The kernel therefore owns the transaction, the outbox write, the
idempotency record and the audit event, and a handler only ever sees a `Call`.

A function declares `mode: read | write`, and the mode decides which stages exist.

### Stages, in order

1. **Resolve.** The name is looked up in the frozen registry; kind and mode are read from the
   descriptor. An unknown name ends the call here.
2. **Guards.** Level, permission, token scope, component, module guards, and `OwnedGuard`
   for functions with a `key`. Any failure ends the call here. Between the module guards and
   `OwnedGuard` a string or an object key holding U+0000 anywhere in the parameters is refused with
   `validation` and the key `keel.error.nul_character`, on the field when it is the value of a
   top-level one: PostgreSQL stores the character neither in `text` nor in `jsonb`. The check is the
   same for HTTP, the socket and a nested `invoke`.
3. **Strip and validate.** Fields above the caller's level are handled first — removed on the
   way out, `forbidden_field` on the way in — then the parameters are validated against the
   schema and the `check` presets.
4. **Idempotency.** Write mode only: a repeated `Idempotency-Key` is either replayed or
   rejected with `409`. A replay ends the call here; nothing below runs again. A function that
   requires the key refuses a call without one here, after its parameters were validated.
   The browser repeats a call by itself only when it carries a key, so it sends one for a
   `write` function alone, and none when it cannot read the description of the function.
5. **Before hooks.** Outside the transaction, with a timeout; they may read, enrich the
   parameters, veto, or wait on the network. This is the stage open to plugins.
6. **Transaction.** Write mode only: the kernel opens the transaction that `call.tx()` exposes; a
   keyed call takes the key's lock in it first and reads the record again under it.
7. **Within hooks.** Inside the transaction; in-process modules only.
8. **Handler.** The function body, with `call.tx()` and nested `call.invoke` on the same
   transaction.
9. **Emit to outbox.** Every `call.emit` is written into the same transaction.
10. **Commit or rollback.** A handler error rolls everything back, including the outbox rows.
11. **Audit event.** An in-process event describing the call, raised after commit and after
    rollback alike, so failed calls are audited too.
12. **After.** `after_commit` callbacks run asynchronously; host-agent operations and peer calls
    happen here, in a task, or for a peer in a `before` hook, never inside the transaction.

Stages 4 (idempotency), 6 (transaction), 7 (within hooks), 9 (emit to outbox) and 10 (commit or
rollback) exist only for `mode: write`. The handler runs in both modes; for a read it runs on a
connection from the pool without a transaction.

### Read and write mode

| Aspect         | `mode: read`                                   | `mode: write`                                        |
|----------------|------------------------------------------------|------------------------------------------------------|
| Transaction    | none; one connection from the pool for the call | opened by the kernel before within hooks, held in `Call` |
| Idempotency    | not applied                                    | `Idempotency-Key` handled by the kernel               |
| Outbox         | not available                                  | `call.emit` writes into the call's transaction        |
| Audit          | off by default                                 | event after commit or rollback                        |
| HTTP verb      | `GET` allowed for `kind: list` and `kind: get` | `POST`                                               |

There is no read-only mode of an installation.

### A write that began runs to its end

The dispatcher runs a call of a `mode: write` function in a task of its own, from the guards to the
hand-over of its `after_commit` callbacks, and the request only waits for the answer. A client that
closes its connection therefore loses the answer and nothing else: the change is committed or rolled
back whole, its audit event is raised and its callbacks run. Without this a request dropped while
`COMMIT` was on its way to the database left the change without its audit row and its callbacks. A
panic of the handler reaches whoever waits as it would without the task.

- A `form`, `action`, `wizard` or `upload` declared `mode: read` changes the world without a
  transaction of its own: through the `Caller`, on a cluster, at a neighbour. It runs apart as well,
  so a lost connection does not stop it between two steps. A call of a guest stays in the request,
  since a stranger must not pile up work that outlives its connection.
- Every other `mode: read` call stays in the request, so closing the connection cancels a long read;
  so do a `download` and a `stream`, which are audited and open no transaction.
- A nested `call.invoke` shares the transaction of the outer call and stays in its task. A write
  through the `Caller` has its own transaction and its own task, awaited in place, so the order of the
  steps does not change. It is committed or rolled back on its own: a parent that is cut, fails or
  runs out of its time afterwards takes nothing of it back, and the answer of the parent does not tell
  that it stands.
- A call that runs as a job stays in the task of its worker: the grace of the worker's stop relies on
  cutting it, since the job is then marked `interrupted` and may run again.
- At most 128 writes from outside run apart at once, and guests hold at most 32 of these places, so
  strangers cannot stop the writes of the people inside. A call waits for a free place in its own
  request, so a client that goes away leaves the queue, and connections opened and dropped cannot pile
  up more writes than that. After 10 seconds without a place the call is refused with
  `503 keel.error.unavailable`, and nothing of it has run. A call through the `Caller` takes a place
  when one is free and never waits for it, because the call it serves may hold one: without a place it
  runs in a task of its own all the same. The transactions among them are bounded by the pool
  ([04-storage.md](04-storage.md)).
- The opening of a byte stream runs apart as well and takes none of these places: it has a place of
  its own among the byte streams, taken before the function runs. It ends at the time limit of its
  function, or after 30 seconds where that names none. A client that goes away meanwhile leaves an
  opening that is finished and audited; its stream is then closed at once as `unclaimed` and the
  place is free ([10-contracts.md](10-contracts.md), "Byte streams").
- The `mode: read` calls that run apart have 128 places of their own and never wait for one: without a
  free place the call stays in the request. Slow work outside the panel thus never holds back a write.
- The body of a request, an upload included, is read whole before the call begins, so a slow client
  holds no place while it sends.

A stop waits for these tasks and for the `after_commit` callbacks
([09-operations.md](09-operations.md)).

### Guards

The guard stage runs the checks a function's `access` and its registrations imply:

- **Level.** The caller's level on the fixed ladder `guest < service < user < reseller < admin
  < owner` must reach `access.level`. `auth.login` and `keel.setup.admin` are `guest`
  functions, which is why rate limiting, audit and hooks apply to them like to any other.
- **Permission.** `access.permission` is a key such as `dns.zone.manage`, with defaults per
  level supplied by the module that registers it and stored by the `auth` module through
  `PermissionSource` (see [03-access.md](03-access.md)).
- **Component.** A function or a view whose name a component covers that a person turned off
  ([05-modules.md](05-modules.md)) answers `403`, `code: forbidden`, `keel.error.component_off` with
  `params: { component, name }`, `name` being the title in the caller's language. The guard stands
  after level, permission and token scope, so a caller without the right, or with a token whose masks
  leave the function out, learns nothing about components: in a call, a group call, `keel.export` for
  the function it names, a download, an upload, a stream and a byte stream. The projection that
  answers the descriptors, the menu, the views, the home and the shortcuts looks at level and
  permission before it, and not at the masks of a token. A stream that is open when its component is
  turned off ends at the next keep-alive with the reason `expired`, as it does for a changed level; a
  byte stream ends at once with the same reason, and a ticket given before is refused
  ([10-contracts.md](10-contracts.md), "Byte streams"). The guard decides what people see and is not
  a protection: it refuses only a call that enters from outside, the control socket included. A
  nested `invoke`, a call through `Caller` (cron and the kernel, `Via::Internal`), a call inside a
  task and a call under `Scope::Peer` pass, so what already exists keeps working and work that was
  queued ends. Whether the services behind the component stop is not the guard's question: a task
  does that after the change ([05-modules.md](05-modules.md)).
- **Token scope.** An API token or a peer token may be limited to a mask of functions, a level
  ceiling and on-behalf rights; a token scoped to one function receives `403` on another,
  `keel.error.token_scope` with the function in `params`, and a read-only token receives
  `keel.error.token_read_only` on a write. A peer scope (`Scope::Peer`) carries the three facets
  of [07-ecosystem.md](07-ecosystem.md): a customer a peer acts for above the token's level
  answers `keel.error.token_level`, and an actor whose token lacks `onBehalf`
  `keel.error.token_on_behalf`. The guard runs for the entered call only: a nested
  `invoke` belongs to a call the guard already admitted, the same rule as module guards. The one
  exception is `call.invoke_internal`, which checks the scope for the internal function as well.
- **Module guards.** Guards contributed by modules, such as the `auth` module's IP rules and
  rate limit; they stand before a raw route and a byte stream as before any call. A module
  registers one with `r.guard(Arc<dyn Guard>)`; the guard receives the function name and the
  call, runs on a pooled connection for every call that enters through a transport, and refuses
  with any error code (`rate_limited`, `forbidden`). A nested `invoke` does not run module
  guards: it belongs to a request the guards already admitted.
- **OwnedGuard.** Mandatory for every function that declares a `key`. Before the handler runs,
  the kernel loads the `account_id` of the row named by the key — or of every id in a batch,
  when the key parameter is an array such as `ids`, checked element by element — and checks it
  against the caller's scope. A row outside the scope is answered with `not_found`, not
  `forbidden`, so that the existence of another account's objects is not revealed; one foreign
  id fails the whole batch. A function that has a key but no owner (a system setting, a task)
  declares `.unowned()` explicitly; a function that declares neither fails `keel-dev check`,
  and the dispatcher refuses to run it (`internal`, `keel.error.ownership_undeclared`). The
  guard is what closes the gap between lists, which are scoped through `ListSource`, and
  single-object functions, which would otherwise depend on each handler remembering to check.
  `keel-testkit` ships the two tests every module template starts with: a reseller sees only
  its subtree, and a user cannot edit another account's row by id. A hook that vetoes a keyed
  call names the key parameter as its field (`ids` for a batch), which is where the screen
  shows the veto.

The scoping rules themselves — `Owned`, `scope_by_account`, `resolve_account`, `ScopePolicy` —
are specified in [03-access.md](03-access.md).

### Strip and `forbidden_field`

A column of a `ui` block may declare a level only when the row schema of the result describes its
key: the rows of `data[]` for the columns of a list, the rows of `bands.<id>[]` for the columns of
a report band. The kernel does not start with a module that breaks the rule and refuses a plugin
that does, naming the module, the function and the column. In a report the level of a band's
column hides the column alone; the value itself is cut by `x-keel.level` in the result schema.

A field or column whose `x-keel.level` is above the caller's level does not exist for that
caller:

- in the descriptor: the field leaves the schemas with its `required` entry and its mentions in
  `ui.fields`, `ui.pages` and `ui.multi`; the column or action is not served, nor an action
  whose function or screen the caller cannot call, nor a column's inline `edit` whose function
  it cannot call; a descriptor the caller may not call at all answers `401` to a guest and
  `403` to a lower principal; and the descriptor's `ETag` includes the principal and its
  `acl_gen`, so a change of rights invalidates the cached copy (see
  [10-contracts.md](10-contracts.md));
- in a response: the field is cut from the row or object;
- in a request: sending it is an error, `403` with `code: forbidden_field` and the offending
  paths in `fields[]`, never a silent drop. A client that silently lost a field would believe
  the write succeeded as sent. A field sent as `null` counts as absent, so a client that
  round-trips an object it read does not have to know which fields were cut;
- in a list query: a filter or a sort by the column is refused before the list runs, exactly as one
  by a column the list does not have (`keel.error.list.not_filterable`,
  `keel.error.list.not_sortable`). The `ListSpec` a `ListSource` receives is cut for the caller:
  its search, totals and default sort leave the column out, and `fetch_page` orders by the primary
  key when no sort is left. A list that reads the query itself (a `.handler`, a plugin) answers for
  not searching by a column the caller is not shown, and so does every reader of `scope` for not
  selecting by one: `keel.account.list` refuses a `scope.parentId` to a caller without the column.

Validation errors from the same stage are `422` with `code: validation` and one entry per
field: `path`, `code` (`check.ip`, or a module key), the i18n `key` and `params`. A schema
violation is reported under the keyword that failed, `code: schema.<keyword>` with
`key: keel.schema.<keyword>` (`schema.required`, `schema.type`, `schema.minimum`); a `check`
preset applies to a string field and to every string item of an array field, at any depth of
the parameters, and fails with `code: check.<preset>`, `key: keel.check.<preset>`, the JSON
path of the value (`records[1].ip`) and the offending `value` in `params`. A field with
`checkBy { field, cases }` is checked with the preset its sibling's value selects; the freeze
refuses a `checkBy` naming no sibling, and a form checks such a field again when the sibling
changes.

`optionsBy { field, cases }` is built like `checkBy` and may stand beside it: each case names a
`kind: options` function by a value of the sibling. While the value of the sibling is among the
cases, the form draws the field as a select with the choices of that function; with any other value
it draws the field as if `optionsBy` were not there. The record type picks the addresses of the
server for an `A` and an `AAAA` this way and leaves the other records a text field. The choices are
a help for the form and not a check: the server takes any value the schema and the preset admit.
The freeze refuses an `optionsBy` that names no sibling or the field itself, has no case, names a
function that is not registered or not `options`, or stands beside `options`; it does not stand in
for the `options` a matrix, an array select or `upload` needs.

A `secret` field is accepted on input and masked everywhere on output, including the audit record:
the kernel replaces its value with `***` in every response, in the record an `Idempotency-Key`
replays from and in the audit event, whatever type the handler returned it as. A value that is
not of the shape its schema gives, a string or an array where an object with a `secret` field is
declared, is replaced whole, the parameters themselves included: the call is refused, and what was
sent still does not reach the audit record. In a parameter with `format: uri` the audit record and
the stored parameters of a task keep the address without what may be secret in it: the login before
the host becomes `***`, and so do the query and the fragment, whole: `https://***@host/path?***`. The
login is looked for only before the first `/`, `\`, `?` or `#`; an `@` after it belongs to the path and
leaves the host as it is. What does not read as `scheme://host` with a port of digits becomes `***` as
a whole; a colon without a port does not read so either, for `https://https://login:password@host` has
one, and neither does a host that is `http` or `https` itself, as in `https://https/login:password@host`.
So a login typed into an address is not kept even when the call is refused. Responses are not
touched by this rule. A `once` field is the complement for a value the caller must see exactly one time: the kernel answers it in the
response of the call that produced it and replaces it with `***` in the same stored copies, so a
replay by `Idempotency-Key` answers the rest of the result with that value masked and no table
of the kernel ever holds it.

### Two kinds of hooks

| Hook     | Runs                        | Timeout | May                                                       | Open to                          |
|----------|-----------------------------|---------|-----------------------------------------------------------|----------------------------------|
| `before` | before the transaction opens | yes     | read through the pool, enrich `params`, veto with an error | modules and plugins              |
| `within` | inside the transaction       | no      | read and write on `call.tx()`, veto                        | modules compiled into the binary |

The split follows from what each side can be trusted with. A `before` hook may live in another
process and may be slow or dead, so it gets a timeout and no transaction; a plugin that vetoes
returns an error with an i18n key, parameters and optionally a field path, and the caller sees
it as a field error of the form. A hook that answers `Before::Enrich(value)` has the object
merged over the parameters, key by key; the enriched parameters are what the transaction, the
`within` hooks and the handler see, and they are not validated a second time. An enrichment
that is not an object is a bug in the hook, and the kernel ends the call with `internal`
(`keel.error.enrich_not_object`) naming the module rather than handing the handler a value the
schema never admitted. Plugins may hook only functions not above their own level and
never `keel.*` or `auth.*`; the plugins module enforces that at start-up and adds per-plugin
timeouts and a circuit breaker (see [05-modules.md](05-modules.md)).

A `within` hook shares the transaction and therefore the serialisation guarantees of the
handler. Invariant checks — quotas, account limits, reservations — are allowed only there,
because a check made outside the transaction can be invalidated by a concurrent write before
the handler runs. A module registers one with `r.within("keel.account.delete",
hooks::forbid_delete_with_zones)`.

Descriptor patches ride on the same distinction. The value of a field added by a patch is put
into `Call.extra`; for an in-process module the patch's `store` callback runs inside the
transaction after the handler, with the id of the new row; for an external plugin the kernel
emits `keel.patch.stored` from the outbox after commit, at least once, and the plugin must be
idempotent by id. Deleting the row that owns the form emits an event on which the patch owner
cleans its own storage.

### Nested `invoke`

`call.invoke` calls another function from inside a handler or hook. It reuses the transaction
of the outer call, runs under the outer call's principal and scope, and does not run plugin
hooks: plugins observe the effects as outbox events after commit, never as an interception of
an inner call. The inner function still passes the level, permission and ownership guards, the
strip and the validation of its own descriptor, and its in-process `before` and `within` hooks;
its outbox rows go into the shared transaction and its `after_commit` callbacks run with the
outer call's commit. A write function invoked from a read call is a programming error and
answers `internal`. A module reads another module's data only through `call.invoke` or a service
the other module provides; direct SQL across module prefixes is forbidden (see
[04-storage.md](04-storage.md)). The M0 acceptance list includes the test that a nested
`invoke` reuses the caller's transaction.

`call.invoke` refuses an `internal` function to a person like any call from outside, since the name
it takes may come from outside: a plugin and an export pass one. A module that has to run an
internal function of another module inside its own transaction uses `call.invoke_internal(name,
params)`. The name is a `&'static str`, so it is written in the code and never read from a request.
Only the check of `internal` is lifted. The level, the permission, the ownership, the schema of the
parameters and the hooks work as in `call.invoke`, the principal keeps its `via`, and the scope of a
token is checked too, which a nested `invoke` does not do: `keel.error.token_scope` names the
internal function. A function that is not `internal` is refused with
`keel.error.invoke_not_internal`, so this is not a second `invoke`. The method belongs to modules
compiled into the binary; the bridge of the plugins and the export keep to `call.invoke`.

What a nested call is to the rest of the kernel is the same for both methods:

- **On whose behalf.** The principal of the outer call, unchanged: the same person or token, the
  same `via` and the same account scope. Nothing raises it to `internal`.
- **What it does not pass.** The guards that modules register, the component guard and the external
  hooks look at calls that enter from outside, and they have seen the outer call by its own name
  alone. A component of the inner function that a person turned off therefore stops nothing here: a
  module that invokes a function of another component asks `Components::shown` itself and refuses.
- **Audit.** One event, of the outer function with its parameters and its outcome; the inner function
  is not named in it. A module that invokes an internal function therefore takes what matters, such
  as the domain, as a parameter of its own function.
- **Its end.** It takes none of the places for writes and has no time limit of its own: it runs in the
  task, under the limit and in the transaction of the outer call. A client that goes away stops
  neither when the outer call is a write; a read that stays in the request is cancelled with it. When
  the outer call fails, runs out of its time or is cut by a stop, everything the inner function wrote
  is rolled back with it and no `after_commit` callback of either runs.
- **Its error.** There is no savepoint. A handler that catches the error of a nested write and goes on
  commits what the inner function had written and loses its `after_commit` callbacks, so the error is
  passed on: its text or its field may be changed, the call still fails.

### Outbox

`call.emit(type, &data)` appends an event to `keel_outbox` inside the call's transaction. If the
transaction rolls back, the event never existed; if it commits, delivery is guaranteed at least
once to everything that reads the outbox: webhooks, peers, notifications, SSE
(`Last-Event-ID` is the outbox `seq`), plugins with the `observe` right and the `keel.patch.stored`
mechanism above. `call.emit_about(type, subject, &data)` is the same with an explicit subject
where the derived one would be wrong ([07-ecosystem.md](07-ecosystem.md)). Each consumer keeps
its own cursor, and retention never discards an event
that some consumer has not yet passed. Every event has the same shape across products; the
delivery mechanics are in [07-ecosystem.md](07-ecosystem.md) and the table in
[04-storage.md](04-storage.md).

`invalidate_on` in the `ui` block of a list or of a `get` names event patterns (`dns.zone.*`); the
frontend reads the screen again when a matching `data.invalidate` arrives, filtered by the
principal's scope.

### `Idempotency-Key`

The kernel, not the module, implements idempotent writes. A client sends `Idempotency-Key` on a
write call; the kernel records the key together with the principal, the function and a keyed
fingerprint of the request body, and the response once it exists. A repeat with the same key and
the same body is answered with the stored response and the header `X-Keel-Idempotent-Replay`; a
repeat with the same key and a different body is `409` with `code: idempotency_mismatch`. The
records live in `keel_idempotency` with an expiry (see [04-storage.md](04-storage.md)). Because the
stage sits before the hooks and the handler, a replay costs no hook, no transaction and no second
event.

The details the mechanism fixes:

- The record is written in the call's transaction, so only a committed response is ever replayed
  and a failed call leaves no record behind. A guest carries no identity to key on, so a key sent
  with a guest call is ignored, and so is a key on a read. The dispatcher reports a replay next to
  the envelope, and the transport turns it into the header.
- A concurrent repeat waits for the first call rather than answering `409` while it runs, since
  `keel-client` retries only after a failure to connect or a `5xx` and would surface a `409` to a
  caller that is retrying. The dispatcher takes a transaction lock on the principal and the key,
  `pg_advisory_xact_lock` over `keel_idempotency:<principal>:<key>`, at the start of the call's
  transaction, or of the transaction that queues the job of a `result: task` function, reads the
  record again under it and replays or refuses what the first call committed, so the handler runs
  once; the repeat's `before` hooks have run by then, and the wait is bounded by the function's own
  timeout. The same holds after a lost connection: the first call goes on without its client, and the
  repeat waits for it and replays its response.
- A keyed call of a `result: task` function inserts its job through that transaction with
  `TaskRunner::enqueue(db, spec)`, writes the record in it, commits, and only then calls
  `TaskRunner::wake(id)`, which publishes the job's state and wakes the worker; so the job and the
  record commit together or not at all, a timeout or a failed record leaves no job behind for the
  retry to duplicate, and the call holds one pool connection. An unkeyed spawn keeps
  `TaskRunner::spawn`. `Call::spawn_self_as_task` in a write call enqueues through the call's
  transaction and wakes from an `after_commit` hook, so a job a write call queues for itself exists
  only once the call commits, as the job erasing an account for `keel.account.delete` does; in a
  read call it spawns as before.
- A record lives the hours of the kernel's setting `keel.idempotency.hours` (1 to 720, 24 by
  default) read for the root account when it is written. The internal function
  `keel.idempotency.prune` deletes the expired records and the `cron` module runs it hourly as its
  job `cron.idempotency.prune`, so a composition without `cron` keeps expired records, which are
  never replayed and are taken over by the next call with their key.
- A key is 1 to 255 printable ASCII characters, otherwise the write answers `422` with
  `keel.error.idempotency_key`. The request fingerprint covers the principal, the key, the
  function and the caller's level beside the canonical parameters, so a key replays only at the
  level its answer was stripped for.
- The parameters may carry a password whose neighbours in the call are easy to guess, so the
  fingerprint is not a plain digest a reader of the database could test guesses against: it is
  HMAC-SHA-256 under a key derived from the installation's data key
  ([04-storage.md](04-storage.md)), recorded as `v1:<hex>`. The principal, the key and the function
  are part of its input, so whoever reads the database cannot test a guess by sending it in another
  call, even one under the same principal, and comparing the two records. A record without the mark
  comes from an earlier release and is compared with the SHA-256 of the level and the parameters
  alone; every new record is keyed. The records of earlier releases stay a plain SHA-256 until they
  expire, and in copies of the database taken before then for good. Both comparisons take constant
  time. A composition without a data key, which no installation is, refuses a keyed write with `500
  internal` instead of recording a plain digest.
- A function declares `.idempotent(Idempotency::Required)`, which puts `idempotency: required` in
  its descriptor and a required `Idempotency-Key` header in its OpenAPI operation; a call without a
  key then answers `422 validation` with `keel.error.idempotency_required`, except a call through
  the `Caller` (`via: internal`: a job, a cron job, a module's in-process call) and a nested
  `invoke`. The freeze refuses the declaration on a read function and on a guest-level function.
  `keel ctl --idempotency-key <key>` sends the key on the socket
  ([10-contracts.md](10-contracts.md)).

`keel-client` retries only requests that carry a key; a billing peer opening a service twice
with the same key therefore gets one service, the M6 acceptance criterion `svc.<kind>.open`
requires the key for ([07-ecosystem.md](07-ecosystem.md)).

### Audit event

After commit or rollback the kernel raises an in-process audit event carrying who called
(principal and, under `su` or on-behalf, the actor), what, with which parameters — `secret`
fields and the logins and queries inside addresses masked — and how it ended. The event is raised for failed calls as well, which is the
reason it is not written inside the transaction: an audit row inside a rolled-back transaction
would vanish with it. A write call that fails at any stage after its name resolved — a guard, the
validation, a hook — is audited with that failure as its outcome; an idempotent replay executes
nothing and raises no event. The event reaches the `audit` module through the `AuditSink`
service it provides; without a sink the event is dropped. The `audit` module subscribes and
writes in batches from a background worker so that the call's response does not wait for the
audit write. For read functions the event is off by default, except for a call of an assistant
("Functions open to assistants" below). The event also carries the
`Client` of the request, the `subject` — the key parameter of a keyed function as text — and the
`result` of a committed form function that has a key, masked like the parameters with `once`
fields as well, so an object edit records what it left behind while the results of key-less
forms never reach the trail. Another function carries its masked result only when it asks for it
with `.audit_result()`, as `keel.component.on` and `off` do to name the services they concern. The
`before` snapshot of the object-history screen stays `NULL` at M1, and both snapshots are described
with the module in [05-modules.md](05-modules.md).

### Fields of a component that is turned off

A property with `x-keel.component: "<key>"` is treated like one above the caller's level while the
component that covers the key is off, for the same calls the component guard refuses: it leaves both
schemas and its mentions in `ui`, it is cut from the response, and a request that sends it answers
`forbidden_field` with its path, `null` counting as absent. In a group edit its name in `mask`
answers `keel.error.multi_field`. A nested call sees and passes the field whole, so a group edit of
another field keeps the hidden value. `keel.export` reads its function by a nested call, so it applies
the same rule itself to the parameters and the rows, in the task of a long export too. Such a
parameter must be optional, which the freeze checks at any depth, and a handler must read its absence
as "unchanged": the form that is saved while the component is off does not carry it.
`Column::component(key)` takes only the column out of the descriptor; the rows and the query of the
list stay as they are.

### `after_commit`, host operations and tasks

Anything that talks to the operating system through the host agent, to a peer product, or to
any other party outside the database runs either in an `after_commit` callback or in a task.
The transaction never waits for an agent or a network round trip: the row is committed, and
only then `dns.apply(&ctx, &row)` renders the zone file. This keeps the transaction short and
keeps a slow or failed external step from leaving the database undecided. A task is the vehicle
when the work must survive a restart, report progress or be cancelled (see
[05-modules.md](05-modules.md)); the design does not define retry semantics for a failed
`after_commit` callback beyond that. A stop waits for the callbacks that run, as long as
[09-operations.md](09-operations.md) says.

A change of the software of the host runs for minutes in a unit of its own, and a task follows it
with `keel_host::api::follow_software(task, host, job)`. It asks the agent for the progress of the
job once a second, writes its log into the log of the task, reports the steps as progress under
`host.software.step.*`, says in the log which program holds the package system while the job waits
for it, and returns when the job is done, or fails with the key and the text of the agent when the
job failed or was interrupted. An agent that cannot be reached is asked again for 60 s. The job
lives in the agent: a task that runs again after a restart of the panel follows the same job when
its caller keeps the job id in the checkpoint, and it writes the log from the start again.
Cancelling the task stops the following only, and the log says that the change goes on.

### Limits

Per function, declared on the definition:

| Limit             | Effect                                                                                        |
|-------------------|-----------------------------------------------------------------------------------------------|
| `timeout`         | Upper bound on the call up to its commit: a handler over it is cut and its transaction rolled back, while a `COMMIT` that was sent is waited for, so the answer never says `keel.error.timeout` about a change of the call itself that stands; what the handler wrote through the `Caller` before the bound was committed on its own and stays. The queueing of a job by a `result: task` function is inside the bound. |
| `max_page_size`   | Cap on `ListQuery.page_size` for lists: 200 when it is not declared, 1000 for a list whose screen is `continuous()`. |
| `default_sort`    | Sort applied when the query carries none.                                                      |
| `batch_threshold` | A group-edit or batch call with more ids than this is not executed inline: it becomes a task with progress and log, one call and one transaction per chunk, after the ownership guard admitted every id. The same member on `keel.export` is its row threshold: an export of more rows becomes a task whose result carries a `download` ([10-contracts.md](10-contracts.md)). Without a `TaskRunner` in the composition the threshold is inert and the batch runs inline. |

Globally: the body limit on a request, a platform constant rather than a configuration key, 1 MiB for
a caller with a credential and for an `Endpoint`, 32 KiB for the call of a guest, the multipart body
of an `upload` being bounded by the sum of its file fields' `maxBytes` plus 64 KiB for the `params`
part instead; and `SSE_MAX_CLIENTS`, a platform constant
of 4 concurrent event streams per credential, and as many function streams beside them, so a log
tab never evicts the shell's event stream ([10-contracts.md](10-contracts.md)). A global limit
on the streams of the whole installation is not built; the per-credential cap bounds what one
login can hold.

### Error codes by stage

The envelope and the full code table are in [10-contracts.md](10-contracts.md); this is where
each code originates in the pipeline.

| Stage                | Codes                                                                                  |
|----------------------|----------------------------------------------------------------------------------------|
| Guards               | `unauthenticated` 401, `forbidden` 403 (level, permission, token scope, component), `rate_limited` 429 (module guard) |
| OwnedGuard, handler  | `not_found` 404                                                                        |
| Strip and validate   | `forbidden_field` 403, `validation` 422                                                |
| Idempotency          | `idempotency_mismatch` 409                                                             |
| Hooks and handler    | `conflict` 409, `limit_exceeded` 409, module errors keyed to fields                    |
| Peer calls and nodes | `peer` 502, `unavailable` 503                                                          |
| Anywhere             | `internal` 500                                                                         |
