# Modules, the SDK and system modules

This document specifies the unit of composition in Keel: what a module is, how the composition
assembles modules and product bundles into one binary, what happens between process start and the
first served request, what a module registers and contributes, the isolation rules the toolchain
enforces, the three planes on which compatibility is versioned, the tooling around modules, and the
catalogue of system modules shipped in `keel-system`. The dispatcher that runs registered functions
is specified in [02-functions.md](02-functions.md), accounts and scoping in
[03-access.md](03-access.md), the storage rules a module's tables follow in
[04-storage.md](04-storage.md), and the layers the crates fit into in
[01-overview.md](01-overview.md).

## Module definition

A module is a Rust crate that exports one static value,
`pub static MODULE: ModuleDef { id, version, sdk, requires, migrations, init }`. `ModuleDef` is a
plain struct with static slices; there is no trait to implement and no macro to invoke.

| Field        | Meaning |
|--------------|---------|
| `id`         | Module identifier: a lowercase ASCII identifier, `[a-z][a-z0-9_]*`, because it prefixes every table, function, permission key, setting and i18n key the module owns; the loader refuses any other id. A dotted name may also spell each underscore of the id as a dot: `dns_record` registers `dns.record.*` and owns the table `dns_record`, while `dns.zone.*` stays foreign to it. The owning module of a function is the module that registered it, not the first segment of its name, and a raw route keeps one path per function, `/api/v1/x/<module>/<rest>`. |
| `version`    | Crate version, `env!("CARGO_PKG_VERSION")`. |
| `sdk`        | The `keel_sdk::VERSION` the crate was compiled against; compared with the kernel's at boot. |
| `requires`   | Ids of the modules this one depends on. The list fixes migration order, which `api` modules may be imported and which foreign keys are allowed. |
| `migrations` | Optional embedded migration directory (`migrator::embed!`), applied under the module's own ledger `keel_migration_<module>`. The static names the ledger itself, `.table("keel_migration_<module>")`; the loader refuses a module whose ledger is named otherwise. |
| `init`       | `fn(&mut Registrar) -> keel::Result<()>`; registration only, no I/O. |

### Composition and product bundles

The composition is an explicit builder, `keel::Runtime`, in `bin/keel/src/main.rs` (see the
example at the end of this document): it lists every platform module no bundle names and every
product bundle, and a bundle brings the modules it names. Self-registration through an
`inventory`-style crate is not used: in a static musl build with LTO a registrar crate that
nothing references silently drops out of the binary. The kernel's own module `keel` is always
composed first, by the loader itself; a bundle or a `.module()` call that names it is a
composition error. It has no migrations of its own beyond the kernel's and is recorded in
`keel_module` under the kernel's version.

A product bundle is a `ProductManifest`, a plain struct with static slices exported by the
product's lib crate as `pub static MANIFEST`:

| Field           | Meaning |
|-----------------|---------|
| `id`            | Product id, `[a-z][a-z0-9_]*`: groups modules, prefixes the product's files and OS users, names the product in `/boot` and in the handshake. |
| `name`          | The i18n key of the product's name, `product.<id>.brand`, shown in `/boot` and by `keel product list`. |
| `version`       | `env!("CARGO_PKG_VERSION")` of the bundle crate: the workspace version, shown by `keel product list` and `keel.product.list`. |
| `api`           | The descriptor version the bundle is written against; must equal `keel_types::DESCRIPTOR_VERSION`, else the start fails naming the product. |
| `brand`         | `Brand { logo, hue, chroma }` for the shell: the logo is the id of an entry of `assets`, served as `/brand/<id>/logo.svg`; the brand of the leading enabled product is the brand of the installation ([08-frontend.md](08-frontend.md)). |
| `assets`        | `&[Asset { id, content_type, bytes }]`: the files the bundle ships, embedded at compile time, the logo `Brand.logo` names among them; `ProductManifest::asset(id)` and `logo()` read them, the kernel serves the logo at `/brand/<id>/logo.svg` for every compiled-in bundle, enabled or not, since the products screen lists disabled bundles with their logo, and the freeze refuses an id shipped twice. A leading enabled product without the asset its brand names answers `404` on `/brand/logo.svg`; the kernel's own logo and mark stand for the platform brand alone. The optional asset `product.<id>.mark` is the product's sign, a single-colour drawing the shell paints in the accent colour and sets beside the name; `ProductManifest::mark()` reads it and the kernel serves it at `/brand/<id>/mark.svg`. A product without it is shown by its logo. |
| `modules`       | `&[&ModuleDef]`: the definitions of the modules the product enables, `host` included when its modules need the agent; the composition learns a bundle's modules from here and lists only the platform modules itself. |
| `companion`     | `true` for a product that goes along with another one, as `kube` and `containers` do: while a product that is not a companion is enabled, companions take no part in choosing the leading product ([08-frontend.md](08-frontend.md)). |
| `bridges`       | `Bridge { to, local, remote, remote_needs_peer }`: the pair of modules through which this product reaches product `to`; `local` is loaded when `to` is enabled on the same installation, `remote` otherwise. `remote_needs_peer` says that `remote` answers only through a paired neighbour, so `disable` of `to` asks for consent; it is `true` for `panel` to `dns` and `false` for `containers` to `panel`. The sides are `&ModuleDef`s rather than ids, so a side cannot name a module the binary lacks, and they stay out of `modules`; the loader attributes the chosen side to the bridging bundle. The first bridge is the `panel` bundle's bridge to `dns`, since M5; the second is the `containers` bundle's bridge to `panel`, over which a container is published on a domain ([15-containers.md](15-containers.md)). |
| `menu`          | Menu groups (`id`, `label`, `icon`, `order`) under which the modules' `MenuNode`s are placed; group ids are unique across enabled bundles and differ from the platform groups `access`, `monitor` and `system`. |
| `levels`        | `LevelLabels { labels, disabled }`: level labels and disabled levels ([03-access.md](03-access.md)). |
| `account_kinds` | The account kinds the product creates ([03-access.md](03-access.md)): identifiers, never `system`. |
| `i18n`          | The bundle's own dictionaries, `(lang, json)` pairs: brand name, menu group labels, level labels, and every phrase `setup.tell` names. |
| `setup`         | `Option<ProductSetup { programs, through, tell }>`: the programs of the server the product cannot work without, the module that installs them, and the words of the two windows. `None` for a product that needs nothing but its modules. See [Programs a product needs](#programs-a-product-needs). |

Which bundles are enabled is recorded in `keel_kv` under `products`
([04-storage.md](04-storage.md)). `keel product enable <id>` and `keel product disable <id>`
change it — through `keel.product.enable` and `keel.product.disable`, `admin`-level `.unowned()`
functions of the `keel` module that end with a restart request, or directly
against the database while the service is stopped — and the change takes effect at the next
start. The functions take `{ id }`, refuse an id the binary does not carry as a `validation`
error on `id`, and answer `{ id, state, changed, restart }` with `restart` true whenever the
stored set changed. Since M4 the subcommand calls them over the socket while the service runs,
and a change queues the restart: the kernel drains, takes the pre-change dump and exits with the
status the unit restarts on ([09-operations.md](09-operations.md)); the screen's two actions
carry confirmations of their own that name the restart. Every bundle the binary carries may be
enabled. `keel.product.list` answers a page of
`{ id, name, version, state, enabledAt, enabledBy, modules }` over every bundle the binary
carries, disabled ones included, with row actions `enable` and `disable`; the compiled-in bundles
are a kernel-private service, not part of the SDK. A product with a `setup` is turned on by a task
instead, as the next section says.

### Programs a product needs

Turning such a product on installs what it needs, and the person presses one button. `programs`
names programs of the catalogue of the host agent, in the order they are installed. `through` is
the `&ModuleDef` of the module that can install them, `host` in the first-party line: the loader
loads it for every compiled-in bundle with a `setup`, enabled or not, so an installation with
nothing but `kube` enabled can still turn `containers` on. That module provides the service
`keel_sdk::ProgramSetup`; the kernel knows neither the module nor the agent.

| Method                       | Contract |
|------------------------------|----------|
| `preview(call, program)`     | A `ProgramOffer`: what the agent answers for the program, `{ program, state, allowed, missing, system, packages, download, disk, facts, refusal }`. Reads only. An unknown size is `None`. |
| `start(call, program)`       | Starts the recipe and answers the number of the job. While a job of the same program runs, it answers the number of that job and starts nothing. |
| `follow(call, task, job)`    | Reports the steps and the log of the job through `task`, the handle it is given and not `call.task()`, until the job ends. `Ok` means that the job succeeded; a job that failed, was interrupted or is left because the task is stopping is an error. It may be called again for a job it followed before. A job that is not known any more is `not_found`. |
| `presence(call, program)`    | `installed`, `partial`, `foreign` or `absent`. The list asks it on every read and waits three seconds, so it must be cheap; the default asks `preview`. `installed` means that the whole recipe is done, not only that the package is there. |

The calls run inside the kernel's own functions: nothing in them may open a function whose scope
the principal lacks, for the principal of the task carries the scope of `keel.product.setup` alone.

`tell(&[ProgramOffer]) -> SetupWords` turns the offers into phrases, `Phrase::new(key).with(name,
value)`; a phrase with the parameter `count` equal to 1 takes the key with `_one` at its end when
the dictionary has it. The keys live in the bundle's own `i18n`, because the modules of a disabled
product have no dictionary. The slice is empty when the server did not answer in time, and the
words must hold without it.

| Member       | Where it is shown |
|--------------|-------------------|
| `refusal`    | The reason the product cannot be turned on here. It stops the window and the task. Without it the kernel words an offer that cannot be installed itself: the text of the key of its `refusal` with `detail`, or that the server is not ready, and for a program the policy keeps out what root has to add or remove and in which setting. |
| `installs`   | What the line `Installed:` names. The kernel adds the sizes, or leaves them out when one is unknown. |
| `on`, `off`  | `WindowWords { banner, text, items }` of the windows of turning on and off. The kernel adds the title and the line about the restart. |
| `unfinished` | The word of the row when the product is on and a program is missing, such as `On, the engine is missing`. |

`keel.product.enable { id, install? }` of a product with a `setup` changes no set. It queues
`keel.product.setup`, a resumable internal task of the class `product`, and answers
`{ id, state, changed: false, restart: false, task: { id } }`; a second press answers the same
task. The task goes in this order: every program is previewed and every refusal is given before
anything is changed; each program that is not `installed` is started and followed; then one
transaction puts the product into the enabled set and queues the restart. A failure at any step
leaves the product off, keeps its reason in `keel_kv` under `product_setup` and shows it above the
list; the next press goes through the same steps, and what is there already is not installed again.
The number of the running job is in the mark of the task, so after a restart of the panel the task
follows the same job. A task that ends after the product was turned off by a command records
nothing. An enabled product goes through the same task from its button Finish. When its modules are
loaded, the task ends without a restart, unless a component that installs one of the same programs
says that the panel has to restart: the drop-in of the web server, for example, is read only then.

A program whose components are all off is left alone: the window does not name it, the task neither
previews nor starts it, and the row is not `unfinished` for lack of it. A program no component
installs is always needed. The modules of a product that is off are not loaded, so the kernel runs
their `init` into a registrar it throws away and reads the components from it; the state of the
components is in `keel_kv` and outlives the product.

| Product      | `programs`   | What stays a separate button in Installation, Components |
|--------------|--------------|----------------------------------------------------------|
| `containers` | `containers` | |
| `dns`        | `bind`       | |
| `panel`      | `web`        | mail, FTP, MariaDB; the window says so |

| State of a row | When |
|----------------|------|
| `disabled`     | Never turned on, turned off, or the task was cancelled while the product was off. |
| `installing`   | The task runs. `stateText` carries the step, and the state leads to the task `taskId`. |
| `failed`       | The last attempt failed and the product is off. |
| `enabled`      | The last attempt did not break off, and the programs are there or the server did not say within three seconds. |
| `unfinished`   | The product is on and a program is `absent` or `partial`: it was enabled by a command, root removed the program, or BIND is there and was never prepared for the panel. Or the last attempt failed or was cancelled, whatever `presence` says: it sees the packages, the policy and the index of BIND, not a service that did not start. Finish then always queues the task, and the task that ends well clears the state. |

`keel.product.disable` answers `conflict` with the number of the task while the product is being
turned on. Turning off removes no program and stops none. The data of the two windows comes from
`keel.product.enable_preview` and `keel.product.disable_preview`, both `{ id }` to
`ConfirmPreview`; for a product without a `setup` they answer the text of the plain window. A
product that cannot be turned on here gets a window that offers nothing to do: the reason is its
banner, the text of `SetupWords.on` explains it when the product named the reason itself, and
`refused` is set, so the window only closes.
The list carries the new states, the button Finish and the windows only in a binary where at least
one bundle has a `setup`.

`keel product enable <id>` installs nothing. It sends `install: false`, puts the product into the
enabled set and names the programs that are missing; with the service stopped it cannot ask, so it
names every program the product needs.

The runtime tells the loader two things: every bundle the binary carries, through
`Composition::product`, and the enabled set read from `keel_kv`, through
`Composition::enabled`; a composition without `.enabled()`, as the test harness and CI's full
composition build it, enables every bundle it carries, and an enabled id no bundle carries is a
composition error naming it. The loader computes the loaded set from it: the platform modules,
which no bundle names, plus the modules of every enabled bundle, plus one side of every bridge of
an enabled bundle, plus the module every compiled-in bundle with a `setup` is installed through. A module named by two enabled bundles is loaded once and attributed to the
bundle that comes first in the composition. Modules outside the loaded set are neither migrated
nor started, and their `init` runs only to read the components of a product with a `setup`; their tables, if any, are orphaned ([04-storage.md](04-storage.md)). `disable`
refuses a product whose module another enabled bundle's module requires, and refuses a product
another enabled bundle bridges to locally, when the remote side of that bridge needs a neighbour
(`remote_needs_peer`), unless `--switch-remote` is given
([07-ecosystem.md](07-ecosystem.md)).

The order of `.module()` calls means nothing; the order of `.product()` calls is the order of
the products in `/boot` and in the menu. The kernel builds a graph from `requires` over the
loaded set, sorts it topologically and fails at start with a list of cycles, duplicate ids and
missing dependencies, naming the bundle whose module requires a module no enabled bundle names.
Bundles and module crates depend only on the facade crate `keel` (and on `@globalart/keel` for
the frontend), which is what lets a product's crates move to their own repository later without
changes ([01-overview.md](01-overview.md)).

## Lifecycle

Between process start and the first served request the kernel runs these steps, in this order:

1. Enabled set: after the kernel's own migrations, the runtime reads `keel_kv.products` and hands
   the ids to the loader with `Composition::enabled`; the loader refuses an enabled id no bundle
   carries, chooses the side of every bridge
   and fixes the loaded module set; every later step runs over that set only, and modules of
   disabled bundles are never initialised.
2. Validation: `sdk == keel_sdk::VERSION` for every module, the format and uniqueness of `id`,
   resolvability of `requires` within the loaded set; the topological order is fixed here.
3. Migrations: the kernel's own first, then every loaded module in graph order, before any port is
   opened and under a session lock ([04-storage.md](04-storage.md)).
4. `init(&mut Registrar)` for every module in graph order: registration only, no I/O.
5. Discovery: every `ModuleSource` contribution receives a `Landscape` (the platform version, the
   data directory, the loaded modules with their versions, the level of every registered function
   and the database) and answers data modules, each an id, a version and an `init` over a
   `Registrar`, and the ones it refused. This is the only step between migrations and start that
   does I/O. A data module whose id is not a module id, is the id of a composed module or is
   discovered twice is refused; the others are initialised after the compiled modules. When their
   `init` or the freeze fails, each data module is tried alone on top of the ones already
   accepted, and a failing one is refused with the error as its reason while the boot goes on.
   The outcome of every data module is served as the `Extensions` service, and the accepted ones
   join the module list of the registry.
6. Freeze of the registries. The kernel checks that every required service has a provider
   and no service or invoker has two, applies patches to other modules' descriptors (a patch
   cannot weaken `access`; a field added by a patch must carry `store`), compiles condition
   expressions and verifies that every field name they mention exists, validates descriptors
   (every function, action and permission a descriptor or a menu node names is registered,
   `ui.read` names a `get` and comes with a key among the parameters, `x-keel.options` names an
   `options` function, `x-keel` and `x-ui`
   attributes are members of their enums) and checks that the i18n keys a descriptor or a menu
   node carries exist at least for `en`, that a menu node without a label of its own points at a
   function with a screen title, that every menu node's group is declared by an enabled bundle
   or is one of the platform groups `access`, `monitor` and `system`, that no group id is declared by two enabled bundles, that
   every bundle dictionary is a JSON object, that no message uses a placeholder other than
   `{name}` ([08-frontend.md](08-frontend.md)), that every icon a descriptor action, a menu node
   or a menu group names is in the embedded icon set of `contracts/icons.json`, that a view's
   permission is registered and its menu node carries a label of its own and a declared group,
   that no bundle ships an asset id twice, and that no `ConfigTemplate` id is contributed twice
   across the loaded set. Menu groups are ordered by their `order` across all enabled bundles, whatever
   the composition; equal ones stand by product in composition order, then as declared. The first-party
   groups take `panel` 10, `dns` 20, `vm` 25, `containers` 30, `kube` 40 and `demo` 90, and the platform groups
   come last, in the order `access`, `monitor`, `system`. A menu section is checked too: it is declared exactly once, its path is `group/section`, or `group/section/branch` for a branch, under an existing group, its icon is in the embedded set, its label exists at least for `en`, and a node of three segments `group/section/item` names a declared section, one of four, `group/section/branch/item`, a declared branch; a node path has no empty segment and no more than four segments, and no node takes the path of a section or a branch. The section above a branch has `own_menu()`, and a branch has neither `own_menu()` nor a switcher. A switcher stands on a section with `own_menu()`, its choices come from a registered `options` function, its `all`, `edit` and `create` are registered functions, at least one entry of the section, in a branch or not, takes its parameter and, when it has `.narrow`, at least one takes the parameter of that, and its labels exist at least for `en`. `.grows` stands only on a branch of a section with a switcher: its choices come from a registered `options` function that takes the parameter of the switcher in its `scope`, they open a registered `list` that takes both parameters, and the two parameters differ. Every problem is collected and reported
   in one error, which fails the boot when it comes from a compiled module.
7. `attach(ctx)` and `start(ctx)`: in graph order each module's attach hook runs before its start
   hook. An attach hook only records what its module needs later (its configuration section, the
   services it requires) and spawns nothing; `keel backup` runs the attach hooks of the loaded
   modules and nothing else, so a backup source finds that state with the service stopped. The
   start hooks registered in `init` run in graph order; background work is spawned through
   `ctx.spawn`. `stop` runs in reverse order: a module's stop hook runs first, then the tasks it
   spawned are cancelled and awaited. The writes of the transports have ended by then
   ([09-operations.md](09-operations.md)), so the audit still takes their events. An attach or start
   hook that fails stops the modules already started and fails the boot.
8. `ready(ctx)`: once every module has started and the runtime has filled the caller and the
   outbox, the ready hooks run in the order of the starts. They spawn the background loops that
   read the state of other modules, such as the cron leader, the task worker and the consumers of
   the outbox,
   while whatever other modules wait for stays in the start hook; a ready hook that fails stops
   every started module and fails the boot. `keel backup` runs no ready hook. Then transports
   open; until then HTTP answers `keel.error.unavailable`.

There is deliberately no dynamic loading after boot: registries are immutable and every check
runs at startup, so a typo in a condition or a missing translation cannot reach a deployed
instance. Installing a plugin ends with `request_restart`; so does enabling or disabling a
product. CI additionally validates the full composition with every bundle enabled.

## What a module registers

Everything a module adds to the installation goes through `Registrar` inside `init`:

- Functions, built with `keel_sdk::function::<Params, Result>("<module>.<entity>.<verb>")`
  (in the prelude as `function`) and
  registered with `r.function(...)`. Descriptors, the pipeline and the guards that run them are
  in [02-functions.md](02-functions.md).
- Streams, `r.stream(function::<P, LogLine>("dns.zone.log")…, handler)`: the builder carries the
  access, ownership and screen of any function, and the handler answers `Lines`, a stream of
  `LogLine { at?, level, text }`. The dispatcher runs the whole pipeline and audits the open
  whatever the mode; the lines are served as server-sent events on the raw route
  `GET /api/v1/x/<module>/<name>` ([10-contracts.md](10-contracts.md)), and a call of a stream
  over the call route, the socket or a nested `invoke` answers `keel.error.stream_route`.
- Byte streams, `r.pipe(function::<P, PipeTicket>("<module>.<entity>.<verb>")…, open)`: the
  builder carries the access, ownership and screen of any function, and `open` answers a
  `ByteStream`, made of anything that reads and writes bytes: the one `Host::stream` gives
  ([06-host.md](06-host.md)), a socket, a pipe of a child process.
  `open` runs after the whole pipeline, outside a transaction, and opens the stream at once, so a
  far side that is off is an ordinary error of the call. The function is always a write action; what
  it may not declare is in [02-functions.md](02-functions.md), and a stream that breaks the rule
  fails the start. A call over the socket, from a plugin, in a job or by a nested `invoke` answers
  `keel.error.pipe_route`. To tell what it opened, `open` answers a `Piped { stream, told }`: with
  `.audit_result()` the audit keeps `told`, as it is, as the result of the call, without it nobody
  sees it, and the ticket never carries it.
  A stream that is a terminal reads what the screen sends with
  `keel_sdk::terminal::Decoder`: a frame is `0`, a length of two bytes and that many bytes of input,
  or `1`, the columns and the rows, two bytes each and from 1 to 500, the higher byte first. The
  decoder takes the bytes cut anywhere, holds one frame at most and does not go on after a frame it
  does not know; the bytes to the screen have no frames. The exchange itself is
  `keel_sdk::terminal::relay`, one for every product: it carries both directions, ends a terminal
  after half an hour without input, asks the module every 10 seconds whether the access still
  holds, and closes with a last line; the module brings the far side and the words, a
  `TerminalSession`.
- Raw routes under `/api/v1/x/<module>/…`, behind authentication and the guards of the pipeline
  and with an audit event. They exist for upload, download and streams of lines, not as a second
  way to expose functions, and are the kernel's own projection: a function of kind `download` or
  `upload` registered with `r.function` is served at `/api/v1/x/<module>/<name>`, `<name>` being
  the function name without its module prefix, through the full pipeline. A module registers no
  free-form raw route of its own: a terminal and the screen of a machine are byte streams, and the
  custom views of `panel`, among them the file manager and the configuration editor, are served by the
  `upload` and `download` kinds and ordinary functions. The one exception to the guards and the
  audit event is the hidden `Endpoint` of `keel_sdk::system`, contributed with `r.contribute(Endpoint::get(name,
  handler))` or `Endpoint::post` and served at `/api/v1/x/<module>/<name>`: the kernel resolves the
  credential as on any route and hands the handler an `EndpointRequest` with the principal, the raw
  body, the query and the headers without the credential, and runs neither the guards nor the
  audit of the pipeline, so the endpoint authenticates and checks access itself and may answer a
  guest; with the session cookie a `POST` is held to the types of body a script alone can send
  ([10-contracts.md](10-contracts.md)). It exists for traffic between installations that a function
  cannot carry: the hook of `peers`, which a delivery's HMAC signature authenticates, and its pull
  feed, which answers the peer token of a link alone ([07-ecosystem.md](07-ecosystem.md)).
- Custom views, `r.view("hosting.file-manager", ViewSpec { access, menu })`: a screen
  without a descriptor but with access rules for the menu; the registrar checks the
  module prefix of the name and refuses a second view or function under it, and `menu`, an
  optional `MenuNode` pointing at the view, joins the module's menu
  ([08-frontend.md](08-frontend.md)).
- Migrations, through `ModuleDef.migrations`.
- Menu nodes, `r.menu(MenuNode::new("dns/zones", "dns.zone.list").icon("globe").order(10))`; the
  first path segment names a menu group declared by a bundle or one of the platform groups
  `access`, `monitor` and `system`. `monitor` is read as Server and gathers in one flat list, without
  sections, what an administrator watches on the machine: `monitor/problems`, `monitor/services`,
  `monitor/addresses`, `monitor/health`, a line, `monitor/tasks`, `monitor/schedule`, a line, `monitor/audit`,
  `monitor/server-log`, `monitor/config`. A product puts a screen about the server there rather than
  into its own group, as the hosting modules do with `monitor/services` and `monitor/config`. `access`
  and `system` together are Settings. `.level(Level::Reseller)` hides the node from the menu of a
  lower level and `.until(Level::Reseller)` from the menu of a higher one; neither changes anything
  about who may call its function. A node marked `.yielding()` is
  left out of the menu of a caller who is shown the same function by a node without the mark, so a
  screen that is placed a second time stands in one place; with no such node it is served as any
  other. A node of three segments,
  `system/settings/webhooks`, belongs to the menu section `system/settings` declared with
  `r.section(MenuSection::new("system/settings", "keel.menu.settings", "sliders-horizontal").order(10))`;
  the shell shows a section without `own_menu()` as a branch of the menu of its area, its nodes the
  entries of the branch, which share one workspace tab. A section without `own_menu()` of which the
  caller may see a single node is served as that node, with the label, icon and path of the node and
  the `order` of the section, so a customer whose `system/settings` holds only Webhooks finds
  Webhooks in the menu. The label key of a section and the labels of its switcher carry the
  declaring module's prefix. The `order` of a node or a section travels in `/boot` and places it
  among the items of its menu group; across the products it is the `order` of the groups that places
  the areas of the menu ([08-frontend.md](08-frontend.md)).
- The menu of a product, `MenuSection::own_menu()`: the section is an area of the menu of its own
  ([08-frontend.md](08-frontend.md)) that lists its children, and it stands where its menu group
  does. Its label is the name under its icon in the strip of areas, 78 px wide, so it is short, 10
  or 11 letters at most; the label of a menu group, which names the area of the plain items of the
  group, keeps to the same length. Only such a section has branches of its own and a switcher:

  ```rust
  r.section(MenuSection::new("dock/yard", "dock.menu.title", "boxes").order(10)
          .own_menu()
          .switcher(MenuSwitcher::new("dock.menu.pier", "dock.pier.options", "pier")
              .all("dock.pier.list", "dock.menu.all_piers")
              .edit("dock.pier.edit", "dock.menu.edit_pier")
              .create("dock.pier.create", "dock.menu.add_pier")))
      .section(MenuSection::new("dock/yard/cargo", "dock.menu.cargo", "layers").order(50))
      .section(MenuSection::new("dock/yard/goods", "dock.menu.goods", "tag").order(55)
          .grows("dock.good.options", "dock.good.list", "good"))
      .menu(MenuNode::new("dock/yard/piers", "dock.pier.list").order(20))
      .menu(MenuNode::new("dock/yard/goods/all", "dock.sort.list").order(10))
      .menu(MenuNode::new("dock/yard/cargo/crates", "dock.crate.list").order(20))
      .menu(MenuNode::new("dock/yard/settings", "dock.settings.edit").order(60).divided());
  ```

  A section of three segments is a branch, which opens and closes in the menu, and a node of four
  segments is an entry of it; `.divided()` draws a line above an entry. `MenuSwitcher::new(label,
  func, param)` puts a choice above the entries: `func` is the `options` function the choices come
  from, whose `Choice` may carry `tone` and `absent` ([10-contracts.md](10-contracts.md)), and
  `param` the parameter a chosen value goes into. The kernel marks as `scoped` every entry whose
  function has a parameter of that name; a list, whose parameters are those of every list, has it
  when its `List::scope` names it ([02-functions.md](02-functions.md)). The node itself declares
  nothing. `.all`, `.edit` and `.create` take a function and a label and stand under the choices;
  `edit` is opened with `id` set to the value of the present choice, and its label may use `{name}`.
  `.narrow(label, func, param)` puts a second choice under the first, of any number of the things
  inside the chosen one: `func` is an `options` function that takes the parameter of the switcher in
  its `scope`, and every entry whose function has the parameter `param` is marked `narrowed`. It
  narrows what is shown and is not a right ([02-functions.md](02-functions.md)).
  `.grows(func, to, param)` on a branch adds entries that are known only at run time, such as the
  kinds a cluster defines itself. `func` is an `options` function that takes the parameter of the
  switcher in its `scope`, and each of its choices is one entry: `label` is its text as it is shown,
  `group` the name it stands under, and `value` goes into the parameter `param` of the list `to`,
  next to the choice of the switcher; it is neither the parameter of the switcher nor that of
  `.narrow`. A choice with `to` of its own opens that function instead, with the same parameters;
  the freeze cannot see it, so the module answers for it. The order is that of the function, which
  keeps the choices of one group together. The entries stand under the declared ones, and a branch
  of which the caller sees none of the declared ones is left out as before. `/boot` serves it as
  `growth`, with `narrowed` when `to` takes the parameter of `.narrow`, and without it to a caller
  who may not call `func` or `to`. The value comes back from the address, where the caller may write
  anything, so `to` checks it by itself. A plugin declares plain nodes only
  ([10-contracts.md](10-contracts.md)). When a divided entry is left out for a caller, its line
  moves to the next shown entry or branch of the same menu, and is dropped when that one comes first
  or there is none.
- i18n dictionaries per language, `r.i18n("en", ...)`; key names follow the convention in
  [08-frontend.md](08-frontend.md).
- Permission keys with their default levels,
  `r.permission("dns.zone.manage", &[Level::User, Level::Reseller])`; a level holds a key only
  when listed, `admin` and `owner` aside ([03-access.md](03-access.md)).
- Guards on every call, `r.guard(Arc::new(IpRules::new()))`: a `Guard` sees the function name
  and the call and refuses with an error code; the `auth` module's IP rules and rate limit are
  such guards ([02-functions.md](02-functions.md)).
- Hooks on functions of other modules. `before` runs outside the transaction with a timeout, may
  only read, enrich `params` or veto, and is the kind available to plugins. `within` runs inside the
  transaction without a timeout and is available only to modules compiled into the binary;
  invariant checks such as quotas and limits belong there and nowhere else. A nested
  `call.invoke` reuses the transaction of the call and does not run plugin hooks; plugins see
  events after commit.
- Patches to other modules' descriptors,
  `r.patch(DescriptorPatch::new("hosting.site.edit").field("dnsZone", schema).after("name").store(hooks::store_zone))`,
  within the limits checked at freeze; the `store` mechanics of an added field are in
  [10-contracts.md](10-contracts.md).
- Attach, start, ready and stop hooks, `r.attach(|ctx| async move { … })`,
  `r.start(|ctx| async move { … })`, `r.ready(|ctx| async move { … })` and `r.stop(|| async { … })`,
  one of each per module; the attach hook is for state that a backup source or the start needs,
  and a task it spawns is refused when the hook runs outside a start. The ready hook runs after
  every module started and spawns the loops that read the state of other modules. `ctx` is the module's `Context`: `ctx.spawn` for background work,
  `ctx.contributions::<T>()` for the typed bag, `ctx.require::<dyn Trait>()` for services,
  `ctx.config::<T>()` for the module's own `ConfigSection`. The public context carries no
  database handle; a system module that needs one outside a call, the `audit` worker being the
  first, reads it through the hidden `ContextExt::db()` of `keel_sdk::system`, and one that keeps
  files, the task output and the uploads, reads the data directory through `ContextExt::data_dir()`
  next to it.
- Services, `r.provide::<dyn Trait>(Arc::new(...))`, consumed elsewhere with
  `call.require::<dyn Trait>()`. Which module provides an implementation is decided by the
  enabled set: `hosting-web` declares `DnsProvider`, and the panel bundle's bridge loads
  `dns-local` or `dns-peer` ([07-ecosystem.md](07-ecosystem.md)).
- Contributions, `r.contribute(T)`, into extension points that modules themselves declare in
  their `pub mod api` and read back with `ctx.contributions::<T>()`. The kernel knows nothing
  about any of them; it only provides the typed bag.
- Derived registrations, the hidden `r.derive::<T>(hook)`, for a module whose functions follow
  from what other modules contribute: a module's `init` runs before the contributions of the
  modules after it are known and functions are fixed at the freeze, so after every `init` the
  loader hands the hook the contributions of type `T` of every module, as `init` left them, and the
  hook registers into its own module's registrar, where the prefix and duplicate checks apply;
  contributions another hook adds are not visible, a module takes one hook, and a failing hook
  fails the start naming its module. `svc` derives its functions, its catalogue and its
  `serviceKinds` that way ([07-ecosystem.md](07-ecosystem.md)).
- `r.invoker(Arc<dyn Invoker>)` is reserved in the kernel from M0 for running a function elsewhere
  than in this process. The cluster does not use it: every function runs in the kernel, and the node
  is chosen per host operation from the data of the call ([06-host.md](06-host.md)). The kernel has
  one invoker slot; a composition with two providers fails at freeze, and without one the dispatcher
  runs every function locally.

### Contribution points

| Type | What is contributed | Consumed by |
|------|---------------------|-------------|
| `SettingDef` | A product setting: key, JSON Schema, default, level; listed with its schema by `settings.list`, from which the shell renders the settings form | `settings` |
| `CronJob` | A periodic job: id, schedule, handler | `cron` |
| `DashboardWidget` | A widget for the `dashboard` block of `GET /api/v1/boot`: `stat`, `list`, `props` or `chart` over a function, with an optional title key, an optional screen its link opens, an optional `headerless` that hides the column header of a `list`, fixed equality filters for a `list` and `series` for a `chart` over `StatCollector` keys, an `order` (default 0, a stable sort by it comes before the layout the user saved), `aside` for the right column of the page, `stacked` for a `props` card that puts each label above its value, and for a `list` `columns` (names of columns of the list function in the order shown) and `row_action` (the one row action the card shows as a button); the freeze checks the function, the screen, the filter keys, the series keys, the column names and the row action | the shell ([08-frontend.md](08-frontend.md)) |
| `DashboardShortcut` | A tile of the home screen: the screen (a function or a view), the label key and a phoenix icon, and an `order` (default 0, a stable sort); shown to a principal who may open the screen, and the freeze refuses an unknown screen, a duplicate or an unknown icon | the shell ([08-frontend.md](08-frontend.md)) |
| `ComponentDef` | A part of a product a person can turn off: an id, a title key, an icon, an order, what it needs, the names it covers, the services it stops and the programs it runs on ([Components](#components)) | the kernel |
| `ProblemSource` | A source of problems for the problem registry | `notify` |
| `MailTemplate` | A minijinja template for outgoing mail; the type lives in `keel-sdk` since M5 and `notify::api` re-exports it, so `auth` contributes the templates of its letters without depending on `notify` | `notify` |
| `ConfigTemplate` | A configuration file template with its validate command, overridable in `/etc/keel/templates/`; ids are unique across the loaded set | `keel-host` ([06-host.md](06-host.md)) |
| `AgentOp` | A typed host-agent operation: argument and result schemas, handler, policy class | `keel-host` ([06-host.md](06-host.md)) |
| `AgentLeaving` | What removes, on the server, the things a product keeps of an account outside its home; the agent calls it when the account is deleted and before one of that name is made | `keel-host` ([06-host.md](06-host.md#leaving-accounts)) |
| `BackupSource` | The module's own data in a backup archive | `backup` |
| `HeldCopies` | Copies a module holds on this server: a name, the directory, read from the context at the start, and `count(db)` answering `Held { copies, bytes, last_at }` for the row of this server in the list of storages | `backup` |
| `ConfigSection` | The module's own section of `config.yaml`, validated against the type's schema and typed at freeze, `T::default()` when absent | configuration loading ([09-operations.md](09-operations.md)) |
| `PermissionSource` | The stored grants of a principal, `grants(principal, db)` answering key → held; the transports overlay the answer on `Principal.grants` once per request and the guards read a stored grant over the registered default ([03-access.md](03-access.md)) | `auth` |
| `ManifestSource` | `patch(host, db)` answering the `ManifestPatch { name?, logo?, hue?, chroma? }` of the effective brand for a request host, every member optional: white-label branding by hostname, applied to `/boot.brand`, `/brand/logo.svg` and `/brand/mark.svg` and never to the socket's boot | `settings` |
| `ServiceKindDef` | A service type for billing, `ServiceKindDef::new(kind)` over a `ServiceKind` of `keel_sdk::svc` with its `KIND`, `TITLE`, `SCHEMA_VERSION` and its `Params`, `State` and `Account` schemas | `svc` ([07-ecosystem.md](07-ecosystem.md)) |
| `LimitDef` | An account limit: key, unit, default, level, whether `unlimited` is allowed | `keel_limit` and `call.check_limit` ([03-access.md](03-access.md)) |
| `LimitUsage` | What one account uses of a limit: the key of a `LimitDef` of the same module and a source that counts it, `LimitUsage::counting(key, |account, db| ...)`; a module contributes it with the counting query its own enforcement runs, so the two never disagree, and a usage whose limit the module does not declare is refused at registration like a duplicate | the edit form of `hosting-users`, "In use" |
| `AccountLifecycle` | `on_suspend`, `on_resume`, `on_delete`, `on_rename` handlers | `keel.account.*` ([03-access.md](03-access.md)) |
| `PrincipalLifecycle` | One `on_delete` handler, called once with the ids of all the logins of a call, ascending and without repeats, inside the transaction that deletes them: it removes the module's rows of the logins or refuses the whole call with an error | `keel.principal.delete` ([03-access.md](03-access.md)) |
| `StatCollector` | A metric: key, unit (`count`, `bytes`, `seconds` or `percent`), an interval of whole minutes and the collector; `new` samples one installation-wide value, `per_account` a value per account id and `per_subject` a value per named subject of an installation-wide key, such as a service | `stats` |
| `NodeProduct` | The id of a product that has work to do on another server, `NodeProduct::new("<id>")`, said by the product itself; only such a product is installed on a node, and an id contributed twice fails the start | `cluster` ([13-cluster.md](13-cluster.md)) |
| `NodeHold` | What a product keeps on a node that is to leave, `NodeHold::new(id, \|db, node\| ...)` answering `NodeHeld { key, count, blocks }` for each kind of thing; an error counts as a thing that blocks | `cluster` |
| `NodeCheck` | Why a node is not fit after its agent was updated, `NodeCheck::new(id, \|node\| ...)` answering the key of the reason or none; nothing asks it yet | `cluster` |
| `InstanceInfoSource` | Extra `features` and `serviceKinds` of `GET /api/v1/instance`, which the kernel unions, sorts and serves without knowing what they mean: `peers` contributes the feature `peers`, `svc` the feature `svc` and the name of every kind | the instance endpoint ([07-ecosystem.md](07-ecosystem.md)) |

`LimitDef`, `LimitUsage`, `AccountLifecycle`, `PrincipalLifecycle`, `SettingDef`, `ConfigSection`, `StatCollector`, `MailTemplate`,
`NodeProduct`, `NodeHold` and `NodeCheck` are part of what the SDK gives every module: a product
module contributes a setting or claims a section of `config.yaml` without naming `settings` in
`requires`, as the `dns` example at the end of this document does, and the resolution of a setting is
the public trait `SettingsSource` behind `call.setting::<T>(key)`. In the same way a product says that
it works on other servers without naming `cluster`, so it also loads in a binary without that module,
where nobody reads the contribution. The other points are declared by modules in their `pub mod api`.
The last column names where each contribution is consumed.

### Components

A component is a set of name prefixes a person turns off and on while the installation runs, such as
the web server of the panel. A module contributes it:

```rust
r.contribute(
    ComponentDef::new("hosting.site", "hosting.site.component.title")
        .icon("globe")
        .order(10)
        .covers(["hosting.certificate", "dns_peer", "dns_local"])
        .facts(|call| async move {
            Ok(ComponentFacts::new()
                .package("nginx", version(&call).await?)
                .holds("hosting.site.component.sites", count(&call).await?))
        }),
);
```

- The id is a prefix the component covers itself, `covers` adds more. A name belongs to the component
  with the longest prefix that matches it by whole segments: `dns` covers `dns.record.list` and not
  `dnsx.list`, and `hosting.file` covers `hosting.file-manager` only when it is listed.
- A component is off when a person turned it off or when one of its `needs` is off, at any depth.
  Only the first is stored ([04-storage.md](04-storage.md)), so turning the needed one on again
  brings the rest back except what was turned off by hand. A component does not turn on while one it
  needs stays off.
- `facts` gathers what the page of components shows: the packages it runs on with their versions and
  how much of what it holds. It gets a reading call without `invoke`, so it asks the database and the
  services and not other functions. A package the server cannot tell about is logged and left out,
  and the counts stay. `affects(key, count)` counts something only the dialog of Turn off tells, such
  as the certificates that are no longer renewed. [08-frontend.md](08-frontend.md) lists the keys that
  word a count.
- The guard of a component is described in [02-functions.md](02-functions.md): people and their
  tokens no longer see or call its functions, while its data, its cron jobs, its tasks and the calls
  of other modules go on. A module asks `call.require::<dyn Components>()?.shown(key)` to leave
  something out of its own answer. `owner_of(service)` answers the component a service belongs to, the
  one whose `services` cover its name (below), with its title key and whether its services are meant
  to be stopped: off in the mode `stopped`, by itself or through a need. A hidden component stops
  nothing. It also answers what has to be turned on for the component to run: itself
  and every component it needs, at any depth, that is not on, hidden ones included, the needed first.
  The service of a program that is turned off alone (below) is stopped as well: the id of the program
  comes last in that list, and while the component itself is not stopped the title is the name of the
  program.
- `recorded_off(db, id)` asks the record itself, in the transaction of the caller, whether a
  component or a program was turned off in the mode `stopped` by a person. The others answer from
  memory, which changes only after the commit, so a module that must not let a row in after such a
  press asks this one, after it has taken the lock that the `check` of the press takes. It says
  nothing about a need or, for a program, about its component. A record that cannot be read and an id
  nobody declares are errors, not "no".
- `paused(key)` of the same service is true while the component of the key is off and false while it
  is only hidden. The scheduler runs the job either way and the job asks, by its own name. The renewal
  of certificates orders nothing while it is paused, and an order that was already queued fails with
  `hosting.certificate.error.paused` and leaves the installed pair alone. When the web server is back,
  `hosting-web` runs the renewal at once, and that orders what came due and what failed that way. The
  hourly job of backups moves a rule and a schedule that came due to their next run, takes no backup
  and neither sends nor removes copies, so
  nothing piles up for the moment the component is on again; a backup that was already queued ends.
- `switch(keeps, services)` names the services that stop when the component is turned off and the
  sentence of the dialog that says what is kept. `pause(keeps)` is for a component that has no service
  of its own and still has work to pause, such as the backups of sites. A component with neither only
  hides its sections. `services` is a `ComponentServices`: `names` lists the declared services in the
  order they stop, `look` and `bring` answer the ones found on the server at that moment, `label` is
  the name people read, `declared` answers under which of the declared names a found one belongs and
  `covers` says whether there is one. `bring` gets the declared names it may touch and leaves every
  other service alone, whatever state it is in. The kernel knows nothing about
  a host. The implementation for units of the operating system is
  `keel_host::api::component_services`:

  ```rust
  .switch(
      "hosting.site.component.keeps",
      component_services(
          "panel",
          [
              ServiceUnit::new("nginx"),
              ServiceUnit::new("php*-fpm").label("PHP *"),
          ],
      ),
  )
  ```

  A `*` stands for a version of digits and dots, as in the policy of the agent, and takes every
  installed unit that matches, by the same rule in `look`, `bring` and `declared`, so `php8.4-fpm` belongs to
  the component and `php8.4-fpm-exporter` does not. People read `php8.4-fpm` as "PHP 8.4" in the
  dialog, in the list and in an error; the record, the audit trail and the log of the task keep its own
  name. The implementation goes through `host.service.stop` and `host.service.start` with `boot`
  ([06-host.md](06-host.md)), the operations of the Services screen, skips a service that is not
  installed, leaves alone one that is already where it should be, starts in the reverse order, goes on
  after a failure and answers what each service does afterwards.
- `installs(programs)` names the programs of the catalogue of the host agent the component cannot
  work without: `bind` for DNS, `vsftpd` for the FTP server and `mail`, which is Postfix with
  Dovecot, for the mail server, and `web`, which is nginx with PHP, for the web server. While one of
  them is missing, Turn on installs it first (see below).
  A component that names none is turned on as before.
- `restarts_if(check)` is for a component whose installation gives the panel a right that
  `keel.service` has only after a restart. When its programs were installed and it is on, `check`
  runs in the process of the panel, and `true` queues `keel.restart` in the same transaction, as the
  installation of a product does. The window of Turn on runs `check` too and then says that the panel
  restarts at the end. The web server asks whether it may write `/var/lib/keel-panel-transfer`: no
  before the drop-in of `keel panel setup web` is in effect, yes afterwards.
- `programs(programs)` names the programs the list of components shows in rows of their own under
  the component. `programs` is a `ComponentPrograms`: `list` answers a `ProgramNow` for each, with an
  id, a title, a `ProgramState` (`Running`, `Stopped`, `Installed`, `Partial`, `Absent` or
  `Unknown`), a version, an optional `note` shown beside the version, an optional `ProgramOpen` (the
  state it is for, the label and the screen of the link of its row), an optional `count` for that
  label and an optional `ProgramTarget`, the function that removes the program and the `id` it is
  called with. `ids`, `opens` and `removals` answer every program, link and removal it may give, so
  that the kernel knows them when the registry is frozen. The implementation for the software
  catalogue of the host agent is `keel_host::api::component_programs`. Databases, the one part of the
  bundles with installations and removals, says for MariaDB and PostgreSQL:

  ```rust
  .programs(
      component_programs("panel", ["mariadb", "postgresql"])
          .open(
              "mariadb",
              ProgramState::Absent,
              "hosting.database.component.install",
              "hosting.database.mariadb.install",
          )
          .open(
              "mariadb",
              ProgramState::Partial,
              "hosting.database.component.install",
              "hosting.database.mariadb.install",
          )
          .remove_previewed(
              "mariadb",
              "hosting.database.mariadb.remove",
              "hosting.database.mariadb.removal.text",
              "hosting.database.mariadb.removal",
              |_| async { Ok(None) },
          )
          .open(
              "postgresql",
              ProgramState::Absent,
              "hosting.database.component.install",
              "hosting.database.postgresql.install",
          )
          .open(
              "postgresql",
              ProgramState::Partial,
              "hosting.database.component.install",
              "hosting.database.postgresql.install",
          )
          .remove(
              "postgresql",
              "hosting.database.postgresql.remove",
              "hosting.database.server.confirm.remove",
              |db| async move { local_postgres(&db).await },
          ),
  )
  ```

  The last argument of `remove` answers the `id` for the call, or `None` when there is nothing to
  remove; it is asked only for a program that is `Running`, `Stopped` or `Installed`, and a failure
  is logged and leaves the row without a removal. The confirm key is the text of the dialog that
  `keel.component.removal` answers.
  `count_modules("php")` hands the number of installed modules of the program to the label of its
  link: the key itself with `{count}`, `<key>_one` for one and `<key>_zero` for none.

  At the freeze the kernel adds to the list the actions Install (the screen of a link for `Absent`),
  Modules (the screen of any other link) and Remove (the function). A screen that opens for `Absent`
  is Install for `Partial` as well when a link names it for that state, so an installation that broke
  off is carried on where it was begun. A row gives its link and its removal only while its component
  is on.

  Several programs may offer Install and Remove. Every screen and every removal function gets an
  action of its own, taken in the order of their names: `install`, `install_2` and so on, `remove`,
  `remove_2` and so on. The numbered ones carry the label `keel.component.action.install` or
  `keel.component.action.remove` ([08-frontend.md](08-frontend.md)). A row shows the Install whose
  screen is its `openScreen` and the Remove whose function is its `removeWith`. Modules stays one, so
  a second screen for it fails the freeze.

  `ProgramRemoval.preview` names a `get` function that answers the `ConfirmPreview` of the removal,
  set by `remove_previewed` of `component_programs`; it is called with the `id` of the removal.
  Without it the dialog is `keel.component.removal` with the text of the confirm key. That function
  is told the `id` alone and cannot tell two programs apart, so a second removal without a preview of
  its own fails the freeze, as does one function declared with two previews or a preview that is not
  a `get` function. A removal whose function or preview is not registered is left out.

  Databases wraps that source for both programs. A server of this host that the agent finds and the
  panel has no row of, or whose row is leaving, is shown as `Partial`, and every `Partial` one gets both
  Install and Remove. The `id` of the removal is the row (`local` for MariaDB), or the id of the program
  when there is none, which is why the last argument for MariaDB may answer `None`. While a task of the
  panel installs a server, up to its registration, or removes it, its row is `Unknown` with the note
  "being installed" or "being removed" and offers neither: between two steps of the agent a server that
  is only half registered would look like a broken one.

  One list of components asks the agent once for all the parts, `host.software.list` with
  `host.software.progress` for a job that is not finished, and `host.service.status`, and waits 3 s. A
  program the running job installs or removes as a whole is `Unknown` with the same notes. A program
  whose package is there takes `Running` or `Stopped` from its services and is `Installed` without
  one. One the agent calls `foreign` is `Unknown`, so neither its link nor its removal is offered, and its note says why the panel leaves it
  alone. An agent that does not answer or does not know the operation leaves `Unknown`: the row stays,
  without a state. A link to a screen, or a removal by a function, that no loaded module registers is
  left out, with a warning at start. The words under "Covers" are the module's, under `<component id>.component.program.<program id>`.
- `program_switch(switch)` lets a person turn off one program of a component and leave the rest of it
  on. Databases declares two, for MariaDB and for the PostgreSQL of the clients. A `ProgramSwitch`
  holds the id of the program, its name as people read it, the declared services that stop with it, the `keeps` key of its dialog and `check`, which
  gets the database and either refuses with an error or answers `ComponentFacts`, whose `<key>_lost`
  texts the dialog lists:

  ```rust
  .program_switch(ProgramSwitch::new(
      "mariadb",
      "MariaDB",
      ["mariadb"],
      "hosting.database.engine.mariadb.keeps",
      |db| async move { nothing_lives_there(&db).await },
  ))
  ```

  Its id is the id of its row, `<component id>:<program id>`, and it goes through the same record,
  the same functions and the same task as a component:

  - `check` runs for the dialog and again in the transaction of the press, after the `keelinst` lock
    and before the record is written, so a refusal writes nothing. It takes a lock on a row only when
    `db.is_transaction()`. A program that is not installed, or only partly, is refused with
    `keel.component.error.program_absent` and one whose state is not known with
    `keel.error.unavailable`, both before the transaction, since that needs the agent. The row of a
    program whose state is not known offers neither Turn on nor Turn off, turned off or not.
  - A program has no hidden mode: `hide: true` is `keel.component.error.program_hide`. Turned off
    together with its component, it is left out, and only the component gets a record. Turned on
    together with it, both records go and one task brings the services. A program does not turn on
    while its component is off or hidden.
  - Turning the component on touches every service except those of programs that are turned off alone,
    turning it off touches all of them, and a program touches its own. So Turn on of the component does
    not raise such a program, and Turn off of one program does not start a neighbour that root has
    stopped. The row of the component does not count these services as a difference either.
  - The sections stay in the menu, `shown` and `paused` do not change, and the dialog has no
    checkbox and no line about sections.
- Off has two modes. `stopped` hides the sections, stops the services and keeps them from starting
  with the server; `hidden` only hides the sections. `keel.component.off` stops a component that has a
  `switch` or a `pause` and hides one that has neither or that is called with `hide: true`, which the
  dialog of a component that stops something offers as a checkbox that starts unticked. A component that is off
  only through a need takes the mode of the need, so one that needs a hidden component is hidden with
  it and its services run on; a choice of its own comes before that. An off without `hide` over a
  hidden component stops it. An off with `hide: true` over a component that is stopped, by its own
  record or through a need, changes nothing: it stays stopped and its background work stays paused.
  The dialog does not offer the checkbox when a chosen component is already off and its services did
  not stop, so the press stops them again.
- The call changes the record and queues the internal task `keel.component.settle` in the same
  transaction, since a transaction never waits for the agent. The names it records are asked for
  before that transaction, in a `before` hook with 3 s for each component, and kept in memory; without
  an answer they are the last ones found or the declared ones. The task takes the one lock of this
  work, reads the record again and brings the services of the components it names to what the record
  says, so of several quick presses the last one wins whatever order their tasks run in. The services
  of a hidden component are left alone, except by a task that Turn on queued (`raise: true`): when the
  component was hidden before that task ran, it still starts what an earlier Turn off had stopped,
  unless a later Turn off stopped it again. The task is resumable, so a restart in between runs it
  again. Its principal is the caller with a scope of that one function, because a token limited to
  `keel.component.off` does not name it. A composition without `tasks` runs the same function after
  the commit of the call and logs its failure.
- Turn on of a component with `installs` asks `ProgramSetup::presence` for its programs first. When
  all are `installed` and no earlier attempt is broken, or when nobody answers within 3 s and none
  is broken, the press is the one described above. When one is `absent` or `partial`, or the last
  attempt did not end well, it changes no component: it queues `keel.component.setup`, a resumable
  internal task, records it in `keel_kv` under `product_setup` as `component:<id>` for each chosen
  component that has `installs`, with the ids of the press in `pressed`, and answers `{ ids,
  changed: false, task: { id } }`. A component whose need is off is refused before that. A second
  press on the same components answers the same task; a press on an installing one together with
  others, and Turn off of any component of that press or of one an installing component needs, are
  `keel.product.error.installing` until it ends. A chosen component without `installs` bears no
  trace of a failure.
- `keel.component.setup` has the class `product`, so it waits for the installation of a product and
  never holds back `keel.component.settle`. It goes the way of `keel.product.setup` ([Programs a
  product needs](#programs-a-product-needs)): every program is previewed and every refusal is given
  before anything is changed, the missing ones are installed and followed one after another, and one
  transaction then clears the attempts and turns the components on, after which
  `keel.component.settle` starts the services. The recipe of the agent leaves the configuration of
  somebody else alone and says why ([06-host.md](06-host.md)). A failure leaves the components off
  with the reason in the record; the next press goes through the same steps. A Turn off of a
  component whose attempt failed forgets the attempt.
- The row of such a component has `installs: true` while its programs are missing or its attempt is
  broken. Its state is `installing` with the step in `stateText`, `failed` when the last attempt
  failed and the component is off, or `unfinished` when it is on and its programs are missing or the
  attempt failed. What its services do, such as "Off, vsftpd is still running", is said in place of
  the last two. `taskId` leads to the task, and the reason stands above the list. Turn on of such a
  row opens a window from `keel.component.on_preview`, which names what is installed with its size,
  or says why the server refuses. A component whose programs have every package and only wait to be
  prepared is not named there. Without the window, from the API or from the Services screen, the
  same call installs too.
- A service that does not follow fails the task with `keel.component.error.not_stopped` or
  `not_started`, the reason of each service being in its log. The record keeps the choice, the list
  says "Off, vsftpd is still running" or "On, vsftpd is stopped" from what the services answer at
  that moment, and the same press tries again. A difference only in the start with the server reads
  "Off, vsftpd starts again with the server" or "On, vsftpd does not start with the server", and
  services that do not answer within 3 s read "Off, the state of vsftpd is unknown", by the names
  found last or, when there were none, the declared ones. Between the
  press and the end of its task the list says "Stopping vsftpd" or "Starting vsftpd": a mark in the
  memory of the process, set when the press commits, removed when its task ends and ignored after
  15 s when the task has not started. When the task ends it emits
  `keel.component.settled` with `{ ids, stopped, started }`. Nothing watches a service afterwards:
  one that root starts by hand runs on.
- `may_carry_panel()` marks a component whose service may stand in front of the panel itself, as nginx
  does when somebody proxies the panel through it. While an entry of `trusted_proxies` in the
  configuration is a loopback (`::1` or anything inside `127.0.0.0/8`) or the exact address of this
  server, alone, as a `/32` or as a `/128`, stopping such a component is refused with
  `keel.component.error.carries_panel` by the call, and hiding it is not. The dialog then says why it
  cannot be stopped and offers hiding alone: its `option` is `always`, so the call goes with
  `hide: true`. When the component is hidden already the dialog answers the refusal too. A wider
  network says nothing about where the proxy runs, so `10.0.0.0/8` refuses nothing even when this
  server is in it. The addresses are read from the kernel of the operating system at that moment,
  without the agent and only when an entry is a single address; when they cannot be read, the component
  is not stopped.
- `x-keel.component` on a property and `Column::component(key)` name the component a field or a
  column of another module belongs to; a key no loaded component covers is always shown.
- The state changes between the commit of the call and its reply, so the metadata version of that
  reply is already the new one ([10-contracts.md](10-contracts.md)) and open tabs read their menu
  again. If the request is cancelled while the commit is on its way, the memory may stay behind the
  database until the next change or a restart.

Databases, Mail server and DNS stop their services as well, and each keeps its own work in step with
that:

- `hosting.database` stops `mariadb` and a cluster `postgresql@*-clients` when the server has one. The
  PostgreSQL of the panel is not in the list and never stops. While the component is paused the hourly
  job asks no remote server, except one that still owes a lock or an unlock, and does one thing on each
  of the local ones: it sends the locks to the logins that are `behind` or in `error` and ends at the
  first call that server does not answer. The record alone does not prove that a server rests: it may
  not have stopped yet or not at all, or root started it. So a suspension tries the lock at once as
  well; a failure of any kind leaves the login owed, not in `error`, and is written to the log only. An
  unlock is not sent and stays owed. When the component is turned on, `bring` sends what is owed,
  locks first, to each server whose own unit runs, and to both when the state of the services could
  not be read after the start; what fails there goes with the hourly job. Sizes are measured by that
  job. Deleting an account that has databases or logins on this server, taken over ones too, is
  refused with `hosting.database.error.account_turned_off` before any module starts to erase it; only
  rows the server never made (`on_host = false`) do not count. The backup of the panel is taken
  without the dumps of this server and names what it left out
  ([09-operations.md](09-operations.md#backup-and-restore)).
- `hosting.database:mariadb` stops `mariadb` alone. Turned off as a whole, Databases hides every
  database and so may keep rows on a server that rests; turned off alone, MariaDB leaves the section on
  the screen, and dead databases would stand among living ones. So the `check` refuses with
  `hosting.database.engine.mariadb.in_use` and both numbers while a row of a database or of a database
  user has the server `local`, and nothing else has to handle a row whose engine rests: suspension,
  limits, backups of sites and the deletion of accounts ask the component alone. Databases the panel does
  not know are only named in the dialog. The press takes `FOR UPDATE` on the row of `local` and counts
  after it; a new database, a new database user and an edit of one take `FOR SHARE` on the row of their
  server and ask `recorded_off` after it, so of the two the second sees the first. The order is the lock
  of the record first and the row second, so a transaction that holds the row takes no lock of the record.
  The kernel looks at the state of the program before the press and not inside its transaction, so the
  `check` also refuses a row that is leaving, with `hosting.database.mariadb.error.leaving`, and a
  missing one, with `hosting.database.error.engine_absent`. Otherwise a press during a removal would
  leave "off" recorded for a program that is gone, and the next installation would begin turned off.
  While MariaDB is off the row stays and is passed over: it is not in the list of servers, in their
  options, in their number, in the databases outside the panel nor in the problems, and the hourly job
  measures nothing there and only sends again the locks and unlocks that are still owed. A call that names `local`, or no server, gets
  `hosting.database.error.engine_off` at `server`, never another server. An earlier version ignores the
  record and may start the service and put databases and their users there, which is how a lock can be
  owed on a server that is off. The version after it finds the record again
  and shows "Off, mariadb is still running": it stops nothing by itself, since only the task of the
  program does that, and Turn off then goes by the same `check`.
- `hosting.database:postgresql` stops the cluster `postgresql@*-clients` alone, by the same rules. Its
  server is the one row with `cluster` set: a PostgreSQL added by its address is another server and stays
  as it is, and the cluster of the panel is in no list of services. The `check` refuses with
  `hosting.database.engine.postgresql.in_use` and both numbers while a row of a database or of a database
  user has that server, and refuses a row that is leaving, with
  `hosting.database.postgresql.error.leaving`, and a missing one, with `.error.absent`. While it is off the
  row is passed over as that of MariaDB is, taking over its databases is refused with
  `hosting.database.error.engine_off`, and the hourly job asks it nothing and sets no new password for the
  login of the panel. A check asked for by its id is refused with `hosting.database.error.engine_off`,
  before the server is asked and again under the lock of its row, so it writes no state there.
- `hosting.backup` asks `paused("hosting.database")`: a schedule that came due moves on and takes no
  backup when the user of the site has databases on this server, since an archive without them would
  push a whole one out. The other sites are backed up. A backup by hand and a restore of such a site
  are refused with `hosting.backup.error.databases_off`.
- `hosting.mail` stops `postfix` and then `dovecot`. Suspending, resuming and deleting go on in the
  maps and the passwd-file, and the services start with what was written. The dialog says that mail sites
  send through `sendmail` waits in the queue while port 25 refuses them, and that the mail of the panel
  stops too when an enabled `email` channel leads to an address of this server.
- `dns` stops `named`. While it is paused the server asks no other server for zones: `dns.primary.sync`
  ends at once, the standing question is not asked and a restored backup adopts no links. The answer to
  other servers, `dns.secondary.pull`, goes on. Zone files are written and checked without a reload.
  When `named` runs again, `bring` starts `dns.primary.sync`. The dialog says that secondary servers
  cannot update their zones and that zones of the same BIND outside the panel stop too. It warns when
  `/etc/resolv.conf`, read as the user of the panel, names `127.0.0.1` or `::1` or names no server,
  because then the server resolves names through this BIND.

The freeze refuses an id declared twice, prefixes of two components that overlap, a component that
covers no registered function or view, a prefix of a module outside the product bundles, so the
platform cannot be turned off, a need no module declares, a cycle of needs, an icon outside the set
and a title key, a `keeps` key or the label key of a program link without `en`. It also refuses a
program switch in a component without services or with `may_carry_panel`, one for a program that is not
in `ids` of the `programs` of the component or that has a switch already, and one that names no
service, a service the component does not declare or a service of another switch. A prefix of a module
that is not loaded is allowed, because of the two sides of a bridge only one exists.

## Isolation rules

- A module depends on `keel-sdk` and, optionally, on the `api` modules of the crates named in
  its `requires`. Importing anything else is an error reported by `keel-dev check`. The host
  executor is not part of the SDK: `HostExecutor` lives in `keel_host::api`, so a module that
  manages the host names `host` in `requires` ([06-host.md](06-host.md)). In the same way
  `DbClient` lives in `keel_dbclient::api`, and a module that manages remote database servers
  names `dbclient` ([The database client](#the-database-client)).
- The crates the SDK surface is expressed in — `serde`, `serde_json`, `schemars`, `sea-orm`,
  `async-trait` and the migrator — are re-exported by `keel-sdk` under their own names, so one
  version of each is shared by the kernel and every module. Their derives are pointed at the
  re-exports: `#[serde(crate = "keel_sdk::serde")]` and
  `#[schemars(crate = "keel_sdk::schemars")]` on the struct, `use keel_sdk::sea_orm;` in the
  module that defines an entity ([02-functions.md](02-functions.md)). The crate
  `keel-sdk-probe` is such a module, kept in the workspace with `keel-sdk` as its only
  dependency so that CI proves the rule on every build.
- Every table, function, permission key, setting and i18n key of a module carries the module id
  as its prefix, literally or with its underscores read as dots.
- A module crate of a product may depend on the `api` module of another module crate of the same
  bundle it names in `requires`, which is how `dns-records` reaches `dns-zones`, and reaches
  `keel-client`, a library of L4 like `keel-host`, through the facade's `keel::client`, which is how
  `dns-peer` reaches a neighbouring installation; `hack/check-deps.sh` admits the first and refuses
  a direct dependency on `keel-client`.
- Foreign keys between modules exist only inside a declared `requires` relation and towards
  `keel_account` and `keel_principal`. Another module's data is read through `call.invoke` or a
  service, never through SQL ([04-storage.md](04-storage.md)).
- A module does not open transactions: the kernel opens the write transaction in `Call`, and a
  nested `call.invoke` reuses it ([02-functions.md](02-functions.md)).
- Operations on the OS and on peers run only in `after_commit` or as a task, and a call to a peer
  may also run in a `before` hook; a transaction never waits for the agent or the network.

## The SDK

`keel-sdk` is layer L2 together with `keel-testkit`; a hidden `keel_sdk::system` sits beside it. The
SDK is an interface, not an implementation: it knows nothing of axum, the Postgres pool or cookies;
even `ctx.spawn` hands the task to a spawner the kernel implements, so the SDK carries no runtime.
What module code sees is `ModuleDef`, `Registrar`, `Context` and `Call<P>` with `params()`,
`principal()`, `tx()`, `invoke`, `emit`, `emit_about` (the event with an explicit subject,
[07-ecosystem.md](07-ecosystem.md)), `after_commit`, `require::<dyn Trait>()`, `check_limit`,
`extra` (values of patched fields), `setting::<T>(key)`, `config::<T>()`, `tz()`, `task()` (the
`TaskHandle` of a call running as a job, `None` otherwise) and `spawn_self_as_task()` (the call
re-entered as a job, answering its `TaskRef`); `Principal`, `Account` and `Level`; `KeelError` with
an i18n key, an optional field and a source; `ListQuery`, `Page` and `ListSource`, with `fetch_page`
for a module source that narrows its own query and `count_rows` for one that needs only the number of
rows the same search and filters leave, without reading them; `MenuNode`, `MenuSection` and `MenuSwitcher`; `Secret`; `Id`; the `Owned` trait with
`scope_by_account`, `resolve_account`, `LimitDef`, `AccountLifecycle` and `PrincipalLifecycle`; `SettingDef`,
`SettingsSource` and `ConfigSection`; `ProductManifest` with `Brand`, `MenuGroup` and `LevelLabels`; `Download` and `DownloadOutcome` for the handler of a `download` function and
`keel_sdk::multipart` with `FileAttrs` for the file fields of an `upload`; `DashboardWidget`, the
contribution behind `/boot.dashboard`; `Idempotency`, which `.idempotent(Idempotency::Required)` on
the function builder declares ([02-functions.md](02-functions.md)); `keel_sdk::svc` with
`ServiceKind`, `ServiceKindDef`, `ServiceAccount` and the helpers `peak` and `login`
([07-ecosystem.md](07-ecosystem.md)); `InstanceInfoSource`; and the `Clock` service,
`call.require::<dyn Clock>()`, from which the dispatcher, the `keel` module and every module stamp
times, so that a test can freeze it. The crates the surface is expressed in, `chrono` and
`chrono-tz` among them, are re-exported under their own names. The function builder is specified in
[02-functions.md](02-functions.md), the account helpers in [03-access.md](03-access.md), `Secret`
and `Id` in [04-storage.md](04-storage.md).

## keel-system

System modules live in one crate, `keel-system`, with a cargo feature per module. The crate
depends only on `keel-sdk`, on `keel-words`, which brings its dictionaries, and on libraries:
`keel-storage` and `keel-age` for the module `backup`, `keel-link`, which knows nothing of Keel, for
`cluster`; `hack/check-deps.sh` verifies it. The kernel imports neither `keel-system` nor
`keel-host`, which CI verifies on the cargo dependency graph. Layer L3 explicitly excludes
operations on the OS: `update` talks to the root unit, not to `keel-host`.

CI runs a matrix over the crate: every module built alone, and the crate built without each
module in turn, plus the test that a composition of the bare kernel starts and answers on the
control socket. This is what keeps every system module replaceable by product composition, for
example SSO in place of `auth`, or a different `notify` for billing.

### Hidden hooks

Hooks needed only by system modules — `Authenticator` with `Client`, `Authenticated` and
`SessionChange`, `OnBehalf`, `PeerReach`, `PeerLinks` with `PeerLink`, `PrincipalSource`,
`AccountSource`, `LimitSource`, `SecretCipher`, `SecondFactorSource`,
`PreferenceSource`, `LanguageSource`, `Texts`, `PermissionSource` with `PermissionCatalogue`,
`ManifestSource` with `ManifestPatch`, `ContextExt`, `AuditSink` with `AuditEvent`, `TaskRunner`
with `TaskSpec` and `TaskSink`, `Caller` with `CallerOptions`, `LiveEvents` with `Frame`,
`AdvisoryLock` with `LockGuard`, `ProblemCounter`, `OutboxSubscriber`, `EventRelay`, `Endpoint`
with `EndpointRequest`, `ModuleSource` with `DataModule`, `Discovery`, `Landscape` and
`Extensions`, `PluginLauncher` with `PluginProcess`, the function `peer_sees`, the registrar's
`derive`, and later
`TransportRegistry` and `StorageSnapshot` — live in `keel_sdk::system`,
marked `#[doc(hidden)]` and exempt from semver until 1.0. They are the seams behind which
authentication, the transports, backup and the outbox consumers plug in; a product module has no
reason to touch them. The public `keel-sdk` is frozen at 1.0 (M7); until then only
`keel_sdk::system` is exempt from semver.

The authentication seam is a chain, not a single service: a module registers its authenticator
through the contribution bag, `r.contribute(Arc<dyn Authenticator>)`, so that several modules
answer for their own token prefixes, and the transport asks them in module order with the
`Credential` and the `Client` of the request. `Ok(None)` means "not my credential" and the next
one is asked; `Ok(Some(Authenticated { principal, session, token }))` ends the chain, `session`
being the `id_hash` of the session row for a cookie and `None` for a token, and `token` the hash a
module keeps the bearer token of the call under (`token_hash` of an API token,
`inbound_token_hash` of a peer token), `None` for a session cookie; `Err` ends it with that error;
a credential none recognises answers `401 unauthenticated`. `auth` answers for `ks_` and `kat_`,
`peers` for `kpt_`. `Client { ip, user_agent, session, token, arrival }` is what the transport learned
about the request, read from the call through `CallExt::client()`, `None` on the socket. `arrival`
is where the connection itself came from, for a module that has to know it to the port:
`Arrival { peer, forwarded }`, `peer` being the address and port of the other side of the TCP
connection and `forwarded` the last entry of `X-Forwarded-For` with the port of the site, which is
there only when `trusted_proxies` names the peer ([09-operations.md](09-operations.md)). No parameter
of a function sets it, and it is `None` where no person stands at the other end: on the socket, in a
task, for an assistant and for a request with `X-Keel-On-Behalf-Of`. Once the
credential is authenticated, the transport hands an `X-Keel-On-Behalf-Of` header as sent to the
`OnBehalf { act_for(caller, header, db) }` contributions, and the first that answers a principal
supplies the principal of the call; a header none accepts answers `403 keel.error.on_behalf`
([07-ecosystem.md](07-ecosystem.md)). A handler records `SessionChange { Set(Secret) |
Keep { token, seconds } | Clear }` through `CallExt::session()`, and the dispatcher carries it to
the transport only for a write that committed or a read that completed, so a call that fails after
recording it answers without `Set-Cookie`; the cookie of `Keep` alone carries an age, its
`seconds`. `PrincipalSource { by_id, by_login, by_external, of_external_id, create }`
is the kernel's lookup over `keel_principal`, answering the stored principal with `via: internal`,
no actor and the full scope, so that `auth` resolves logins and session rows to principals and
`peers` creates the principal of a link and finds a customer by its external identity without SQL
on a kernel table.

The kernel provides its own hidden services under the name of the platform before the requirements
of the modules are checked at freeze, so a module may `r.require` one at `init` and a module
providing one of them is reported as a second provider rather than replacing the kernel:
`PrincipalSource`; `AccountSource { ancestry, by_id, of_external_id, held_by_id }`, the chain from an account up
to the root read from `keel_account.path`, an account by its id, the accounts of an external id
and an account by its id read `FOR KEY SHARE` (a provided method that defaults to `by_id`; the
check of `resolve_account`);
`LimitSource { effective, store }`, the effective limit of an account and the write of its own row
of `keel_limit` the service kinds make, refused for an undeclared key and for `null` where the
definition admits no unlimited; `InstanceInfo`, the handshake the kernel folds at freeze;
`SecretCipher { seal, open }` over the data key the kernel opens from `keel_kv.secret_key`, whose
sealed form is the same JSON text as the wrapped key, so a `TEXT` column holds nothing the key does
not unlock and a composition without a key provides no cipher and refuses a write that carries
an `Idempotency-Key`; `LanguageSource`, the languages the
frozen catalogue serves; `Texts { text }`, the message of a key in a language filled with the
parameters by the rules of the frontend (`{name}` placeholders, a placeholder without a parameter
stays as written, a `keel.` shared key as the fallback), the requested language over `en`, `None`
when neither has the key; a string parameter named `error` or `reason` that is itself a key of the
catalogue is replaced by its text, one level deep; values are not escaped, the text is text;
`Caller { call }`, the dispatcher entered outside a request with an
explicit principal, through which a module runs an internal function of its own or a job's call, so
the outbox and the audit trail see it as any call, in a transaction of its own
(`call.invoke_internal` is for the transaction of the caller); `LiveEvents { publish }`, the in-memory bus of
the frames the event stream carries beside the outbox, `task.progress` and `notification` among
them; `AdvisoryLock { take }`, the session lock on a pinned connection; `OutboxSubscriber { after,
newest, latest }`, the only reader of `keel_outbox` ([04-storage.md](04-storage.md)); and
`EventRelay { relay }`, which enters an event of another installation into `keel_outbox` under its
own id with its `instance_id`, answers a repeat as nothing new and refuses an event of this
installation and an id the outbox holds for another one. `PrincipalSource` also answers
`at_or_above(level)` and `of_account(account)`, the recipient lookups of `notify`. A module provides
the others: `TaskRunner { spawn, enqueue, title, wake, progress, log, checkpoint, cancel, cancel_queued, state }`
from `tasks`, behind which the dispatcher turns a call into a job, `enqueue(db, spec)` inserting the
job through the caller's transaction, `title(db, id, title)` naming it in the same transaction and
`wake(id)` publishing its state and waking the worker once that transaction committed, and `cancel_queued(db, account, except)` cancelling, in the
transaction that deletes an account, its queued jobs but the deleting one ([02-functions.md](02-functions.md)); `PeerReach { reaches, customer, admits,
holds }` and `PeerLinks { offering, listed, link }` from `peers`, through which `auth`, `svc`,
`webhooks`, `dns-peer` and `dns-zones` learn whether a principal reaches through a link, which
customer an external id names for it, whether a link's principal may see a record of an origin,
whether a link still holds a token, which link offers a product with its address and its outbound
token opened, which links there are, and one link by its id, each asked only when
`peers` provides it ([07-ecosystem.md](07-ecosystem.md)); `ProblemCounter { counts }` from `notify`,
from which `GET /api/v1/boot` fills `problems`; `SecondFactorSource { enrolled }` from `auth`, from
which `GET /api/v1/boot` fills `principal.totp`, `false` for a guest, for the owner and while none
is provided; `PreferenceSource { preferences }` from `settings`, from which the HTTP transport
resolves once per request the language it overlays on the principal and the zone it hands to
`Call::tz()`; and `AuditSink { record }` from `audit`, fed the `AuditEvent` of every write call.
`ContextExt::db()` is the pool handle a module reads outside any call, the `audit` worker being its
first consumer.

## Versioning

Compatibility is tracked on three planes:

| Plane | Carrier | Rule |
|-------|---------|------|
| Compile-time | `keel-sdk` semver | The kernel and the SDK release under one version; `ModuleDef.sdk` is checked at boot; `cargo-semver-checks` runs on the facade from the first commit; `keel_sdk::system` is semver-exempt until 1.0. |
| Wire | `PROTOCOL` in `GET /api/v1/instance` and in the plugin manifest | Versions N and N-1 are supported. |
| Data | Descriptor `"keel": 1` and `/api/v1` | A breaking change is `/api/v2` next to `/api/v1`; the major version of `@globalart/keel` equals the descriptor version. |

The storage counterpart of the data plane, additive-only migrations inside a major version, is in
[04-storage.md](04-storage.md).

## Tooling

| Crate | Layer | Purpose |
|-------|-------|---------|
| `keel-testkit` | L2 | Test harness for a module in isolation |
| `keel-dev` | L7 | Developer CLI, `crates/dev`: `types`, `descriptors dump \| diff \| check`, `views share` and `openapi` exist from M2; scaffolding, i18n, lints and docs follow with the milestones that need them |
| `keel-conformance` | L7 | Contract suite against the running `keel` binary with any set of products enabled |
| `keel-client` | L4 | Rust client of the wire contract, for calling a peer and for the conformance suite |

`keel-testkit` boots a module with `Harness::new().module(&M).boot()`; `.product(&MANIFEST)`
boots a bundle with the modules it names. The harness links `keel-kernel` to boot the module in
process, which is why it is the one L2 crate with a kernel dependency. Every test gets a
temporary Postgres database created from a template with `CREATE DATABASE`
(`keel_testkit::TestDatabase`), taken from the server `KEEL_TEST_DATABASE_URL` names or, when
the variable is unset, from the `postgres:16` container `keel-testkit-postgres` the testkit
starts through testcontainers and keeps running for the next test process, printing the URL it
uses once. CI keeps its Postgres service, because `hack/prove-binary.sh`, `hack/conformance.sh`
and `hack/check-test-databases.sh` need a server that outlives one process, proves the container
path by running the testkit's own tests with the variable unset, and
`hack/check-test-databases.sh` asserts that no test database remains. The harness seeds a
fixture account tree and the principals `Who::{Guest, Service, Owner, Admin, Reseller, A1, A2,
Unrelated}`, and offers `call_as(Level::Reseller, "dns.zone.list", json!({}))`, which picks the
fixture of that level (`A1` for `user`), `call(Who, ..)` for a named fixture, a clock frozen at
boot (`harness.clock()`), a data key generated per harness so every composition has the
`SecretCipher`, `Harness::new().section(key, json)` for a section of `config.yaml`, and
`snapshot_descriptors(level, dir)`, one snapshot file per function and level, kernel functions
excluded. For HTTP tests the harness contributes a test `Authenticator` that resolves the header
`X-Keel-Test-Principal` to a fixture principal, a test-only arrangement that coexists with the
authenticators of the composed modules; `harness.socket()` and `TestSocket::at(path)` drive the
control socket with `call`, `call_as` (a frame with `as`), `boot`, `ctl_json` and `ctl_table`;
`harness.stop()` stops the kernel and keeps the database, for a test of what a stop leaves
behind. The two standard tests of the module template
are the helpers `assert_reseller_sees_only_subtree(func_list, &fixture)` and
`assert_user_cannot_edit_foreign_row(func_edit, &fixture)`, where a `Fixture` creates a row in
a given account; a module's permission defaults must list `reseller` for the reseller to hold
the key under the default source ([03-access.md](03-access.md)). `FakeHost` in place of the host
agent and fixture bundles joined by a bridge arrive with the milestones that need them.

`keel-dev` depends on `keel-types` alone, which `hack/check-deps.sh` holds. What exists:
`types --out contracts/schema [--check]` writes the JSON Schema of the wire types, from which
`pnpm generate` derives the TypeScript of `@globalart/keel/meta`; `descriptors dump --url --out
[--as LEVEL=LOGIN:PASSWORD]...` writes the projected contract of a running binary per level to
`contracts/dump/`, `descriptors diff <a> <b>` prints one unified diff per differing file and
`descriptors check --url --dir` diffs the committed directory against the binary and compares every
text the binary answers with the dictionaries; `views share
--dump --frontend` prints the custom-views share per product and for the composition and exits
non-zero above 20 % ([08-frontend.md](08-frontend.md)); `openapi --dump --out [--check]` writes
`contracts/openapi.json` from the admin dump ([10-contracts.md](10-contracts.md)); `i18n extract
--dump --out [--projects] [--project] [--lang]` writes the flat catalogue of the admin dump split
per translation project of `contracts/i18n.json`, `i18n missing --dump [--langs]` derives every
key the descriptors emit by the key table of [08-frontend.md](08-frontend.md) and prints the ones
the dictionaries do not translate, and `hack/words.py` writes the dictionaries from
the translation service ([08-frontend.md](08-frontend.md)). What follows: `new-module` and
`new-product` (a bundle lib crate), `migrate create`, `check` and `docs`. `check` lints prefixes,
foreign keys, imports, `.owned()` /
`.unowned()` on every function with a key, additivity of migrations, `ldd` cleanliness of the
binary, that every module crate under `products/` is named by its bundle, and that the facade
depends on no product crate. `docs` generates the catalogue of functions, permissions, events and
settings from the registry.

`keel-conformance` runs against the started `keel` binary with any set of products enabled: boot,
auth, the list contract, errors, idempotency, webhooks and `svc.*`, plus the check that a field
shown by the descriptor is accepted by the server. It is a black-box client on `keel-client`, typed
with `keel-types`, and nothing else of the workspace, takes `--url`, the admin's credentials, the
login of a user in another account and `--cacert`, a PEM whose certificates it pins, prints one line
per check and exits non-zero on any failure. The skeleton — the health routes, boot as a guest, the
auth cycle with `su`, a token scoped to one function, the list contract and the error shapes —
exists from M1 as the mandatory CI job `hack/conformance.sh`. Since M6 the suite leans on no
function of a product, and `hack/conformance.sh target/debug/keel` runs it against `dns` alone,
`panel` alone and both in turn, each on a database, a `data_dir` and an agent of its own,
`KEEL_CONFORMANCE_COMPOSITIONS` naming other sets; `demo` has no composition of its own any more.
For each composition the script admits webhook deliveries to private addresses, sets
`auth.shell_url` to the installation's own address, since pairing sends it, and raises
`auth.rate.guest_per_minute` to 600, since the logins of the groups and the guest calls of pairing
pass thirty a minute. The groups:

- The generic row is a webhook subscription, which every composition carries and a user may save:
  a probe is a disabled subscription to a sink address under a mask no event matches, and the
  lists, the errors, the webhooks and the event stream run over probes, the export over
  `keel.principal.list`.
- `fields` is the check that a field shown by the descriptor is accepted, at the level of members,
  since the server evaluates no `show_if`: every field the admin's descriptor carries and the
  user's lacks is refused for the user with `403 forbidden_field` naming exactly those paths, and a
  call of the user carrying every field its descriptor shows, each with a value outside its JSON
  types and the key left out, answers `422 validation` with `fields[]` naming every mistyped field
  and no path outside the shown ones; a member whose schema names no type takes any value.
- `webhooks` checks the signature and the first rung of the retries: a listener answers `500` to
  the first attempt of each event, the delivery reads `failed` at attempt 1 with its next attempt
  about a minute away, `webhook.delivery.retry` sends it again with the same `X-Keel-Event-Id` and a
  signature of a later `t`, and it reads `delivered` at attempt 2.
- `idempotency` finds that a replay answers the first answer with its `once` members masked, that a
  key is its principal's, that a read carrying a key is never replayed and that a malformed key is
  refused.
- `svc` takes every kind from `svc.kinds`, which must agree with the `serviceKinds` of the
  handshake in order, builds the account from the customer's `(origin, externalId)` and the
  parameters from the parameter schema by the lowest value of each required member, the next one
  for `set_params`, so a kind whose schema asks for what the builder cannot make fails its check
  by name rather than the process; `login` answers `409 svc.error.no_principal` until a principal
  of the account's origin is upserted into the account.
- `peers`: a listener of the suite plays the neighbouring installations with Ed25519 instance keys
  of their own. As the initiator it calls `peer.pair` itself, reads the subscription made at pairing
  on its hook and the pull feed through the `Feed` of `keel-client`, rotates its second link with
  `peer.renew` and sees both links revoked by `peer.delete`; as the receiver it answers the
  handshake and the `peer.pair` that `peer.create` sends, then signs events to the installation's
  hook and watches the inbox put the first on the admin's event stream and answer the repeat as a
  duplicate. The group reads the installation's handshake with a challenge, whose proof must verify,
  and without one, and refuses a malformed or repeated challenge. The token the installation hands
  the neighbour answers `403 keel.error.level` and `403 keel.error.token_scope` outside its scope
  and `401` once `peer.delete` removes the link, and a second `peer.create` to an address presenting
  the paired neighbour's instance under another key answers `403 peer.error.instance_key` before any
  token leaves the installation. `peer.rotate` from the installation's side is left out, since the
  listener would have to answer `peer.renew`.

`keel-client` is the Rust client of the wire contract ([10-contracts.md](10-contracts.md)): it
depends on `keel-types` alone among the workspace crates, neither the kernel nor the SDK depends on
it, and `keel-conformance` depends on it and on `keel-types`, three rules `hack/check-deps.sh`
holds. It retries only requests that carry an `Idempotency-Key`, pins a certificate or trusts the
roots of the operating system, and reads the pull feed as a stream. Other languages use the OpenAPI
document generated from the function registry.

## System modules

A subsystem belongs to the kernel only if the installation does not start and does not answer on
the local socket without it, and if it cannot be replaced by composition without touching its
neighbours. By this test the kernel keeps the function dispatcher, descriptors, principal and
account, storage with migrations, the outbox, the message catalogue, the manifest and the
transports. Everything else is a system module: an ordinary `ModuleDef` on the public SDK, replaced
by product composition when a product needs something else. The kernel imports none of them.

The names below are the cargo features and directories of `keel-system`. The module id — the
prefix of the module's functions, tables, permission keys and i18n keys — is the singular form
where the feature is plural: `task` (`task.list`, `task_job`), `plugin` (`plugin.kv.*`,
`plugin_state`), `peer` (`peer.pair_code`, `peer_inbox`), `webhook`.

| Module | Responsibility | Milestone |
|--------|----------------|-----------|
| `auth` | Passwords, sessions, API tokens, one-time login keys, TOTP, `su`, IP rules, rate limit, sign-in through outside services and passkeys | M1 |
| `settings` | Product settings, per-principal preferences, brand | M1 |
| `audit` | Who, when, what, with which parameters, with what outcome | M1 |
| `tasks`, `cron` | Long-running operations and periodic jobs | M3 |
| `notify` | In-app notifications, problem registry, delivery channels | M3 |
| `webhooks` | Outgoing subscriptions to events | M3 |
| `update` | Channel check, update as a task, rollback, the pre-update dump | M4 |
| `backup` | Backup as a task, the list of archives, restore at the next start, copies of archives in S3 storages | M4 |
| `plugins` | Extensions without a rebuild, in any language | M7 |
| `peers` | Neighbouring installations: pairing, peer tokens, on-behalf calls, event delivery, shared identity | M6 |
| `svc` | Services for billing: the kinds products contribute, their catalogue and functions | M6 |
| `stats` | Metrics and reports | M5 |
| `cluster` | The servers of one installation: the registry of the nodes, their certificate authority and their connections, over which `keel-host` sends the operations addressed to a node ([06-host.md](06-host.md)) | M8 |

### auth

- Tokens are opaque, prefixed `ks_` (session), `kat_` (API token), `kpt_` (peer token) and
  `kok_` (one-time login key); only their sha256 is stored, so revocation is immediate and a
  backup contains no usable keys. `auth` generates the `kpt_` token of a link, 32 random bytes as
  hex, and its authenticator claims `ks_` and `kat_` alone: `peers` contributes the authenticator
  of `kpt_` ([07-ecosystem.md](07-ecosystem.md)).
- The session cookie is `__Host-Http-keel_session`, one for the installation whatever products are
  enabled; the `__Host-Http-` prefix is why the installation listens on TLS only from its first
  start ([09-operations.md](09-operations.md)), and what it asks of a browser is in
  [10-contracts.md](10-contracts.md).
- A session ends after `auth.session.idle_minutes` (30) without a request and at the latest
  `auth.session.absolute_hours` (12) after the sign-in; its cookie has no age and goes with the
  browser. A person may ask to be kept signed in on the device with `remember` at the first step of
  a sign-in: `auth.login`, `auth.provider.start` or `auth.passkey.challenge`. Such a session is
  `remembered` in its row and ends after `auth.session.remember_days` (30, from 0 to 365) without a
  request and at the latest `auth.session.remember_max_days` (90, from 1 to 365) after the sign-in,
  the nearer end winning. Its cookie carries a `Max-Age` up to the absolute end and is not sent
  anew; the idle end is the server's to judge. The choice waits on the server, with the begun
  sign-in or in the row of `auth_login_challenge`, and no later step takes it. With 0 days nothing
  is kept: the choice is not offered, asking for it all the same opens an ordinary session, and one
  already kept is renewed by the ordinary idle time. The absolute end is fixed at the sign-in: a
  change of the settings, 0 days included, does not move it for a session already open. Every
  request renews the idle end by the time of the kind of the session, never past the absolute end,
  and notes its moment in `active_at`. A
  sign-in by a one-time key, one of a peer link included, is never kept, and a `su` child is of the
  kind of its parent. All that ends an ordinary session ends a kept one. There is no session
  without an end: the panel has the rights of root, and whoever copied such a cookie would have them
  for good.
- `auth.login` is a function of level `guest`, so rate limiting, audit and hooks apply to it
  like to any other function. A login goes on when its client closes the connection
  ([02-functions.md](02-functions.md)): it still ends the session the request came with, and the
  cookie of the new one reaches nobody. Passwords are argon2id PHC strings in `auth_password`; an unknown
  login and a wrong password are one answer, `auth.error.credentials`, after the same argon2
  work, since a login without a row is verified against a decoy hash. `LoginMethod` in
  `auth::api` is the module's own extension point of `auth.login` alone, `local` being the
  built-in one; the outside services and passkeys are not behind it but rows of `auth_method`,
  below.
- The second factor is TOTP, RFC 6238 over HMAC-SHA1 with six digits and a 30-second step:
  `auth.totp.enroll` answers the secret and its `otpauth://` URI once, `auth.totp.confirm {
  code }` answers ten single-use recovery codes once, `auth.login` for an enrolled principal
  answers `{ state: "totp", challenge }` without a cookie and `auth.totp.verify { challenge,
  code }` completes the login as the sign-in that asked would, with its method; the secret is stored sealed through the
  kernel's `SecretCipher`, recovery codes and challenges as hashes; a challenge lives five
  minutes and admits five attempts; a step, once matched, is never accepted again.
- API tokens: `auth.token.create { name, level?, scope?, ipAllow?, expiresAt? }` answers the
  plaintext once; a call under a token runs as the token's principal at the lower of its level
  and the ceiling, with the row's scope, and may not create a token wider than itself; the
  dispatcher's scope guard answers `403` `keel.error.token_scope` outside the masks and
  `keel.error.token_read_only` for a write under `ReadOnly` ([02-functions.md](02-functions.md)).
  Not wider covers the addresses and the time as well: `ipAllow` and `expiresAt` left out are those
  of the token that issues, a network outside its networks, an empty list included, answers
  `auth.error.token_ip_wider` and a later end `auth.error.token_expires_wider`.
- What a token issued ends with it. `auth_token`, `auth_login_key` and `auth_session` keep in
  `parent_token_id` the token a credential was issued by, and whatever revokes or deletes that token
  revokes the tokens, spends the login keys and ends the sessions of those keys, through any number
  of steps. The token that issues is held `FOR SHARE` until the credential is written; one revoked
  or expired meanwhile, or one `auth` does not know outside a peer link, answers `401`. A row
  without `parent_token_id` was issued by no token, or before the column existed, and ends on its
  own alone. So does a token created in the session a login key opened: it is the work of the person
  who entered, not of the token that issued the key. A login key issued in that session, which opens
  the session of another login, does name the token: `auth.key.issue` copies `parent_token_id` of the
  session, holds that token `FOR SHARE` as well and ends the key no later than the session.
- Sessions can be listed and revoked, `auth.session.list` and `auth.session.revoke`, each
  principal its own below `reseller`; revoking a session takes its `su` child. The daily job
  `auth.session.prune`, at 02:30, deletes a session 90 days after it ended, revoked or timed out, and
  a session with a `su` child only once the child is gone; the last sign-in `auth.method.list` shows
  for a method is that of the sessions still kept. The password
  policy refuses a password shorter than `auth.password.min_length` or equal to the login. The
  lockout counts failures per `(login, client address)` pair: `auth.lockout.threshold` failures
  within `auth.lockout.minutes` lock that pair alone, so an attacker locks only its own address
  out of a login and the victim from another address is unaffected; failures for an unknown
  login are counted the same way, so `auth.error.locked` says nothing about whether the login
  exists; a wrong second-factor code counts as a failure of the pair; `auth.unlock { login }`
  clears the pairs of a login. A wrong current password or second-factor code given to change one's
  own password, address or second factor is counted by the same policy per login with no address, so
  a stolen session cannot try them without end and the sign-in form stays open; attempts under way
  count with the failures until they end, also when their client has closed its connection, so sending
  many at once gains nothing, and time or `auth.unlock` clears
  that count, a right answer does not. The rate limit gives every guest call
  from one address, an IPv6 one counted by its `/64`, `auth.rate.guest_per_minute` tokens a minute,
  `429` beyond; it counts `auth.provider.*`, `auth.passkey.challenge`, `auth.passkey.verify`,
  `auth.identity.link` and `auth.identity.confirm` at every level. IP rules, `auth.ip_rule.*`, are `allow | deny` rows per CIDR applying to callers at
  or above their level, enforced by a module guard that never checks a call without a client
  address — the socket — which is how an operator undoes a rule that locked the browser out.
- Password reset, since M5. An address per principal lives in `auth_principal_address`
  (principal, kind `email`, value, `verified_at`), behind the hidden `AddressSource` seam, and the
  tokens in `auth_mail_token` (the SHA-256 of a `kpr_` reset or `kav_` confirmation token, its
  purpose, principal, the address being confirmed, expiry and use). `auth.address.get`,
  `auth.address.set { principal?, value, current? }` and the guest `auth.address.verify { token }`:
  a principal setting its own address gives its current password, since the address can mail a
  reset link, and gets it unconfirmed with a `kav_` link valid for 24 hours; an admin setting
  another principal's address confirms it at once. Both reuse `auth.password.manage`. While the new
  address is unconfirmed the row keeps the last confirmed one in `previous`, and reset links and
  notices go there, through `notify.send_to` with `lastConfirmed`. A principal changing its own
  address is told of it there by the letter `auth.address.changed`: the new address, the time and
  the client address. The guest `auth.password.reset.request { login }` answers `{}` whatever the login and does the lookup,
  the token and the mail in an after-commit hook, so neither the answer nor its timing depends on
  the login; it is limited in memory to 3 requests per login and 10 per client address an hour,
  unknown logins counted too, `429 auth.error.reset_limited` beyond. The link goes only to the last
  confirmed address and is valid for `auth.password.reset_minutes` (60). The guest
  `auth.password.reset.confirm { token, password }` applies the password policy, uses up every
  open reset token of the principal and revokes every session it holds or acts in; API tokens
  stay, except those opened through a linked service or a passkey that the reset removes. `auth.password.set` and `auth.address.set` also use up the open reset links, and every change
  of a password the open confirmation links, so an address somebody else set is not confirmed later.
  `auth.password.invite { principal }`, an admin action under `auth.password.manage`, mails the
  same reset link to a principal below the caller, as `auth.address.set` judges it, and only to a
  confirmed address: one without answers `auth.error.invite_address` on `principal`, and an empty
  `auth.shell_url` answers `auth.error.shell_url`. The token is issued and the mail sent after
  commit, so a caller that rolls back sends and spends nothing, and the invitation counts against
  neither limit of the guest request. It is audited like every write, the token never in it.
  `auth.password.set` for another principal revokes, with the reason `password_changed`, every
  session the target holds or acts in, and for the caller's own password every such session but
  the current one and its delegated child; API tokens stay. A reset and a password given by an
  administrator take the login back: where the login had a password, `forget_ways` removes its
  linked services and passkeys and ends what they opened, tokens included; the first password of
  a login created by a sign-in removes nothing, and a change of one's own password neither. Every
  change of a password, the reset included, also uses up the open second-factor challenges of the
  principal, so a sign-in started with the old password does not finish. A request to reset the
  password of a login that has a linked service and no password mails nothing, so someone who left
  the group cannot give themselves one; `auth.password.invite` still does. No hash is computed under a lock: a change checks the
  current password and hashes the new one first, then reads the principal's `auth_password` row
  `FOR UPDATE` and refuses as for a wrong current password if the hash it checked is no longer
  the stored one, and the reset confirms its token again under that lock; a sign-in checks the
  password against the row read without a lock, then reads it `FOR SHARE` and refuses as for a
  wrong password if the hash changed meanwhile, so a sign-in racing a change either sees the new
  password or opens a session the change then revokes. A path that takes the password row takes
  it first, before the sessions, tokens, links and challenges of the principal and before the chain of
  accounts from the root down; this holds for the retirement of a link's credentials and for the
  `on_delete` of an account, which takes the password rows of all its principals, ordered by id,
  before anything else, after the kernel read the account row `FOR SHARE` for the handler. The
  `on_delete` of principals takes the password rows of all of them `FOR UPDATE` first as well,
  ordered by id, and the kernel locks no row of `keel_principal` before it: a sign-in in flight
  either commits first, and the session it opened is deleted, or finds no password row, identity
  or passkey and is refused. New code takes the rows of `auth` in one order: `auth_password` →
  `auth_method` → the transaction lock of an outside person, taken only to create their login →
  `auth_identity`, `auth_passkey` → `auth_login_challenge` → `auth_session` → `auth_token` → what
  that token issued, one generation after another and in each `auth_login_key`, `auth_session`,
  `auth_token` → the chain of accounts. One older path differs within it: the retirement of a link's credentials takes
  `auth_token`, then `auth_session`, then `auth_login_challenge`, and a change of a sign-in method
  that loses a deadlock with it answers `conflict`. A token keeps the method its session was opened with and, in
  `signed_in_id`, the login that signed in, which under `su` is not the one the token acts for; one
  minted by a token repeats both. The session or the token it is minted from is held `FOR SHARE`
  until it is written, and one revoked meanwhile answers `401`, so what ends a method also ends the
  tokens being minted through it.
  A principal of an account out of
  service, itself or an ancestor `suspended` or `deleting`, signs in by no path and its sessions and
  tokens are refused on every request ([03-access.md](03-access.md)). A principal
  at or above `owner` is never mailed a link and `confirm` refuses one, so a mailbox is never
  enough to take over the root principal. The links name the address the shell is served at from
  the admin setting `auth.shell_url`, never from `Host` or `Origin`; while it is empty a request
  answers the same and logs that no link was mailed, and `auth.address.set` refuses with
  `auth.error.shell_url`. `auth` does not require `notify`: it reaches `notify.send_to` through
  the hidden `Caller` by name, and without `notify` the mail is not sent and the failure logged.
- Rate limits, lockouts and second-factor attempts are counted in the process's memory, not in
  a table: a failed `auth.login` is a failed call whose transaction rolls back, so a counter the
  handler wrote would vanish with it, and no background writer has been worth a table yet. The
  counters live in instances the module's `init` creates, are timed by the kernel's `Clock`
  read at each check, and evict entries whose window has passed, so a map is bounded by the
  distinct keys of one window; a restart clears them, while IP rules, revocations and login keys
  are rows and survive it.
- Sign-in methods are the rows of `auth_method`: `password`, always on, and `passkey`, both
  built in; `google`, `microsoft`, `apple`, `facebook`, `github` and `gitlab`, one of each with
  the kind as its id; and any number of `oidc`, an OpenID Connect provider of one's own, with a
  lowercase ULID as its id. Everything but the password is off until an administrator adds it or
  turns it on, and every installation registers its own application at the provider. The client
  secret or the key of Apple is stored sealed through the `SecretCipher` together with the id of
  the row, so a ciphertext moved to another row does not open, and no function returns it. A
  method that is on works while `auth.shell_url` is a usable `https` address and its secret opens,
  and reads `broken` otherwise. `auth.method.list`, `get`, `new`, `create`, `update`, `check`,
  `enable`, `disable` and `delete` are the administrator's; `auth.method.offered`, a guest
  function, names the methods that work, the address of the panel, `rememberDays`, the days a kept
  session stands without a request (0 when keeping is not offered), and nothing else. `create`
  reads the discovery document of the provider in a `before` hook, outside the transaction;
  kind, issuer and tenant never change afterwards. `check` reads the document and the keys and
  exchanges a code known to be wrong, to tell whether the provider accepts the client; for a
  stored method it takes kind, issuer and tenant from the row, so a stored secret never goes to an
  entered address. `disable` is always allowed and answers the number of `stranded` logins, those
  with no password; `delete`, and a new client id that drops the links, refuse while there are any
  (`auth.error.method_only_way`).
- A sign-in through an outside service is `auth.provider.start`, the provider, a return to
  `<auth.shell_url>/auth/callback/<id>` and `auth.provider.finish`. The begun sign-in (`state`, the
  hash of a `binder` the browser keeps in `localStorage`, `nonce`, the PKCE verifier and the
  revision of the method) lives in the memory of the process for ten minutes and is taken by the
  first call that presents it, whatever comes of it; a guest displaces only the oldest of its own
  address or network. Every method has a return address of its own, so the answer of one provider
  is never exchanged at another. The network is in the `before` hook of `finish`, under its own
  4.5 s and at most 8 exchanges at once per method and 2 per client address and per signed-in
  login (`auth.error.busy`); what the hook proved reaches the handler through memory, never as a
  parameter. The handler locks the method `FOR SHARE` against its revision, checks the group and
  finds the login in `auth_identity` by `(method, issuer, subject)`: the mail address and the name
  never pick a login. The ID token is checked for its signature (`RS256`, `ES256`, `EdDSA`),
  issuer, audience, `exp`, `iat` and `nonce`; GitHub has no ID token and is read by the numeric id
  of the account; Apple gets no PKCE, GitHub no `nonce`. Outbound requests are `https` alone
  (`http` on a loopback address in a debug build), follow no redirect and read at most
  256 KiB. A connection that does not come up, so that nothing has been sent, is tried anew at once:
  twice after 0.8 s, and the third and last one waits 2 s; a request that may have arrived is never
  repeated. An attempt takes at most 3 s with its connection and answer, so one request takes at
  most 4.6 s with the two quick attempts before it. Of the addresses of a name the first two of each
  family are tried, so that each gets a fair part of that wait. Every sign-in, the password's too,
  ends in `admission::admit`: the lockout, the account in service, the second factor, the name in
  the audit trail and a session that keeps its `method`. The second factor is asked after an outside service unless the method trusts the one of
  the provider, an administrator's statement that no claim is read for. A failed outside sign-in
  counts against no lockout, since no login is known yet.
- An `oidc` method may admit the members of a group, the value of the claim `groups` from the ID
  token or from userinfo, compared exactly at every sign-in and link. With `createLogin` the first
  sign-in of a member creates a login in the chosen account at the chosen level, role `owner`,
  language `en`, without a password, named by `preferred_username` in lower case; a taken name is
  refused, never merged with the login that has it. An edit that names another group has to say
  anew whether its members get logins, and where, when the method creates them. Login, link and the event
  `keel.principal.created` are one transaction. Nothing later changes the level of such a login,
  and leaving the group takes effect at the next sign-in: open sessions and API tokens live on.
- A person links a service or adds a passkey on the Security page: `auth.identity.overview`,
  `link`, `confirm`, `unlink` and `auth.passkey.begin`, `add`, `delete`. A change asks for a session
  the person signed in to themselves (not `su`, not a token, not a session of a peer link or of a
  login key, `auth.error.own_session`), and adding asks for the password and, if enrolled, a
  second-factor code as well, counted by the lockout with no address. So that the first account at
  hand is not linked silently, `link` sends `prompt=select_account` to Google, Microsoft, GitHub and
  an `oidc` provider whose discovery document lists it in `prompt_values_supported`, and
  `prompt=login` to GitLab and any other `oidc` provider. A login without a password
  links and unlinks nothing: its provider manages it. What is added is told to the last confirmed
  address, if there is one, by the letter `auth.identity.linked`. `auth.identity.unlink { principal }`
  removes every link and passkey of a login below the caller. The overview names the origin of
  `auth.shell_url` as `address`, and a page opened at another one leads there to link or add; the
  rest works anywhere.
- Passkeys are WebAuthn credentials of the host of `auth.shell_url`, which must be a name, not an
  IP address; a change of the host leaves the stored ones unusable. A login has at most 20, ES256
  or RS256, without attestation; user verification is required, so a passkey sign-in asks no
  second factor. `auth.passkey.challenge` names no credential, so it cannot tell which logins have
  one. The public key is read from the authenticator data in its one canonical form, and a
  signature counter that did not grow refuses the sign-in.
- `sever::of_method` ends what a method opened, for one login or all: the pending second-factor
  challenges, the sessions with their `su` children and the API tokens. `disable`, `delete`,
  unlinking, deleting a passkey (the caller's own session stays), a reset, a password given by an
  administrator and an edit that narrows a method (to a group, to another group, to no longer
  trusting the second factor, to another client id) all go through it.
- Fine-grained permissions, keys such as `dns.zone.manage` with defaults per level, are stored by
  `auth` through `PermissionSource`: rows of `auth_grant` (principal, account, key, granted),
  written by `auth.grant.set { principal, key, granted }` under `auth.grant.manage`, listed by
  `auth.grant.list` at reseller level within the caller's subtree and removed by
  `auth.grant.delete`; a key nobody registered is refused on the field, a key the caller does not
  hold with `auth.error.grant_not_held`, a target at or above the caller through the `not_below`
  rule, and every write bumps the target's `acl_gen` in the same transaction so its descriptors and
  menu change at once ([03-access.md](03-access.md)). The module's menu nodes are
  the tabs `access/users/sessions`, `access/users/tokens`, `access/users/assistants`,
  `access/users/ip-rules` and
  `access/users/grants`. `su` goes only down
  the ladder, as a separate session with an `actor`; audit records both sides.
- One-time login keys: `auth.key.issue { principal | externalId, ttl <= 300, redirect }` returns
  a `kok_` key and the relative `url` `/login?key=…`, redeemed by a same-origin `POST
  auth.key.redeem` that answers `{ redirect, principal, issuedBy }`; the key dies on first use and
  is refused once the login that issued it is gone, the socket owner excepted. A key issued by an
  API token expires no later than the token and is refused once the token is revoked or expired, and
  the session it opens ends no later than the token and with its revocation; a key issued in that
  session is bound to the token in the same way. `ipAllow` of the token does not pass to the key,
  which the browser of another person redeems, and a token that person makes in the session is their
  own and names no `parent_token_id`, as it names no link. Over the live session of another person
  the redeem answers `409 auth.error.key_other` and spends nothing until `replace` names that person
  ([07-ecosystem.md](07-ecosystem.md)).
  `externalId` is accepted only from a caller that arrived through a peer link, and through a link
  the target must be a principal of the peer's origin. `auth.key.handover { ttl, redirect }`, at
  the `user` level, issues the key for the caller itself and answers a call on behalf of a customer
  alone, the link being the key's `issued_by`. For any call through a peer link the `url` is
  absolute under `auth.shell_url`. `auth` reaches `peers` through the hidden `PeerReach` alone,
  since it requires nothing ([07-ecosystem.md](07-ecosystem.md)).
- Credentials of a link: retiring a link's inbound token retires every credential of its principal
  through `retire_credentials` of `auth::api`, and `auth_token`, `auth_login_key` and
  `auth_session` keep in `link_principal_id` the principal of the link a credential was minted
  through, so `peer.rotate` and `peer.delete` revoke those too; minting under a link and retiring it
  are serialised by the transaction lock `auth_link:<principal>`, shared and exclusive, and a
  credential minted with a token the link no longer holds answers `401`
  ([07-ecosystem.md](07-ecosystem.md)).
- M1 scope: argon2id, opaque sessions, `__Host-` cookie with CSRF checks, Bearer, TOTP, tokens
  with scope and IP restrictions, `su`, login keys, IP rules, rate limit, session management,
  password policy, lockout. Since M3 the installation listens on TLS alone
  ([09-operations.md](09-operations.md)), so the `Secure` cookie is accepted from any origin; the
  clients of the repository — the testkit, the scripts of `hack/`, `keel-conformance`, the browser
  suite — speak https with the generated certificate.
- Home card "Active sessions": the first five rows of `auth.session.active`, a list beside
  `auth.session.list` with the same access, the same owned entity and the same reach (a user its
  own sessions, a reseller its subtree, the administrator all) that returns only the sessions
  neither revoked nor past their idle or absolute end: the user, the address, `lastActivity` and
  `session`, the text of "this session" in the caller's language on the row of the current session
  and `null` on the others; `lastActivity` is the moment of the last request, `active_at` of the row,
  or the idle end less the idle lifetime of its account for a row without one, from before the column
  existed, never before its creation and never after now, and the rows come most recently active
  first. "Sign out" is hidden on the current row. The full screen
  `auth.session.list` shows every session, its `login` first.

### settings

- `SettingDef` contributions are listed by `settings.list` as rows `{ key, module, schema,
  default, level, value, scope }`, cut to the definitions at or below the caller's level with
  the value resolved for the caller's account, read by `settings.get { key }` and written by
  `settings.set { key, value }`, which validates the value against the definition's schema and
  refuses a definition above the caller's level; the shell renders the settings form from those
  rows and submits it through `settings.set`, the shell's own value form taking its control from
  the row's schema ([08-frontend.md](08-frontend.md)). A module reads a setting through
  `call.setting::<T>(key)`, behind the public `SettingsSource` this module provides; a
  composition without the module answers the contributed defaults. `settings.list` leaves out a
  setting whose key belongs to a component that is off; `settings.get`, `settings.set` and
  `call.setting` answer as before.
- `settings_pref` holds per-principal preferences, read and written by `settings.pref.get` and
  `settings.pref.set { key, value }` on the caller's own row: `lang` (a language the catalogue
  carries), `tz` (a zone name the `chrono-tz` table knows), `theme` and `columns.<function>`
  (column order, visibility and widths, an object of string lists such as `{ order: [...] }`); the
  widget order arrives with the dashboard renderer of M5. The HTTP transport reads them once per
  request through the hidden
  `PreferenceSource`: the language is overlaid on the principal, the zone reaches `Call::tz()`
  and `/boot`; `keel_principal.lang` stays the fallback and what `keel.principal.*` edit.
- Values inherit from admin to reseller: a key resolves to the nearest value up the account
  path from the caller's account to the root, then to the contributed default; an admin writes
  the root scope, a reseller its own account.
- White-label by hostname through `ManifestSource`: `settings_brand` holds one row per host
  (`host`, `name`, `logo`, `hue`, `chroma`, `updated_at`, `updated_by`), edited by the
  admin-level unowned functions `settings.brand.list`, `settings.brand.get`, `settings.brand.set`
  and `settings.brand.delete` behind the menu node `system/settings/brand`, which says white-label by host
  name; the host is stored in lower case under the `domain` check, `hue` and `chroma` carry
  their ranges in the schema and say "from the product" when empty, and the logo is an upload,
  `settings.brand.logo { host, logo }` of kind `upload` taking one `image/svg+xml` file of up to
  64 KiB, refused unless it parses as an SVG document without a script element. The patch of the
  request's `Host`, without its port, goes out in `GET /api/v1/boot`, `/brand/logo.svg` and `/brand/mark.svg`
  ([10-contracts.md](10-contracts.md)). The module's menu nodes are the tabs `system/settings/general` and
  `system/settings/brand`.
- Everything editable from the UI lives here; `config.yaml` holds only what the process needs to
  start ([09-operations.md](09-operations.md)).

### audit

- Subscribes to the in-process audit event emitted after commit or rollback and writes in
  batches from a background worker, so a call's response is not lengthened: `record` pushes onto
  a bounded channel of 10 000 events and returns at once, the worker writes batches of up to 200
  rows or every 250 milliseconds with one multi-row insert into `audit_call`, and waits for no more
  rows while the channel holds half of its budget of bytes, a full channel
  drops the event and counts it in the log rather than slowing a call, and `stop` closes the channel
  and writes everything it took, so an event is either in the last batch or refused and counted;
  `api::Flush` awaits the worker for tests, for the support bundle and for a call that
  answers only once its own record is written. One row never
  costs another: U+0000 is written as U+FFFD in every text and in the JSON of a row, and a batch
  the database refuses is written again row by row, so only a row that fails alone is dropped,
  with its function and request id in the log and never its parameters. When the connection itself
  is lost, the rest of that batch is dropped without waiting for each row, with one line in the log
  that says how many. Functions with `mode: read` are not audited by default.
- `api::Flush::dropped` counts what the trail lost since the process started: an event the full or
  closed channel did not take, and a row the database did not take, each once. Every line of the log
  about such a loss carries that total as `dropped`. `flush` succeeds when the worker is through with
  what was recorded before it, whether or not the database took it, and fails when the worker is
  gone; a lost row is counted before the `flush` behind it is answered. `stripped` counts the events
  the channel took without their details because its byte budget, described below, was spent; each
  has a warning in the log with that total. An event the channel refused counts as dropped alone, and
  a value cut to the limit of one event is not counted at all. So a call that must not
  answer without its record reads both numbers before `record` and again after `flush`, under a time
  limit, and refuses when either grew. The loss of a neighbour in that time refuses the call too: the
  counts do not say whose row it was, and a needless refusal is the safe mistake.
- The size of an event never costs another one. Before it enters the channel, `params`, `after` and
  `subject` are held to 8 KiB for a guest and to 64 KiB for everyone else, and the dispatcher holds
  the parameters of a call refused before its handler ran to 8 KiB. What the three take in memory is
  held to four times that limit together, 256 KiB or 32 KiB, since a list of small numbers takes many
  times its text. In a larger value every string over 256 characters is cut to 256 and `…`; if that
  is not enough, the members of its top level become `{ "truncated": <bytes> }`, the size each had,
  from the heaviest to the lightest until the rest fits; and only a value this does not help, or one
  that is not an object, becomes that mark as a whole. So a long list of ids leaves the other
  parameters of a mass action readable. Masking comes first, so a cut shows nothing a mask hid, and
  the login a guest claims is read before the cut. The channel holds at most 64 MiB of these values,
  counted as they lie in memory, so 256 of the heaviest events; an event over that budget
  is recorded with `{ "truncated": <bytes> }` in place of both values instead of being dropped, and
  a batch gives its share back once it is written.
- A caller cannot hide what a call did behind a member that did nothing: the dispatcher leaves out of
  the trail, and out of `subject`, every top-level member of the parameters that the function does
  not declare, before anything is measured. It does so when the parameter schema is an object with
  `properties` that nothing opens to other members, no `additionalProperties` and no composition;
  under any other schema the parameters are recorded as sent. The `ids`, `fields` and `mask` of a
  group call count as declared.
- Masking follows the `secret` attribute in the schema; the same flag drives logs and the
  support bundle. Failed calls are recorded too, with the password masked.
- The dispatcher fills `subject` with the key parameter of a keyed function and `after` with
  the masked result of a committed form function that has a key, or of a function that asks for it
  ([02-functions.md](02-functions.md)), `once` fields masked as well,
  so an object edit records what it left behind while the results of key-less forms — the
  plaintext of a token, recovery codes, a login key — never reach the trail; the `before`
  snapshot stays `NULL` at M1, since it costs a read before the handler and nothing reads it
  until the "object history" screen the two snapshots feed.
- The trail names the nodes a call worked on: a function reports each with `call.on_node(id)`, the
  event carries them once each in the order they were met, a call made through `invoke` adds to the
  list of the call that made it, a call that fails keeps what it reported, and the event that closes
  a pipe repeats the nodes of the event that opened it. A function names its nodes in its handler,
  before that returns: a node named later, by the part of a stream or of a download that goes on
  running, does not reach the trail, and neither does one named by a read function that a person
  or an ordinary token calls on its own, since for them only writes, downloads, uploads and streams
  are recorded; every call of an assistant is recorded, a read included. They are kept in
  `audit_call.nodes`, empty in a row written before the column. A customer and a reseller read the
  same trail and know no nodes, so the column of `audit.list` and the member of `audit.get` are of
  level `admin`: the kernel cuts them from the descriptors and the rows and refuses a filter by
  them. An administrator filters with `eq` for the calls that worked on any of the named nodes and
  with `ne` for the rest.
- For `su`, both the principal and the actor are recorded; so are the actor of a socket frame
  with `as`, the request id, the client address and `via`. The trail has no foreign keys,
  because it outlives the principals and accounts it names.
- `audit.list`, owned by `account_id` under `audit.read` for user and reseller, sorted by `at`
  descending and filterable on function, principal, status, request id and `at` under the
  day-boundary rule ([10-contracts.md](10-contracts.md)), and `audit.get`; the menu node
  `monitor/audit`. A guest's failed login lands in the root account and is therefore visible to
  admins alone.
- Home card "Sign-ins": `audit.list` filtered on `function` being `auth.login`,
  `auth.provider.finish` or `auth.passkey.verify`, for admins only, for the same reason: a login is recorded under the guest and the root account, so no user or reseller
  would ever see a row.

### tasks and cron

- A persistent queue with worker classes; progress, log, cancellation and checkpoints. `task_job`
  holds one row per job (function, masked params, the principal it runs as, class, state,
  progress, checkpoint, error, the stored file of a `download` result) and `task_step` one row
  per progress report or checkpoint; the log is `<data_dir>/tasks/<id>.log`. The module provides
  the hidden `TaskRunner`, behind which the dispatcher turns a call into a job, and requires the
  kernel's `Caller`, `AdvisoryLock` and `LiveEvents`. The worker is single per installation on
  the session lock `keeltask` and claims a queued row with a conditional update that repeats the
  standing of the account ([03-access.md](03-access.md)); it starts in the ready hook, once the
  caller is filled. Jobs found running when a worker takes the lock are requeued with their
  checkpoint when resumable and marked `interrupted` otherwise.
- What may run beside what follows from the class of the function and from its sequence keys. A
  job without keys has its class to itself: nothing of that class runs beside it, keyed or not. With
  `FunctionBuilder::sequence(|params| keys)` a job names the objects it works on: jobs of one class
  that share a key run in creation order, the others side by side, and a job of several keys waits
  for all of them. Functions that work on the same objects share a class, so that starting, moving
  and backing up one machine follow each other:

  ```rust
  function::<MoveMachine, Moved>("vm.machine.move")
      .class("vm.machine")
      .sequence(|params| vec![params.id.to_string()])
  ```

  The keys come from the decoded parameters when the job is made and are kept in its row
  (`task_job.sequence`, `NULL` for a job without any); at most 1024 of 1 to 256 bytes, otherwise the
  call is refused as a validation error and nothing is queued. A waiting job reserves its keys, so a
  later one never overtakes it.
- At most `max_running` jobs run at once (the section `task` of `config.yaml`, 4 to 1024, 32 by
  default), and those of one class take at most half of that, so a product with a thousand objects
  leaves room for an export or a backup. The classes `update` and `restart` are outside the ceiling:
  they drain the others, so they must not wait for them; the two names are the core's, and no module
  gives them to a function of its own. A job that waits for another it spawned keeps its place while
  it waits. Only a function without keys may do that, so that each such class holds one place at
  most; the one there is, `import`, leaves room under the lowest ceiling.
- A handler stops at its next checkpoint when `task.stop()` answers a reason, and returns
  `task.stopped(reason)`. `Cancelled` is the button, `Interrupted` a drain for an update, a restart
  or a shutdown; when both hold it is the button. The two differ in what is left behind: a cancelled
  job cleans up after itself, an interrupted one that is resumable leaves its work as it stands and
  goes on from its checkpoint. `is_cancelled()` is true for the button only and `is_stopping()` for
  either. The job ends as the handler answered, so one that said `Interrupted` is `interrupted` even
  when the button was pressed a moment later.
- Cancellation is cooperative. `task.cancel` ends a job that never began at once. A job that began,
  running or queued again after an interruption, is marked in its row (`cancel_requested`) and ends
  through its handler, which sees `Cancelled` at its first look; the mark survives a restart, so a
  press is not lost in an update. A resumable job that a drain has interrupted takes the mark as
  well. Until then the job shows the state it is in. `task.error.not_local` is the answer for a job
  that no worker of this process runs; the mark stays, so the job ends cancelled if it is taken up
  again. The deletion of an account does not wait for handlers: it ends the queued jobs of the
  account at once, also those that began.
- A drain starts no queued job and gives the running ones a grace to stop at a checkpoint. What still
  runs after it goes on until the process stops, and is `interrupted` then. The next start queues the
  resumable ones again, and so does the end of a drain without a restart, as when an update was
  refused or failed. A handler that panics ends its job as `failed` with `keel.error.internal`; the text of
  the panic goes to the log of the process only.
- A job is called by the title of its function. Where one internal function runs many different
  actions, whoever enqueues the job gives it a title of its own, a `TaskTitle`: a key of the
  dictionary and at most 8 parameters, each a text or a whole number.

  ```rust
  let task = runner.enqueue(tx, spec).await?;
  let title = TaskTitle::new("vm.task.machine.move")?.with("name", name)?;
  runner.title(tx, task, title).await?;
  ```

  It is stored in `task_job.title_json` (`NULL` for a job without one) through the transaction of
  `enqueue`, so the two commit together, and every reader sees it in their own language. The key is
  a constant of the module; what comes from outside, such as a name, goes into a parameter only. A
  text over 200 characters is cut with an ellipsis, while a key or a parameter name of a wrong form
  and a ninth parameter are errors. `task.list` and `task.get` answer it as `title`, which is absent
  without one, and a stored title that cannot be read counts as none. The export of the list keeps
  the title of the function.
- U+0000 in the title of a job, in the message or checkpoint of a step, in a result or in an error is
  stored as U+FFFD, as it is in the error of a `cron_run`, so a job or a run always ends.
- Functions: `task.list`, owned under `task.read`, `task.get` with the prop list, the progress,
  the log tail and the checkpoint, `task.cancel` under `task.manage`, and `task.download`, the
  `download` function that serves a job's stored file to its owner; the menu node `monitor/tasks`.
- With `ui.result = task` the frontend follows the job in the background and shows it in the task
  drawer; progress travels as the `task.progress` SSE event ([08-frontend.md](08-frontend.md)), a `TaskProgress` frame the
  worker publishes on `LiveEvents` for every report and state change.
- A batch above `batch_threshold` becomes a task; so does `keel.export` above its row threshold,
  with a `download` result; `keel.account.delete` runs as a task with a checkpoint
  ([02-functions.md](02-functions.md), [03-access.md](03-access.md)).
- Cron leadership and the single task worker are held through `pg_advisory_lock`, the session
  locks `keelcron` and `keeltask` taken through the hidden `AdvisoryLock`
  ([04-storage.md](04-storage.md)).
- `cron` runs `CronJob` contributions — `CronJob::new(id, schedule, handler)` in `cron::api`, a
  five-field expression, the handler taking a `JobRun` that invokes functions as the owner — and,
  from M7, the `cron` sections of plugin manifests. The leader ticks every second against the
  kernel's `Clock`; an occurrence that arrives while the previous run has not finished is
  recorded `skipped`, and a clock that jumps past several occurrences runs the job once. Every run
  is a `cron_run` row (`job`, `scheduled_at`, `started_at`, `finished_at`, `outcome` among
  `running`, `ok`, `failed`, `skipped`, `interrupted`, `error`). The setting `cron.overrides`, an
  object from job id to schedule at admin level, changes a job's schedule without a build.
  `cron::api` also says a schedule in words and takes it from lists. `Pace` knows the
  expressions for every hour, every 6 and 12 hours, a day, a week and a month at a whole hour
  (the day of the month 1 to 28); any other one is `own`. `Pace::said` gives the words of an
  expression, or the expression itself when it is `own`; words that name an hour say that it is
  UTC. A form takes the fields `every`, `at`, `weekday`, `day` and `schedule` by flattening
  `Timing`: with `every` given and not `own` the expression is built from the fields, otherwise
  `schedule` is taken as it is.
  Functions, all admin-level and unowned: `cron.job.list` over the contributions joined with
  their last run, `cron.job.run { id }` starting a job now, `cron.run.list`; the menu node
  `monitor/schedule`. `cron.job.list` leaves out a job whose id belongs to a component that is
  off, while the scheduler goes on running it; a job that has to rest while its component is off asks
  `Components::paused` itself ([Components](#components)). Since M6 the module contributes its own job `cron.idempotency.prune`, hourly at
  minute 25, which calls the kernel's internal `keel.idempotency.prune` as the owner, since the
  kernel cannot depend on the module that runs jobs ([02-functions.md](02-functions.md)).
- Home card "Tasks": the first five rows of `task.list`, which keeps its scope (own account
  for a user, the subtree for a reseller, everything for an admin).

### notify

- `notify_problem` with idempotent `raise` and `clear` over the open `(key, subject)` pair;
  sources include disk, TLS, migrations, the outbox and nodes. Every row and every event
  is written by the dispatcher: `notify.problem.raise`, `notify.problem.clear` and
  `notify.message.create` are internal functions the registry runs through the hidden `Caller`,
  wrapped by `Problems` and `Notifier` of `notify::api`, so the row and its event
  (`notify.problem.raised`, `notify.problem.cleared`, `notify.message.created`) commit together. A
  raised problem notifies the admins, an account-scoped one the account's principals as well,
  resolved through the `at_or_above` and `of_account` lookups of `PrincipalSource`; an open problem
  passes to the account of its latest `raise`, whose principals are then notified as of a new one,
  while the admins and the principals of the former account hear nothing. The poll job
  `notify.problems.poll`, a `CronJob` on every minute, runs the `ProblemSource` contributions
  and raises and clears what they report. Open problems appear on the dashboard through the
  module's `DashboardWidget` over `notify.problem.list`, as menu badges through `badge.problem`,
  and in the `problems` counters of `GET /api/v1/boot` through the hidden `ProblemCounter` the
  module provides.
- About a component that is off the module is silent. `raise` of a problem whose key the
  component covers stores nothing and answers a problem that is not open, with `count` 0. An open
  one is closed without the `notify.problem.cleared` event, a message or a letter, by `clear` or
  by the next run of the poll job, because "resolved" would be untrue. `notify.problem.list` and
  the boot counters leave such open problems out at once; closed ones stay as history, and
  messages written earlier stay in the inbox. After the component is turned on the poll raises
  them again. A source says the same of single subjects with
  `ProblemSource::silent_when(|subject| …)`, asked anew at every raise, clear, poll, list and
  count: a problem of that source on such a subject is treated as one of a component that is off.
- Functions: `notify.problem.list` and `notify.problem.get` (unowned, a problem without an
  account visible to admins alone; every row carries `text`, the message of the problem's key
  filled with its params in the caller's language, the key itself when the catalogue has none, and
  the list does not sort or filter by it), `notify.message.list`, `notify.message.mark` and
  `notify.message.clear` on the caller's own rows, `notify.channel.list`, `.get`, `.set`,
  `.delete` and `.test`, `notify.delivery.list`; the menu nodes `monitor/problems` and
  `system/settings/channels`.
- Channels: the kinds `email`, `telegram` and `webhook` are declared; `email` over lettre is the
  one implemented, the other two refused on `kind` until their milestone. A channel row's
  password is sealed through `SecretCipher` and never leaves the row. An edit that changes the host or
  the port of the mail server takes the stored password along to no other server: with a user name it
  asks for the password again, without one the password is dropped. Delivery goes through the
  outbox: the consumer with the cursor `notify_cursor` reads the `notify.message.created` events
  through `OutboxSubscriber` and creates one `notify_delivery` per enabled channel; the sender
  retries on the ladder 1m, 5m, 30m, 2h, 12h and raises `notify.delivery_failed` for the channel
  after the last rung. `notify.channel.test` sends a test message to the caller on that channel
  alone. `Channels::email_hosts` of `notify::api` answers the host names of the enabled `email`
  channels and nothing else of them, for a module that has to know where the mail of the panel goes.
- A delivery never stops the others. U+0000 in a reason is stored as U+FFFD, and when the outcome
  of an attempt cannot be written at all, the failure is logged and the sender goes on with the next
  row. The row is left out of its queries for a pause of the same ladder, counted in the memory of the
  sender, and the last pause, 12h, repeats from then on; a written outcome forgets the pause. So a
  failure of the database loses no mail however long it lasts, and a row that can never be written is
  sent twice a day and not at every poll. `webhooks` does the same.
- The daily job `notify.delivery.prune`, at 02:20, deletes the rows of `notify_delivery` created more
  than 30 days ago, whatever their state; messages and problems stay. A consumer that cannot read its
  cursor waits and reads it again, here and in `webhooks`, since a start from the first event would
  send what the pruning forgot.
- A delivery to one recipient, since M5: the internal `notify.send_to { principal, template,
  params, unverified? }` resolves the principal's address through `AddressSource`, read at call
  time and not declared, so `notify` boots without `auth`, refuses an unconfirmed address unless
  `unverified` is set and sends over the oldest enabled `email` channel with the channel's own
  recipient replaced by that address. Its rows live in `notify_direct`, since `notify_delivery`
  requires a message and relaxing that column would not be additive; the sender retries them on
  the same ladder, and the params are sealed through `SecretCipher`, marked secret and dropped
  once the mail is sent or given up.
- Templates are minijinja, taken from `MailTemplate` contributions, a template's id being the
  message key it renders; the module ships `notify.problem.raised`, `notify.problem.cleared` and
  `notify.test` in `en` and `ru`, compiled at start.
- In-app notifications reach the shell as the `notification` SSE event, a `NotificationFrame`
  published on `LiveEvents` after commit. For `notify.problem.raised` the frame and the rows of
  `notify.message.list` carry an optional `text`, the problem's message in the recipient's
  language; for `notify.problem.cleared` it is `notify.problem.resolved` ("Resolved: {text}") over
  that message. The text is computed when the frame is built or the list answered and is never
  stored; a row without it, and every other notification, renders from `key` and `params` as
  before. The mail templates of the two problem keys take the same text as `params.text`, in the
  language the template resolves to, put into the subject (control characters become spaces and
  the subject stops at 150 characters, for every mail the channel sends) and at the head of the
  body, the key staying as the `Code` line.

### webhooks

- One module serves both peers and user integrations; it requires `notify` for its dead letter.
  `webhook_subscription` holds the url, the sealed secret, the event masks (the rule of
  `invalidate_on`) and the account a subscription listens to; `webhook_delivery` one row per
  (subscription, event), `pending`, `delivered`, `failed` or `dead`, with the event type copied
  onto the row so the list shows it without the outbox.
- Functions under `webhook.manage`: `webhook.subscription.list`, `.get`, `.set`, `.delete` and
  `.toggle`, `webhook.delivery.list`, `.get` and `.retry`; the menu node `system/settings/webhooks`. The
  secret rule: a secret is shown once, at creation, chosen by the caller or generated; an empty
  secret counts as absent; the stored one is sealed and never answered again.
- Signatures are HMAC-SHA256 ([07-ecosystem.md](07-ecosystem.md)); retries at 1m, 5m, 30m, 2h
  and 12h; the sixth failure marks the delivery `dead` and raises `webhook.dead_letter` for the
  subscription as a problem, cleared by a retry that delivers.
- At most 16 deliveries are under way at once, in two lanes that do not wait for each other: 4
  places for the subscriptions of links and 12 for all others. A subscription has one delivery under
  way, the first of its due ones by `next_at` and `id`, and an account at most 4, counted by the
  account the subscription lies in when the delivery starts and not by the one it was queued in. A
  free place goes to the account with the fewest deliveries under way, one with none before all
  others, and among equal ones to the earliest delivery. So a receiver that does not answer within
  the 30 seconds of an attempt holds up its own subscription and never a link, and an account with
  nothing under way is served as soon as a place frees, ahead of every older delivery of the
  accounts that hold places.
- An account holds at most 50 subscriptions, those of links aside; creating one more or moving one
  there answers `limit_exceeded` `webhook.error.subscription_limit` to any caller. Only an
  administrator adds more, and only to the root account. An account that already has more keeps them
  all and can change and delete them.
- The installation's own network is guarded: `webhook.subscription.set` refuses on `url` with
  `webhook.error.url_private` a scheme other than `https`, an IP literal and a host that resolves to
  a private address: loopback, link-local, private (RFC 1918), unique-local, `0.0.0.0/8`, the shared
  addresses of carriers `100.64.0.0/10`, `192.0.0.0/24`, the benchmark networks `198.18.0.0/15`, the
  reserved `240.0.0.0/4` with `255.255.255.255`, `::`, the former site-local `fec0::/10`, an IPv6
  address that carries one of these IPv4 ones, mapped (`::ffff:0:0/96`) or translated (`64:ff9b::/96`),
  and all of `64:ff9b:1::/48` and of 6to4 `2002::/16`, whatever they carry. The sender resolves the
  name again at send time, fails the attempt with the same error when any answer is private and pins
  the checked addresses on the request, so a rebinding name reaches nothing. The setting
  `webhook.private_targets` (admin level, `false` by default) opens that network to the
  subscriptions of links and to subscribers of level `admin` and above alone. Below `admin` the
  guard holds whatever the setting says. The subscriber is whoever last set the target, `principal_id`,
  and is judged twice, by the level of the call that saves it and by the level it holds at each
  attempt, so a subscription whose subscriber is below `admin` or unknown posts to no private address
  and its deliveries name the reason in `lastError`. An administrator who wants a client's events at
  a private address places the subscription in the client's account as its own.
- The daily job `webhook.delivery.prune`, at 02:10, deletes the rows of `webhook_delivery` created
  more than 30 days ago, whatever their state, and clears `webhook.dead_letter` of a subscription with
  no delivery given up left to retry. Like the other two jobs of this kind, `auth.session.prune` and
  `notify.delivery.prune`, it deletes a thousand rows at a time, each batch on its own, so a run cut
  short loses nothing and the next one goes on. No job deletes from `audit_call`.
- Delivery reads the outbox at-least-once with its own cursor, `webhook_cursor`, through
  `OutboxSubscriber`, one delivery per enabled subscription whose masks match the event type and
  whose scope admits the event's subject ([02-functions.md](02-functions.md)). An event another
  installation emitted reaches only a subscription whose scope covers every account and that is not
  `local_only`, the flag `webhook.subscription.set` records when the credential saving it is
  narrowed by a scope of functions or a call through a peer, and that a peer's subscription always
  carries ([07-ecosystem.md](07-ecosystem.md)). An event about a service reaches a subscription
  with a principal only when `peer_sees` admits it, after the account scope.
- The subscription of a peer link is made by `peers` at pairing through `subscribe_peer` of
  `webhooks::api`: `peer_id` names the link, `level` carries the level granted to it, whose
  account scope the consumer applies, its scope cache keyed by level, and `floor_seq` the outbox
  `seq` at pairing, below which it delivers nothing; its deliveries carry `X-Keel-Peer`, it obeys
  `webhook.private_targets` like any other, `webhook.subscription.set`, `.toggle` and `.delete`
  refuse it with `409 webhook.error.peer`, and it goes with its deliveries at `peer.delete`. The
  module requires `AccountSource` and takes `PeerReach` at start when `peers` provides it.

### update and backup

- The kernel writes `update.request`; the root unit can do exactly one thing, install signed
  version X. Anti-rollback uses the minimum version in the channel manifest. Before an update the
  queue drains and a logical dump of the database is taken.
- An update moves every enabled product at once, because there is one binary and one version.
- An update that failed on the root side is recorded in the last row of `update_run` (`failed_at`,
  `error`) and frees the task queue at once ([09-operations.md](09-operations.md)). `update.check`
  answers `lastFailure`, a sentence worded in the language of the caller, and `lastFailureAt` while
  the last run is a failed one and the installation still runs the version it was updated from;
  a failed run is no source of the previous version. A start of the version the last run asked for
  clears its failure.
- A backup is `tar.zst` with a manifest, `BackupSource` contributions from modules and
  `--with-secret-key` under a passphrase. `BackupSource::new(name, write).restore(read)`: both
  hooks receive the source's directory in the archive, a pool `Db`, the data directory and the
  resolved configuration sections (`BackupDir::config::<T>()`). The `write` hook may also rely on
  the state of an attach hook but never on the one of a start hook, because `keel backup` runs
  the attach hooks and the sources without starting any module. `keel restore` runs no attach
  hook, so the `restore` hook gets the configuration sections only, and no module registers a
  restore hook with host needs today. `.forget(table, column)`, repeatable, names a column that
  describes the state of the machine rather than data, such as the digest of a file written on
  this host: the restore sets it to its default from the schema (`SET column = DEFAULT`, so `NULL`
  for a column without one) in its own transaction, after every table is loaded and before the
  commit, for the sources of the modules the restore loads; a table missing from the schema is
  skipped, and a `NOT NULL` column without a default fails and rolls back the whole restore.
  `.root_file(file, without)`, repeatable, names a file of `/etc/keel` for root alone that no archive may
  hold and says what a restore without it means; the manifest and the warnings of the backup carry both. The
  freeze refuses a name without its module's prefix, one claimed by two modules, a forgotten table
  or column whose name is not lowercase ascii letters, digits and underscores, and a forgotten
  table that does not carry the module's prefix (`dns_zone` for `dns`). The kernel
  provides `dyn Backups` as a platform service, so the module reaches the archive writer without
  depending on the kernel. The archive has one target, the local directory
  `<data_dir>/backups/`. Copies of archives can be sent to storages in other places, see below:
  `hosting-backup` hands over the archives of sites, this module the archives made on its schedule. A
  source with the data of customers is marked with `.customer_data()` and is left out of a copy without
  it (`Backups::create_with`, [09-operations.md](09-operations.md#backup-and-restore)).
- The home page reads the last channel check from the table `update_check`, written by every
  check, manual or the daily poll, and never from the channel: `update.about` (version, channel,
  newest version with a tone, `null` without an answer about the running version, time of the
  last check), `update.notes` (the release notes as
  plain lines, markers and control characters stripped, at most twelve lines of four hundred
  characters) and `update.badge` (the text of the tile "Update", empty when the running version
  is current or newer than the channel). The tone of a channel older than the running version is
  `neutral`. A stored result of another channel or of another running version is ignored.
  All three are admin only; the tile opens `update.check`, the screen that offers the update when
  the channel allows one.
- The module carries `backup.create` (a task whose archive `task.download` serves),
  `backup.list` (the screen "Backups", the archives with their manifests, the schedule said above
  them and the button to its form) and `backup.restore`
  (it finds the archive and starts the internal task `backup.restore.apply`, which fetches the archive
  when it is only in a storage, checks it and writes the restore request the next start consumes).
  `backup.download` streams an archive from the disk or from a storage and refuses a token that may
  only read. `backup.delete` removes archives with their copies in the storages and emits
  `backup.deleted`; `backup.delete.preview` words the question before it. All are for the level `admin`.
- The schedule of the panel copies is in the tables `backup_schedule` and `backup_archive`
  ([04-storage.md](04-storage.md#scheduled-copies-of-the-panel)). `backup.schedule.get`, `.edit`
  (the screen of the schedule), `.run` and `.storages` are for the level `admin`; `.due`, `.take` and `.tend` are internal and belong
  to the job `backup.schedule.hourly`. The decision what to remove is `surplus` in the `api`, without
  a table or a disk behind it, so another module can use it for its own copies. `Backups::pending_restore`
  names the archive a restore waits for, and the schedule does not remove it.
- The module keeps the storages of copies in the tables `backup_storage` and `backup_storage_key`
  ([04-storage.md](04-storage.md#storages-of-copies)). All functions `backup.storage.*` are for the
  level `admin` with the permission `backup.storage.manage`. The menu node `system/backup-storages`
  leads to the list and yields, so a product that places the list in a section of its own, as
  `hosting-backup` does, shows it there only. `backup.storage.list` starts with a fixed row for this server; above the rows it says that
  all copies are on this server, or names the first storage that is not available. Of a storage it
  shows the bytes its copies take, counted as the limit counts them (being sent, stored or waiting
  to be removed), the limit, the number of stored copies and when the latest copy was stored. The row
  of this server sums the archives of the panel and what the `HeldCopies` contributions count, and
  names their directories; a source that fails is logged and left out of the numbers.
  `backup.storage.create` and `backup.storage.update` are the forms, `backup.storage.get` reads one
  for the form and never gives the secret key, `backup.storage.password` puts all keys of a storage
  under a new password, `backup.storage.key` hands over the file of the current key,
  `backup.storage.options` offers the storages to other forms, and `backup.storage.delete` with
  `backup.storage.preview` disconnects them. Nothing holds a storage back. The question before the
  deletion says how many copies stay in the bucket and lists what sends copies there. A module that
  names storages in its own tables tells that through the contribution `StorageUse` of the `api`, and
  clears its rows in a `within` hook on `backup.storage.delete`, in the same transaction. The `api`
  also gives it `choices`, the storages with their names, their states and whether they have a password,
  `held`, which locks storages so that they
  cannot be disconnected before the transaction ends, and `leaving`, the lock for the hook. A foreign
  key to `backup_storage` is not possible, since the table belongs to another module.
- A check of a storage may take 75 seconds, far more than a `before` hook has, and no transaction
  may wait for it. So the three forms and the screen `backup.storage.check` are functions of the mode
  `read` that ask the storage first and then write through internal functions:
  `backup.storage.connected`, `backup.storage.changed`, `backup.storage.rekeyed` and
  `backup.storage.checked`. The journal shows these four, the deletion and every download of a key
  file. A token that only reads is refused before anything is sent. A form that writes key files runs
  to its end in a task of its own, even when the browser has gone.
- The copies in the storages are in the table `backup_copy`
  ([04-storage.md](04-storage.md#sending-of-the-copies)). Another module reaches them through the
  service `Copies` in the `api`: `queue` hands an archive over (`Parcel`), `of` tells the states of
  the copies of some archives, `hurry` sends those that wait at once, `forget` has them removed and
  `release` keeps them until an instant, without their account. All five work on the connection or the
  transaction of the caller. `fetch`
  puts a copy into a file on this server and `open` gives it as a stream of a known size for a
  download; both only read the database, and the caller checks beforehand who may read the copy
  ([04-storage.md](04-storage.md#reading-a-copy-back)). The functions `backup.copy.send`,
  `backup.copy.clean`, `backup.copy.pass` and `backup.copy.told` are internal. The first two are tasks
  of the mode `read`, because no transaction may wait for the network, so a sending tells its end
  through the last one, which writes the event `backup.copy.settled` and a row of the audit. Before
  asking for one of the two tasks the module looks with `waiting` in the `api` of `task` whether such
  a task has not started yet. The module
  requires `cron` for its passes, `backup.copy.hourly` and `backup.copy.daily`, and `notify` for
  the problem of a storage that is down or full.
- `StorageProbe` in the `api` of the module replaces the client in tests for the check of a storage,
  for the key files, and for the look at the newest copy when a storage moves. The copies always go
  through the client itself.
- `doctor` and the log tail are functions of the kernel module `keel`, `keel.doctor.run` and
  `keel.logs.tail` behind the screen "Health", because the registrar admits a function only
  under its module's prefix. The full procedure, restore and support bundle are in
  [09-operations.md](09-operations.md).

### plugins

- A plugin manifest is registered through the same `Registrar`, so the frontend, the CLI and audit
  do not distinguish a module from a plugin.
- Three rights: `observe` (after-only, any events, asynchronously from the outbox), `hook`
  (`before` with veto, not above the plugin's own level, never on `keel.*` or `auth.*`) and
  `patch`. A hook on `auth.*` is rejected at start.
- A manifest that fails a check at start is refused, the kernel starts without the plugin and the
  problem `plugin.refused` names it.
- Storage `plugin.kv.*` with a namespace and a binding to a subject.
- Manifest sections `settings`, `cron`, `problems` and `widgets`.
- A separate uid, timeouts and a circuit breaker; a crashing daemon plugin does not take the
  kernel down. Run modes are `daemon` and `exec`. The process runs as the operating-system
  account `kp_<id>`, which `plugin.enable` creates through the host agent. An open breaker raises
  the problem `plugin.failing` and answers the plugin's functions with `plugin.error.failing`; a
  daemon that ended and is not restarted answers `plugin.error.stopped`; both are
  `unavailable`. Every failure that finds the breaker open, whatever its cause, stops every
  process of the account, and so does a daemon start that failed, since a daemon runs one process
  and an agent may have started it with an answer that never arrived. A kernel stop ends a frame
  that waits for its answer at once and counts as no failure.
- A field added by a plugin's patch is stored through the `keel.patch.stored` event from the
  outbox after commit, at-least-once, and the plugin is idempotent by id. The manifest and the
  frame protocol are in [10-contracts.md](10-contracts.md).

### peers

- Peers link installations on different hosts; products enabled on one installation share the
  kernel, the account tree and the outbox and need no pairing ([07-ecosystem.md](07-ecosystem.md)).
  The module id is `peer`, the feature `peers`; it requires `auth`, `cron`, `notify` and
  `webhook`, contributes the feature `peers` to the handshake and joins the `keel-system` matrix.
- Pairing with a one-time code: `peer.pair_code` on the receiving side, `peer.create` on the
  initiating side, which calls the guest `peer.pair` of the receiver; mutual `kpt_` tokens with
  scopes, each link with a `service`-level principal `peer-<link id>` in the root account; trust on
  first use by the instance's Ed25519 key, proven by a signed challenge at every rotation and daily
  check, so a TLS rotation does not break the link; `peer.rotate` from either side through the guest
  `peer.renew`, and `peer.delete`, both retiring every credential of the link. The tables are
  `peer_product`, `peer_pair_code`, `peer_inbox` and `peer_identity`; the cron job `peer.check`
  checks every link daily and raises `peer.problem.protocol`, `peer.problem.instance_key` and
  `peer.problem.proof`; the menu node is `system/settings/peers`.
- A pull feed `/api/v1/x/peer/feed?after=seq` for instances behind NAT and the hook
  `/api/v1/x/peer/hook` for signed deliveries, both `Endpoint`s; the inbox deduplicates by link and
  event id, stores U+0000 of an event as U+FFFD, bounds a link to 10 000 waiting events and relays
  them onto the bus through `EventRelay`, and an event whose outcome cannot be stored is logged and
  processed again without holding the others; a pull consumer on the initiating side keeps the cursor
  of a link it pulls.
- On-behalf calls are allowed only for principals whose `origin` and whose account's `origin` name
  this peer; the module contributes the `OnBehalf` resolution of `X-Keel-On-Behalf-Of`, the hooks
  that bind an origin to its peer on `keel.account.upsert` and `keel.principal.upsert`, and provides
  `PeerReach` and `PeerLinks` to the modules that ask.
- `keel.account.*` and `keel.principal.*` events from an identity peer are applied by a handler
  in this module. The trust model and delivery are in [07-ecosystem.md](07-ecosystem.md).

### svc

- A module, not the kernel: it collects `ServiceKindDef` contributions from product modules through
  the hidden `derive` of the registrar and registers for each kind `svc.<kind>.open`, `suspend`,
  `resume`, `close`, `set_params`, `stat` and `login`, `admin`-level without a permission key,
  `open` and `close` requiring an `Idempotency-Key`, and the catalogue `svc.kinds`. The module id
  and the feature are `svc`; it requires no other module, reads the identity of an account through
  the kernel's hidden `AccountSource` and asks `PeerReach` only when `peers` provides it.
- `serviceKinds` in `GET /api/v1/instance` are supplied through `InstanceInfoSource`, beside the
  feature `svc`.
- `svc_service` keeps the services, unique per kind and external id; the setting
  `svc.retention_days` (1 to 3650, 30 by default) fixes how long a closed service is kept; the
  module hooks `keel.account.suspend` and `resume` to drop the marks of the suspensions it made,
  forgets an account's services through its `AccountLifecycle`, and emits `svc.service.opened`,
  `suspended`, `resumed`, `closed` and `updated`.
- The SDK side lives in `keel_sdk::svc`: `ServiceKind`, `ServiceKindDef`, `ServiceAccount`, the
  wire shapes of the functions, `SUBJECT` and the helpers `peak` and `login` the kinds of the
  first products use. Service semantics (account upsert on `open`, retention and the suspension
  marks on `close`, the reach of a peer) are in [07-ecosystem.md](07-ecosystem.md).

### stats

- `StatCollector` contributions from any module, the kernel's `keel.accounts` and
  `keel.principals` among them. One cron job, `stats.collect`, runs every minute and samples each
  collector whose interval divides the minute since the epoch, at the run's scheduled minute,
  since a module's cron jobs are fixed at registration while the collectors of other modules are
  known only at start; an interval is a whole number of minutes and two collectors never share a
  key, checked at start. A second run of the same minute overwrites its samples, and a failing
  collector fails the run after the others were sampled.
- `stats_sample (key, subject, at, value)` and `stats_agg (key, subject, bucket, resolution, min,
  max, sum, count)`, an installation-wide sample having the empty subject. `stats.aggregate` at
  minute 5 of every hour folds the complete hours into hour buckets and the complete days into day
  buckets, from the last bucket of each key and subject; `stats.prune` at 00:20 aggregates first,
  then deletes samples older than `stats.raw_days` (7) and hour buckets older than
  `stats.hour_days` (90); day buckets are kept.
- `stats.keys` lists the keys with their unit, interval and scope (`installation` or `account`),
  an installation-wide key to a principal whose scope is every account. A key a turned-off component
  covers is left out and its series answers like an unknown key, while its samples are still
  collected. `stats.series { key,
  subject?, from, to, resolution }` answers `points: [{ at, value, min, max, sum, count }]` for
  `raw`, `hour` or `day` over `[from, to)`, `value` being the mean of the bucket and the bucket in
  progress never synthesised. The subject of a per-account key defaults to the caller's account
  and must lie in its scope; an installation-wide key takes a subject only when its collector is
  per subject. A refused key or subject answers not found (`stats.error.key`,
  `stats.error.subject`), a period that does not end after it starts or more than 10000 points a
  validation error. The series serve the stat widgets of the dashboard and the charts of `report`
  screens ([08-frontend.md](08-frontend.md)); host metrics are sampled by the modules
  that read them through the executor, as `hosting-services` does and as `host` does for
  `host.cpu.busy`, `host.memory.used` and `host.disk.used` ([06-host.md](06-host.md)).

### cluster

- The module id and the feature are `cluster`; it requires `auth` and `notify` and names the library
  `keel-link` beside the SDK. `keel-bin` carries it behind its feature `cluster`, which is on by default
  and left out of the published binaries as long as no node can connect. An installation without nodes
  has no port, menu entry or certificate authority of it: the listener starts in the ready hook and opens
  the port with the first invitation.
- It provides `dyn ClusterNodes` (`cluster::api`): the list of nodes, one node, `usable`, which locks
  a node for the transaction that puts work on it, `local`, the row of the panel's own server, when
  the database was last restored, and a counter of changes.
- Its functions, all of the level `admin`, are
  `cluster.node.{list,get,invite,approve,reject,revoke,confirm,rename}`, `cluster.authority.replace`
  and `cluster.take_over`. The key and the command of an invitation are `once` fields, and revoking a
  node takes its name as a parameter that the server checks, as the last two take the host of the
  panel.
- It contributes the section `cluster` of `config.yaml`, the problem sources
  `cluster.authority.lost`, `cluster.replaced` and `cluster.listen`, and the backup source `cluster`, whose restore
  hook puts the nodes in doubt; the source forgets `cluster_state.settled`, by which a start
  finishes a restore that ended before the hook. The tables and the rules are in
  [13-cluster.md](13-cluster.md), "The registry".
- It consumes three contributions of a product, whose types live in `keel-sdk`, so that a product does
  not name `cluster` in `requires`. `NodeProduct` says that the product works on other servers, and an
  invitation installs no other; KeelContainers contributes it. The start reads them, and an id
  contributed twice ends it with `cluster.error.duplicate`. `NodeHold` answers what the product keeps
  on a node that is to leave, which KeelContainers does: the card of the node shows it, and what
  blocks stops its removal. `NodeCheck` says why a node is not fit after its agent was updated;
  nothing asks it yet.

## The database client

`keel-dbclient`, a library of L4 like `keel-host`, is the module `dbclient`. It has no functions,
tables or migrations; it provides the services `DbClient`, `DbDumps`
([Dumps of another server](#dumps-of-another-server)) and `DbReturns`
([Returns to another server](#returns-to-another-server)) of `keel_dbclient::api` and the
dictionaries of its errors, and a bundle whose modules manage remote PostgreSQL, MariaDB or MySQL
servers names it the way it names `host`. Every statement is built inside the crate: a caller
passes a `Server` and names, never SQL text.

A `Server` holds the kind, the host, the port, the login, a `Password` that never prints in
`Debug` and is wiped when dropped, the maintenance database of PostgreSQL and the TLS mode:

- `Verify` checks the chain and the host name. The chain ends at the pasted CA or at the bundled
  web roots; the driver trusts the web roots next to a pasted CA, so a public certificate for the
  same name passes as well. A chain without its name is never accepted.
- `Off` is accepted only when every address of the host is private or loopback, an IPv4-mapped
  IPv6 address judged as its IPv4 one; the client connects to the checked addresses, never to a
  fresh resolution of the name.

`socket`, the directory of a Unix socket, takes the place of the address for PostgreSQL: nothing is
resolved and nothing is dialled over TCP, and the port only names the file in the directory. A MariaDB
server with a socket is refused. The one caller that sets it is the server for clients of this host.

In both modes the name is resolved first, and a host with a link-local, unspecified, multicast or
broadcast address is refused; loopback stays allowed. `Verify` hands the name to the driver, which
checks the certificate against it and resolves it once more, so a name that changes its answer
between the two lookups is the one gap left, and only an administrator enters the name. An error
of the protocol, of the connection or of TLS carries a fixed text of the client, never bytes,
lengths or names that came from the other side.

The service offers `probe` (the flavor, the version, the login, whether it creates databases and
logins, whether it is a superuser, the minimum: PostgreSQL 14, MariaDB 10.6, MySQL 8.0,
`public_schema_open`, and `identity`: `system_identifier` of PostgreSQL from `pg_control_system()`,
`@@server_uid` of MariaDB, `@@server_uuid` of MySQL, or none where the server does not tell, so
that one server under two addresses and the panel's own server can be recognised; it needs no right
beyond signing in, and on PostgreSQL a server that revoked the function from PUBLIC answers none;
and `agent_journal`, whether a MariaDB holds the schema `keel_agent` in which a host agent keeps
what it made, which the list of databases also reports as reserved);
the lists of databases, logins and sizes; creating and dropping a
database; creating a login, changing its password, locking, unlocking and dropping it; setting
the client addresses of a MariaDB login; what a login owns; and setting or revoking the rights of
a login on a database. Rights are the flags read, write and change, and a call describes the
desired state: repeating it changes nothing, and a cleared flag takes the right away on existing
and future objects.

- On PostgreSQL a database is created with an owner role `<db>_owner` that cannot log in, whose
  member the panel's login becomes (`WITH INHERIT TRUE, SET TRUE` from PostgreSQL 16). The
  transaction that creates the role also marks it with `COMMENT ON ROLE`, saying that the panel is
  creating that database. The database is created with `ALLOW_CONNECTIONS false`; then, in one
  transaction, as the owner role `REVOKE ALL ON DATABASE ... FROM PUBLIC` and `ALTER DATABASE ...
  ALLOW_CONNECTIONS true`, so nobody enters before PUBLIC is gone, and as the panel's login the
  mark comes off. A create interrupted at any point is finished by a repeat, which goes on only
  from a role that carries the mark for that database, cannot log in, is not privileged, holds no
  rights, has no member but the panel's login and owns nothing but that database; a role or a
  database without the mark is `dbclient.error.exists`, so a database an administrator closed on
  purpose is never reopened. Setting rights on a database with its own owner role repeats the
  revoke from PUBLIC. Read and write are grants on every table, sequence and routine of `public`
  and of the schemas the owner role holds, repeated as `ALTER DEFAULT PRIVILEGES FOR ROLE
  <db>_owner`; each call first takes back every right of the owner role on those schemas and
  objects, `TRIGGER`, `REFERENCES` and `MAINTAIN` included, and grants anew in the same
  transaction, so other sessions never see the login without its access. Change is membership in
  the owner role and is refused on a database whose owner is not a role the panel made. Setting rights at any level
  also runs `ALTER DEFAULT PRIVILEGES FOR ROLE <db>_owner REVOKE ALL ON TABLES, SEQUENCES,
  ROUTINES, TYPES, SCHEMAS FROM <login>` without `IN SCHEMA`, so a default a changer gave for the
  whole database goes with the right and does not keep the login from being dropped.
- A PostgreSQL database is dropped with the owner role the caller expects: it is refused when
  the real owner differs. `DROP DATABASE ... WITH (FORCE)` ends the sessions, then the owner role
  goes. When the database is already gone, a leftover `<db>_owner` is dropped all the same. When
  the role still owns something, can log in, is privileged or refuses to go, the answer says
  `owner_left` with the reason, and the database is gone. `42501` from the drop becomes
  `dbclient.error.busy` only when the sessions are what blocks it: the client asks the server
  whether the owner is its own role and whether sessions of others are open, since the text of
  the error is translated and `lc_messages` is for superusers alone. A login is dropped only when
  it owns nothing and holds no rights. A PostgreSQL login has no client addresses: a call that
  names any is refused with `dbclient.error.unsupported`. On PostgreSQL 14 PUBLIC keeps `CREATE`
  on the schema `public` of every new database: the schema belongs to the bootstrap superuser,
  and a login without superuser cannot revoke it. `Probe::public_schema_open` says so, and the
  server form warns.
- On MariaDB and MySQL rights are `GRANT ... ON db.*` to `'login'@'host'` for every host of the
  list, with `_` and `%` of the name escaped, and are revoked from the hosts that left the list.
  `DELETE HISTORY` is taken back on MariaDB together with the other rights where an account holds
  it; the service needs that right itself to take it back, and without it the call fails with
  `dbclient.error.denied`.
- Rights outlive a database on MariaDB and MySQL: `DROP DATABASE` leaves the rows of `mysql.db`,
  `tables_priv`, `columns_priv` and `procs_priv`. Dropping a database therefore revokes every
  right stored under its name, raw or escaped, on the database, its tables, columns and routines,
  from accounts and roles alike, even when the schema is already gone; a revoke that fails is an
  error, not a warning, and a repeated drop finishes the work. A raw name is a pattern (`a_b`
  covers `a-b`), so a row stored under the raw name that also covers another existing database is
  left and named in `dbclient.error.rights_left`. The rights of a row of `mysql.db` are its
  columns `*_priv`, read from `information_schema.columns` once per session, so a right the client
  does not know by name, such as `SHOW CREATE ROUTINE` of MariaDB 11.3, is still counted and
  revoked. Creating a database is refused
  with `dbclient.error.rights_left` while any account other than the reserved ones holds a right
  on the name, a database pattern that matches it included, so no path creates a database that
  somebody already has rights on.
- Setting the client addresses of a MariaDB login creates the missing accounts with the
  authentication plugin and the stored hash of the existing ones (`mysql_native_password` or
  `ed25519`), so no password is asked; carries the lock and the rights on databases over to them;
  and only then drops the accounts that left the list, so a failure never leaves the login
  without an address, and a failure while copying drops what it created. It is refused for an
  empty list, when the existing accounts differ in password, lock or rights, when one holds
  rights the panel does not give (server-wide, on tables, columns or routines, proxies, roles,
  the grant option, a right on a database beyond read, write and change, a database pattern), and
  when an account to drop is the definer of an object.
  The copy is also refused with `dbclient.error.unsupported`, naming the setting, when an
  account carries anything it would lose: `REQUIRE`, a resource limit, `PASSWORD EXPIRE` or a
  password lifetime, a default role, a second authentication method, or any setting the client
  does not know. The hash is a secret like a password. MySQL keeps `caching_sha2_password`
  secrets that are not copied, so there and on PostgreSQL the operation is not supported. The
  service needs no right beyond those of the form: `CREATE USER` and `SELECT` on `*.*` read and
  write the accounts.
- Setting the addresses is several statements. When it is interrupted between them, the way back
  is to set the rights of the login on each of its databases again, which grants them on every
  address of the list, and then to set the addresses again. Creating a login creates all its
  addresses in one `CREATE USER`; MariaDB does not make that statement atomic, so on a failure
  the client drops the accounts that carry the hash it just set.
- On MariaDB a password goes to the server as a hash the client computes, `IDENTIFIED VIA
  mysql_native_password USING '*...'`, so the password itself never reaches a statement or the
  general log. Two exceptions send the password in plain `IDENTIFIED BY`: MariaDB with
  `strict_password_validation` and an active password validation plugin, which cannot check a
  hash and refuses it; and MySQL, whose default plugin keeps a salted secret the client does not
  compute.
- Locking a login stops new sessions; sessions already open run on.

The boundaries hold whatever the caller asks. Reserved databases and roles (`postgres`, `template0`,
`template1`, `keel`, the maintenance database, the `pg_` roles; `mysql`, `information_schema`,
`performance_schema`, `sys`, `root`, `mariadb.sys`, `debian-sys-maint` and logins that begin with
`keel.definer.`, compared without case),
superusers and privileged accounts, owner roles and the panel's own login are refused for every
change. A privileged account is, on PostgreSQL, a role with superuser, `CREATEROLE`, `CREATEDB`,
`BYPASSRLS` or `REPLICATION`, or a member, directly or not, of a
superuser or of any `pg_*` role; on MariaDB and
MySQL, an account with any server-wide right beyond `USAGE`, any right on `mysql`, `sys`,
`performance_schema` or `information_schema` (a pattern that matches them included), a role or a
proxy right. Changing a password, locking, unlocking, setting the addresses and dropping refuse such
an account, and the list of logins marks it reserved, by the same check. Names are `[a-z0-9_-]`: at
most 63 characters on PostgreSQL, 57 for a database so that `<db>_owner` fits; 64 for a MariaDB
database, 32 for a MySQL login and 80 for a MariaDB one; they are quoted as identifiers all the
same. A client host is `%`, an IP address, an IPv4 subnet or a host name.

A password or a copied hash never reaches an error, a log, a trace or `Debug`: the server text
of a statement that carried one is withheld, statement logging of the driver is off, and
PostgreSQL receives a SCRAM-SHA-256 verifier instead of the password. The client refuses to
connect while `PGSSLROOTCERT`, `PGSSLCERT`, `PGSSLKEY` or `PGOPTIONS` is set, since the driver
would read them. A connection waits 5 seconds.

A PostgreSQL session fixes in its startup options, which outrank `ALTER DATABASE ... SET`, every
setting the owner of a database could put there to change the meaning of the client's
statements: `role` is `none`, `default_transaction_read_only` and
`default_transaction_deferrable` are off, `default_transaction_isolation` is `read committed`,
`search_path` is `pg_catalog`, `standard_conforming_strings` is on, `exit_on_error` and
`transform_null_equals` are off, `local_preload_libraries` is empty, and the timeouts below are
set; on PostgreSQL 17 `transaction_timeout` is cleared right after. The session then checks that
`current_user` is `session_user` and refuses to go on otherwise. Settings that only shape text or
plans are left alone: the client reads typed values and creates no tables or routines. On
MariaDB and MySQL the session drops `NO_BACKSLASH_ESCAPES` from its SQL mode, and on MariaDB adds
`NO_AUTO_CREATE_USER`, so a grant never creates an account; MySQL 8 has no such mode and never
creates one. A session that does not end up in that mode refuses to go on.

A statement waits 10 seconds (`statement_timeout` and `lock_timeout`; `max_statement_time` or
`max_execution_time` with `lock_wait_timeout`), and an operation 60; creating and dropping a
database and setting rights, whose statements may copy, wait for a checkpoint or touch every object
of a database, get 600 seconds per statement and 660 per operation, while waiting for a lock stays
at 10. MariaDB applies `max_statement_time` to DDL as well: `ALTER TABLE` and `DROP DATABASE` are
interrupted with error 1969, and an interrupted `DROP DATABASE` stopped while it took its locks,
before any table went; MySQL applies `max_execution_time` to `SELECT` alone. At most four
connections per server run at once. Changes to one server run one at a time under a lock of the
client, while reads run beside them. A change waits for the lock up to 30 seconds and then fails
with `dbclient.error.busy`; the wait does not count against its own limit. The panel is one process,
and every change goes through its one client, so no lock on the server is needed. A server is one
entry whatever the spelling of its address (`::1` and `0:0:0:0:0:0:0:1` are one), and the entry goes
away when no operation holds it. An operation runs in its own task, so a caller that goes away does
not cut it short. One that runs out of time answers at once, and if it was a change, the lock stays
held until every session it opened is ended on the server (`pg_terminate_backend`, `KILL CONNECTION`
of the service's own thread) and is seen gone. Before ending a MariaDB or MySQL thread the client
checks in `information_schema.processlist` that it is the same session: the panel's login, and a
`TIME` no shorter than the client's own count since it sent the session's last statement, less a
second; a thread that does not match is not ended. If ending fails, the lock is held for the
operation's whole limit, so no second change runs beside a statement that may still run. A server
error becomes a `dbclient.error.*` key with a clipped detail. A connection that breaks after a
session of the operation was open answers `dbclient.error.lost` rather than
`dbclient.error.connect`, so the caller knows a statement may have reached the server. The
`detail` of every error is cut at
2000 characters on a character boundary and may name databases, logins and hosts of the server, so
only administrators may see it. A list is read as a stream and fails past 100 000
rows; every string of the server that goes into an answer, the version included, is clipped.

### Dumps of another server

A database on another PostgreSQL server is copied by `keel` itself, not by the host agent: the copy
needs no right of root, and `keel` holds the password of the panel's login anyway, while the agent
would have to run the program as `nobody` with that password in an environment every process of
`nobody` can read. Two calls serve it.

`DbClient::readable(server, database)` tells before a copy what the login can read. From the
maintenance database it reads whether the login has `CONNECT`, the size, where the server tells it,
the version and the `Shape` of the database, that is, its encoding and its locale with the provider,
which a return needs; without `CONNECT` it stops there. Then, in one session of the database itself:

- the tables and sequences without `SELECT` and the schemas without `USAGE`. System and temporary
  schemas are left out. What belongs to an extension counts only when its rows go into a dump
  (`pg_extension.extconfig`), and a schema of an extension only when it holds such a table;
- the tables whose row-level security applies to the login. `pg_dump` refuses such a table rather
  than lose rows. A partitioned table is not counted for this, since the rows are read from the
  partitions;
- the owners of large objects whose rights the login does not have. This is a warning: a right
  granted on one object is not looked at, and `is_complete` does not count it;
- the extensions only a superuser may create, which a restore will ask for.

Each count comes with the first twenty names. MariaDB answers `dbclient.error.unsupported`.

`Readable::remedies` turns the answer into commands for the administrator of that server, every name
quoted as an identifier. Most give more than the one dump needs, and a screen that shows a command
says what it gives:

- `GRANT CONNECT ON DATABASE <database>` lets the login into that database;
- `GRANT pg_read_all_data`, for tables, sequences and schemas, lets it read every database of that
  server. Rights on the named objects alone are enough for a dump, until a new table arrives;
- `ALTER ROLE <login> BYPASSRLS`, only when a table is guarded, takes the login past row-level
  security in every database of that server;
- `GRANT <owner> TO <login>`, for large objects, which `pg_read_all_data` does not read, gives the
  login every right of that owner, `ALTER` and `DROP` of all it owns included. From PostgreSQL 16 on it
  ends with `WITH INHERIT TRUE`: a login that made the owner is a member of it already, without the
  rights, and a plain `GRANT` leaves such a membership as it is.

A remedy is `ByHand`, names without a command, when the owner of large objects is privileged, that is,
it is or can become a superuser or a role with `CREATEROLE`, `CREATEDB`, `REPLICATION` or `BYPASSRLS`,
or is a member of a `pg_` role other than `pg_database_owner`, because membership in it would give the
panel's login those rights. The same is told for a server older than PostgreSQL 14, which has no
`pg_read_all_data`, though `readable` itself refuses such a server as every other call does.
`SUPERUSER` is never proposed. The commands help a login that inherits the rights of its roles, as
logins do by default.

`DbDumps::dump(server, database, into, watch)` writes the copy into a file and answers its size and
SHA-256.

- The program is `/usr/lib/postgresql/<N>/bin/pg_dump` with the greatest `<N>`; the program and the
  directories down to it belong to root and nobody else may write them, otherwise the next one is
  taken with a warning in the log. Without one the error names the package `postgresql-client`. A
  server newer than the program is refused before the program starts.
- The format is `custom`, packed with zstd, or with gzip where `pg_dump` is older than 16 or was built
  without zstd. Privileges, publications and subscriptions are left out; a table locked for more than
  30 seconds fails the dump.
- The program gets an environment of its own and nothing from `keel`: the address, the login, the
  password, the database and the TLS mode go as variables of libpq, since arguments are visible to
  every user of the host and a database name in an argument could be read as a connection string.
  `HOME`, the service file, the password file and the client certificate point into an empty
  directory made for the one dump.
- The address passes the checks of every other connection, and `PGHOSTADDR` carries the checked
  addresses, so `pg_dump` resolves nothing. `Verify` is `verify-full`, `Off` is `disable`. The ways to
  sign in are those the driver accepts, set by `PGREQUIREAUTH`, which libpq knows from 16.
- The roots are the ones of the system, `/etc/ssl/certs/ca-certificates.crt`, where the driver has its
  own bundled ones. A pasted CA is trusted beside them, as the driver does, and alone on a host without
  that file. An intermediate certificate pasted in place of the root satisfies the driver but not libpq,
  which wants the chain up to a root; the error `tls` then carries the words of `pg_dump` whole.
- `keel` creates the file, mode 0600, and refuses one that is already there. After any failure `keel`
  itself outlives the file is removed; what stays after the end of `keel` is removed by the caller. A
  server behind a socket is refused: it is the one of this host, and the agent dumps its databases.
- A dump gets 15 minutes and a second for every 2 MiB of the database, at most a day; one that needs
  more ends with `dump_timeout`, which names the time and the size, while `timeout` stays for a server
  that does not answer. A dump also stops when less than 1 GiB stays free where the file lies. `Watch`
  carries a question whether to stop, asked twice a second, and hears the bytes written so far.
- A stop, the end of the time, the lack of space and a caller that went away kill the process group
  and wait for its end before the file is removed. When `keel` itself dies, systemd ends the program
  with the service, and a `pg_dump` ended by SIGTERM before `keel` is `dump_stopped`.
- Two dumps run at once, one on a server; the others wait, and a waiting one can be stopped. A dump is
  a connection beside the four of the client.

Any exit status but zero is an error; there is no partial success. The words of `pg_dump` choose the
key: `denied`, `row_security`, `dump_version`, `dump_space`, `dump_stopped`, `busy`, `connect`, `auth`,
`tls`, `not_found` or `dump_failed`. While it connects, names in quotes and the name of the server
choose nothing. The words of the server inside them come in its `lc_messages`, which the login may
not change, so on a server that speaks another language a refusal may arrive as `connect` or
`dump_failed` with the same text. The last megabyte of the words is kept, and at most 1000
characters are shown, from the first error on, with the signal that ended the program if one did,
and nothing of them when the text carries the password.

### Returns to another server

`DbReturns::put_back(server, what, watch)` puts a copy made by `DbDumps` into a new database beside
the present one, which it never touches. `withdraw(server, id, database)` removes what an unfinished
return left and may be repeated. It answers `Withdrawn`: `left` names everything of the return that
stayed on the server and why, and `is_finished` says that the return had come to its end, so the database
is whole, belongs to its owner role and stays. `is_whole` says the same of the database alone: when it is
set and `is_finished` is not, only the temporary login could not be removed. That is how a caller learns of
an end whose answer was lost; `withdraw` never drops such a database. Both are said only of a database whose
owner role carries the comment of the end of this very return, so a whole database of somebody else under
the same name is never taken for its outcome.

A return that failed removes nothing by itself, and the caller calls `withdraw`. The one exception is
`busy`: the database may be whole and only wait for its last step, so the caller repeats `put_back` with
the same `id` instead.

The author of a database controls code that the server runs while the copy is put back: functions in
checks, indexes and materialized views. So the boundary is the login `pg_restore` signs in with, not
the program that starts it, and `keel` runs it itself, as it runs `pg_dump`. The agent would add a
root operation with connections to the outside and nothing to the boundary.

- `pg_restore` signs in as a temporary login, `keel_restore_<id>`, with a one-time password of 32
  random bytes. The login can do one thing: `SET ROLE` to the owner of the new database. Code that
  says `RESET ROLE` becomes a login with the rights of `PUBLIC`. The password of the panel's login never
  reaches the program. The login is valid for the time of the return and an hour more, and after its
  trial it may hold one connection, which is all `pg_restore` opens.
- The new database belongs to a role of its own, `<database>_owner`, which cannot log in. The former
  owner may own other databases, and the code of the copy would get their rights.
- Both roles carry a comment, `keel-dbclient returns the copy <id> into the database <database>`. The
  database is ours only while its owner carries it. The code of the copy can neither set nor remove
  it, since that takes `CREATEROLE`. The end of a return gives the comment of the owner role the ending
  `; finished`, which stays, and from then on `withdraw` leaves the database alone. A database or a role
  with one of these names and without the comment, or with that ending, is refused as `exists` and never
  touched, and so is an owner role that owns anything beside the new database.

A return goes in this order, and everything up to the third step changes nothing on the server:

1. The program is `pg_restore`, chosen by the rules of `pg_dump`. Two returns run at once, one on a
   server, and they do not wait for dumps. The SHA-256 of the file must be the one the caller names.
2. The program lists the copy without a connection and without a password. Only the numbers of the
   lines go into the list for the return, so a name out of the copy is never parsed again. The names of
   extensions and schemas are read from the statements that create them, since the list does not quote a
   name with a space.
3. A server older than the one the copy was made from is refused.
4. The owner is created with its comment, then the database from `template0`, closed to connections
   until `PUBLIC` lost its rights. Its encoding and locale come from the `Shape` of the copy, else
   from the source database if it is still there, else it is `UTF8`. A locale the server does not
   know is an error of the server; no other is put in its place.
5. An extension only a superuser may create is asked for before a row of the copy is in the database,
   so a superuser never runs a command beside foreign code. The answer is `Waiting` with the commands
   for the administrator, built from the names and not from the text of the copy, with `CASCADE` for the
   extensions they need themselves; there is no temporary login at that time. The next call with the
   same `id` goes on from here.
6. The temporary login is created and tried once. When it does not get in, it is dropped at once, since
   no code of the copy has run. When `pg_hba.conf` is the reason, the error `restore_login` carries the
   line to add.
7. `pg_restore` runs. The panel's login does not enter the new database any more. After it the login
   loses `LOGIN` and its password, its sessions are ended, and the comment of the owner role gets the
   ending `; restored`: the content is whole. This touches only the two roles of the return and does not
   wait for other changes on the server.
8. The last step waits up to ten minutes for another change on the server, where every other step waits
   thirty seconds, and a stop ends that wait. It resets, in one transaction, what the code of the copy
   could change as the owner: the settings of the database, the template mark, the limit of connections,
   and the rights of everyone but the owner, with all that was granted on from them. Others lose their
   membership in the login, the login its membership in the owner, and the comment of the owner role gets
   the ending `; finished`. Then the login is dropped. A login that got a right on an object cannot be
   dropped: it stays without a password, without `LOGIN` and without membership, and the answer names
   it.

The next `put_back` with the same `id` decides by what it finds. A database whose owner role says
`restored` gets only the last step. A temporary login means that code of the copy may have run in the
database, so the database and the login are dropped and the return starts anew. A database without the
login is still clean, and the return goes on in it.

`Done` carries `handover`, three commands with which the administrator gives the database to its former
owner: `CONNECT`, membership in the owner role, and that role as the default one in this database. It is
empty when the former owner is gone, is privileged or reserved, or cannot log in.

`pg_restore` 17 and newer always sends `SET transaction_timeout = 0`, which a server older than 17 does
not know. For such a pair the program runs without `--exit-on-error`, and `keel` reads its words line by
line. The first error must belong to that command and come before any entry of the copy; a second error
ends the process group at once and is the reason. The return is good only when the program ends with
status 1, had this one error and says so in its last line. The code of a copy can print a line that looks
like an error, which refuses the return, but not one that makes a failed return look good. In every other
pair only status 0 is good. The program always runs with `--verbose`: from 15 on it names the entry an
error belongs to only then.

A stop, the end of the time and a caller that went away end the process group as in a dump. A step of SQL
that began is finished first, and `withdraw` waits for a return with the same `id` that is still ending.
It ends the sessions of the temporary login, drops the database and then both roles, and touches nothing
that lost the comment, has the one of a finished return or changed its owner. While the database cannot
be dropped, the login stays too: it is the sign that code of the copy ran there. A database a person
renamed stays, and so does its owner role. A return gets the time of a dump, by the greater of the size
of the database and the size of the file.

A session that code of the copy let in with the temporary login outlives the last step, on 14 and 15 with
the rights of the owner. The administrator ends the sessions of the new database before an application is
moved to it.

The keys are `restore_program`, `restore_file`, `restore_version`, `restore_login`, `restore_denied`,
`restore_space`, `restore_stopped`, `restore_timeout` and `restore_failed`, beside `exists`, `connect`,
`auth`, `tls` and `busy`. An error shows the entry of the copy and its first line. The lines `DETAIL`,
`CONTEXT` and `Command was` are left out, since they hold rows of the clients.

What does not come back: the rights of logins, the settings of the database, tablespaces, publications,
subscriptions and event triggers; `left_out` names the first twenty triggers. A copy with functions in C,
with objects of `postgres_fdw` or with rows in the tables of an extension, as PostGIS keeps them, may end
with `restore_denied` and is then put back by hand by the administrator of the server.

## The panel bundle

KeelPanel, the product `panel`, arrived with M5 as `products/panel` and its module crates under
`products/panel/crates/`. A module id is chosen so that its functions, tables, permission keys,
limits and i18n keys all carry its prefix, an underscore of the id reading as a dot in function
names; the crate names stay those of the plan. Every function that owns rows is owned by
account, every change to the host runs after commit or in a task through `keel-host`
([06-host.md](06-host.md)), and a row carries `state` (`pending`, `active`, `error`) with the
tool's output when the host refused it; the rows of `hosting-users` and `hosting-db` keep a key in
its place and `on_host`, whether the agent made the thing ([06-host.md](06-host.md)).
The panel requires the `auth` module, which `hosting-users` names in `requires`: the row action "Sign in as
the user" of its list calls `auth.su`, and a composition without `auth` does not boot.

| Crate | Module | What it keeps |
|-------|--------|---------------|
| `hosting-users` | `hosting` | `hosting_user`: a hosting user is the operating-system account inside the uid range with its home, named as typed under the agent's `names: bare` and `hp_<name>` otherwise ([06-host.md](06-host.md)), with the login that signs it in (`principal_id`, set to null when the login is deleted), a full name and a comment; `HostNaming` in its `api` tells the other modules which, and `HostingHomes` makes a directory in a home for them (see below); `hosting.user.provision`, the form "New user" (see below); the edit form changes the full name, the comment, the address, the password, the shell (an administrator only), the limits and two grants, and gives a row without a login one, new or the account's own user-level owner; `hosting.user.repair`, "Retry" of a row in `error` or left `pending` (see below); `confirmed`, a column the restore of the panel forgets, so that the users are compared with the host at the next start ([09-operations.md](09-operations.md)); `hosting_user_removal`, the accounts of deleted users that wait for their removal, with the problems `hosting.user.removal`, `.removal_not_locked` and `.removal_restored` ([06-host.md](06-host.md#what-the-panel-signs)), so it requires `notify`; `hosting.user.close`, "Delete" of a user together with its account (see below); the limit `hosting.users`; the row action "Sign in as the user" (`auth.su`, first in the row, shown by the row flag `canEnter`); the file manager's `hosting.file.*` |
| `hosting-web` | `hosting_site` | `hosting_site`: a site of a hosting user with its domain, aliases, document root inside the home and PHP version, rendered as an nginx server block and a php-fpm pool, and the key of a zone the neighbour refused after commit in `zone_error`; the document root and the first page of a new site (see below); the limit `hosting.site.max`; the problems `hosting.site.outdated`, `hosting.site.stuck`, `hosting.site.link`, `hosting.site.link_foreign` and `hosting.site.link_unseen` ([06-host.md](06-host.md)); `DnsProvider`, `Sites` and `SiteCertificates` in its `api`; the configuration editor's `hosting.site.config.get` and `.set`; `hosting.site.open_zone` behind the row action "Open in KeelDNS"; a site that forwards to an application, by the internal `hosting.site.publish`, `.retarget` and `.unpublish` (see below); the service kind `hosting.sites` with `hosting_site_service` and the hourly collector `hosting.site.count`, which makes it require `stats`; the modules of PHP, `hosting.site.php.*` (see below), which makes it require `task` |
| `hosting-ssl` | `hosting_certificate` | one certificate per site, issued over ACME HTTP-01 or uploaded, renewed thirty days before expiry, the problem `hosting.certificate.expiring` fourteen days before; after a restore one whose files the host lacks is ordered again or asks for a new upload ([06-host.md](06-host.md)) |
| `hosting-db` | `hosting_database` | databases, users and grants per account on the local MariaDB and on the database servers, owned by the hosting user of the field `owner`, named freely under bare names and `<hosting user>_<suffix>` on a strict host; the database servers of `hosting_database_server`, the local one reached through the agent and the remote ones through `DbClient`, which makes it require `dbclient` and `notify`; the limits `hosting.database.max` and `hosting.database.user.max`; the backup source `hosting_database.dumps`; the problem `hosting.database.server.down`; taking over databases already on a server and releasing them; the hourly job `hosting_database.sizes`, which makes it require `cron`; `RemotePostgres` of its `api`, the PostgreSQL servers of the network and their databases for the copies `hosting-backup` makes |
| `hosting-mail` | `hosting_mail` | mail domains and mailboxes of one system user `vmail`, rendered into the postfix maps and the dovecot passwd-file, and with them the map of who sends from which address ([09-operations.md](09-operations.md), "Sending from mail programs"); MX, SPF and DMARC through `DnsProvider::place`, listed by `hosting.mail.record.list`, published again by `hosting.mail.record.publish` and checked against DNS by `hosting.mail.domain.check` ([07-ecosystem.md](07-ecosystem.md)); the DKIM keys of the domains in `hosting_mail_key`, the job and the problem source `hosting.mail.sign` ([06-host.md](06-host.md#what-the-panel-signs)); the backup source `hosting_mail.maildirs` |
| `hosting-ftp` | `hosting_ftp` | FTP accounts per site, chrooted under the site's document root through vsftpd and PAM, the login as typed under bare names and `hp_<name>` on a strict host; the limit `hosting.ftp.max` |
| `hosting-backup` | `hosting_backup` | per-site archives of the document root, the databases of the site's user on the local MariaDB and on the PostgreSQL cluster the panel installed, and the mailboxes of the site's mail domain; one rule for all sites in `hosting_backup_rule` with exceptions per site in `hosting_backup_schedule`, copies in a storage through `Copies` of `backup`, and separate numbers for the server and for the storage ([06-host.md](06-host.md)); the problem `hosting.backup.problem.unsent`; copies of single databases on other PostgreSQL servers in `hosting_backup_database`, with a rule per server in `hosting_backup_rule`, shown to administrators with the rules and the copies of sites, their returns into new databases beside in `hosting_backup_return`, the sites that wait for their restore in `hosting_backup_rebuild`, and the problems `hosting.backup.database.problem.unsent` and `.unreached`. It requires `backup`, `cron`, `dbclient`, `notify` and `task` |
| `hosting-schedule` | `hosting_schedule` | the tasks an account runs by the clock, in `hosting_schedule_task` and `hosting_schedule_run`, the functions `hosting.schedule.*` over them, the lists handed to the host agent, the limit `hosting.schedule.max`, the setting `hosting.schedule.keep` and the backup source `hosting_schedule.confirmed` ([06-host.md](06-host.md#the-tasks-by-the-clock)); the host agent runs the tasks, and the panel does not read the results yet. Behind the cargo feature `access`, which the default build has and a release does not have yet |
| `hosting-services` | `hosting_service` | the services of the agent's policy with their state, memory and start; start, stop, restart and reload; the problem `hosting.service.down`; the home cards "Server software" (`hosting.service.software`: kernel and package versions through `host.pkg.get`, kept for an hour, the last answer kept while the agent is silent) and "Server resources" (the chart over `host.cpu.busy`, `host.memory.used`, `host.disk.used`), both admin only |
| `dns-local`, `dns-peer` | `dns_local`, `dns_peer` | the two sides of the bridge to `dns` ([07-ecosystem.md](07-ecosystem.md)); `dns-peer` reaches `keel-client` through `keel::client`, depends on the `api` of `hosting-users` and on the `notify` api, requires `hosting_site`, `hosting`, `task` and `notify`, and contributes the task `dns_peer.zone.create`, the pre-check hook on `hosting.site.create` and the problem source `dns_peer.zone.failed` |

The access of the accounts of the sites over SSH is behind the cargo feature `access` of `keel-panel` and
of `keel-bin`, on by default and not yet in the release builds. So far it is the command
`keel panel setup ssh` ([09-operations.md](09-operations.md)); no module has the keys yet.

`hosting.site.create` makes the document root before it writes the server block, so a new site opens
with a page. `HostingHomes::prepare(origin, user, path, page)` of `hosting-users` makes each missing
level of `path` from the home down through `host.home.mkdir`, as the account and with mode `0755`,
and answers `Made` when the last level is new and `Found` when a directory was there. Only after
`Made` it writes the page, `index.html` of `hosting-web`, and only where the new directory holds no
file of that name; a page that could not be written is a warning in the log, since the directory is
there. The root is prepared for a new site, for an edit that changes `root` and for an edit of a site
that is not `active`, which is its retry. On a site whose root is prepared a certificate, a
suspension, a change of PHP or of the overrides never touches the files of the customer. A new root
is at most 16 directories deep; a site that already has a deeper one keeps it.

`HostingTransfer::path(name)` of `hosting-users` names a file in `hosting.transfer_dir`, the directory
that is the root `transfer` of the agent. `hosting-backup` puts a copy that comes back from a storage
there, so the directory is set in one place.

A root that could not be prepared does not keep the pool and the server block from being written, so
a certificate, its renewal and a suspension work on such a site. After them the row goes into `error`
with `hosting.site.error.root`, when a file or a link that leads out of the home is in the way, or
`hosting.site.error.unprepared` for any other cause, which the log names; a server block that was
refused as well leaves its own error instead. While the row holds one of the two keys every write of
the server block prepares the root first, and only a prepared root clears the error. When the server
block was refused as well, its error takes the place of the key, so the next write that succeeds makes
the site `active` even if its root is still missing.

A site restored from a backup gets the files of the archive over the page: an `index.html` of the
archive replaces it, and the page stays when the archive has none.

**A site that forwards.** A row of `hosting_site` with `target`, `http://<address>:<port>`, passes the
requests of its domain to an application instead of serving its root and running PHP; `origin`, such
as `containers:<id>`, names the application and is never sent to a client. There is no column for the
kind of a site: `target` is the kind, and such a row has no `php`. The site keeps its hosting user, its
folder, its certificate, its overrides and its place in `hosting.site.max`. Three functions write the
pair and a fourth checks an address. All are `internal`, so only a module reaches them, through
`call.invoke_internal` ([02-functions.md](02-functions.md)) in its own transaction, and a person, a
token, the control socket, a plugin and a peer get `keel.error.internal_only`; the level, the
permission, the token scope and the account of the principal are checked on top. The `Caller` is not
for them: the site would be committed apart from the row of the module that asked for it.

| Function | What it does |
|----------|--------------|
| `hosting.site.publish` | makes the site for `account`, `domain`, `aliases`, `target` and `origin`, with `dnsZone` and `letsEncrypt` as in the wizard and with `ip` and `ip6` for the records of `domain` in a zone that is there already ([07-ecosystem.md](07-ecosystem.md)); `user` names the hosting user and may be left out where the account has exactly one. A repeat with the same `origin`, domain, aliases and address answers the site that is there, at the limit too: one in `error` is rendered again, and a zone or a certificate asked for the first time is made then, once, as the columns `zone_asked` and `certificate_asked` remember, and a zone the account already has counts as made while one of another account is refused; the domain with anything else is refused as taken |
| `hosting.site.retarget` | moves the site `id` of `origin` to another address |
| `hosting.site.unpublish` | deletes the site `id` of `origin` through `hosting.site.delete`, so its certificate, its FTP accounts and its backups go with it, and answers `{ state: "removing" }`; a repeat is allowed until the site is gone and tries again |
| `hosting.site.admitted` | answers which of up to 100 `targets` a site may forward to, by the rule `publish` applies, so the module that offers an address does not repeat the list of the reserved ports |

`retarget` and `unpublish` answer `not_found` for a site without `target` or of another `origin`, so
an ordinary site never becomes a forwarding one. The edit form shows the address of such a site read-only,
without the root and PHP, and the function refuses another address and a PHP version. A person may
delete the site.

**Deleting a site.** Every site is deleted in steps, whether by `hosting.site.delete`, by
`hosting.site.unpublish` or with its account, and its row goes last: a server block left behind would
go on answering for the domain, and a pool left behind would name an account that is gone. The call
commits the state `removing`. Then the module takes the site off the server: it removes the server
block and reloads nginx, and removes the pools of its PHP versions and reloads each php-fpm. Only when
the agent has done all of it is `taken_down` set, and only such a row is dropped, by a
`hosting.site.delete` of the installation itself, in one transaction with the certificate. The files
of the certificate are removed after that commit, so no server block ever names a file that is not
there. `Sites::taken_down` tells `hosting-ssl` which sites are off the server and holds their rows
until the transaction ends; the order of the hooks does not matter.

While the agent does not answer or refuses a step, the row stays in `removing` with the error, and
its certificate stays too; every step may be repeated. The module tries again by itself, after 30
seconds and then more rarely, up to once an hour, and at every start. The problem
`hosting.site.stuck`, critical and for the admins alone, names the site and the error until the row
is gone. The FTP accounts and backups of the site go with the first step. A site in `removing` keeps
its domain and its place in the limit, its hosting user is not deleted before it
(`hosting.site.error.user_busy`), and it refuses an edit, own lines, another address, a repeat of
`publish`, a certificate, ordered or uploaded, and a new FTP account with
`hosting.site.error.removing`. `Sites::claim` gives that answer to another module and holds the row
of the site until the transaction ends, so the site cannot begin to go before the certificate is
`pending`. An order that was queued before asks again before its first step, and the orders the
panel repeats by itself pass such a site over. The deletion of an account takes its sites off the
server before the certificates go and fails, to be repeated, when a step was refused. A program that
is not installed any more has nothing to take off, so a site of a removed PHP version can be
deleted.

A site that forwards has one more step before these, since its server block would go on sending the
domain of one customer to a port that another one has by then: the block is rendered without an
address, with `503` for every request, and when the agent has accepted it `target` is cleared. That
block needs nothing of the hosting user: when the user is in `error` and has no home to name, the
block leaves out `disable_symlinks`, which guards files the block does not serve.

A change of a site that is there, a suspension and a resumption among them, that did not reach the
agent leaves the site in `error` and is tried again by itself at the same pauses, without a restart
of the panel. Only a write that has to prepare the root as well, as for a new site, waits for a
person to repeat it.

A render records its outcome only for the address it was made with, compared in the same `UPDATE`; a
row that has another one by then, or is being removed, is rendered again. A site is therefore never
`active` with an address its block does not have.

Which addresses are admitted is a rule of [06-host.md](06-host.md), and it is checked again at every
render, so an address that came into the table past the panel puts the site into `error` and leaves
its server block as it was. A backup of the site holds its files and not its address, and a restore
leaves the address the site has now: the port of an older one may serve another customer.

**PHP modules.** The page is the form `hosting.site.php.module.save`, for administrators, with two
sections that fold. "Versions" counts the sites on the PHP version of the server next to its title
and holds a table with that one version, its exact build and the system the agent reports
(`host.system.info`), with the box "Installed" locked; under it stands that the server carries this
version only and that another needs one more package source, which only root can allow. "Modules of
PHP" is the table of the modules of the program `php` in the catalogue of the agent
(`host.software.list`, [06-host.md](06-host.md)), a box per module and what it is for. A box is
locked when the module can be neither installed nor removed, and its row then says why: the line
root has to add to `agent.yaml` or remove from `software.deny`, or that it is a part of PHP. The
form reads
`hosting.site.php.modules` and takes the rows from `hosting.site.php.release.options` and
`hosting.site.php.module.options`. The panel holds no list of its own: the agent checks the names,
the packages and the policy again. The page is behind the number of installed modules in the row of
PHP in the components, while PHP is installed, whether it runs, rests or is there only in part.

Save compares the boxes with what is installed and changes only the difference. It is refused while
the installer has a job, so the same press twice makes one task, and when nothing would change, so
PHP is not restarted for nothing. The answer of `hosting.site.php.modules` carries, inside the
locked row of the version, the modules installed at that moment; a save made after they changed is
refused with `hosting.site.error.php_changed` and changes nothing. The form sends only the ticked
rows, so in a save that carries that list (`versions[].seen`) a module that is not named is one
whose tick was taken away, and it is removed. A call without the list, through the API or
`keel ctl`, changes only the modules it names: `installed: true` installs one, `installed: false`
removes it, and the others stay as they are. Taking a tick away removes the module
without a further question, the forms having no confirmation; a warning on the page says that the
sites needing it stop working and that sites may not answer while PHP restarts. The agent either installs or removes
in one job, so when both are asked the panel starts the removal and the internal task
`hosting.site.php.module.follow` starts the installation after it, both in one task. A policy that
does not allow a module to be installed refuses the whole save before anything is removed. A failed
removal ends the task and nothing is installed. The task is resumable and limited to its own name in
scope. A silent agent is borne for a minute, as while following a job, and an agent busy with another
job is waited for. When the task fails or is cancelled before the second job starts, its log names
the modules that are not installed. It follows a job by its id. Before it starts the second job it records in its checkpoint that
it is about to, and after the start the id. After a restart of the panel it follows the recorded id;
with the intention alone it asks for the whole second part again, which the agent takes for modules
already there too; with neither it installs what is still missing.

The functions belong to the web server, so a turned off or hidden web server refuses them with
`keel.error.component_off`, while a task that already runs goes on. After the packages change the
agent checks the configuration of every installed php-fpm and restarts the ones that ran, not
reloads them: requests in flight are cut and the sites answer with errors until the new processes
listen. A php-fpm that was stopped stays stopped. When both are asked PHP restarts twice.

**Database servers.** Every database and database user of `hosting-db` belongs to a row of
`hosting_database_server` by `server_id`. The migration that brought the table inserts the row
`local`, the MariaDB of the host reached through the agent, and gives every row that was there the
server `local`; a name stays unique across the panel as well as on its server, so a binary of the
previous version keeps writing. The row comes and goes with the program ("MariaDB on this host" below).
The functions
`hosting.database.server.{list,get,create,edit,check,delete,forget}` are `Level::Admin`;
`hosting.database.server.options` gives the id and the name of every server, except the MariaDB or the
PostgreSQL of this host while it is turned off alone, to whoever may create databases. Create, edit and
check ask the server in a `before` hook on the pool, so no transaction is open while the panel waits on another server; the hook
has four seconds of the five a hook may take, puts its findings into a parameter the
schema hides, and the handler refuses to run without
them or when they were found for another address. A server that cannot be reached, refuses the
login, runs a version below the minimum or lets the login create neither databases nor logins is not
saved, and the refusal stands at its field. The password is sealed with `SecretCipher` and sent to
the address it was typed for: an edit that changes the address, the port, the login or the
encryption without the password is refused before any connection, and an empty password keeps the
sealed one. An edit that changes the address or the port and does not name `tls` never takes a stored
`off` along: the server there is verified. `Probe.identity` refuses a server added again under another address, naming the first; a
server that reports none is kept with a note. The list shows what the last check found: the version,
missing rights, a superuser login, an open `public` schema, TLS off and the panel's own PostgreSQL,
whose database and role are never offered or changed. A check that finds the server silent sets
`state = error`, which the problem source reports to administrators until a check finds it again. A
server is deleted only while no database or database user of the panel is on it, a row being
inserted at that moment included, and `local` never. With such rows the deletion is refused and
never forgets one. Its `before` hook asks the server only to choose the text: `.error.in_use` when
it lets the panel in, `.error.gone`, which names the way on, when it is lost. Lost means that within
the four seconds of the hook there is no connection or no answer, the panel never connects to the
address, the sign-in is refused (MariaDB's refusal of the panel's address, 1130, is one), no TLS
connection comes about, or another identity than the stored one answers. None of these proves that
the server is gone: it may be slow, and the `server_uid` of MariaDB depends on the MAC address and
the port, so the same server on a new network card looks like another one. So the way out of the
panel for every lost server with rows is the action "Forget a lost server",
`hosting.database.server.forget { id }`, which asks for the name of the server to be typed and says
that a server may be alive. It asks the same question, refuses with `.error.in_use` a server that
lets the panel in, one that broke off or timed out afterwards included, and otherwise takes the
databases, the logins, `suspended` and `behind` ones included, and their rights together with the
server, whether taken over or created by the panel. The transaction holds the server row, refuses
with `.error.changed` when it changed since the question, and sends nothing. It takes the locks of
the names of all the rows first and so waits for a hook that is on its way to the server; a row that
is `pending`, being made or being dropped, refuses it with `.error.unfinished`. The audit gets one
event more under the same request, whose `params.forgotten` names the databases, the logins and the
rights. A `lost` in the parameters of a caller of the deletion, whatever its form, is refused with
`.error.forged`. A MariaDB that holds the journal of a host agent is refused at create, edit and
check: its databases are kept by the agent of that host. An edit that finds another identity than
the stored one is refused while databases or users of the panel are on the server, naming them: the
new server is added, its databases taken over there and released here; with no rows the edit goes
through and stores the new identity. On the panel's own PostgreSQL (the same identity) the role of
the panel itself is refused as the login.

**PostgreSQL on this host.** `hosting.database.postgresql.install { port, php }`, for administrators,
puts a PostgreSQL cluster of its own for the clients on the host; the cluster of the panel is never
touched. The form reads `hosting.database.postgresql.defaults`: a free port from 5433 on, the port of
the cluster when there is one, and whether PHP is installed without its `pgsql` module, which the
form then offers to add. A program the policy of the host agent does not allow is refused by both
with `hosting.database.postgresql.error.not_allowed`, which names the setting and what root has to
add, or, for a program that `software.deny` names, with `hosting.database.postgresql.error.barred`,
which names what root has to remove, so the form shows the reason and no button. MariaDB has the
same two keys. The submission only queues the internal
`hosting.database.postgresql.setup`. It, the removal and both tasks of MariaDB share one task class,
`hosting_database.engine`, so two submissions run one after the other, and it goes by what it finds: it
follows a change of the software that is still
running, has the agent install the cluster, which on a ready one only writes the files of the panel
anew, registers the server, and adds the module last, when asked and missing. So a module that fails, or a task cancelled before it, leaves a server the panel
uses and can remove; the task ends as failed or cancelled and its log says that only the module is
missing. Repeating the installation after a failure, a cancellation or a restart of the panel finishes
it, whichever step was the last. A cluster that is already there keeps its port, and the log names
both ports when the form asked for another one.

The registration writes an ordinary network row with `cluster` set to `17/clients`; a unique index
allows one such row, and `api::local_postgres` gives its id. `host.postgres().login()` sets a new
random password with every call and names the directory of the socket. The panel signs in through that
socket only, never at the port on the loopback: while the server is down any local process may listen
there, and the driver answers a request for a clear-text password. The directory is in the column
`socket`, which is set exactly when `cluster` is, comes from the agent alone and is no parameter of
any function. Wherever the panel names the address of this server, in the list of servers, in the
answers of `hosting.database.server.get` and in the log of the installation, it names that directory
as the host together with the port, `host=/run/keel-panel-pg port=5433`, since the clients are safe
on the same road only. The screens of the clients name the server and no address. The panel takes the password only for a loopback address, seals it into the
row and puts it nowhere else: not into the parameters or the log of the task, the audit or an error.
One lock around the call and the write, in a task of its own that a cancelled request does not
cancel, keeps the stored password the last one set. When the server refuses the sign-in, a check and
the hourly job ask for a new password once and look again, except while the server is turned off alone.

The row works like any other server, for databases, logins, rights, sizes, taking over, suspension
and deletion of an account. It cannot be edited, deleted or forgotten
(`hosting.database.server.error.cluster`). `hosting.database.postgresql.remove { id }` refuses while
a database or a database user of the panel is on it, marks the row with
`hosting.database.postgresql.error.leaving`, so nothing new is put there, and queues
`hosting.database.postgresql.dismantle`. The `id` is that of the row, or `postgresql` for what an
installation left behind before it had one; that id is refused with
`hosting.database.postgresql.error.changed` once there is a row. A `before` hook takes down the
state of the program the removal is asked for in, and the task, which may have waited for an
installation, compares it before it touches anything: another state than that one or `absent`, a row
that has appeared, or one whose mark an installation has taken off ends it with the same error, so a
removal never deletes a server that was made after it was asked for. A removal that goes on after a
restart of the panel takes the `partial` state it has made itself as well. The task goes by the
state of the program in the software list: unless that is `absent` it asks the agent to remove it,
and the row goes only when the list says `absent`. A `null` from `host.postgres.cluster` is not
taken for that, since an unfinished cluster answers it too. A cluster that is `foreign`, one that
was spoiled by hand, refuses the removal with `host.error.foreign` and the reason of the agent,
asked in a `before` hook and again in the task, so the row and a mark an earlier removal has left
stay as they are. A removal that fails while the program is still `installed` takes the mark off and
checks the server. One that leaves it `partial` keeps the mark, and removing again finishes the
removal, or installing again undoes it; but when the job of the agent has not got past its step
`check`, or never started, nothing was changed, and the removal takes back the mark if it has set it
itself. So a configuration that is not of root, which the agent does not remove, does not close the
server to new databases. The mark also stays when the answer of the agent leaves open whether the
job began, when a restart of the panel came in between, and when a drain interrupts the removal,
even before that job, since the same task goes on after it. While Databases is turned off both the
installation and the removal are refused. A removal already queued when the part is turned off asks
the agent for nothing, takes the mark off without a look at the server and raises no problem. While
the part is stopped the server counts as one of this host, as the local MariaDB does: the hourly job
sends it nothing but the locks it owes, a lock it does not take waits and so does every unlock, both
are sent when the part is on again, an account with rows on it cannot be deleted, and a site whose
user has databases there is neither backed up nor restored.

A PostgreSQL that is turned off alone is neither installed nor removed, with the same two errors as
under a part that is off, `hosting.database.postgresql.error.off` and `.remove_off`. The removal takes
the lock of the table and `FOR UPDATE` on the row, counts, and only then asks `recorded_off`, so of a
removal and a Turn off the second sees the first.

**MariaDB on this host.** `hosting.database.mariadb.install { php }` and
`hosting.database.mariadb.remove { id }`, for administrators, do for MariaDB what the two functions
above do for PostgreSQL, with the same rules for the policy, the task class, a repetition, a mark that is
taken back or stays, and the state a removal was asked for in. The internal tasks are
`hosting.database.mariadb.setup` and `.dismantle`, the form reads `hosting.database.mariadb.defaults`,
which offers the module `mysql` of PHP, and the texts are `hosting.database.mariadb.error.*`. What is
different:

- There is no port, no cluster and no password: the agent signs in as root through the socket, and the
  server is the row `local` with `via = agent`. The task writes that row only after the job of the agent
  is done. A row that is there keeps its name, loses only the mark of a removal and gets a new
  `updated_at`.
- The `id` of a removal is `local`, or `mariadb` while there is no row.
- The removal has a dialog of its own, `hosting.database.mariadb.removal`, which says that the data in
  `/var/lib/mysql` and the settings in `/etc/mysql` stay on the disk. Nothing in the panel or in the
  agent deletes them. While the panel has a database or a database user there, the dialog and the
  removal are refused with `hosting.database.mariadb.error.in_use`, which says to delete them. The
  refusal of Turn off has a key of its own, since it also advises to turn off Databases as a whole, and
  that would take Remove away. Databases and accounts the panel does not know are looked for by the
  agent, `host.error.held` ([06-host.md](06-host.md#installing-and-removing-mariadb)).
- A MariaDB that is turned off, alone or with Databases, is neither installed nor removed
  (`hosting.database.mariadb.error.off`): a server that does not run cannot be asked what it holds. The
  removal takes the lock of the table and `FOR UPDATE` on the row, counts, and only then asks
  `recorded_off`, so of a removal and a Turn off the second sees the first.
- While the row is leaving it takes nothing new and is not offered, and the hourly job does not measure
  it. Without the row a call that names `local`, or no server, gets
  `hosting.database.error.engine_absent` at `server`, never another server.

A row whose MariaDB is gone, since root removed it or a removal broke off after the packages went, is
erased by the hourly job, with the mark of a removal or without it. For a removal that broke off there,
the list of components says `Absent` and offers Install alone, which puts MariaDB back and takes the
mark off. The job erases the row only when all of this holds: the agent answers within 15 s that
`mariadb` is `absent`, no job of the software is running, no database and no database user of the panel
is on the row, and `updated_at` is what it was before the question. The last two are looked at under the
locks a registration takes. An agent that does not answer or does not list the program, `partial` and `foreign`
erase nothing, and while MariaDB or Databases is turned off nobody is asked. So nothing changes on a
host where the installer of the panel put MariaDB: the server is there, and an empty row stays until
somebody presses Remove.

**Databases already on a server.** `hosting.database.unassigned.list`, for administrators, asks
every server, the network ones through `DbClient` and `local` through the agent's `database.list`,
outside of any transaction, except a server of this host that is turned off alone, and lists the
databases no row of that server names, with the owner on the server, the size and the encoding;
reserved and system databases, templates and the database of
the panel itself never appear (when the panel or the server cannot tell its identity, a database of
the panel's name is hidden on every PostgreSQL), and a server that does not answer becomes a note.
At most four servers are asked at a time.
The databases of `local` are shown without "Take over": a request of the panel never writes into
the journal of the agent. `hosting.database.adopt { server, names, owner, logins }` takes as `names`
bare names or the keys of that list, `<server>/<name>`; `server` may be left out and is then the one
of the keys, and keys of two servers are refused at `names` with `hosting.database.error.one_server`.
The form picks `names` from `hosting.database.unassigned.options`, for administrators: the databases
that can be taken over, each with its key as the value and its server as the hint; a key given as
the search or in `values` is labelled without asking the server. The form has no field for the
server, as the keys name it, and opens from the list with `logins` on, which a call that leaves it
out does not get.
A server that is turned off alone is refused with `hosting.database.error.engine_off`, before it is
asked and again under the lock of its row. It reads the server
in a `before` hook within four seconds (probe, databases and, for `logins`, logins), the handler
refuses to run without that finding, when the server row changed meanwhile or when another identity
answered, and then only inserts rows: `origin = adopted`, `owner_role`, `encoding`, `size`,
`state = active`, `on_host = true`. Not a statement goes to the server. A name is refused alone
(`taken`, `own`, `gone`, `hidden` for reserved, templates and databases closed to connections,
`name` outside `[a-z0-9_-]{1,63}`) while the others are taken; with `logins` the login that owns
the databases joins as an adopted database user without a password, with read, write and change on
them, unless it is the panel's own role, a superuser, reserved, unable to log in or a user of
another account. An owner reaches everything its role reaches, so three more rules guard the
accounts from each other, checked under the locks of the names. The login is taken over only when
every database its role owns on the server is, after this call, a confirmed row of the same account
there, else it is refused with `other_database`, naming the first that is not. A database whose
owner is already a database user of another account, or owns a database of another account, one
taken over as well as one the panel made, is refused with `owner_foreign`; a row the server refused
(`on_host = false`) does not count. One role serves one account: its password, set while its login
was in the panel, stays valid after the login is released. The price is that the databases of one
role cannot be divided between accounts until an administrator of the server changes their owner
there. The other way round needs no check:
the owner role of a new database is `<db>_owner`, `<db>` is unique among the rows of the server, and
a role of that name that already owns another database makes the server side of the creation answer
`dbclient.error.exists`, since a creation goes on only from a role it marked itself that owns
nothing but that database. A login that is
a member of any role is refused with `member`, since it could `SET ROLE`. And a login the panel may
not alter is refused with `unalterable`, since a suspension could not lock it: the login of the
panel has to be a superuser or hold `CREATEROLE` and, from PostgreSQL 16 on, `ADMIN` on the role,
given by `GRANT <owner> TO <login of the panel> WITH ADMIN OPTION`; once it is given, the database
is released and taken over again with its login. A role named `<db>_owner` that owns `<db>` is
reserved even when it can log in, as the panel never locks an owner role, and its login is refused
with `hidden`. A login taken in a later call gets its rights on every database of the account its
role owns there, those taken before it included. A refusal carries the values its
text needs in `params`. No login is taken over from MariaDB, whose databases have no owner. The limits of the account do not refuse an administrator; the answer names every
limit the account is now over. `hosting.database.release` and `hosting.database.user.release`, for
administrators, delete adopted rows with their grants and touch no server; a row the panel made is
refused. A database is not released while any login but its owner (`owner_role`) has a right on it, one taken
over as well as one the panel made, in any state of that right
(`hosting.database.error.release_rights` names those logins), as the right would stay on the server
with nobody to take it away. A login is not released either while it has a right, in any state, on a
database it does not own (`.user_release_rights` names those databases). Taking such a right away
ends when the server answers `not_found` and its own lists no longer hold the database or the login:
the row of the right goes and the release is free. A taken-over login in `error` can still give
rights up, by an edit that does nothing else. A login is not released while it is `suspended`,
`behind` or its account is out of service (`.release_locked`), as nothing would unlock it. When an
account is removed, its taken-over logins stay on their servers as they are, and the log of the task
names them in three groups: locked ones, which an administrator of that server opens by hand with
`ALTER ROLE <login> LOGIN`, active ones, which can still sign in, and those whose lock no server
confirmed. The rights of an adopted login on a database its role owns are those of an owner: an edit
that changes or removes them, and "Apply again" on a login that has no other right, are refused with
`.owner_rights`, "Apply again" passes over them otherwise, and the options of the matrix name all
three as `locked` once the login holds them. "Delete" is not offered on adopted rows.
`hosting.database.list` shows the owner, the server with its version, the number of users and the
size, filters by server and sums the sizes of the page, and its footer "Sizes as of 11:00" names the
oldest measurement of the page in the time zone of the reader, with the day when that is not today;
administrators get the button "Unassigned databases" with the number of them. In the list of them
the rows that can be taken over are selected and "Take over N" opens the form with their keys. An
adopted login is suspended as any other: the suspension of its account locks it on its server, its
open sessions stay, and the form that takes databases over says so.
The name of a database and the row action "Users of the database" lead to
`hosting.database.user.list` with `database` in its scope, which shows the database users that hold
a right on it and names it in the heading; a database outside the accounts of the caller is not
found. "Release from the panel" is a batch action of both lists.

**The hourly job.** `hosting_database.sizes` takes one server at a time, and a server that fails
does not keep the next one waiting for more than its own limits. A network server is asked by the
code behind `hosting.database.server.check`, without a call of that function, so the audit gets no
row per server and hour, while state, version, `checked_at` and the problem of a silent server come
from one place. Then the job reads the databases and the sizes, fifteen seconds each; `local` is
measured through the agent. A server that does not answer keeps the former figures with their
moment. An empty row `local` whose MariaDB is gone is erased there instead ("MariaDB on this host").
The databases that `hosting.database.unassigned.list` would show are counted into
`unassigned_count` of the server row, `NULL` until the first count; taking over and releasing
correct it after their commit, never below zero, and the next hour counts again.
`hosting.database.unassigned.count`, for administrators, answers `{ count }`, their sum over the
rows or `null` when nothing was counted yet or the sum is zero, and asks no server.

**A lock or an unlock that did not arrive.** What a login owes its server outlives a silent server
and a restart of the panel in two steps. The kernel stores the state of the account in the
transaction of the suspension or the resumption and calls the module after it, so the call of an
administrator never waits for a row held by a slow server. The module then turns the logins and marks
each of them `behind` in one transaction; the mark goes in the transaction that holds the row of the
login while the server answers the lock or the unlock, so a later change of the account waits for
that row and marks it anew. The job begins with the accounts: a login that is still `active` while its
account is not in service, or `suspended` while it is, missed the call of the module, and is turned
and marked there. Then, between the question to a server and the stored answer, the job sends again to
every login that is `behind` or in `error`, locks before unlocks, on `local` too, save a login of a
network server in `error` with `on_host = NULL`, whose name may be a role of somebody else there, and
the account as it is while the row is held decides between lock and unlock.
A server that does not answer, or answers with another identity, gets none. The client on this host
that finds no MariaDB (errors 2002, 2003, 2006 and 2013) is a silence too. After three silences in a
row the rest of its logins waits for the next hour. A refusal is an answer: it
turns the login `error` with its key, and a login in `error` is tried every hour. A refused lock
takes the mark. A refused unlock leaves it, as the login is still locked there and may not be
released, unless the server answers `not_found` and lists its logins without this one. A server in
`hosting.database.error.lock_unreached` leaves that state with the first check that finds it well
and none of its logins `behind`; until then "Check", an edit and the job renew what they found and
leave the state.

**Databases on a server.** Every create, drop, password, lock, unlock and right goes one road,
chosen by the row of the server alone: the agent's `mariadb.exec` for `local`, `DbClient` for a
row with `via = network`. Both roads keep the rules of the agent's
([06-host.md](06-host.md#account-names-and-homes)): `on_host`, the advisory lock of the server and the
name from the call until the answer is stored, the rows held `FOR SHARE` while a right, a password
or a lock is on its way, and no drop while another row of the name is made. `on_host` turns `true`
when the server made the object, and a first attempt that failed gives `false` when it proves that
nothing was made and `NULL` otherwise. The proof is a taken name or a key of `NOTHING_MADE` in
`road.rs`: the keys the client answers before the creating statement leaves
(`dbclient.error.connect`, answered only while no session of the call was open, `.auth`,
`.environment`, `.host`, `.public_address`, `.name`, `.client_host`, `.password`, `.reserved`,
`.rights_left`) and those with which the server refuses the statement as well (`.busy`, `.denied`,
`.unsupported`, `.not_found`), after which the client undoes what a creation of several statements
had made. A timeout, `dbclient.error.lost` (the connection broke after a session was open), `.tls`,
which a broken record can raise in an open session, `.server` and `.internal` prove nothing. A
retry that fails says nothing about the first attempt and leaves `on_host` as it was, on both
roads. A call to
a network server holds one pool connection with its transaction for as long as the client waits:
up to thirty seconds for the change lock of the server and up to the client's statement limit
after it. The module lets at most `(pool - 1) / 2` such hooks run at once, so the panel keeps
half of its pool for everything else; a hook of the local server does not count.

A right is three flags, read, write and change, each completing the one before: change brings
write and write brings read. The agent sends them with `privileges.set` and the hosts of the
login, `DbClient` with `set_access`; the grant rows made before carry all three, and
`databases: [id]` in a form still means all three. On PostgreSQL the panel makes each database
with the role `<db>_owner`, kept in `owner_role`; change is refused with
`hosting.database.error.change_owned` on a database that another role owns. A grant row keeps what
was asked and says `pending`, `active` or `error` with the key of the refusal, so a right the
server refused is never shown as given. A right taken away keeps its row, with no flag set, until
the server confirms it, save on a database the server never had (`on_host = false`): nothing was
sent there, so the row goes at once. `hosting.database.user.list` names and counts the database of
every row and says `hosting.database.error.rights_left`, with the databases whose rows are in
`error`, whatever flags they hold, in the error of a database user that has no other: a narrowed
right the server refused may still be the wider one there. A row a restart left `pending` turns
`error` with `hosting.database.error.interrupted`, as databases and database users do.
"Apply again" (`hosting.database.user.apply`) sends every
row once more, and a right whose database is not working turns `error` with
`hosting.database.error.database_unusable` instead of staying `pending`. An edit that names
neither `rights` nor `databases` leaves the rights as they are, and an edit of a database user
that is not working answers `hosting.database.error.repair_first`, as "Apply again" does. A
database user of MariaDB on a network server has the client addresses it was given, `%` only when
typed; a change of addresses sends the rights to the old ones, moves them and sends the rights
again; PostgreSQL takes none. The agent sets the addresses of a local login only through its
rights, so a local login without a right on a working database refuses a change of
addresses with `hosting.database.error.hosts_alone`, whether the edit names its rights or not.

The forms that create a database and a database user ask `hosting.database.recompute` when the server
or the owner changes. It only reads: the database users and the databases of that server, of that
owner and within the accounts of the caller, at most 200 databases and 100 database users, `more`
saying which list was cut; what the form has already chosen is listed beyond the limit as long as it
belongs there. The form that edits a database user offers the databases of its owner on its server
and every one it already has a right on, in any state and without a limit. A database that is not
working keeps its name there and has its missing rights `locked`: nothing is sent to it, so an edit
may only keep the rights on it as they are or take them away altogether, and answers
`hosting.database.error.unready_rights` to one that widens or narrows them and
`hosting.database.error.unready` to a first right on it. The list `rights`
of an edit is the whole of what the login keeps, so a database left out of it loses its right.

`hosting.database.create` takes a server, the hosting user, the name and, at will, a new database
user or an existing one with its three flags. Both limits are checked under the lock of the
account in one transaction, and one hook after the commit makes the database, then the login, then
the right, each step writing its own state and the next starting only on success. A name is
refused when it is a database or role of the panel itself on that server, a system name of the
engine, or the `<x>_owner` of another row. `hosting.database.repair` and the "Retry" of a
database user go on from the step that failed. A row in `error` with `on_host = true` whose
creation finds the name taken becomes `active` again, a database of a network server only when the
server still lists it under the owner role the panel expects, and a login gets its rights sent
again; with `NULL` or `false` a taken name stays a refusal, so a retry takes over nothing the
server did not confirm. A login that was never confirmed asks for its password once more, since the
panel does not keep it.

The forms of a new database and of a new database user read `hosting.database.defaults`, which fills
in `server`: `local` while MariaDB is there and on, otherwise the first server, in the order of the
options, that is `connected` and is not being removed. It takes the rights and the servers of
`hosting.database.server.options`, so it never names one the options do not offer, and those options
find a server by its id too, so the field shows a name at once. With no such server the field is empty
and has to be filled in; when there is no server to offer at all, `serverHint` says so under the field
(`hosting.database.server.empty`, through `helpFrom`). A value that is read wins over a parameter of
the screen ([08-frontend.md](08-frontend.md)), so a form that needs to open with a given server has to
settle that order first.

A deletion sends the drop only for what the server confirmed: `on_host = true`, or `NULL` in a
working state, the rows made before the column. A row with `false` or still `pending` sends none,
and a row with `origin = adopted` none ever, its account's removal included; a deletion of one is
refused with `hosting.database.error.adopted` or `.user_adopted`, to be released instead. `NULL`
in `error` sends the drop on the local server, where the journal of the agent decides
([06-host.md](06-host.md#mariadb-names-and-the-journal)), and sends none on a network server,
whose objects no journal of the panel marks. The drop sends the owner the panel expects, and a
login goes only once it owns nothing on its server (`hosting.database.error.owns` lists what is
left). A login the server no longer has counts as dropped, once the server has listed its logins
without it: the same key `dbclient.error.not_found` also stands for a missing maintenance
database, and that one keeps the row. On a network server the row stays until the server answers:
the deletion turns it
`pending` with `hosting.database.error.dropping` and `on_host = true` under its lock, so it is
neither granted, edited nor retried, and a second deletion adds nothing; the hook drops and then
removes the row, and a failure leaves it `error` with `on_host = true` and the key, so it can be
deleted again. A restart in between leaves `error` through `hosting.database.error.interrupted`, and
it can be deleted again as well.
The removal of an account does not wait: its rows go at once and the drops follow the commit, so
what a server keeps shows among its unassigned databases.

A suspension or a resumption takes every login of the account the server may hold, whatever the
state of its row, one being deleted included, save a login of a network server in `error` with
`on_host = NULL`: it is neither marked `behind` nor sent anything, by the condition the hourly job
uses, as its name may be a role of somebody else there. The account as it is when the statement
leaves decides between lock and unlock. The lock holds the name before the row, as the drop does, so of
the two the second starts when the first has its answer. A login still being made is locked by its
own hook; when a restart cuts that hook or a deletion, the start of the module sends the lock to
every login in `error` with `hosting.database.error.interrupted` whose account is not in service,
save, by the same condition, one of a network server with `on_host = NULL`,
in a task of its own, so a silent server does not hold the start, and repeats it after the pauses
of `lock_pauses` while the agent does not answer. A row in `error` keeps its error,
one being deleted its mark, and a definite refusal (`dbclient.error.mixed`,
`dbclient.error.not_found`) turns a working row into `error` with its key. A network server that
does not answer does not hold the account up: the lock is sent again after the pauses of
`lock_pauses`, the logins of one server one after another, so the repeats of a server hold one
place of the hooks; when the pauses of a login are spent the server turns `error` with
`hosting.database.error.lock_unreached`, which raises its problem, and the hourly job goes on from
there. When the database of the panel
refuses that mark, the repeats log it and go on, and a server whose repeats end in any way, a panic
included, is free for the next lock. A lock refuses new sessions,
while those already open stay. The backups of sites cover the databases of this host: the local
MariaDB and the PostgreSQL cluster the panel installed, which `local_postgres` of the `api` names. A
backup names the databases of other servers it left out and why in its task, and so it does with a
database of that cluster that does not belong to `<name>_owner`, taken over from another role, or
whose name the panel would not give. A restore names the same way each PostgreSQL database of the
backup it leaves alone. A database that cannot be dumped, of either engine, fails the backup, whose
row turns `error`; the older archives of the site are removed only after a backup that succeeded, or once
their copies have arrived in a storage. The
databases of that cluster are kept apart from those of MariaDB in the row (`postgres`), in
`manifest.json`, which also states the size of each, and in the archive (`postgresql/`), which a
version without them skips. A restore puts a PostgreSQL database back as a whole, what was made in it
after the backup included, and gives its logins the rights they have in the panel at that moment,
those changed while the host worked among them, through `catch_up_postgres` of the `api`; rights
granted or revoked with SQL inside the database are lost, and the confirmation, read from
`hosting.backup.preview`, says so when the backup holds such a database. The same preview names
in a warning banner, before anything starts, the databases of the backup, of either engine, that
a restore would skip now; it names none when the site of the backup is gone, which the restore
itself refuses. The backup source
`hosting_database.dumps` covers the local MariaDB only. The `detail` of a client error is kept in a
column apart and shown to administrators only; no password reaches an answer, an error, a task, the
audit or a log line.

`hosting.user.provision` is a reseller-level form under `keel.account.manage` that also requires
`hosting.user.manage` before it calls anything. In the caller's transaction it calls, each through
`call.invoke` so that each keeps its own permission, guards, limits and refusals,
`keel.account.create` (a `user` account under `parent`, the caller's account by default),
`keel.principal.create` (the typed login at level `user`), `auth.password.set`, `auth.address.set`
(admin only, since its `principal` is an admin-level field), one `keel.limit.set` per limit that
differs from the value in force for the new account, one `auth.grant.set` per grant that differs
from what the new login holds by default, `auth.password.invite` when the link is to be
mailed, and last `hosting.user.create` with the login as the name and the new login as
`principal`. Under bare names its `before` hook asks `host.user.check` about the login once,
before the transaction opens; the nested `hosting.user.create` of the same request and name does
not ask again, and its create hook still treats `created: false` as a taken name. A refusal of any step rolls back every row; the reset mail and the system user are
after-commit effects of the calls that queued them, so a rolled back provision sends nothing to
the agent or the mailer. The password is a `secret` field: the audit masks it, the answer is the
hosting user row, and no step puts it in a text. The limits of the form are those of `Sites`,
`Databases`, `Database users`, `FTP accounts`, `Mail domains`, `Mailboxes` and `DNS zones` that the
installation declares; a field shows the value in force (`hosting.user.defaults` for a new user,
`hosting.user.values` for the edit form), an untouched value stores nothing, `null` asks for
unlimited, and `keel.limit.set` refuses a value above the caller's ceiling on the field. A key held
only by the default of the `user` level counts as held: leaving it ticked calls nothing. The
default of "API tokens" is off for a caller that holds `auth.token.manage` and the default of the
`user` level otherwise, so an untouched form never asks for a grant the caller cannot give. The
comment is the reseller's note: reading and writing it takes level `reseller`.

The shell of the system user is an administrator's to give. `shell` is an admin-level field of
`hosting.user.create`, `hosting.user.edit` and `hosting.user.provision`, so any value sent below
that level, `false` included, is refused with `forbidden_field`; an administrator signed in as the
user has the level of the user and is refused the same way. A user made without the field gets
`nologin`, and an edit without it leaves the shell as it is. `hosting.user.values`,
`hosting.user.defaults` and the list show it to an administrator only, the list in the sortable
column "Shell access"; `hosting.user.get` and the replies of `hosting.user.create`, `.edit`,
`.password`, `.provision` and `.repair` name it to everybody who gets them. The pages "Password"
and "Limits" of the edit form are left out below the level `reseller`, and the page "Access" for a
caller who has no field on it.

The hints of both forms are words made on the server in the language of the caller and shown by
`x-ui.helpFrom`, the static `help` standing in when a member is empty. `hosting.user.defaults` says
"Default 10" under every limit whose `LimitDef` has a default, and nothing under an unlimited one,
the validity of the link from `auth.password.reset_minutes`, and under the login the rule of the
name and the home the user gets, `/var/www/<login>` on bare names and `hp_<login>` with
`/var/www/keel-panel-<login>` on a strict host. `hosting.user.values` says "In use: 9" under every
limit that a `LimitUsage` counts, whether the address is confirmed, the minimum length of a password
from `auth.password.min_length`, and the login of the account that the field `owner` would link,
the field being offered only when there is one. For a linked user it also says "The login cannot
be changed" under the login and, from reseller up, "Set on Dec 20, 2026" or "Never set" in the
read-only line Password, from `SignInReach::password_set_at` and in the caller's language and time
zone; the number of sessions is not shown. The read-only line Home is the home the host answered,
kept in the row, and for a row the host has not made yet the home its naming would give, from the
same function that words the hint of the new user form.

The list counts `Sites` and `Databases` per user through `HostingUserFigure`, a contribution that
the `api` of `hosting-users` declares: a key (`sites` or `databases`) and a source that counts by
the ids of the users of the page in one query. A figure that no module contributes leaves its cell
empty; an unknown or repeated key stops the start. The rows carry `canSetPassword` and `canEnter`
from one `SignInReach` call per page for the logins of its rows, both false for a row without one:
"Change password" shows only with the first. `hosting.user.password` is a form of the level
and permission of the edit form with one secret field that calls `auth.password.set` for the login
of the row and nothing else, so every refusal of that function, a row not below the caller, a
foreign account, a password against the policy, stands; a row without a login is refused on the
field. "Delete" asks for the name of the user.

The edit form saved as `hosting.user.values` read it changes nothing. The login of a linked user
is shown as it is, whatever its form; the rule of a system name applies only to a login the form
creates, and it creates one only when a password is typed, so the proposed login of a user
without one changes nothing by itself. For such a user the switches of certificates and API tokens
come as `hosting.user.defaults` proposes them to the same caller, so a login added through the
untouched form gets the rights of a new user and asks for no grant the caller does not hold. The
edit that links the owner of the account through `owner` leaves the rights of that login as they
are: the two switches are hidden while `owner` is ticked for it, and a value sent for them is
neither applied nor checked; once the login is linked, the next edit shows its rights and may
change them. An address, or a switch ticked beyond that proposal, sent for a user that stays
without a login is refused on its field with `hosting.user.error.no_sign_in`, not dropped.

"Delete" of a user with its own login (`hosting.user.close`, reseller, `hosting.user.manage`)
removes its account, and with it every site, database, mailbox, zone and backup of the account,
which is what deleting such a user means. The server decides, not the list: it locks the rows of
the account in the order of their ids and refuses, saying what else is there, the caller's own
account, an account that is not of kind `user` or is the root, a user without a login, an account
with another hosting user. It then calls `keel.account.delete` through `call.invoke`, which keeps
its own permission and refuses an account with children, and under the lock of the account row
that call took, checks again that the account holds this one row and that its only principal is
the login of the row; anything else rolls back the whole call. `ownAccount` of the list is only the
hint that picks the action, from one query per page. "Delete" of a single row leaves its login in
the account, and its confirmation says so.

"Retry" (`hosting.user.repair`) acts only on a row in `error`, or `pending` for over a minute, of an
account in service and takes over an account the host already has only for a row that recorded its
home. The optional flag `retryable` of `hosting.user.list` and `hosting.user.get` names such a row and shows the action. A
`pending` row that is being made at that moment, or a row of either state whose account the panel
remembers the agent made for it, goes straight to the create, which settles it by the rules of
[06-host.md](06-host.md). For every other row its `before` hook asks `host.user.check` once, before
the transaction and so never under the lock of the row, and the handler sets the row back to
`pending` only when that answer found no account of that name on the host and every home of it
free, whichever answer the failed attempt left in `on_host`; a row that changed meanwhile is
refused with `hosting.user.error.unchecked`. A row that recorded a `home` was made by the panel
before, so an account in the uid range with exactly that home is its own, by the rule of the
comparison after a restore ([09-operations.md](09-operations.md)): the row becomes `active` with the
uid of the host, nothing is created, and the lock and the shell of the account are set as the row
says.
Any other account or group of that name stays as it is, and an administrator gets
`hosting.user.error.moved` with both homes, or `hosting.user.error.foreign` when the agent does not call
the account its own and tells no home. Neither advises to remove the account. "Retry" takes the mark
`confirmed` from the row until the agent has answered, and its `home` too when the host has no account
of that name, so a later retry does not compare with a home that is gone. For a row without a home
the create that follows treats `created: false` as a taken name, as a first create does, and an
account the host holds, even one the failed attempt itself may have made before its answer was lost,
is refused: an administrator gets
`hosting.user.error.held` with the command that removes it when the agent calls the account its
own, and the reason in words otherwise; everybody else gets the plain answer that the name is
taken. A row of an account that is suspended or being deleted, itself or an ancestor, is refused
with `hosting.user.error.out_of_service`; an account suspended while a row was `pending` is
caught by the create hook, which, after it marked the row `active`, reads the account and, unless
it is `active`, moves the row to `suspended` and locks the account on the host, as a suspension
does, so that a resume finds it. Of an account of unknown origin nothing proves that its files are
the customer's, so a row without a home adopts none.

`hosting.user.options` gives a caller whose scope holds several accounts, an administrator or a
reseller, the account of each user as the `hint` of its choice: the label `keel.account.options`
answers under the caller's own rights, asked for once per page. A caller of one account, or a token
that function refuses, gets the names alone.

The list of services names in its column "Component" the part a service belongs to, as
`Components::owner_of` answers it. While that part is off with its services stopped, the row offers
"Turn on the component", which calls `keel.component.on` for the part and for what it needs that
is not on, after a confirmation that names them, in place of start, stop, restart and
reload, and once the service rests the column reads "FTP server is turned off" and leads to the page
of components. `hosting.service.start`, `.restart` and `.reload` of such a service answer
`hosting.service.error.component_off` with the name of the part; `.stop` goes through. A hidden part
changes nothing here but the column, which still names it.

The tiles "New user", "New site" and "New database" and the counters "Sites" and "Databases" come from `hosting`, `hosting_site` and `hosting_database`: a counter names its own series for an account and the installation total for an administrator, and none for a reseller.

The functions of `hosting-services` and the configuration editor are for the operator,
`Level::Admin` without permission keys, since a service action or an nginx directive reaches
beyond one account; the others carry `<entity>.read` and `<entity>.manage` permission keys held
by users and resellers. Suspending an account locks its hosting users, database users and FTP
logins, answers `403` on its sites and marks its mailboxes `nologin` and takes their addresses out of
the map of the senders, so they keep receiving and send nothing; a mailbox made in a suspended account
starts suspended; resuming undoes it; deleting it removes, through the `AccountLifecycle` of each module, its FTP
accounts, certificates, sites, databases, mail and backups before its hosting users. The two
custom views, the file manager and the configuration editor, are in
[08-frontend.md](08-frontend.md).

## KeelVM

KeelVM, the product `vm`, is `products/vm` with its module crates under `products/vm/crates/`. It
manages KVM virtual machines; the bundle names the `host` module and its own modules. The cargo
feature `vm` is among the default ones of `bin/keel` and in the release builds. The whole menu
is one area, Machines: the section `vm/machines` with `own_menu()`, which `vm-nodes` declares, with
the item Machines, the branches Cluster, Images and Networks and the item Storages. `vm-nodes` keeps what the machines will run on and asks the nodes about themselves. Its
functions are for the operator, `Level::Admin` without permission keys, since clusters and nodes
belong to the installation; those of `vm-networks` are too. Who sees a network is inherited down the
accounts: a network shown to a reseller is seen by its customers as well, and one for administrators
is usable by the root account alone. The bridge and the VLAN of a network do not change after it is
created, since the descriptions of machines carry them. Who sees a network is checked when a machine
is attached: hiding the network later, or moving the account to another reseller, detaches nothing.

`vm-nodes` asks every node `vm.host.probe` every 30 seconds in a loop of its own, one round per node, so
a slow node delays no other; `Nodes::poke` asks at once, and `Nodes::check`, which the button "Check
again" of `vm.node.check` calls, waits for the answer. A node is `online` after an answer and
`unreachable` after three misses in a row; a libvirt that does not answer is a problem of a node that is
`online`. An answer comes from outside: a name or a number no policy could hold refuses it whole, as a
miss with `vm.node.error.answer`, and so do more than 64 storages, 256 bridges or 2048 separate ranges
of VLANs on all bridges together. The agent refuses a policy with more by the same three numbers. The
clock of a node is never used, `seen_at` is the time of the panel.

Every question takes a number from the row of the node, and an answer is kept only while no later
question has been answered, so of two questions at the same time the older cannot undo the newer. An
answer that changes the free memory or the room alone is kept by one statement and leaves neither an
event nor a line in the audit. A change of the state, of the boot id or of what the node is goes through
the internal function `vm.node.observe` under the lock of the row of the node; `vm.node.online` and
`vm.node.unreachable` are its only events. The rows are locked in one order: the node, the storages by id,
their states. A node or a storage deleted while its node was thinking does not come back.

A module that has something to do after a node answered contributes `AfterPoll::new(id, handler)`. The
handlers of a node run one after another with 20 seconds each, beside the polls and not in their way:
answers that come meanwhile are told as one, the last, and a miss is not told. A handler that fails,
panics or is late goes to the journal. `Nodes::host` is the only place that chooses a node, and today it
knows the local one alone. `NodeDirectory` answers from the last answer and never asks: the nodes of a
cluster with their architecture, the memory left for machines and every reason a node takes none, the
room on its storages, its bridges, and whether a storage is being deleted. `Room::faults` and `Room::closed` take what is promised to disks that
do not exist yet, since the node cannot know it, and close a storage to disks that is full or that the
node has not prepared. A storage the policy of the node names and the node cannot use, because its directory is
missing or open to others, stays among the rooms without any space, and `Room::is_away` tells it from one the
policy names no more, which has no room at all: what waits for the first may come back, the second is given up.
A node whose libvirt is older than `keel_vm_agent::policy::OLDEST_LIBVIRT`, or
names a version nobody can read, takes no machines, since the agent would start none there.

An administrator adds a storage to a cluster by a name its nodes gave; the panel makes no directory. After the
commit `vm.node.storage.create` has the storage prepared, `vm.storage.prepare`, on every node that offers it, and
asks these nodes again, so it takes disks without waiting for the next poll. After every answer of a node the
module asks the same for each storage of the panel that is not prepared there, once for a storage and a start of
the node: `vm_node_storage_state` keeps the boot id of the try and the refusal, which the list of storages shows
as the reason. A try that breaks off or finds the node busy is none and is repeated after the next poll.

A storage that was prepared once and is not any more has most likely lost its volume, and whatever volume lies at that
directory now is not the one it was. So the module never prepares such a storage by itself: every answer of a node
puts the names it calls prepared into `vm_node_storage_prepared`, which outlives the state of a storage, its removal
from the policy and its deletion, and goes with the node alone. The list of storages gives the reason. The way on is
`vm.node.storage.prepare`, the button "Prepare" of an administrator: it asks every node that offers the storage and
has it unprepared, also one that was prepared before or was refused, and answers
`vm.node.error.storage_refused` with what each node said when one does not prepare it.

`vm.node.storage.delete` refuses a storage something of value lies on and lets go of one that holds only what the
panel can bring again. A module whose table refers to `vm_node_storage` and that can give its rows up contributes
`StorageHold::new(table, holder)`; a reference from any other table, as from the disks of machines, is the refusal
`vm.node.error.storage_used`, and then none of the chosen storages is touched. A storage with such rows gets
`deleting`, takes nothing new, and every holder is told to let go in the same transaction. After each poll of a node
of its cluster the module looks whether its rows are gone, and only then, or when a new one came meanwhile, calls
`vm.node.storage.finish`, which looks again under the lock of the row: the storage goes when nothing refers to it, a
new row of a holder is let go too, and a disk that got there keeps the storage and takes the mark off. A storage whose volume is away waits for it in
`deleting`, and so does one that is not prepared, until the policy of the node names it no more.

The problems of a node are `vm.node.unreachable`, `vm.node.hypervisor` for a libvirt that is silent or too
old and for a node without KVM, `vm.node.isolation` for a libvirt without AppArmor and SELinux,
`vm.node.storage.space` from 80 percent, `vm.node.storage.full` in its place from 90,
`vm.node.storage.clones` and `vm.node.storage.missing`; `vm.network.missing` names a network whose
bridge a node lacks. While a node is silent, what its last answer said stands. `vm.network.check` asks
the nodes of a cluster at once and sorts them: ready, silent, without the bridge, with a bridge that
does not filter VLANs, with a bridge whose ports begin in a VLAN the machine would keep, with a policy
that does not allow the VLAN; it sums them up and says what to do.
The list of networks gives the same summary from the last answers and asks nobody. The list of storages
says for each storage that it is being deleted or the worst of the following: a node that answered does not offer
it, a node has not prepared it, it takes no new disks, it is almost full.

A storage at the edge of 80 or 90 percent does not change its mind with every poll: the warning goes
below 78 percent, and a full storage takes disks again below 88. `vm_node_storage_state` keeps both as
`low` and `filled`, written by the statement that keeps the room, and the problems and `Room` read them
there.

`vm-addresses` gives addresses out. An address has a row from the first time it is given, and an
address without a row is free; the lowest free one is found by one query under the advisory lock of
its pool, so two machines never get the same. The network address, the IPv4 broadcast address, the
gateway and what the pool keeps out are never given; a `/31`, a `/32`, a `/127` and a `/128` have no
network address and are given whole. An IPv6 address takes the place its machine already has in the
IPv4 pool of the network, when that place is free. Every holding is a row of `vm_address_lease`, and
an `AddressRef` names it: a release or a bind that comes late, after the address went to another
machine, changes nothing. A released address rests, 24 hours unless its pool says otherwise, counted
from the moment the node confirmed that the machine is gone; `vm.address.expire` frees the rested
ones every hour, and an address whose time has come is given out without waiting for it. An address
that answers though nobody holds it is `blocked` until an administrator releases it. A block says
which addresses it blocked and whose reservation it took; one already blocked keeps its reason and is
not among them. `Addresses` runs in a transaction and has no call to emit an event from, so its caller
publishes the event with `BlockedAddress::announce`.

`Addresses` works in the transaction of its caller, and the locks are taken in one order: the
account, the networks by id, then the pools, those of IPv4 before those of IPv6 and by id within a
family, then the rows of addresses by id. `take`, `bind`, `release` and `block` lock the pool of an
address before its row, and `by_holder` answers in this order, so a caller that goes through several
pools keeps it. `vm.address.expire` takes no pool: it skips the rows somebody else holds and so waits
for nobody. The gateway of a pool stays while
a machine holds an address of the pool, since its description carries the gateway. When an account is
deleted, what was reserved for it goes to rest; an address held by a machine stays until the machine
is gone. The history keeps the address and the subnet as text, so it outlives the pool, and the id of
the account, which outlives the account; the login is not kept, since an account has no name of its
own ([03-access.md](03-access.md)) and its principals go with it. The search in the history goes by the
beginning of the address, which is what its index serves.

`vm-images` keeps the disk images machines are created from: entries of a catalogue of official cloud
images, shipped in the crate as `catalog.json`, and images by link, which need the SHA-256 or SHA-512
digest of their file and an `https` address: the name of a host and a path, on port 443, without a
login, an address literal, spaces or quotes, which is what the download of the node accepts. A name or a
version takes no control or invisible character and no space at its ends. A catalogue image has no
digest until the delivery reads the list of sums of the distribution, and the entry names the algorithm
of that list, SHA-256 or SHA-512. The list is read by the rules of the image itself, with the same redirects and
the same check of every address, and may take 1 MiB. Its lines are `<sum>  <name>`, `<sum> *<name>` or
`SHA256 (<name>) = <sum>`; the name is the end of the address of the image and has to match exactly, the length of
the sum is that of the algorithm, and any other line is skipped. A list with no sum of the file or with two
different ones is `vm.image.error.sums`. An entry and an image made from it carry the architecture in their
name unless it is `x86_64`, and an entry for an architecture no node has is offered last and says so.
The digest of an image and of a copy is either: 64 hexadecimal digits or 128, told apart by the length.
Who sees an image follows the rule of networks. A customer and a reseller see in the list and the
options only the images they may use that are ready on some node, without the address, the digest and
the audience; the operator sees all, with the number of nodes that have the image ready in at least one
storage out of those that have its architecture or have not told their own yet, and is told when there
is none. `Images` in the `api` tells the images an account may use, ready or not, with all its copies,
and takes a shared lock on the image inside a transaction. A copy belongs to an image, a node and a
storage of that node, since a clone cannot cross a file system. An image no node holds is deleted at
once; one with a copy goes to `deleting` and its copies to `dropping`, hidden from every account and
leaving its name free, so that the delivery can remove the files once the nodes answer. Deleting an
image machines were created from is allowed, since their disks are clones of their own.

What happens to a copy is written by one internal function, `vm.image.copy.change`, under the lock of the
image, then the advisory lock of the node and the storage, then the row of the copy. An attempt is named by
its work and has the numbers of all its calls to the node before the first of them, so whoever goes on with
it after a break repeats the same calls; a change that names another work than the one that goes on writes
nothing. An attempt that was interrupted gets new numbers five times in a row, and the sixth interruption is
a failure; waiting for a place in the queue of the node is none, nor is taking that wait over. A failure keeps
its reason, and the work too while the node has not cancelled it: until then nobody begins anew. A ready copy
raises the smallest disk of its image to the size of the disk inside. The file of a sum is shared by the images of that sum in a storage: it goes with the last of
them, and a copy that begins while the file is being removed waits until it is gone. The last copy of an
image in `deleting` takes the image with it. An image is `ready` in the list when a copy is and none is on
its way, whatever became of the others.

`Delivery` in the `api` brings an image to a storage: `advance(image, node, storage, watch)` goes on from what
the row and the node say, whoever began it, until the image is there. Two callers at once do one work: they
send the same calls under the same numbers. The address of the download differs each time, since a server
redirects to another mirror, and the node takes one number with one set of arguments only, so in a panel one
caller at a time begins the download and the rest wait for it; a download another panel began and lost under
another address is cancelled and begins anew. The driver asks the node for the state of the work and sends the
step after the one that ended, however it ended, since the node judges it. A file of the wanted sum that lies in
the storage already is taken without a download, and one the node calls broken fails the copy with
`vm.image.error.damaged` before any download. A copy is ready only with the sum its attempt was made for;
an answer with another sum is a failure of the copy.

A distribution puts a new file under the address of the old one. So every attempt at a catalogue image reads the
list anew before it takes a target: `digest` of the image is the last sum the panel knows, `digest` of a copy is what
lies in the storage. When the list cannot be read, a delivery that is about to begin fails with the reason, and one
that has its target already goes on with it, so a mirror that is down for a moment ends no delivery that was
interrupted or waits for a place. A new sum changes the digest of the image and its version, the day in UTC the panel saw it on,
through the internal function `vm.image.sum.learn`, and touches no ready copy. A file of another sum than the list
gave may have been replaced between the list and the download, so it is worth one more attempt with a new list; the
second one is the failure.

`vm.image.refresh` of an administrator reads the list, outside any transaction, and gives every ready copy with
another sum a delivery, unless it has one; its answer is how many copies are being brought up to date, and none
means the image is. Such a copy stays `ready` with the old sum and file, so the image is there for the customers at
every moment, and the new sum is the target in its `numbers`. Once the new file lies there the copy takes its sum and
puts the old one with the number of its removal into `numbers.old`, unless another image needs that file, in the
same write; whoever goes on with the copy removes it. A refresh that fails leaves the copy ready with its old
file and the reason beside it. An image by a link has no list, `vm.image.error.no_catalog`.

A call that breaks off is repeated with the same arguments. A node that is silent for longer than the patience
of the caller ends `advance` with `Silent`, and nothing is changed; so does the wait for a file of the same sum
that is being removed with another image. A node that is busy is waited for: a download it has no place for
keeps its address for five minutes, then it is cancelled and gets new numbers and a new address. A work under
which the node was started anew, or one the node calls cancelled while the copy is still on its way, is an
interruption and begins anew. Any other refusal cancels the work and fails the copy with the key and the detail
of the node; a detail that holds an address is left out, since the last address of a link may be signed. While
the node cannot cancel the work, the failure keeps it, and the next `advance` cancels it before it begins anew;
an interruption changes nothing then, `advance` ends with the error of the cancel, and the next one tries again.
A caller that is told to stop leaves everything as it is.

`advance` on a ready copy looks whether the file is there and brings it again when it is not. On a copy of a
deleted image it cancels the work on the node first and only then lets go of its numbers, removes the file
unless another image needs it, and ends with `Gone`; a node that does not offer the storage any more keeps the
file, and the journal names the storage and the sum. Any other refusal of the node there is the error of the
call, and the row stays.

Nobody asks for a delivery. After every answer of a node to its poll the module looks at the copies of that node
and at the images it could take, and that look is the only place where a copy and a task begin; `vm.image.add`
and `vm.image.delete` only poke the nodes after the commit, so that it comes within a second. An active image
that has a digest or comes from the catalogue gets one copy in every cluster, in the storage with the most free
room of the node that answered, if the node takes machines, has the architecture of the image and the storage makes
clones and is not closed. The look only reads; when there is something to do it calls the internal function
`vm.image.copy.tend`, which locks the rows of the images, reads all of it again and writes, so a poll that finds
nothing leaves no line in the audit.

The task of a copy is `vm.image.distribute`, one at a time for an image, a node and a storage, of the class
`vm.image` of its own, since a download may take hours and must not hold the places of the tasks of machines. It
calls the same driver as `advance`, except that it begins no failed copy anew. A task that a stop of the panel
interrupts leaves the work as it is, and the next panel goes on with it. A task whose node is silent for longer
than the patience ends as done, and the first answer of the node gets the copy another one. A copy that is on
its way, is being removed or still has a work on the node never stays without a task: the look gives it another
when its own has ended, however it ended, and a removal the node refused is tried again that way, once a poll.
There are two exceptions. In a storage the policy names and that is away or not prepared, as when its volume is not
mounted, nothing can be cancelled or removed, so its copies get no task until it is prepared again, and the work stays
in the row. And ten tasks in a row that ended with an error are enough. `numbers` of the copy counts them and keeps the
reason of the last one. A copy on its way fails with that reason, one that is refreshed stays ready with its old file
and the reason beside it, and what is left of its work on the node has ten tasks more. A file ten tasks did not erase
stays, its copy keeps the state `dropping`, its image or its storage waits, and the problem `vm.image.copy.stuck` says
why.

A task somebody cancelled fails the copy with `vm.image.error.cancelled`, cancels the work on the node and takes
its files away; when the node is silent or slow then, the failure keeps the work and the next look has it
cancelled. A failed copy is not tried again by itself and holds the image in its cluster, also while its storage is
away, and it keeps its reason. `vm.image.retry` of an administrator puts the failed copies of the chosen images
back to `waiting`, begins a failed refresh again and has the files erased that ten tasks did not erase; a work the
node still has is cancelled first. Until then each failed copy is the problem `vm.image.copy.failed` with the image, the node, the storage and the reason.
`vm.image.error.storage` is different: a copy on its way gets it when the node offers its storage no more or the
storage is away or not prepared, it is no problem of the image, since the storage is one of its own, and such a
copy holds nothing, and neither does a ready one there, so the image goes to another storage or comes back to the
same one once that is prepared again. A ready copy that is being refreshed there keeps its old file: it waits while
the storage is away or not prepared, and when the node offers the storage no more, the refresh ends with this reason.

The copies of images do not keep a storage from being deleted: the module is the `StorageHold` of `vm_image_copy`.
Asked to let go it locks the images and turns their copies there to `dropping`, their tasks remove the files, and the
last one asks the node again, which ends the storage. A cluster left without the image gets it in another storage.

A deleted image lets go of a storage the policy names no more, and the storage may come back with the file. So
after a poll the module asks each prepared storage of the node for its images, `vm.image.list`, at most once in
five minutes for a storage. A sum is nobody's when no image of the panel has it and no copy in that storage was
made or is being made for it. The first time it is seen the journal names the node, the storage and the sum. When
the same panel has seen it as nobody's for a day, with no more than 30 minutes between two looks, the internal
function `vm.image.stray.change` checks that once more under the advisory lock of the storage and writes a row of
`vm_image_stray` with the number of the removal, which is the line in the audit, and only then `vm.image.drop` is
called with that number; the end of it is a second line. A call that breaks off is repeated with the same number
after the next poll. While the row is there, a copy of that sum waits as it does for a file removed with another
image, so a file that is brought anew is never the one that is removed. A sum that finds an owner, a storage that
goes away, a longer time without a look, as when the node is silent, and a start of the panel begin the day again.

A panel restored from an older copy does not know the images that were added after the copy was made. Their files are
nobody's then, and they are erased after a day. The disks of machines do not suffer, since a disk is a clone of its
own, and an image that is added again is downloaded again.

The section `vm_image` of `config.yaml` has `networks`, the networks an image may come from although they are not
public (none by default, and the node has its own list, `images.networks`), `retry_ms`, the pauses between the
repeats of a call, of which the last one goes on (`[1000, 2000, 4000, 8000, 15000]`), `poll_ms`, the pause between
two looks at a work (2000), and `patience_seconds`, how long the task waits for a silent node (300).

`vm-machines` keeps the machines. A customer and a reseller reach the machines of their accounts and nobody else's; a
machine of another account, a deleted one and one that never existed answer alike, `keel.error.not_found`, in the card
and in the history. A machine that was never made is the exception: its owner finds it in no list and still reads its
card and history with the reason. The node, the storage, the epoch, who asked for an operation and what a node said in
its own words are told to administrators alone: the rest read the reason of a refusal, and for a `host.error.*` or a
storage that is away or full only that the server did not finish the operation. The cluster is told to the rest only
when there are several. An administrator still reads the card and the history of a deleted machine, whose row stays
with `deleted_at`. `hold` is shown as the state `suspended`, which the database does not keep as one. A machine keeps
the name of its image beside the reference, so the name outlives the image. The totals under the list count everything
the list was narrowed to and not the page, so the function computes them itself: the kernel would count the rows it
sees.

`vm.machine.create` writes a machine whole or leaves nothing. It does not speak to a node: what it leaves is
the machine in the state `creating` with its disk, card, addresses and sealed secrets, the first line of its
history, and an open operation `create` whose `numbers` already hold the number of every call the node will be
sent, on the way forward and on the way back, so that a repeat after any break sends the same one. They hold the
name of the storage and the gateway and the resolvers of every address too, since the node takes one number with
one set of arguments only and a pool may be edited meanwhile. The task that carries the operation out,
`vm.machine.run`, begins with the commit. The account of the machine is the one that is judged and not the one who calls:
it has to be in service, itself and every account above it, its limits are taken, and the network, the image and the pools are looked for among what it
may use, so an administrator cannot give a customer a network the customer does not see. What it may not use is
`keel.error.not_found` on its own field, and so is what does not exist. A machine has a pool of IPv4 or of IPv6 at
least, since a card without an address lets nothing through, and no less than 512 MiB of memory. An image is taken once it is ready on
some node, since only then the size of its disk is known.

The locks are taken in one order: the account, the cluster (`vm:cluster:<id>`), the network, the image, then the
pools, IPv4 before IPv6. The cluster is read from the network before the network is locked, which is safe because
a network never changes its cluster. The name is unique among the machines of the account that are not deleted,
whatever its case, and the lock of the account keeps it so. It is the name of the host inside the machine too:
letters, digits and hyphens, up to 63 of them.

A node fits when it takes machines, has the architecture of the image and a bridge without faults for the network,
has the threads, stays within the limits of its own policy, and has a prepared storage with clones that is not
closed. Its memory is what the cluster leaves to machines less the memory of every machine on it that is not deleted,
the ones that are off too, and 128 MiB for each. It is never more than what the node says is free less the memory of
the machines on it that were not running yet when it said so: the ones that are still being created, also when the
answer to their start is not known, and the ones that started after the last answer of the node or up to ten seconds
before it, since a node measures before it answers. The node with the most memory left is taken, then the one with the
smaller number; on it a storage that has the image, then the one with the most room, then the first by name. An
administrator may name the node or the storage, and then that one alone is asked. The refusal of a named node is on its
field with the reason in words, and so is the refusal of a named storage when the storage is all that stands in the way.
When none fits otherwise, the answer is `vm.machine.error.no_room`; only an administrator gets `nodes` with it, the
reason of each.

A password is made by the panel, four groups of four letters and digits without the ones that look alike, and is
told in the answer once. It is made and hashed before the transaction opens, and travels to the handler sealed with
the key of the installation. The keys, the hash and the user data are kept in `vm_machine_secret` and nowhere else; a
key the node would not take is refused with the number of its line and without its text. The panel judges the keys, the
user data and the name with the code of the agent.

The form asks `vm.machine.form` again whenever the account, the image, the network, a size, the node or the storage
changes. It only reads: it takes no lock, holds nothing and promises nothing, so a creation may still refuse what it
told. What it is asked about is the account of the machine, and one the caller does not reach is refused with
`keel.error.account_not_found` on the field `account`. It answers with the patch of the form, the choices of the network
and of the pools, and beside them with what a screen of its own needs: `limits`, what is allowed and what is free of
every limit that is set, memory and disks in MiB; `pools`, what the account is offered in the chosen network; `image`,
the smallest disk and the login. A newly chosen network brings the first pool of either version that has a free address,
of IPv4 only while the limit leaves an address; nothing else does, so a pool that was cleared stays so when a refused
creation asks the form again. A pool, a network, a node or a storage that is no longer offered is taken back. An
administrator gets `nodes` too, each with the reason it does not fit, with `freeMemoryMib`, the largest memory one more
machine could have there, and with `storages`, the `freeMib` of every storage of the node that is there; a node that has
not been heard has neither. They get `place` as well, the node and the storage the creation would take by the same
rules; for the rest both are empty, the form has neither field, and no text says that a node exists.

`vm.machine.network.options`, `vm.machine.pool.options` and `vm.machine.image.options` offer what the account named in
the scope of the request may use, the account of the caller when none is named, and nothing for an account the caller
does not reach; the scope of the pools may name the `network` too. An image is offered once a node has it. A hidden one
is not found by its number either. `vm.machine.storage.options` and `vm.machine.node.options` are for administrators
alone.

`vm.machine.run` carries an operation out step by step: `image`, `put`, `disk`, `seed`, `net` and `start`. Each step is
written to the row before the first call of it, so whoever goes on after a break begins with the last step that was
written and repeats its calls with the same numbers and arguments, which the node answers without doing them twice.
`image` calls `Delivery::advance`, which waits for the node without an end; `net` asks the neighbours whether an address
is taken, `vm.net.check`, and puts the rules up; without them no machine starts. A machine that is not to be started has
no step `start`: the transaction that would write it ends the operation instead. The arguments are read once from rows
that do not change while the operation is open.

Everything that is written goes through the internal function `vm.machine.operation.change`, under the lock of the row
of the operation and then of the machine; an operation that has ended is not touched. Which way an operation goes is
read from the row alone: with an `error` or with `cancel_requested` it goes no further forward, and a step is not
written then. The step `start` is the point of no return: the transaction that writes it is the last to look at both,
and at what the machine is meant to be. The sum of the image is written before `vm.disk.create`, and another sum gets
another number for the disk. A node that refuses the disk with `host.error.io`, as when the image is gone from it, sends
the operation back to `image`, three times at most; the fourth is a refusal.

`vm.net.apply` is sent again before every attempt to start, with the same number, since a node that has booted has no
rules and does not start a machine without them.

A call that breaks off or finds the node busy is repeated without an end, with the pauses of `retry_ms`; between them the
task looks once a second whether it is to stop, and it looks before every step too, so that quick calls do not outrun a
cancel. `host.error.unavailable` may pass by itself, as when a bridge comes up after a boot: the call is repeated ten
times in a row with the same number, and the next such answer is a refusal. Any other answer of the node is a refusal at
once, and so is a storage the node does not offer any more: the key and detail are written to the row, the operation
turns back, and the task fails with them at the end. A machine is `unknown` when its start, or the `vm.net.apply` before it, went unanswered, and keeps its
addresses and limits; only an answer to the start itself ends that, and a node that is busy has not given one.

An error of the panel itself, such as a secret that cannot be opened, fails the task and leaves the operation as it is,
and the next look at the node gives it another one. `numbers` count the tasks that failed so in a row, `falls`, and a
step that differs from the last begins the count again. Before `start` the tenth of them is a refusal with the key of
that error. After `start` it is not, since the machine may run: the reason is written to `detail` for the administrator,
and the next task waits for 30 seconds, then twice as long after every failure, up to an hour. The way back waits so
too, and adds the reason to what the node had said.

A creation goes back when it was refused or cancelled. When the node was sent nothing, it is closed at once and the
node is not asked. Otherwise the steps are `stop`, `trash`, `forget` and `drop`: `vm.machine.stop`, `vm.disk.trash` for
the whole machine, `vm.machine.forget` and `vm.net.drop`, each with its own number and repeated by the same rules.
`stop` is there only for a creation that reached `start`: a refusal then does not say that the machine is off, so it
is powered off by force first, and a node that has no such machine or has it off already agrees. `host.error.io` and
`vm.machine.error.damaged` are borne twice on the way back, and the third is a refusal. Nothing is let go before the node
has confirmed all of the steps, however long it is silent.

`vm.machine.cancel` takes back a creation that has not reached `start`, under the lock of its row, so of a cancel and a
start that meet there the first one wins. Without a creation it answers `vm.machine.error.nothing_to_cancel`, after
`start` `vm.machine.error.committed`, and a creation that already goes back is a success without a change. The card
says with `operation.canCancel` whether there is something to cancel.

| What it came to | Machine | Operation | What is let go |
|-----------------|---------|-----------|----------------|
| made and started | `running` | `done` | the secrets; the addresses are `bound` |
| made and not to be started | `stopped` | `done` | the secrets; the addresses are `bound` |
| refused or cancelled before the node was sent anything | deleted | `failed` or `cancelled` | everything, at once: limits, name, disk, card and secrets; the addresses are `resting` |
| refused or cancelled later, and the node confirmed the way back | deleted | `failed` or `cancelled` | the same, from the moment of the last confirmation |
| the same after `vm.address.error.busy` | deleted | `failed` | the same, but the address somebody else answers for is `blocked` with that reason |
| the node is silent on the way back | as it was | open | nothing until it answers |
| the node did not power the machine off, or says at `trash` that it runs, `host.error.exists` | `unknown` | `failed` | nothing, the secrets stay too |
| the node refused a later step for another reason | `error` | `failed` with the reason of that refusal | nothing, the secrets stay too |

A machine that was never made keeps its row with `deleted_at`, in the state `error` when it was refused and `stopped`
when it was cancelled, and its history ends with `failed` and the reason or with `deleted`. Nothing of it is counted in
`vm_trash`.

The end is one transaction: the machine is `running` or `stopped`, its type is kept, its addresses are `bound`, its
secrets are deleted, the operation is `done`, and a machine that started has that in its history. The event
`vm.machine.changed` tells every change of the state. When a machine that started is by then meant to be off, all of
this is written but the end: the operation goes on with the step `off`.

`vm.machine.start` and `vm.machine.stop` belong to those who may cancel a creation. Each of them writes what the machine
is meant to be, `want`, and opens an operation `start` or `stop`, which the same task carries out in the same queue of
the machine: a start has the steps `net` and `start`, a stop has `off`, which is `vm.machine.stop`, the power cut
without asking the guest. A start is refused while another operation is open, `vm.machine.error.busy.<kind>`, for a
machine with `hold`, `vm.machine.error.held`, for one whose creation failed, `vm.machine.error.unmade`, and for one
whose deletion did, `vm.machine.error.half_deleted`, since its disks may be in the trash by then. A stop of the last is
refused with the same key: only another deletion goes on with it. Every start writes `started_at` anew, so a machine
that was created powered off counts to its seal from its first start. Two calls are answered with success and open
nothing: a start of a machine that is `running`, which would begin that count again and could end as a refusal, and a
stop of one in `error`, which stays what the way back of its creation left.

A stop is never refused for an open operation and opens no second one. It writes `want` and `power_off` to what is
there, under the lock of the row of the operation and then of the machine, ends the pause after a failure of the panel
and has the node looked at. A stop that finds the machine on its way to be off already, because of an earlier stop or of
a creation that goes back, ends such a pause all the same. The row alone says what follows. When `start` was not written
yet, it is not written any more: a creation ends with a whole machine that is off, and an operation `start` goes on with
`off`. When it was, the call is repeated with its number until the node has given an answer that is final, and only then
comes `off`; a stop sent earlier could reach the node before the start it is to undo. A stop that finds the operation
just ended looks again and opens one of its own. For that it locks the machine, as every new operation does, and lets go
of it, back to a savepoint, when another operation was faster, so nobody waits for an operation with the machine locked.
The card and the list say with `operation.willStop` that the machine will be off at the end. A machine that is `stopped`
without an open operation and is still meant to run has `leftOff.meantToRun` in both, and only such a one is offered to
be powered off while it is off: the stop writes `want`, and the panel does not start the machine by itself any more.

`vm.machine.shutdown` and `vm.machine.restart` ask the guest. They belong to the same people and are refused while
another operation is open; a shutdown is allowed wherever a stop is, and a restart is refused wherever a start is, and
with `vm.machine.error.off` for a machine that is neither `running` nor `unknown`. Neither touches `want` when it
begins, so the row of the operation alone, `power_off`, says that a stop, a suspension or a deletion came meanwhile.
The next look of the task, within a second while the node answers, then turns to `off`.

- A shutdown has the step `shutdown`: `vm.machine.shutdown`, and then `vm.host.inventory` every two seconds. The guest
  has 90 seconds from the answer of the node, `askedAt` in `numbers`, and a panel that is started again goes on with the
  same count and does not ask twice. A machine that is off by then is `stopped`, and so is its `want`. One that is not
  keeps its power and its `want`, and the operation is `failed` with `vm.machine.error.guest_silent`. A node that is
  silent when the time is over is waited for, since it alone knows.
- A restart has one of three ways, chosen when it is asked for. Usually it is the step `reboot`, `vm.machine.reboot`,
  which is done when the node has passed the request on: whether the guest follows it is not waited for. With
  `restartNeeded` it is `shutdown`, as above, then `net` and `start`, since only a start describes the machine to the
  node anew; `restartNeeded` is taken back when the machine is off, also when it is a look at the node that finds it
  so. With `force` it is the step `reset`, `vm.machine.reset`, which asks nobody and leaves `restartNeeded` as it is.
  `want` stays what it was, also when the start after the shutdown is refused. The history says `restarted`; only a
  restart that started the machine writes `started_at` anew.

An answer that is lost makes the machine `unknown`, and the call is repeated by its number, so what the node has
finished is not done again. A reboot or a reset whose end the node itself does not know may happen twice. The looks at
a node leave a machine with an open operation alone, so one that is off in the middle of a restart is not taken for
one its owner has switched off.

A start that waited in the queue or after a failure looks again at what may have changed since it was opened. Under the
locks of the operation and of the machine the steps `net` and `start` ask whether the machine has `hold`,
`vm.machine.error.held`, and whether its account and every one above it are active,
`vm.machine.error.out_of_service`. A start that may not go on ends as `failed` with that reason before the node is told
to start anything, and the machine stays as it was. A restart whose guest went off before that leaves it `stopped`, and
one that a new task finds waiting for its guest leaves it `unknown` until the next look. The same is asked right before
every call of `vm.machine.start`, once the rules of the network stand. By then an earlier call may have reached the
node, so the machine is `stopped` when `vm.host.inventory` shows it off or not at all and `unknown` otherwise. `want`
stays as it is, and when it says by then that the machine is to be off, `off` follows instead of the refusal. A creation
is asked only there, and it does not fail: the machine is whole by then, so `want` becomes `stopped` unless it is
`deleted`, and `off` follows.

A suspended account takes the power from its machines and from those of every account below it. The `on_suspend` of the
module goes over them by id in one transaction, each under the locks a stop takes: it writes `hold` and `want`,
`stopped`, and does what `vm.machine.stop` does, a new operation or `power_off` in the open one, so a machine that is
being made or started at that moment ends whole and off. A creation that goes back, a machine in `error` and one that
is meant to be deleted get no operation, nor does one that was held and off before. A start is refused at once with `vm.machine.error.out_of_service`, whoever
asks, also before the module has heard of the suspension: it reads the chain of accounts under the lock of the machine.
`held_by_account` remembers that the `hold` is the work of a suspension. `on_resume` takes away only such a `hold`, and
only from machines whose whole chain is in service again, so a machine below another suspended account stays held. It
starts nothing: `want` is `stopped`, and the person starts the machine. The history tells both, `suspended` and
`released`.

Deleting an account deletes its machines and waits for no node. Before anything begins a `within` hook of
`keel.account.delete` refuses it while a machine of the account is `protected`, `vm.machine.error.protected` with the
name of the machine, and the account stays as it was. The hook takes an advisory lock of its own for the account,
`vm:protection:`, and no row of a machine, since the tasks of an account lock the account before its machines.
`vm.machine.protect` takes the same lock before the row of the machine and then reads the state of the account, so
whoever switches a protection on waits for the deletion and is refused with `keel.account.error.deleting`. In the task
of the deletion the hook does nothing, or it would keep that lock until the task ends. The `on_delete` of the module asks once more under the lock of every machine and then, in one transaction,
deletes the secrets, writes `want`, `deleted`, and

- opens an operation `delete` for a machine without an open one;
- takes a creation that did not come to `start` back, at once when the node has not heard of the machine;
- leaves an operation that already takes the machine away as it is;
- has any other operation power the machine off.

The transaction that ends an operation while the machine is still there, well or not, opens the `delete`, also when the
node refused to take a creation back. Only a `delete` the node refuses is not followed by another.

The account goes right after it, and its limits with it. The machines keep its number until the node confirms, as in
any deletion, and so do their addresses; an administrator finds them in the list meanwhile. The card of such a machine
and another `vm.machine.delete` of it answer `keel.error.not_found`, since the kernel lets nobody reach a row by its
number once its account is gone, so what the node refuses for good stays in `error` with its address. The row of such a
machine has `ownerGone`: its name is no link and it offers only the history. The list and the card are read
again on `keel.account.deleted`, so a card that is open at that moment goes to the list.

A start and a stop never go back: a machine that exists keeps its disk, its card and its addresses whatever the node says.
A refusal of the node ends the operation as `failed` with the reason in the history, and the machine is then meant to be off, unless
it was the panel that started it, as told below. It is
`stopped` when the node said that it did not start it, `vm.machine.error.refused`, or shows it off or not at all in
`vm.host.inventory`, and `unknown` otherwise. A stop that was asked for in the meantime makes the refusal of a start no
end: the step `off` follows; a creation refused at its `start` goes back all the same. A machine is `unknown` while a
start or a stop goes unanswered.

`vm.machine.delete` belongs to the same people. It is refused while any operation is open, another deletion too,
`vm.machine.error.busy.<kind>`; a creation is cancelled instead. Otherwise the state does not matter: a machine in
`error` or `unknown` and one with `hold` are deleted as well. The call writes `want`, `deleted`, and opens an operation
`delete`, which knows only the way back: `stop`, `trash`, `forget` and `drop`, with numbers of its own. `stop` is always
sent, since the panel may be wrong about what the machine does, and a node that has it off already agrees. Until the node
has confirmed all four the machine counts in the limits and its addresses stay as they are, however long the node is
silent and however often the panel is stopped. Then one transaction gives the machine its `deleted_at` and the state
`stopped`, deletes its disks, its cards with their addresses and its secrets, lets the addresses rest, writes `deleted`
to the history and ends the operation as `done`.

The disks lie in the trash of the node for a day, and the panel counts them for as long. The transaction that takes the
deletion from `trash` to `forget`, so once the node has confirmed the move, writes every disk to `vm_trash` under the
number of the disk, with the account and an `until` a day ahead. A disk that is there already is left as it is, so
neither a repeated step nor another deletion counts it twice or longer. The same transaction erases the rows whose time
is up, but not the one of a disk that is still in `vm_disk`, since its deletion may begin anew. A disk counts with its
full size, `size_mib`, since the node does not tell what it takes. Nothing of this refuses a deletion: a trash above
`vm.disk` refuses only the next creation, `vm.disk.error.trash` with the time the nearest disk goes.

`vm.machine.protect` with `to`, `on` or `off`, writes `protected` and belongs to the same people. It keeps a machine from
being deleted by mistake, by whoever asks for it: `vm.machine.delete` refuses a protected one with
`vm.machine.error.protected` and its name, and the preview below says the same with `refused` in place of a confirmation.
Everything else is done to such a machine as to any other. The call is refused while an operation is open and, with
`vm.machine.error.half_deleted`, after a deletion that failed; that one goes on however `protected` was set. The
deletion of the whole account is refused too, as told above, until the protection is lifted.

Before the call the panel asks `vm.machine.delete.preview`, which words the confirmation: the disk and that it is erased
in a day, the addresses, and the place in the limits that is freed once the node has confirmed, left out for a machine of
the root account, which has no limits. The person types the name of the machine, in the list and on the card.

The card follows `vm.machine.*`, so it shows every change of the state without being reloaded; the steps inside one
operation emit no event and are seen at its end. It declares the list as `ui.after`: a deleted machine is not found any
more, by an administrator either, and whoever has its card open is taken there. Only a creation that failed or was
cancelled keeps its card, which says why. The history of a deleted machine is still told to an administrator who asks
for it by the number of the machine.

A step the node refuses for good ends the deletion as `failed`, and the machine is in `error` with all it holds, the
limits and the addresses too. The reason is `vm.machine.error.still_on` when the machine may run, and the refusal of the
node otherwise, `host.error.not_found` of `vm.machine.forget` among them: libvirt has the machine, and the node has no
record of it. Another deletion goes through the steps from the first one with new numbers, and none of them minds that
what it takes away is gone already.

A task takes one operation and belongs to the class `vm:<node>`, so a node that is silent holds no places of the others,
and the tasks of one machine go one after another. A stop of the panel leaves the row as it is, and the next panel goes
on. A task cancelled before `start` is a cancel of the creation, and another task takes the way back; after it a cancel
ends the task alone. After every answer of a node to its poll the module looks for open operations `create`, `start`,
`stop` and `delete` of that node, in either direction, whose task is unknown or has ended and that do not wait after a
failure. The look only reads; for each one it finds the internal function `vm.machine.tend` locks the row, reads it
again and gives it another task, or takes the creation back when somebody cancelled the task before the start. A poll
that finds nothing leaves no line in the audit.

The same poll shows what happened to a machine without the panel. The node is asked for its machines,
`vm.host.inventory`, page by page, once for this look and for the one at the settings disks below. The look takes the
machines of that node that are `running`, `stopped` or `unknown` to the panel, have no open operation, were made and are
not deleted or meant to be, and asks nothing when there are none:

| What the node says of the machine | To the panel | What is written |
|-----------------------------------|--------------|-----------------|
| it is off | `running` or `unknown` | `stopped` |
| it runs | `stopped` or `unknown` | `running`, and `started_at` is now |
| it is paused or on its way down, its state is not known, it is not described, has another epoch or is not there | any | nothing |

What a machine is meant to be changes in two cases. One is a machine that went off
for the reason `guest` or `host`, switched off from inside or by somebody on the node, while its node has not been
started again since the panel last knew the machine to run. A node that goes down to start again powers its machines off
with the same reasons, so the first look only notes the time, `vm_machine.off_seen_at`, and `want` is `stopped` when a
look at least two minutes later still sees the machine off and the node in the same boot. For this the panel keeps the
boot in which it last knew the machine to run, `vm_machine.seen_boot`: a look that sees it run writes it, and so does
the end of a start, with the boot the node had when the start was about to be sent. When the node was started again or
does not say which boot it has, and when the reason is any other, a failure, a saved machine, one that libvirt ended
itself or one it knows nothing about, `want` stays: the machine is off and is still meant to run. It stays as well when
the last operation of the machine is a restart that ended with `vm.machine.error.guest_silent`: the guest was asked to go
off for that restart and may do so later than it was waited for. The other is a machine that was `stopped` and runs: it
was started past the panel, and `want` is `running`, unless the machine may not run, as told next. One that was `unknown`
and runs keeps its `want`, which is the last thing the customer asked for.

The look itself sends nothing to the node, but it does not leave a machine on that may not run: one with `hold`, or one
whose account or an account above it is not active. Such a machine is found running after the panel fell in the middle
of a suspension, after the node refused to power it off, or when somebody started it on the node. The look opens an
ordinary operation `stop` without a principal, whatever the state to the panel was, and `want` is `stopped`. After a
`stop` the node refused it waits 15 minutes before the next one, so a node that keeps refusing gets an attempt every 15
minutes, and each of them stays in the history. Nothing is opened while the node goes down, since that ends its machines
anyway. A machine whose deletion was not finished is left out of the look, so it is not powered off either when it
may not run.

A node with many machines may need longer than two minutes to end them before it starts again. While its answer says
that it is going down, `stopping`, the look changes no `want` and clears `off_seen_at`, also the one of a machine that
went off shortly before: its two minutes do not go on later. The state is written as ever, so after the start the
machines are off, meant to run and started again as below. An agent from before this field does not say so, and its node
is taken for one that stays up.

For this look the answer counts only as a whole. When a page does not come, or carries another boot than the poll did, it
changes no machine, and the next look tries again. For every machine with news the internal function `vm.machine.observe` locks the row of the
machine and reads it again: the epoch, the state, the kept boot and the number of its operations have to be those the
look began with, so an operation that began in between, even one that has ended by now, makes the answer too old. A
change of the state is one event of the history, `started` or `stopped` with the reason `vm.machine.seen.running` or
`vm.machine.seen.stopped`, the node and no operation, and one `vm.machine.changed`. A look without news leaves no line in
the audit.

What this look wrote is where the panel starts machines by itself. A machine is started when all of this holds:

- it is meant to run, is `stopped`, has no `hold`, was made and has no open operation;
- the node says that it is off, by the rules of the look above, and does not say that it is going down;
- the boot of the node is another one than `seen_boot`, so a machine that went off while its node ran on stays off;
- the panel has not tried it in this boot yet, `vm_machine.tried_boot`;
- its account and every one above it are active;
- its storage is mounted and prepared. A volume may come after the node does, and until then the machine waits, which is
  no try.

The internal function `vm.machine.autostart` locks the row of the machine, looks at the same conditions again, writes
the boot to `tried_boot` and opens an ordinary operation `start` without a principal; `numbers` keep `isAutostart`. At
most four operations `start` are open on a node when this look adds one, whoever asked for them, and the other machines
wait for the next looks. One that was opened more than 15 minutes ago is not counted, so starts without an end do not
hold up the others; it stays open and goes on. No machine is added while eight are open, however old they are. The node
keeps its own limit, `starts` in `agent.yaml`, and answers `host.error.busy` above it. The event `started` of such an
operation has the reason `vm.machine.autostarted`. A refusal ends it like any other, with the reason in the history, but
`want` stays `running`: the panel does not try again in this boot, and does after the next one. A start that was open
when the node went down is not doubled. It goes on first, and when the node answers it with what it did before, the
machine is found off in another boot and started once more.

The settings disk of a machine holds the keys, the password and the settings of the customer until the machine has run
for `seal_after_seconds` without a break. Then it is sealed: written again without the secrets, with the same instance,
name and addresses, so that the guest does not set itself up again. Not earlier, since a guest that was switched off in
the middle of its first boot still needs them. The count begins with `vm_machine.started_at`: the end of a creation
that starts the machine sets it, and so does a look that sees a machine without a count run. The end of it is
`seed_sealed`.

After that look the module finds the machines whose settings disk it has to deal with: they are `running` to the panel,
are not meant to be deleted, are not sealed, have no open operation, and either have no count or have run for long enough
with no seal in the queue. What the node said of its machines a moment ago is used for them, and it is asked only for the
pages that were not read yet. Every page that came counts here, also when the one after it did not:

| What the node says of the machine | With a count that is over | Without a count |
|-----------------------------------|---------------------------|-----------------|
| it runs, with the epoch the panel knows | the task `vm.machine.seal` is put in the queue | the count begins now |
| it is paused, on its way down, off or not there | `started_at` is cleared | nothing |
| it runs with another epoch, or its state is not known | nothing | nothing |

A machine that is off is rarely met here. The look before has made it `stopped` by then, unless it could not use the
answer of the node or the machine is not described or has another epoch. A `stopped` machine keeps its old `started_at`,
which counts for nothing: a start and a look that sees it run write a new one. So a machine that was off and was started
again past the panel counts from the moment the node was seen to run it.

One look writes to twenty machines at most and leaves the rest to the next one; a machine about which there is nothing
to write takes none of these places and leaves no line in the audit. For each of the others the internal function
`vm.machine.seal.tend` locks the row of the machine and reads it again, so a machine that has stopped, changed or got an
operation since then is left alone. The look for open operations comes first, and its failure does not stop this one.

A seal is a task and no operation: it is not in `vm_operation`, it is in nobody's way, and an operation that is opened
ends it. It belongs to the class `vm:<node>` and goes one after another with the other tasks of the machine. It carries
the epoch and the number of the call, so a task that goes on after a stop of the panel repeats the same
`vm.seed.write`. Before every call the task looks whether the machine is the one it was made for: the same epoch and
instance, not deleted, not sealed, no open operation. Otherwise it ends and has done nothing. The node refuses an epoch
that is not the last, so a seal that comes late never takes the place of newer settings. `vm.machine.seal.done` checks
the same under the lock of the row before it writes `seed_sealed`; when the machine has changed by then, nothing is
written, and a later look seals it once more.

Calls are repeated by the rules of a creation. A refusal fails the task, and so does an error of the panel itself; the
next one gets another number, and not before an hour has passed since the last was put in the queue,
`vm_machine.seal_asked_at`. The same holds after a cancel. The card of a machine tells an administrator that the
settings disk still holds secrets, from the step `seed` of its creation, which `numbers` keep as `seeded`, until it is
sealed or the way back has erased it.

The section `vm` of `config.yaml` has `retry_ms`, the pauses between the repeats of a call to a node, of which the last one
goes on (`[1000, 2000, 4000, 8000, 15000]`), and `seal_after_seconds`, how long a machine runs before its settings disk is
sealed, from a second to a day (900).

The limits of an account are `vm.machine.max`, zero unless somebody sets it, `vm.vcpu`, `vm.memory`,
`vm.disk` and `vm.ipv4`, unlimited unless set. The kernel says what is allowed, the tightest value on the
way from the account to the root, and it holds for every account alone: machines of two customers of a
reseller are not added up. `Quota::reserve` checks what is asked for against all of them before anything
is written, under the advisory lock of the account, which is taken before every other lock of the
product and held until the transaction ends. A limit that would not grow is not checked, so an account
above a lowered limit may still do what takes no more of it. The root account has no limits, since its
limits cannot be set. A deleted machine is not counted; `Quota::trash_allows` keeps what its disks still
take, `vm_trash`, within another `vm.disk` of the account, a budget of its own that is not added to the disks of the
machines that are there. `Quota::left`, which the form of a new machine shows, goes by the same check: while the trash is
above `vm.disk` nothing of the disk space is free, and `until` says when the nearest disk goes. It is left out when the
machines that are there take the whole limit themselves, since waiting does not help then.

`operation::begin` locks the row of the machine and refuses a second operation with the kind of the one
that runs; the index `vm_operation_open` keeps the same rule in the database. A MAC address is unique
among the machines that are not deleted: `vm_machine.gone` follows `deleted_at` by itself, and the
foreign key of `vm_interface` carries it to the card, where the unique index reads it. A card holds up to
32 addresses in `vm_interface_address`, whose rows are what `vm.ipv4` counts. `vm_machine_secret` is
sealed with the key of the installation, and no function answers with it. A network, a storage and a pool
of addresses a machine refers to are not deleted, and their own functions say so.

| Crate | Module | What it keeps |
|-------|--------|---------------|
| `vm-nodes` | `vm_node` | `vm_node_cluster` with the CPU level and the memory kept for the node, `vm_node` with its state, its last answer and the numbers of its questions, `vm_node_storage` and `vm_node_storage_state` for the storages machines live on and their room on each node; an installation starts with the cluster `main` and the node `node-1`; the lists of nodes, clusters and storages, the screen of a node, the edit form of a cluster, adding, preparing and deleting a storage; `vm_node_storage_prepared` remembers which storages a node has had prepared; `Clusters`, `Nodes`, `NodeDirectory`, `AfterPoll` and `StorageHold` in its `api` |
| `vm-networks` | `vm_network` | `vm_network`: a bridge of the nodes of a cluster, with a VLAN or without one, under a name, and its audience, everyone, chosen accounts or administrators; `vm_network_account` for the chosen accounts; the list and the forms of networks and the check of one on the nodes; `Networks` in its `api`, which tells the networks an account may use and answers alike for a hidden network and for one that does not exist |
| `vm-addresses` | `vm_address` | `vm_address_pool`: a subnet of a network with its gateway, what is kept out, the resolvers, the hours of rest and the audience, by the same rule as networks; `vm_address_pool_account` for the chosen accounts; `vm_address` with its state, `free`, `reserved`, `bound`, `resting` or `blocked`; `vm_address_lease`, who held an address and when; the lists and the forms of pools and addresses, where an account sees its own addresses, and the history for administrators; `Addresses` in its `api`, which offers, takes, binds, releases and blocks |
| `vm-images` | `vm_image` | `vm_image`: a disk image with its architecture, login, firmware, smallest disk, address, digest and audience; `vm_image_account` for the chosen accounts; `vm_image_copy`, the state of an image in one storage of one node: a copy belongs to an image, a node and a storage of that node, since a clone cannot cross a file system; `vm_image_stray`, the files of nobody that are being removed from the nodes; the lists of images and of the catalogue and the forms; `Images`, `Delivery` and `Outside` in its `api` |
| `vm-machines` | `vm` | `vm_machine` with what it is meant to be and what the node said, `vm_disk`, `vm_interface` and `vm_interface_address`; `vm_operation`, one open per machine; `vm_machine_event`, the history; `vm_machine_secret`; `vm_trash`, what deleted disks still take; the creation of a machine with the choice of its node and storage, the task that carries it out or takes it back, and its cancel; the start, the stop and the deletion; the look at what the node says of its machines and the start of those that are off since the node was started again; the sealing of the settings disk; the list, the card, the history and the choice of machines, the limits of an account; the operations of the agent, registered here for the whole product because their names start with `vm.`; `Machines` in its `api`, which tells whether the settings disk of a machine is sealed |

`vm-agent` is a library and no module: what the agent does on a node, the arguments and answers both
sides share, and the policy of the class `vm` ([06-host.md](06-host.md)). It reaches libvirt and the
system through two traits, `Hypervisor` and `Facts`. The first is the client of libvirt, `vm-libvirt`, on
a node and `FakeHypervisor` in the tests; a node whose libvirt does not run answers a probe with
`host.error.unreachable` in place of the versions.

The tests of the product need no node with KVM. `vm-agent` with the feature `testing`, which only
tests ask for, carries `FakeNode`: it runs the same `AgentOp`s as the agent, with the same locks and
answer limits, over a temporary directory, a hypervisor and jobs kept in memory. Its module
`testing::HOST` takes the place of `host` in the manifest, and the section `host: { node }` names the
node, which outlives the panel, so a test may stop the panel and start another one on the same
database. `break_at(op, nth, Break::Before | Break::After)` loses the connection around the nth call
of an operation from now on, before it ran or before its answer came back, `busy_next(op)` answers one
call with `host.error.busy` in place of running it, and `unplug` and `plug` cut all of them.
`calls()` lists what reached the node, the calls it was too busy for among them.

The fakes behind the node are no kinder than what they stand for. An error of the hypervisor says
whether the request was sent, and after `outcome_unknown()` an operation asks for the state before it
does anything again; `fail_next(call, error, side)` loses one call either way. A machine asked to shut
down or to reboot stays as it is until the test calls `power_off`, as a guest may ignore the request,
and a guest is silent but for `guest_answers`. A disk takes a smaller size, as with libvirt, so an
operation that must not shrink one checks for itself. A job is refused an id, a program or a file the
agent would refuse; asked to cancel, it stays `running` until the test ends it. The id of a job comes
from `job_id(op, step)` and from nowhere else: an `Id` is printed in capitals, which the agent does
not take.

## Example: module, bundle and composition

```rust
pub static MODULE: ModuleDef = ModuleDef {
    id: "dns", version: env!("CARGO_PKG_VERSION"), sdk: keel_sdk::VERSION,
    requires: &["auth", "tasks", "host"],
    migrations: Some(&MIGRATIONS),           // migrator::embed!("$CARGO_MANIFEST_DIR/migrations")
    init,
};

fn init(r: &mut Registrar) -> keel::Result<()> {
    r.function(zone::list()).function(zone::get()).function(zone::edit()).function(zone::delete());
    r.stream(logs::log(), logs::tail);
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
    r.start(|ctx| async move { ctx.spawn(jobs::serial_watch(ctx)); Ok(()) });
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
    levels: LevelLabels { labels: &[], disabled: &[] },
    account_kinds: &["user"],
    i18n: &[("en", include_str!("../i18n/en.json")), ("ru", include_str!("../i18n/ru.json"))],
    assets: &[Asset { id: "product.dns.logo", content_type: "image/svg+xml", bytes: include_bytes!("../brand/logo.svg") }],
};

// bin/keel/src/main.rs
fn main() -> keel::ExitCode {
    let runtime = keel::Runtime::new()
        .module(&keel_system::auth::MODULE).module(&keel_system::settings::MODULE).module(&keel_system::audit::MODULE)
        .module(&keel_system::tasks::MODULE).module(&keel_system::cron::MODULE).module(&keel_system::notify::MODULE)
        .module(&keel_system::webhooks::MODULE).module(&keel_system::update::MODULE)
        .module(&keel_system::backup::MODULE).module(&keel_system::plugins::MODULE).module(&keel_system::peers::MODULE)
        .module(&keel_system::svc::MODULE).module(&keel_system::stats::MODULE)
        .product(&keel_dns::MANIFEST).product(&keel_panel::MANIFEST);
    #[cfg(feature = "webmail")]
    let runtime = runtime.mount(&keel_panel::WEBMAIL);
    #[cfg(feature = "cluster")]
    let runtime = runtime.module(&keel_system::cluster::MODULE);
    #[cfg(feature = "demo")]
    let runtime = runtime.product(&keel_demo::MANIFEST);
    runtime.frontend(keel::embed_frontend!("../../frontend/dist/shell")).run()
}
```

The panel bundle differs in its bridge, `bridges: &[Bridge { to: "dns", local:
&keel_dns_local::MODULE, remote: &keel_dns_peer::MODULE, remote_needs_peer: true }]`, which is how
`DnsProvider` is served in-process when `dns` is enabled on the same installation and through a peer otherwise
([07-ecosystem.md](07-ecosystem.md)); the field joined `ProductManifest` with that bundle in M5. The
containers bundle bridges to `panel` the same way: `containers_publication_local` serves the trait
`Websites` by nested calls of `hosting.site.publish`, `.retarget`, `.unpublish` and `.admitted`, and
`containers_publication_off` serves it while `panel` is not enabled, when publications are only shown.
That side waits for no neighbour, so its bridge says `remote_needs_peer: false` and `disable panel`
asks for no consent while `containers` is enabled. The ids of the `dns-records` and `dns-templates`
modules above are illustrative. The composition lists the system modules, which no bundle
names, and every first-party bundle; each bundle names its own module crates, `keel-host`
included where a product manages the host, so `.module()` never repeats what a manifest says.
The embedded frontend is the one shell application built in the repository
([08-frontend.md](08-frontend.md)); since M1 `main.rs` composes `auth`, `settings` and `audit`
and the `demo` bundle behind the `demo` feature, and since M2 the shell through
`embed_frontend!`. The function descriptor this module produces and the envelope of a call are in
[10-contracts.md](10-contracts.md).
