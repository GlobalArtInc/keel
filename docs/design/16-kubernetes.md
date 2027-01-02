# KeelKube: Kubernetes clusters

Status: the specification of the first release; the kernel it builds on exists, and nothing of
KeelKube itself is in the repository yet.

KeelKube, product id `kube`, connects the panel to ready Kubernetes clusters: it shows their
workloads and Helm releases, reads logs and events, acts on workloads and edits their YAML. It does
not create clusters. The panel talks to the API of a cluster itself, so the product needs no agent
on a server and its manifest does not name the `host` module. Containers on single servers are
KeelContainers ([15-containers.md](15-containers.md)). The first release is for `admin` only.

## 1. What a connection holds

A connected cluster is an address, the certificate of its authority and one credential, sealed in
the database and never returned by any function or export. The Secret of that account can lie in the
cluster itself, so the values in its namespace `keel-access` are shown to nobody either (section 5).
A compromised panel gets every connected cluster with the rights of its key, so the account a
cluster is given should carry no more than is needed; viewing is the recommended level.

The address, the keys and the kubeconfig file are typed by the administrator. The kubeconfig file
and every answer of a cluster are treated as hostile input.

## 2. Connecting

The administrator names the cluster, gives the API address, which the panel must be able to reach,
and picks one of two ways.

**Service account.** The administrator chooses what Keel may do and Keel shows the YAML of an
account: `ServiceAccount` `keel` in the namespace `keel-access`, a role, its bindings and a `Secret`
of type `kubernetes.io/service-account-token`, labelled `app.kubernetes.io/managed-by: keelkube`.
The right to read Secrets is a separate parameter of the account: `get` and `list` are added only
when "Let Keel show values of Secrets" is on. So is the terminal of pods: `create` and `get` on
`pods/exec` are added only when "Let Keel open a terminal in pods" is on. The administrator reads the
YAML and applies it with `kubectl`; until then Keel has no access. Keel shows the command that prints
the token, and the administrator pastes the answer.

**kubeconfig file.** It is accepted only when everything it needs is inside it: at most 256 KiB, and
only `certificate-authority-data`, `token`, `client-certificate-data` and `client-key-data`. `exec`,
`auth-provider`, `certificate-authority`, `client-certificate`, `client-key`, `tokenFile`,
`insecure-skip-tls-verify`, `proxy-url`, `username` and `password`, and `as` are refused, each with
its own reason and the name of the context. YAML anchors that inflate the file are refused.

Before connecting, the screen checks and shows: whether the cluster answers and which version it
runs, whether its certificate matches, whether workloads can be changed in each chosen namespace,
whether values of Secrets can be seen, whether a terminal can be opened in pods (a line that is there
only when the terminal was chosen), whether CPU and memory numbers are there, and what was found:
nodes, workloads and who manages them. Workloads are listed the way a poll lists them, so a
namespace that refuses or does not answer is only missing from the count; there is no count when a
kind was read in no namespace. A cluster can be connected with a right missing and the right added
later.

A cluster behind NAT is reached through a VPN or by a Keel installation next to it.

**Editing a connection.** `kube.cluster.edit` changes the name, the address, the authority, the key
and the rights. The stored key goes to another address only under the stored authority: in the TLS
handshake, before the key is sent, the server shows a certificate of that authority for the name of
the new address and for `kubernetes.default.svc` (or `kubernetes.default.svc.cluster.local`). No
public authority signs the latter, so a stored public authority does not open the way to any server
with a public certificate. The stored authority has to be a single certificate: in a bundle a second
one, which never proved the cluster, could let the key go to a foreign server. Whoever can have the
authority of the cluster sign such a certificate for a server of their own is not held back by this.
Another authority is taken only together with a new key and only when it is pasted: one that merely
comes inside the answer or the file is refused. Authorities are compared by their certificates, not
by the text. A new key needs neither the name of the API nor a single certificate.
The cluster is asked before the transaction. Under the lock of the row the fingerprint of the stored
connection and of what was proved is compared again, and a difference is a conflict. A change of the
name alone asks the cluster nothing. A change of the rights of an account of Keel asks only for the
custom kinds the new manifest names, and is saved without the answer too (section 3).
`kube.cluster.edit.check` makes the same check under the same rules and does not change the
connection. Before it sends the stored key to another address, it puts into the audit who asked, the
cluster and the former and the new address; when the audit does not take the record, the key is not
sent. The audit and the event `kube.cluster.edited` name the changed fields and the former and the
new name and address, never the key or the certificate.

**What is read** is chosen with `reads` of `kube.cluster.create`, `.edit` and `.edit.check`:
`{ mode, namespaces }`, where the mode is `all`, `only` or `except`. A call without the field reads
everything of a new cluster and keeps what an older one has. The list has 1 to 100 different
DNS-1123 names, and none with `all`. A name need not be in the cluster yet: with `except` a new
namespace is read as soon as it appears, with `only` it is not. A change of `reads` alone asks the
cluster nothing and gives no manifest and no command. The audit and `kube.cluster.edited` have what
is read now, and what was read before when it changed.

`kube.cluster.check` and `.edit.check` answer with the namespaces of the cluster in
`found.namespaces`, each with its number of pods, for the choice to be made from. The number is null
where the account may not look or the pods could not all be counted, and the whole list is null when
the names could not be read.

`kube.cluster.recheck` polls one cluster at once on the way of the scheduled poll and through its
lanes, eight clusters at once, so one cluster is never polled twice at the same time. A second asking
is refused, and the reason says whether the cluster is being polled or waits for a free lane.

## 3. Rights

Two things limit an action: the rights of the account in the cluster and the permissions of the
person in Keel.

| Level | `access` | In the cluster |
|-------|----------|----------------|
| Only look (recommended) | `view` | the rights of viewing, listed one by one, with reading the objects of Flux and Argo CD (section 7); no Secrets |
| Change workloads and their settings | `work` | the rights of viewing and of changing what a workload is made of, listed one by one, with the same reading; no Secrets |
| Everything | `full` | `cluster-admin` |

`catalog.rs` of `keel-kube-client` lists every kind the sections of Kubernetes show, with the level
that may change it, and a test holds the roles to it: `view` may `get`, `list` and `watch` every
kind except Secrets; `work` may also create, change and delete Deployments, StatefulSets,
DaemonSets, Jobs, CronJobs, Config Maps, Services, Ingresses, network policies, gateways and their
routes, autoscalers, disruption budgets and volume claims, and may delete pods and replica sets.
Every other kind is changed only by `full`; the objects of Flux and KEDA and the webhook
configurations Keel does not offer to change at any level.

| Rights | Kinds of the cluster itself | Kinds of add-ons |
|--------|-----------------------------|------------------|
| `view`, in a namespace | Pods, Deployments, StatefulSets, DaemonSets, ReplicaSets, ReplicationControllers, Jobs, CronJobs, ConfigMaps, ResourceQuotas, LimitRanges, HorizontalPodAutoscalers, PodDisruptionBudgets, Leases, Services, EndpointSlices, Endpoints, Ingresses, NetworkPolicies, PersistentVolumeClaims, ResourceClaims and their templates, ServiceAccounts, Roles, RoleBindings, Events | VerticalPodAutoscalers, ScaledObjects, ScaledJobs, TriggerAuthentications, Gateways, routes, ListenerSets, BackendTLSPolicies, ReferenceGrants, the objects of Flux |
| `view`, without a namespace, also with chosen namespaces | Nodes, Namespaces, StorageClasses, IngressClasses, PriorityClasses, RuntimeClasses, DeviceClasses, ResourceSlices, CustomResourceDefinitions | GatewayClasses |
| `view`, only in the whole cluster | PersistentVolumes, ClusterRoles, ClusterRoleBindings, webhook configurations, admission policies and their bindings | ClusterTriggerAuthentications |

A right on a kind the cluster does not serve does no harm, so the manifest names the kinds of add-ons
in every cluster, and a section works as soon as its add-on is installed.

No role of Keel holds `*`: the rules of Kubernetes only add, so a star would take in Secrets and
every kind that appears later. The built-in role `view` is not used either, because other operators
extend it after the administrator has read the YAML. `pods/exec` is asked for only with the separate
switch of the terminal, described below. Keel never asks for `pods/attach`, `pods/portforward`,
`nodes/proxy`, `serviceaccounts/token` or `impersonate`, nor for writing the objects of Flux and
Argo CD: a change of those starts anything under the account of their controller, which is usually
`cluster-admin`.

The custom kinds of a cluster are listed by name, from what the cluster says it serves. The empty
group, the groups of Kubernetes itself, in the catalog or not, and of its metrics, a resource called
`secrets` and names that are not DNS-1123 names are refused: `events.k8s.io`, say, would name the
Secrets that events speak of. `snapshot.storage.k8s.io` is an add-on and stays custom. Of a group of
the catalog that comes from definitions (`is_defined` in `catalog.rs`: `autoscaling.k8s.io`,
`gateway.networking.k8s.io`, `keda.sh` and Flux) only the kinds of the catalog are refused, because
they have rules and rights of their own; another one beside them, such as
`verticalpodautoscalercheckpoints.autoscaling.k8s.io`, is custom. `notification.toolkit.fluxcd.io`
is refused whole: its messages may hold keys. In a cluster connected for chosen namespaces at `view`
the custom kinds are read only in those namespaces. The rights are given name by name and only by
the manifest of `kube.cluster.rights`: the one shown before connecting names no custom kind, and a
kind defined later is not in the one applied earlier. Until the command is run again such a kind is
`outdated`, with the way to it; an account with `full` in the whole cluster reads every kind at
once.

Workloads can be changed in the whole cluster or in the chosen namespaces; elsewhere Keel can only
look. The cluster page shows the access that was chosen and lets it be changed. Connecting and
editing a cluster ask the cluster itself (`SelfSubjectAccessReview`); the answer is yes only when
Deployments, Config Maps, Services and Ingresses may all be patched and updated: an account made by
an older manifest may change the first and not the rest. The last three are asked only where
Deployments may be changed. Rights to read are not asked here: a section the account may not read
says so itself. That answer changes nothing else: the state of the cluster and the actions on its
workloads do not depend on it.

**Secrets.** Without the separate switch "Let Keel show values of Secrets" Keel sees nothing of a
`Secret`, not even its name: a `view` or `work` account has no right on Secrets at all, and with an
`Everything` account, which the cluster would let read them, Keel does not ask. With the switch on
the account may `get` and `list` Secrets: a person with `kube.secret.read` sees which there are and
the names of their keys, and a value takes `kube.secret.reveal` (section 5). Helm releases depend on
the same switch, and so does the creation of a Secret from YAML at the level `full` (section 6).
There is no narrower right for names alone: `list` on Secrets returns their contents.

**The terminal of a pod** has a switch of its own, "Let Keel open a terminal in pods", `terminal` of
`kube_cluster`. It is off unless the administrator turns it on, also in every cluster connected
before it existed, and a request that leaves it out turns it off. With it on, the role that carries
the right on Secrets gets `create` and `get` on `pods/exec`, where the rights are given: in the
whole cluster or in the chosen namespaces, never beside them, although `work` and `full` read the
whole cluster. The level does not matter: `view` with the switch opens a terminal, and `full`
without it does not. An `Everything` account could open one at any time, so there Keel itself
refuses (`terminal_off`), and so it does outside the chosen namespaces (`outside`) and in those
chosen not to be read (`left_out`).

In `keel-access` no terminal is opened at any level and with any switches (`terminal_own`): a pod
there can mount the Secret with the key of Keel, which does not expire. Only Keel keeps this closed.
The rules of Kubernetes add rights and cannot except a namespace, so an account given the terminal
in the whole cluster has the right there too.

A shell runs commands as the pod: it reads its Secrets, its variables and the token of its service
account, changes its data and acts in the cluster with the rights of that account, even when the
switch of Secrets is off and the level is `view`; in a privileged pod it reaches the node itself. In
the whole cluster, with `kube-system` in it, the terminal is therefore close to `full`; the form
says what such commands can do and advises to choose the namespaces that need it. A change of the
switch, either way, changes the manifest of a `view` or `work` account, and an edit answers with the
new one. Until it is applied, an account whose switch was turned off keeps the right in the cluster,
and only Keel refuses.

**Whoever can change workloads can also reach the Secrets of the same namespaces through a pod.**
A pod can also run under any service account of its namespace and, where the namespace has no Pod
Security restrictions, as a privileged one, which is root on the node. `work` in the whole cluster,
with `kube-system` in it, is therefore close to `full`; some clouds even hand out rights on the
cluster through a Config Map there, as Amazon EKS does with `aws-auth`. A list of namespaces is a
limit against mistakes and not against a break-in. The screen says so and offers the chosen
namespaces first.

With a list of namespaces the nodes, the names of all namespaces, every kind of class, the resource
slices and the custom resource definitions stay visible at every level. At `view` the volumes, the
cluster roles and their bindings, the webhook configurations, the admission policies with their
bindings and the cluster-wide authentications of KEDA do not, because they tell about other
namespaces: the manifest does not ask for them and a list answers `outside`. **At `work` and
`full` the whole cluster is read, and that takes in the Config Maps of every namespace**; the form
says so.

**What is read is not a protection.** It decides what Keel asks for, stores and shows; the rights in
the cluster stay as they are, and neither the manifest nor the questions about rights follow it. It
is never wider than the rights: with `view` in chosen namespaces a name of `only` outside them is
refused when it is saved. When the rights are narrowed later, only what both allow is read, and when
nothing is left the lists say so (`nothing_read`).

**Another level.** Kubernetes does not let the role of an existing binding change, and a new
manifest does not remove what the earlier one gave. At every change of the level, up or down, the
screen first gives the command that removes the roles and bindings of Keel by their label and then
the new manifest. The account and its token stay. A newer manifest of the same level needs no
removal: the names of the roles are the same, and applying it over the earlier one gives the new
rights. When the scope is narrowed, the earlier binding keeps the former scope until the removal
command is run, and since it binds the role of the same name, what the switches of Secrets and of
the terminal give reaches that far as well.

**The rights of a connected cluster.** `kube.cluster.rights` gives the name of a cluster that is
already connected, the manifest of today for it, with the stored level, namespaces and switches, and
the command that applies it: the account and the token stay. `cleanupCommand` removes the roles and
bindings given earlier; it runs before the manifest and is needed when the level changed, up or down,
or when the access moved between the whole cluster and chosen namespaces.
For an account that came from a kubeconfig file `own` is false, there is no manifest and no command,
and the cluster is not asked. The custom kinds are asked from the cluster at that moment, for at
most 4 seconds together with opening the connection. `customKnown` is false when the cluster does
not answer or refuses, answers with the bare list of its groups, or has a silent group that may hold
custom kinds. The manifest then names no custom kinds at all and is given all the same, because it
is needed most when a right is missing. Applying it takes away the rights on custom kinds given
earlier, so the screen has to say so. With `full` in the whole cluster the manifest does not depend
on the custom kinds, so the cluster is not asked and `customKnown` is true. `kube.cluster.edit`
answers with the same manifest and the same `customKnown` when the rights of an account of Keel
change.

The version of a manifest is not stored: it would say what Keel showed and not what was applied, and
a kubeconfig file has none. An older account is recognised by the refusal of the cluster.

## 4. The cluster client

`keel-kube-client` is a small client of its own that knows nothing of Keel; ready ones carry the
description of the whole API, and the binary is limited in size.

- Only `https`. Only the given authority is trusted, not the system roots, and the name or address
  is verified. There is no way to skip the certificate check.
- Redirects are not followed, proxy variables of the environment are not read, and `Authorization`
  goes only to the address of the cluster.
- Connecting times out after 5 seconds and an ordinary answer after 20; a log stream times out only
  on silence.
- An answer is limited to 32 MiB. Lists are read in pages of 500; on `410 Gone` the list starts over
  once.
- The credential, a token or a client certificate with its key, is not printed, not copied, erased
  from memory and absent from errors and logs.
- Names are checked as DNS-1123 names, and request addresses are built from encoded parts. An object
  of any kind may have a wider name, such as `system:node`: 1 to 253 bytes without `/`, `%` and
  control characters, and neither `.` nor `..`.
- An object of any kind is deleted only with the `uid` that was shown, so a new object with the same
  name stays, and what it owns goes in the background. Reading,
  writing and deleting objects this way refuses Secrets before anything is sent. A Secret is read and
  created by calls of its own, which leave out the words of the cluster in an error or a warning.
- A buffer with the answer of the cluster or with the body of a new Secret that has to grow moves to a
  larger one and erases the old.
- What a cluster serves is read from `/apis` in one summed answer, and only resources with `get` and
  `list` are kept. A cluster that answers with the bare list of its groups has custom kinds that are
  not known (`Discovery::Unknown`), which is not the same as having none: a manifest made then would
  take rights away. A group the cluster itself marks as stale is named in `silent`, and what is
  missing from it is not taken for gone. An empty list, or more than 1000 groups, 2000 versions or
  10 000 resources, is an error and not a shorter list. The built-in kinds without a group, such as
  Pods, are not in `/apis` but in the same kind of answer from `/api`; `whole_discovery` reads both.
- Errors are unreachable, timeout, certificate, unauthorized, forbidden (what and where), not found,
  conflict (with the other field managers), invalid (with fields), too large and broken. Cluster
  text is cut to 500 characters.
- Every call that changes a cluster distinguishes "not sent" from "the answer was lost".

## 5. Reading

Workloads are of five kinds: `Deployment`, `StatefulSet`, `DaemonSet`, `Job` and `CronJob`. Their
state is derived from `status`, the conditions and the pods: ready, rolling out (`progress`), failed
or stopped (0 of 0). The panel shows `unknown` when the cluster is silent. A workload is failed only
with a proof: the rollout ran past its deadline, or a pod of the newest version cannot start. The
last pod of a normal rollout is not a failure. A broken pod is explained by a reason: the image
cannot be pulled, it crashes again and again, it ran out of memory, there is no room for it, its
probe fails.

A workload page has the pods, their logs, the events, the YAML and the earlier versions. A cluster
page has the problems, the load, the nodes with their readiness, the counts, the validity of the
certificate, what Keel may do and the last events. CPU and memory come from `metrics.k8s.io`; a
cluster without it shows none, which is not an error.

The parts of the cluster page are read from the cluster at once, within one limit of 15 seconds. A
part the account has no right to is named in `denied`, a part that was not read for another reason
in `unread`, and the rest is shown. When the cluster does not answer, `silent` holds the reason and
the page shows what is stored. Running pods are counted in the whole cluster by the table of the
pods, which names the node of each without its whole object, so an account that sees only some
namespaces has no count, and it reads events only in those namespaces: `denied` names the events
when every namespace refuses them, `unread` when only a part was read. An event about a Secret is
left out by the rule of the list of Events, before the last ten are taken. A problem is a workload
that failed or has fewer ready pods than it should, a node that is not ready, a node whose CPU or memory
is more than 85 % full, or an authority that ends within 30 days; at most 20 are shown. A `Job` or a
`CronJob` is a problem only when it failed, not when its pods are not ready. Stopped workloads are
left out of the counts. Every reason is a key of what happened, and the same key with `.advice` says
what to do.

**A poll reads by what was chosen.** Up to 20 namespaces of `only` are asked for one by one, and so
are all of them when the account may look only there, four at a time for each kind; more are picked
from a list of the whole cluster. With `except` the whole cluster is asked without the hidden
namespaces. Whatever comes, a row outside what is read is not stored. The applications of Argo CD
and the objects of Flux are read wherever the account may look, because they tell who manages a
workload. Nodes, load and capacity are always those of the whole cluster.

**A narrower choice takes effect at once.** The stored workloads outside it leave in the transaction
of the change, and the problems are counted again. The releases outside it leave with the next poll;
until then every list and count passes them over. A poll begun before the change writes nothing.
When a namespace is read again, its workloads and releases come back with new ids.

**How much is read.** Each poll counts the namespaces of the cluster in `namespaces_total` and those
of them that are read in `namespaces_read`, so a chosen name the cluster does not have is not
counted. When the account may not list them, the total is null, and the number read is that of the
names that were given, or null when none were. A change of what is read clears the number until the
next poll. When the list of the namespaces did not come for another reason than a refusal, both
numbers stay as they were. `kube.cluster.get` has `reads`, `namespacesRead` and `namespacesTotal`,
and the cluster page has `namespaces.read` and `namespaces.total`.

Every poll adds its share of CPU and memory to the mean of its five minutes, in the transaction that
stores the rest. The history is kept for 31 days. `kube.cluster.load` answers it for an hour, a day,
a week or 30 days as at most 120 means; a time without samples is an empty point, not a zero.

**What was chosen is not what the cluster has granted.** `account` of the cluster page has both: the
stored level and, in `granted`, what the cluster allows now, asked with `SelfSubjectAccessReview` at
once with the other parts. `see` asks to `list` the kinds that have a section and the workloads,
`change` asks what the check of section 3 asks and at `full` for `*` on `*`, `secrets` to `get` and
`list` Secrets, `terminal` to `create` and `get` `pods/exec`. Each is asked whatever was chosen,
because applying a manifest does not take back what an earlier one gave. `see` is asked where Keel
reads: in the whole cluster at `work` and `full`, whatever namespaces were chosen. The others are
asked in the whole cluster or in every chosen namespace. A manifest binds one role to all of them,
so the whole list is asked in the first namespace and one question for each right in every other:
`list pods`, `patch deployments` (`*` on `*` at `full`), `list secrets` and `create pods/exec`. A
kind without a namespace is asked once, without one, and at `view` with chosen namespaces only when
section 3 gives it. A chosen right is `true` only when every place has it; one that was not chosen
is `true` when any place still has it. `null` means that it was not asked or not answered, never yes
or no, and `unread` then names `rights`. A right is not asked in more than 20 namespaces, and one
page asks at most 200 questions: `change` comes first, then `secrets`, then `terminal`, then `see`,
then the two below, and what does not fit is `null`.

Two more fields look past the choice, because a narrower access leaves the earlier bindings in the
cluster until the removal command is run. `everything` asks for `*` on `*` in the whole cluster,
unless `full` was chosen there; `elsewhere` asks in the whole cluster to `patch` Deployments, or to
`list` them at `view`, and only when namespaces were chosen. Where there is nothing to ask the field
is `null` and `unread` does not name it. A right that is left is shown on the card as not chosen but
still allowed, also of an account from a kubeconfig file. Two kinds of former rights are not looked
for: those given in one namespace that is no longer chosen, and `*` on `*` in the chosen ones when
their level went from `full` to `work`. The latter show only in the rows of Secrets and of the
terminal, while those switches are off.

**Lists of other kinds** are read as the table the cluster itself makes, with the metadata of each
object and nothing else of it. Cells are found by the name of their column. Pages hold 500 objects; a
page that is too large is asked for again by 50. The reader names the most rows it takes, and the
answer says when there were more. An answer that is a list and no table gives names, namespaces and
ages; a cluster that refuses tables (`406`) is asked for metadata alone. A list of Secrets is asked
for without the fallback to whole objects, and a whole list is refused. A table has at most 32
columns, a cell 512 characters and a row 4 KiB; control characters and those that turn the direction
of text are taken out, and an array or an object in a cell is dropped. A row whose name cannot be
part of an address, or would be shown other than it is, has no link and no actions. When the limit of
bytes ends a list, what was read is shown and the answer says that there is more.

A column says what it holds, and a cell that does not fit is empty. A number may come as text, as
the least number of pods of an autoscaler does. Yes and no come as such or as the words of a
condition, `True` and `False`; `Unknown` is empty, because it is neither. `<none>`, `<unset>` and
`N/A` are empty too. A condition that tells the state of an object is a word with a colour and not a
yes or no (`standing.rs`): `ready` is green, `not_ready` red, `unknown`, also when the column came
without a value, and `paused` grey. An object of Flux may also be `progressing`, in the colour of a
warning. Programmed of a gateway and Accepted of its class are only `ready`, `not_ready` or
`unknown`. Active of KEDA is `active`, `not_active` or `unknown` and never red, because a scaler at
rest is in order. The word can be sorted, filtered and searched by; a table without the
column leaves it empty. The host names of a route come as an array written in text and are shown one
after another. The address of a source of Flux, `Endpoint` for a `Bucket`, is shown without a login
and a password. A capacity is sorted by its bytes, and one that cannot be read comes last. The claim
of a Persistent Volume is empty when its namespace is not read, and is neither searched nor exported
then. The YAML of the volume still names it, because the volume belongs to the whole cluster and is
shown as the cluster gives it. The image API of Flux is read in `v1beta1` too, but there the cluster
prints no `Ready` and `Status`, so these two columns are empty, but for `paused`.

`paused` comes before what the condition says. KEDA prints it in a column of its own, which the list
does not repeat. The tables of Flux do not have it, so the objects of a kind of Flux are read beside
its table for `spec.suspend`, as the overview of Flux reads them, for two seconds at most. An object
whose pause was not read, because the objects did not come or their list was cut, is `unknown` when
its condition is `False` and `ready` when it is `True`, and one line above the list names the kinds
this concerns.

`progressing` is what the overview of Flux calls so, and is told from the same objects: the
controller has not yet seen the newest `generation`, or is still at work on it. It takes the place
of `ready` and `not_ready`; an object that was not read has the word of the table. For Gateway,
GatewayClass and the kinds of KEDA the state comes from the table of the cluster alone, so an
`observedGeneration` that lags behind is not seen there.

The address of a `Provider` of Flux and the path of a `Receiver` are as good as a key: whoever knows
them may post in its name. No list and no page has them, nor `caBundle` of a webhook; they are seen
only in the YAML, which takes `kube.object.edit`. The controller of notifications also writes them
into the messages of its conditions and events, so the messages of the group
`notification.toolkit.fluxcd.io` are dropped wherever they would be shown, and the reason stays. Any
other text a controller writes (a cell, an event, a condition, the message of Flux or of an
autoscaler) loses the login, the query and the fragment of every address `scheme://…` in it, and an
address that cannot be read is replaced with `…`. A connection string without a scheme is not
recognised.

Every list of the product is read by scrolling, without page numbers (`List::continuous()` in
[02-functions.md](02-functions.md)). One call gives at most 1000 rows; past that the foot of the list
asks to narrow the search.

The panel keeps such a table for a moment instead of asking the cluster for every portion, search
and sort. The key of a snapshot is the cluster, a digest of its stored connection and rights, the
section, and the kinds and namespaces that are read, so a change of the cluster takes effect with
the next call. Viewers of one key share one load, two at once for a cluster and eight in all; it
runs on its own and goes on when they leave, but one that nobody waits for any more when its turn
comes is not begun. A snapshot lives four times as long as its load took, from 5 to 30 seconds. A
load takes at most 15 seconds from the moment its turn comes, 20 000 rows and 24 MiB; when there are
more, the list says so and asks for a namespace. Of more than 20 chosen namespaces it says how many
of their rows were read and asks for 20 or fewer. The wait for the turn ends after 15 seconds of its
own. All snapshots together hold at most 48 MiB, and the oldest leaves first. An own action that
reached the cluster, or may have, drops the snapshots of its kind, and of Pods after an action on a
workload, together with the loads begun before it, so the next list is read anew. Refusals are not
kept, and a snapshot that lacks a kind for a refusal, a namespace that did not open or the pauses of
Flux lives 5 seconds. Up to 20 chosen namespaces are read alone, unless a whole snapshot is at hand;
more of them are picked from a list of the whole cluster if the account may read it; without a
choice the namespaces `kube-*` are left out, and the list says how many rows that pass its search
and filters are hidden so. The Type filter of Events stays in sight above the list.

Which namespaces a list shows is chosen in the menu, beside the cluster, and comes in
`scope.namespaces` (`showing.rs`): without it everything but `kube-*`, `*` for everything, else up
to 50 names divided by commas. The value comes from an address, so an empty name, a repeat, a name
that is not one and a value without `scope.cluster` are refused as errors of the field. The showing
only narrows what is read, which only narrows the rights: a name outside either is not asked for,
and when none is left the list says so as it does for a filter. Under the list stands how many of
the chosen namespaces it could read, and of how many only when each of those is known to exist: when
Keel reads given names and the last poll found them all in the list of the namespaces of the
cluster, which its account has to be allowed to see. Otherwise a chosen name could be one the
cluster does not have, and the number stands alone. What a list could read is not the same for all
of them: Secrets and releases are read only where the account is given them. An empty list says
where nothing is only when all the chosen namespaces were read; the lists of stored workloads look
for that at the last poll that got an answer (`workloads_read`), and the list of releases at its own
last poll, which is kept in memory; one failure after a good answer is forgiven, and until there is
an answer the list says that the releases could not be read. When none of the chosen namespaces may
be read, the lists of stored rows say why, in the words of the gate. When the chosen cluster is not
`connected`, a list of stored workloads that has nothing to show gives the reason in place of the
table, with a button to the page of the cluster; rows that are there, and an empty list that is
searched, filtered or hides system namespaces, come with the reason and the words that the list
shows what was read before. The choice narrows a list as a search does, so an unread list of
releases keeps its table and its note. A name that is gone from the cluster stays in the choice. The
Namespace filter is offered only where no cluster is chosen; the functions still take it and show
what both of them name. Kinds without a namespace are not touched: the sections that have no other
kind do not take the parameter, and in a section of several kinds they stay in sight. An event is
shown when both the namespace it lies in and the one of its object are chosen, so an event about a
node is seen with `default`.

The search looks through the whole snapshot, not only the loaded rows, and only among the rows of
the namespaces chosen in the menu: at the name, the namespace, the columns of text, the kind in a
section of several kinds and the state. A state is found by the word its column shows, in the
language of the caller, by the value a filter takes, such as `terminating`, and a pod also by the
reason the cluster printed, such as `CrashLoopBackOff` or `Pending`. The words come from the
dictionary of the column at the moment of the search (`Search` in `object_list.rs`). A snapshot
serves people of different languages and holds no words. The lists of workloads and of releases are
searched in the database by the same rule (`search.rs`): the words are looked up first, and the
query asks for the states they belong to. The text beside or in place of the word is searched as it
is shown: `1 of 3` of a workload, `3 pods` of a Service. Case does not matter, and in words and
texts `ё` and `е` are one letter; the names and the values of stored rows are compared as they are.

The name in every section is a link to the page of the row, and in Events the object is; a row that
has no address shows the text alone, and so does an event about an object without a namespace that
the account of chosen namespaces may not read. A section that is closed says why in place of the
table, with a button: to the rights of Keel for `outdated`, to the settings of the cluster for
`outside`, `left_out`, `nothing_read`, `secrets_off` and `terminal_off`, to the page of the cluster
for `foreign`, `absent` and `silent`.

A click on a row opens that page beside the list: every section of the catalog, the lists of
workloads and the list of Secrets have `ui.detail` with the screen and the parameters of the link of
the name. In Events that is the object of the event, so a row without a `target` opens nothing.
Clusters have no `detail`, because a cluster is a place of its own. The list of charts opens the page
of a chart the same way and hands it the cluster and the namespaces of the menu, those of them that
are chosen; without a cluster the page has no card of the releases. The repositories have no
`detail`, because a row leads to a form.

The pages of a workload, of an object, of a Secret and of a chart share one head. Beside a list the
panel names the kind, the namespace and the cluster above it; the head itself holds the name, the
state and the manager as chips, and one row of buttons that folds into a menu what does not fit. A
page in a tab of its own is the same with a line of its place under the name. The tabs count the
pods and the earlier versions of a workload and the events of an object.

The overview of a workload has two columns once it is 960 px wide and one below that: on the left
what is wrong, the pods and the events, on the right the settings and the manager. The number of
pods is set in the head of the table of pods; `Set` shows only for a changed number that fits. A pod
is measured against the sum of the memory limits of the workload, and only when every container has
one; the bar warns from 80 % and alarms from 95 %. A narrow table puts the node and the age under the
name and leaves out CPU, and the narrowest one leaves out the bar and the restarts.

A section of several kinds shows the kinds that were read and says of each other one why it is not
shown, one line for all the kinds with the same reason; it is closed only when every kind is
refused. When nothing was found without a search and filters, these lines too stand in place of the
table, unless rows of the namespaces `kube-*` are hidden, or every kind that is missing is
`outside`, `left_out` or `nothing_read` and the others were read: then the table and its filters
stay. The column Kind holds the name the API gives the kind and can be filtered. A kind the cluster
does not serve is not mentioned while another one is shown. The kinds are read one after another,
and one that hangs takes only its share of the time. A kind without a namespace is not read while
the Namespace filter names one.

One gate, `object_place.rs`, stands before every list and object of a cluster. It reads the stored
rights on every call, asks the cluster nothing and refuses for twelve reasons, each with its own
words: `outdated` (the account of Keel lacks a newer right), `foreign` (the same with an account
from a kubeconfig, naming the verb, the resource and the group), `outside` (beyond the chosen
namespaces), `left_out` (a namespace that was chosen not to be read), `nothing_read` (none is left
to read), `secrets_off`, `terminal_off` (the switches of section 3), `terminal_own` (a terminal in
the namespace of Keel itself), `kind` (a terminal in something that is not a pod), `closed` (the
cluster calls a kind of its own `Secret`), `absent` (the cluster does not serve the kind) and
`silent` (no answer, with the reason). A function that has no page to show the refusal on, such as
the log or the YAML, answers it as an error: `outside`, `left_out`, `nothing_read`, `terminal_off`,
`terminal_own` and `closed` are `forbidden`, `kind` is `validation`, and `secrets_off`, a right the
account lacks and silence are `unavailable`. The address of an object is
`<cluster>/<kind>/<namespace or nothing>/<name>`, at most 512 bytes, where the kind is an id of the
catalog or `<plural>.<group>` of a custom resource; what is not a custom kind (section 3) is
refused there, and Secrets have no address in `kube.object.*`. A row carries the address as
`object`, and as `id` the address with the `uid` of the object, which is what a deletion takes.

The state of a pod is one of ten words (`PodStatus` in `status.rs`), made from the columns Status
and Ready of the cluster's table. A reason outside them is `failed` and is shown as the cluster
wrote it. `unknown` is what the cluster itself does not know, or left blank. A pod that came without
these columns, in an answer that is no table, has no state at all. Under the list stands the number
of pods that are not ready, among those the filters leave; a pod without a state is not one of them.
CPU and memory come from the metrics API, which is waited for five seconds at most, and the pods are
listed without them when it does not answer.

A pod belongs to the workload a person knows: to the `Deployment` when its `ReplicaSet` ends with
the `pod-template-hash` of the pod, and to the `CronJob` when the metadata of its `Job` says so.
Jobs are read once, and only when a pod of the list has one; if they cannot be read, the pod shows
its `Job`.

Services are read whole, because their table has no target ports, and the pods they lead to are
counted from `EndpointSlice`, one pod once. A service with a selector and no such pods says so; one
without a selector shows the addresses its own slices hold, and nothing when there are none. An
`ExternalName`, and all of them when the slices cannot be read, show nothing there.

Nodes, Namespaces and Events stand above the branches of the menu, each with its icon. A section of
this sort may name its own row (`Own::function`) and a column that is counted from what the panel
already has (`Own::tally`), which is read beside the list and never delays it for more than five
seconds.

A node is `ready`, `not_ready` or, when its `Ready` condition is absent or unknown, `unknown`; a
ready node that takes no new pods is `cordoned`. CPU and memory are what is used of what is
allocatable, empty without the metrics API. Its pods are counted from the snapshot of the Pods
section, finished ones left out: no node is asked about on its own. The count is empty for an
account that sees only some namespaces, for a list of pods that was cut and while it is still being
read. Under the list stands the number of nodes that are `not_ready` or `unknown`. The workloads of
a namespace are counted from the stored ones, and are empty outside the namespaces the account may
read and wherever the last poll that got an answer did not read all five kinds: before the first
one, without the right to a kind, or when a kind did not fit into it. Nodes and namespaces are
listed for every account, as its manifest allows, and `kube-*` namespaces are not hidden in their
own list.

Events are read whole, 20 000 at most, and the newest come first. The time is `lastTimestamp`, then
`series.lastObservedTime`, then `eventTime`. The message is one line of at most 512 characters. An
event about a Secret is shown only when the switch of section 3 is on and only in the namespaces it
covers. An event about a namespace is shown only when that namespace is read. The row leads to its
object when the kind is in the catalog; a Secret has no page. In a list that was cut the newest
events may be among those left out, because the cluster gives them by name; the list says so.

The page of a node shows its state, system, kernel, runtime, architecture, allocatable CPU and
memory, the number of pods it can hold and its taints, and the pods on it with their namespaces,
asked for by `spec.nodeName`; an account that sees only some namespaces has `pods` in `denied`. The
events of an object without a namespace lie in `default`: they are in `denied` when the account may
not look there, and in `leftOut`, with a fact that names the namespace, when it was chosen not to be
read. The page of a namespace shows its state and how many workloads of each kind it has. Neither
can be deleted or changed here.

Events of an object are matched by kind, group and name, and by `uid` when it is known; an event
that names no group or `uid` is kept, and so is one with the name in place of the `uid`, as nodes
write it.

`kube.object.get` is the page of one object. When the gate or the cluster refuses, the answer is
still a page: the name, the cluster and `refusal`, the rest empty. The object is read first, then
its events, its manager (section 7), the pods of a `Service` and the owner of a pod, at once and
within the same 15 seconds. The state of a pod is asked for as a table of one row and read by the
rule of the list, so the two never differ; the page adds the reason, such as no room on the nodes,
and `code`, the word the cluster printed. `restarts` comes from the same row, or from the containers
when the row does not say. The state of a container and the way it ended before go through the same
rule: `word` is a key of the dictionary, in the words of the list of pods, but a container in
`CrashLoopBackOff` "waits to start again"; `reason` keeps the word of Kubernetes. A container that
runs without passing its check is not ready, but not one that runs before the others: those are
marked `init`. A container of `initContainers` with `restartPolicy: Always` runs beside the usual
ones: it is counted with them, is not marked `init` and stands after them in `containers`. What a
container asks for and its memory limit are numbers: cores and bytes, empty when they are not set.
Its `ports` are the declared ones, 32 at most, and are empty for a container marked `init`. `phase` is
the word of Kubernetes for a pod: the screen gives the `kubectl port-forward` command for its TCP
ports unless it is `Succeeded` or `Failed`.
`readiness` counts the ready containers of a pod without those that run before the others, or the
ready pods of a `Service`. The status of a `Service` with a selector comes from the same count:
`word` is a key of the dictionary, `count` the number for it, and no ready pod is a warning. The age
of its pods, `pods[].createdAt`, is not in the endpoints, so when there are pods they are listed
once by the selector in the namespace of the service. When that list is refused, longer than 500 or
not there in 3 seconds, the ages are empty: the pods stay and no part is named as refused or failed.
`events` holds the newest 50 and `eventsTotal` how many there are. The service account of a pod is a
link in the namespace of the pod. The node is a link when the account is Keel's own or the last
reading of the cluster counted the nodes; otherwise it is only a name.

A part that is refused is named in `denied`, one that failed in `unread`, and neither hides the rest.
A `ConfigMap` shows its keys with their sizes and never a value; an `Ingress` names the Secret of
its certificate and does not read it. The events of a static pod carry the
`kubernetes.io/config.mirror` mark in the place of the `uid`. The owner opens the page of the
workload when the panel has a row of it.

`actions` of that page says of YAML, editing, deletion and the log whether they are open to this
person here, and otherwise why: the kind, the rights of the connection, the namespace, the rights of
the person, a right the cluster does not give the account, a manager that could not be told, or an
object without the `uid` a deletion needs. The cluster is asked about `update` and `delete` of this
kind in this namespace, with the other parts of the page, and only when the action is open
otherwise. After a refusal it is asked once more with the name of the object, because a role may
name single objects (`resourceNames`). A second refusal closes the action:
`kube.object.action.waiting` for the account of Keel, whose manifest is still to be applied, and
`kube.object.action.foreign` for one from a kubeconfig file. Without an answer the action stays open
and the request itself decides. YAML stays readable, because the object was read. Editing and
deletion decide by the same rules (`operable` in `workload_page.rs` and `managers.rs`) and check all
of it again. `terminal` is open only for a pod where the gate lets a terminal through and only to a
person with `kube.pod.terminal` whose token may also write; the cluster is not asked about it.

`kube.pod.log` is the log of a pod by its address. Without `container` it takes the first main one,
and a container the pod does not have is refused before the log is asked for. It shares
`log_tail.rs` with `kube.workload.log`. Both start 500 lines back; `tail` asks for another number,
and `since` for what came after a moment, at most 5000 lines of it. `previous` is not followed. Both
are named in the audit when they open, look at the stored connection every 3 seconds and close when
its address, key, rights or namespaces have changed or cannot be checked.

On the page of a workload with more than one pod the log starts with all of them. The server does not
change: the panel opens one `kube.workload.log` per pod and merges the lines by their time, each line
named after its pod. The first lines come as one batch that waits for every pod to answer, but no
longer than 2 s; later batches come every 250 ms, and the order between batches is not repaired. A pod
that stays silent stays in the log: when the server closes its quiet stream, the panel opens it again.
A stream that breaks after it has brought a new line or has stood for 5 s is opened again as soon as
the right has been asked again, and the log says that it is reconnecting only when the new stream fails
or, in a log with lines, brings nothing for 3 s; streams that keep breaking sooner than 5 s are opened
with a growing pause. The log of a container does the same.
A pod whose container restarted, or that was made again under the same name, is connected again too,
while the ended container of a Job or an init container is not. At most 20 pods are followed at once,
4 when the panel is served over HTTP/1.1, and `tail` is lowered so that together they bring about 1500
lines, or 10000 with a period. A pod that appears joins the same log; a pod that leaves is read until
its stream stops.

**The terminal of a pod**, `kube.pod.terminal`, is a byte stream (`r.pipe`,
[05-modules.md](05-modules.md)) of level `admin` with a permission of its own. It takes the address
of the pod as `id`, `container` and `shell`, which must both be named because the audit repeats
them, and the window, `columns` and `rows` from 1 to 500. The shell is `auto`, `sh`, `bash` or
`ash`; `auto` takes bash where the image has one. Before a shell is asked for, the gate lets the
terminal through, the pod is read, and the container is found among the main and the init ones and
is running; ephemeral containers are not taken. A refusal at any of these steps, a right on
`pods/exec` the account lacks, a cluster that does not answer and something on the way that lets no
WebSocket through are ordinary errors of the call, each with its own words. What the shell says goes
to the screen as it is, and what is typed comes in the frames of `keel_sdk::terminal`: `0`, a length
of two bytes and the input, or `1`, the columns and the rows, two bytes each, the higher byte first.
A frame of another kind or a window out of bounds ends the terminal.

One task (`keel_sdk::terminal::relay`, with the words of `terminal_session.rs`) holds the connection
to the cluster. Neither direction waits for the other, and each keeps little, 64 KiB and the frames
or pieces on their way: a screen that does not read stops the shell and does not fill the memory of
the panel. The terminal ends when the shell does, when the connection to the cluster is lost, after
30 minutes without any input, and when the stored connection has changed, is gone or cannot be
checked. That is looked at right after the opening and every 10 seconds, so the switch of section 3
closes the open terminals when it is turned off. Any input starts the 30 minutes anew, also what the
terminal on the screen itself answers when a program asks it something, such as the place of the
cursor; a new size of the window does not. The last line on the screen is the reason in the language
of the person, after everything the shell had said; the words of the cluster in it lose their
control characters. A page that is closed drops the connection at once and leaves no task behind.

The kernel closes a terminal too: after 8 hours, when the person loses the access and when Keel
restarts. There is no last line then, and the screen itself writes the reason. However a terminal
ended, the screen never opens a second shell by itself, only when the person presses the button.

A lost connection does not always stop what runs in the pod: a program that left the terminal
(`nohup`, `setsid`) or ignores its end goes on, and Keel has no way to find it.

The audit gets two records, both from the kernel: the opening, done or refused, with who asked, the
address of the pod, the container, the shell and the window, and `keel.pipe.close` with the numbers
of bytes. What is typed and what the shell answers is written nowhere: not to the audit, not to the
log, not to an error. The log of the panel gets the address of the pod and the reason of the end.

**Secrets** have three functions of their own in `secrets.rs`, and nothing else shows them; they are
created from YAML with the other objects (section 6). The menu entry is always there; with the switch
of section 3 off each of the three answers `secrets_off` before anything is sent to the cluster.

`kube.secret.list` is a list like the others, without a deletion. A cluster that refuses tables gives
names without types and numbers of keys.

`kube.secret.get` is the page of one Secret: its type, manager, owner, labels, events and keys with
their sizes. The values are read to be measured and are erased; the last applied configuration, which
repeats them, is not kept even for that. An answer with another kind, name or namespace is refused.
The manager is told by the marks on the Secret alone, because the lists of the applications of
Argo CD leave Secrets out.

`kube.secret.reveal` gives one value by the `id` of the page and a key. A Secret whose `uid` is not
the one of the `id` is refused, and so is a token that may only read. A value that is not text, or
has control characters other than tabs and line ends, is not given and `binary` says so; text over
256 KiB is refused. A Secret of the namespace `keel-access`, where the key of Keel itself lies, is
refused at every level and with any switches before the cluster is asked; the refusal goes to the
audit as a failed call, and the page says why the values stay closed. The rights are read once more
after the cluster has answered. The audit then gets who asked, the cluster, the namespace, the name
and the key, never the value or its size, and when it does not take the record, the value is not
given. The panel stores nothing of the answer: the call only reads, and the value is marked `once`.
What the cluster says in an error about Secrets is dropped in the client, because it could repeat a
value.

### Definitions and the kinds of a cluster

`kube.definition.list` lists the CustomResourceDefinitions: the kind, its group, the version it is
stored in and whether its objects have a namespace. They are read as whole objects, because their
table has none of these, and only the words shown are kept. How many objects there are is not
counted. The kind leads to its objects: to the section of Keel when there is one, as for Flux, KEDA
and the Gateway API, otherwise to `kube.custom.list`, and nowhere when that list would refuse it.

A section whose kinds come from definitions takes `scope.kind` too, `<plural>.<group>` of one of its
own kinds; anything else is the refusal `kube.custom.list` gives, before the cluster is asked. The
list then holds that kind alone: its rows, their number, the search, the export and what is said of
what was cut, of namespaces that did not open and of kinds that were not read. When nothing of the
section was read, the refusal is that of the chosen kind, never of another one beside it. It is
chosen from the snapshot of the whole section, so the cluster is not asked again, and a list of
several kinds is headed by the chosen one, as `kube.custom.list` is. The other sections do not read
`scope.kind`.

`kube.custom.list` shows the objects of one kind, `scope.kind`, written `<plural>.<group>`, of the
cluster in `scope.cluster`. It is one function for every such kind, so what it may read is decided
before anything is sent (`custom_kinds.rs`, `chosen_kind` in `object_place.rs`):

1. The name is at most 253 characters, both parts are DNS-1123 names, the group is not empty and is
   not one of Kubernetes or `notification.toolkit.fluxcd.io`, the two together are not a kind of the
   catalog, and the resource is not called `secrets`: the rules of the manifest (section 3), kept in
   one type, `CustomKind`, which nothing builds without them. So neither a Secret nor a kind with
   rules of its own is reached through this list. Anything else is a refusal of `scope.kind` and the
   cluster is not asked.
2. The cluster has to name the kind in its summed answer about what it serves. The versions, the
   name of the kind and whether it has namespaces are taken from there and never from the caller. A
   kind the cluster calls `Secret`, whatever its resource and group, is refused in this list, on the
   page of an object and in its YAML. The answer is remembered for ten minutes for each cluster,
   with only the custom kinds in it, and a new address, key or right forgets it. A name that is
   missing is looked for again when the answer is older than 15 seconds, and a kind that answered
   `404` at once. The other kinds keep to the earlier answer until a newer one has come, and a
   cluster is asked once however many wait. When the cluster does not name its kinds, the list is
   `silent` and does not guess.
3. The gate judges it like any other kind: the namespaces given and read, the chosen ones, and
   `outside` for a kind without a namespace while the account was given only some of them. The
   manifest and the rights in the cluster are not widened for this list; a right that is missing is
   told as in the other lists.

The objects come as the table the cluster prints, with the limits of the client on columns, names,
cells and rows. The columns of the definition arrive with the page ([10-contracts.md](10-contracts.md)):
they stand before the age, keep the headings of the cluster, are hidden when their priority is 1 or
more, and leave out `Name` and `Age`, which the list has itself. They are neither sorted nor filtered,
and an export leaves them out. A cluster that sends no table gives the names alone. A row leads to
the page of its object beside the list, and one whose name cannot be an address leads nowhere. An
object of such a kind is looked at, with its YAML, and is neither changed nor deleted here.

What a kind prints in its columns is seen with `kube.object.read`, even when its author printed too
much: the cluster shows it to everyone who may read the object. The whole content is only in the
YAML, which takes `kube.object.edit`. A column the cluster marks with the format `password` is
dropped with its cells as the table is read, in the lists of every kind.

The list opens the kinds of an aggregated API too, because the summed answer of the cluster does not
tell them from a definition. They pass the same gate, and their YAML takes the same right.

### Overviews and the chosen namespaces

The overviews of a cluster, of Flux and of autoscaling take `namespaces`, the same words as
`scope.namespaces` of a list (`showing.rs`), and refuse a crooked value the same way. The answer has
`namespaces`: how many of the chosen ones are read (`shown`, null without a choice), how many are
read at all and how many there are. Without a choice the counts leave `kube-*` out, but the problems
there are shown in full: the workloads with a problem, the events of the type `Warning`, the
failures of Flux, the troubled autoscalers and the pending pods. Otherwise a fallen etcd or
kube-apiserver would be seen nowhere. The other events of `kube-*` are left out. An event about a
namespace that is not read is not shown, as in the list of events. `failed` of the Flux page counts
the failures by the rule of their list, so it can be more than the counts of the kinds together.
With a choice the problems keep to it too, and `elsewhere` says how many more there are in the other
namespaces Keel reads; the pending pods have an `elsewhere` of their own. A page that narrows says
so on its cards, and a card without problems speaks only of the chosen namespaces while there are
some elsewhere, but of what Keel saw last when the cluster does not answer.

Nodes, their load, the number of pods on each of them, the certificate and the rights of Keel do
not depend on the choice, and neither do the problems of nodes. The number of running pods does, so
it stands beside the capacity of the nodes only when every pod of the cluster is counted: with `*`
and nothing left out of what Keel reads. The last events of a cluster are asked for by the rule of a
list: up to 20 namespaces one by one, more of them from the whole cluster. Flux and autoscaling are
read once for everything Keel reads, and the choice is made from that snapshot: only so
`elsewhere` is exact, and choosing other namespaces asks the cluster nothing. The snapshot of Flux
therefore keeps its counts, and the newest failures, suspended objects and changes, for each
namespace.

### Flux: Overview

`kube.flux.overview`, the first entry of the branch Flux, takes `kube.object.read` and answers for
one cluster how many objects of Flux are ready, failed, progressing and suspended, with the newest
50 failures, 50 suspended objects and the last 10 changes. It covers every kind of the catalog whose
group ends with `.toolkit.fluxcd.io`, counted in five families: `Kustomization`, `HelmRelease`,
sources, image automation and notifications. It offers no actions: Keel does not ask for the right
to write objects of Flux.

All kinds are read at once, whole and not as tables, because a table has no conditions, within one
limit of 15 seconds. The answer is kept as a snapshot, like a list. What is suspended is only that.
Of the rest, an object with `Ready=False` that is not reconciling has failed, and so has one that
reconciles with the reason `ProgressingWithRetry`, which is how the controllers of Flux mark a
failure they will try again. One that is reconciling for another reason, whose `Ready` is unknown or
whose `observedGeneration` is behind is progressing; an object without `Ready` is ready. A digest in
a revision is cut to seven signs. The time of the last change is that of the last success in
`status.history`: `lastDeployed` of a `HelmRelease`, and `firstReconciled` of a `Kustomization`,
whose `lastReconciled` moves with every planned pass. A `Kustomization` that goes back to manifests
it had before therefore keeps the time they were first applied. A `HelmRelease` without a history
has the moment it became `Ready`. For a `Kustomization` that moment moves with every pass too, so
one that Flux before 2.7 applied, without a history, is not among the changes, and `appliedUnknown`
says that there is such a one.

A kind the cluster does not serve is left out, and with none at all the page is refused as `absent`.
Without the right to a kind the cluster answers the same whether it has it or not, so the list of
served kinds is asked for, as in section 7: a kind it lacks is absent, any other is named in
`denied`. A kind that was not read, or not to its end, is named in `unread`.

`spec.address` of a `Provider` and `status.webhookPath` of a `Receiver` are keys. The client has no
fields for them, and since their controllers repeat both in the messages of conditions, the message
of a failed object of notifications is not shown, only its reason.

### Autoscaling

`kube.pending_pod.list` lists the pods whose phase is `Pending`, the oldest first. The cluster picks
them (`fieldSelector`), and they are read whole, because the table names neither the reason nor what
a pod asks for. The state is one of four: `unscheduled` (no node yet; the reason and the words come
from the condition `PodScheduled`), `failed`, `image` and `waiting`. The last three come from the
containers, the worst one first, by the words of the list of Pods. The words a container left when it
ended are not shown: they may be the end of its log. CPU and memory are the requests as the scheduler
adds them: the main containers and the init containers that keep running, or the largest init
container with those started before it when that is more; requests of the pod itself come before
those of its containers, and the overhead is added.

`kube.autoscaling.overview` counts the autoscalers of a cluster by kind: `HorizontalPodAutoscaler`,
`VerticalPodAutoscaler`, and `ScaledObject` and `ScaledJob` of KEDA. `limited` has as many replicas
as its maximum allows and the condition `ScalingLimited` with the reason `TooManyReplicas`; `broken`
has `AbleToScale` at `False` (its target is gone or cannot be read, and the other conditions are then
old), `ScalingActive` at `False`, or `Ready` at `False` in KEDA; `paused` has the reason
`ScalingDisabled` or a pause annotation of KEDA. A `VerticalPodAutoscaler` is only counted. An
autoscaler that KEDA made is counted once, at its `ScaledObject`, which takes its replicas and its
trouble; scaled to nothing is not a pause there. If that `ScaledObject` was not read, the autoscaler
is counted as an own one.

Up to 50 autoscalers are named, the broken ones first, and the 20 oldest pending pods. The pods come
from the snapshot of the list, and every kind has its own, so one that cannot be read hides nothing
else: `denied` and `unread` name `horizontal`, `vertical`, `scaled_object`, `scaled_job` and
`pods`. A list that was cut is named in `unread` too, because its counts are not whole. A kind the
cluster does not serve has no count, and one that is refused is looked for in the list of served
kinds, as in the overview of Flux: a kind it lacks is not in `denied` either. `refusal` is there only
when nothing could be read. The pending pods of system namespaces are counted here, because a pod
that waits is a problem, and left out of the list until they are chosen.

## 6. Changing

Actions on a workload: restart, set the number of pods, delete a pod and go back to an earlier
version.

Editing YAML goes in four steps:

1. a dry run on the server of the cluster;
2. the difference, field by field, with what it causes;
3. a confirmation;
4. the write.

The write is a `PUT` with `fieldManager=keel`, and the dry run is the same `PUT`. The version of the
text is a SHA-256 of the object without `status`, `managedFields`, `resourceVersion` and
`generation`: `resourceVersion` moves with every change of `status`, and a workload that fails would
never take an edit. Keel reads the object again before the `PUT`, compares this version and sends
the `resourceVersion` it has just read. A change of any other field made meanwhile is a conflict and
is not overwritten. After a `409` the object is read and compared once more, and the `PUT` is
repeated once if the version is the same. A line the person removed is removed; a server-side apply
of the whole object would leave it with its other owner. The step with the difference names who else
writes a field that changes, from `managedFields`: an autoscaler that sets the number of pods will
set it again. The four fields the version leaves out are neither shown nor taken from the text.

An edit that adds one of the dangers a new object is asked about (below) also needs `agreed`: the
check of a workload names them in `risks`, and the write without the consent is refused with
`kube.workload.error.yaml_unagreed`. What the workload had before the edit is not asked about again.
A folder of the node is, when it is another one, when a container mounts it anew or another part of
it, and when a mount becomes writable. The audit holds the consent and the codes.

`kube.object.yaml*` does the same by the address of an object, with the same answers: a ConfigMap, a
Service and an Ingress are edited, other kinds are only read, and a Secret has no address. The type,
the namespace, the name and the `uid` of the text have to be those of the address, so a `List` or
another object is turned away. What the cluster gave a Service (`clusterIP`, `clusterIPs`,
`nodePort`) and the text no longer holds comes back the way the API server brings it back, and what
a dry run gives out anew is not shown as a change.

`kube.object.delete` takes up to 50 rows of a list: Pods, ConfigMaps, Services and Ingresses, whose
lists and pages have the action. A row without an address or a usable `uid` cannot be chosen. Each
object is read, its `uid` is compared, and the `DELETE` carries that `uid`, so an object made anew
under the same name stays. Every object has an answer of its own: `deleted`, `gone`, `replaced`,
`managed` (nobody agreed), `refused` (by the cluster), `unsent` or `lost`; `lost` means that what
became of the object is not known and it may be deleted. After a `409` the object is read once more,
because the words of the API server are no contract: another `uid` is `replaced`, no object is
`gone`, and the same `uid` is `refused`. So is an object that cannot be read, because the cluster
did answer and deleted nothing. A row of the wrong kind, a missing right or a silent cluster refuses
the whole call before the first `DELETE`. `kube.object.delete.preview` fills the confirmation. It
asks the cluster once about `delete` for each kind and namespace among the rows, after a refusal
about each of their objects by name, and refuses with the words of the page when the account has no
right to one of them. Two calls of `kube.object.*` never write one object at once. The audit holds
the address, the action and the paths of the changed fields, never the text or a value. When the
cluster refuses an action, the person reads its words, and the audit holds only the code of the
answer.

**New objects are created from YAML.** The button stands above the lists of what a person writes: the
kinds `work` and `full` may change, Secrets among them, the custom kinds and all workloads. Nodes,
pods, replica sets, events, endpoints, leases, resource slices, webhook configurations and the
objects of Flux and KEDA have none, and nobody without the permission `kube.object.create` sees it.
Two functions open and check the text and a third creates, all with that permission:

| Function | Does |
|----------|------|
| `kube.object.create.start` | gives a sample of the kind, the namespace when exactly one is chosen, the limits, and the reason when Keel does not create such objects here |
| `kube.object.create.check` | reads the text and sends every object as a `POST` with `dryRun=All` |
| `kube.object.create` | does that check again itself, and writes only when every object passed it |

A text holds up to 50 objects and 512 KiB, with `---` between them. A `List` is refused. The chosen
namespace is for the objects that name none. Namespaces are created first, the others in the order of
the text, one after another. What the cluster writes itself (`status`, `uid`, `resourceVersion`,
`ownerReferences` and the like) is taken out and named in `leftOut`. An object without a
`metadata.name` is refused.

The answer says of each object what became of it:

| `outcome` | Means |
|-----------|-------|
| `ready` | the cluster took the dry run |
| `later` | it cannot be tried yet: its namespace is in the same text, or a webhook takes no dry run |
| `exists` | the cluster has such an object, and it is left as it is; the answer leads to it |
| `refused` | the cluster or the text itself speaks against it, with the path of the field |
| `closed` | Keel does not create it here, and the cluster is not asked about it |
| `unchecked` | the cluster did not answer about it within the 60 seconds the whole text has, or answered 429 or 5xx, and then its words are shown, except about a Secret |
| `created` | it is written |
| `unsent` | an object before it was not created, or the 60 seconds ran out, so this one was not sent |
| `lost` | it was sent and the answer never came: it may be there |

One object that does not pass keeps all of them from being created. A cluster that answered about none
of them fails the whole call with `kube.object.create.error.silent`. A refusal in the middle stops the
rest, and what is created stays. What was sent is finished and told to the audit even when the person
leaves.

`Gate::creates` decides what is closed, before the cluster is asked: `view` creates nothing, `work`
creates the kinds it may change, `full` the others and the custom kinds. Objects of the whole cluster
need `full` in the whole cluster. A Secret needs `full` and the switch of section 3, and
`secrets_off` says that the switch is missing. The namespace `keel-access` and everything in it and a
kind without an address in Keel, a `Secret` of another group too, are closed at any level. The access
of the cluster is read again before each write, and a change of it stops the creation.

**A Secret** also needs `kube.secret.read` of the person, because `exists` would otherwise tell the
names of Secrets to someone who may not see them; without it the object is closed with
`create_unseen`. For the same reason `kube.object.changed` about a Secret says the cluster and the
kind and leaves `objects` empty. The lists read their rows again after it; an open page of a Secret
does not.

Its values are held apart from those of other objects. The panel makes one copy of the text, and a
second when the text uses the same anchor name twice; the texts read from it go straight into the
body of the request. All of these are erased when they are no longer needed, and so is the answer of
the cluster, of which only `apiVersion`, `kind`, `metadata.name`, `metadata.namespace` and
`metadata.uid` are read. The name, the namespace, the type, the labels and the mark of the manager
are copied out. An object whose kind looks like a misspelt Secret, such as `Secrets` or `secret`, is
held the same way until the cluster turns out to know that kind. Not erased are the names of the
keys, a number written where a text belongs, the working buffers of the readers of YAML and of JSON,
the parameters of the call in the kernel, and the buffers of HTTP and TLS on the way to the cluster.

The words of the cluster about a Secret never leave the client, since they can repeat a value. Two of
its answers are recognized there and go on as fixed phrases: a webhook that takes no dry run, and a
right the account does not have, which is told like for other objects. Any other `403` is told as a
quota or an admission rule, `404` as a missing namespace and `429` as an overloaded cluster; of the
other refusals and of warnings the person learns that there were some and that the words are not
shown. So Keel looks itself at what people get wrong most often and refuses it with the path before
the cluster is asked: a field other than `apiVersion`, `kind`, `metadata`, `data`, `stringData`,
`type` and `immutable`; a `type` that is not a text and an `immutable` that is not true or false; a
value of `data`, `stringData`, the labels or the annotations that is not a text; and a value of
`data` that is not base64.

Some texts are created only with `agreed`, which the server compares with what it finds in that same
call. It asks for it when a pod or a template of pods anywhere in the text has `privileged`,
`hostPID`, `hostIPC`, `hostNetwork`, `hostProcess`, a `hostPath` or the capabilities `ALL` or
`SYS_ADMIN`; when a PersistentVolume names a folder of a node (`hostPath`, `local`); for a Role, a
ClusterRole and their bindings; for a Secret of the type `kubernetes.io/service-account-token`, which
asks the cluster for a key of a service account that does not expire, or
`bootstrap.kubernetes.io/token`, which in `kube-system` is a key that lets a node join; for every
object of `admissionregistration.k8s.io`, since a webhook is given what is written to the cluster,
Secrets among it, and like a policy can change or refuse it; for an APIService with a `spec.service`
and a CustomResourceDefinition whose `spec.conversion.strategy` is `Webhook`, since both hand the
objects of their kinds to another service; and when the object carries a mark of Flux or Argo CD.
Keel warns and does not forbid: what may run is for the cluster to decide, with Pod Security or a
policy, or else no agent of the nodes could be installed.

This is a guard against a text pasted without reading and not a limit of `work`. Whoever may create a
Deployment can give its pods any Secret and any service account of the namespace, also when the switch
of Secrets is off, and with `privileged` or `hostPath` the whole node, unless the cluster forbids it.
Editing the YAML of a Deployment gives the same.

The audit has a record for each object that came to be created: the cluster, the kind, the namespace,
the name, the address, the `uid`, the codes of the risks, the consent and how it ended. When the text
is not read or an object does not pass the check, it is one record on the cluster with the key of the
first error. The text, its values and the words of the cluster are never in it, and the values are cut
out of the reasons and the warnings the person reads. A check leaves no record.

The actions themselves do not ask about the rights again. When the cluster refuses a request because
the account has no right to it (`cannot <verb> resource`), the answer has the same words,
`kube.object.action.waiting` or `kube.object.action.foreign`; for a workload only
`kube.object.action.waiting`, with an account of Keel. A `403` of a quota or of admission (`denied
the request`) keeps the words of the cluster, even when they speak of a right; about a Secret it does
not.

## 7. Flux and Argo CD

Objects that Flux or Argo CD manage are marked in the lists and on their pages. They are recognised
by:

| Manager | Marks |
|---------|-------|
| Flux | the labels `kustomize.toolkit.fluxcd.io/name` and `helm.toolkit.fluxcd.io/name` (with `/namespace`) |
| Argo CD | the list `status.resources` of its `Application`, else the annotation `argocd.argoproj.io/tracking-id` |

Argo CD before version 3 marks objects with the label `app.kubernetes.io/instance`, which Helm
charts set as well. The label alone therefore says nothing.

One rule answers who manages a workload or any other object, for its page, its YAML, the deletion
and the preview of it (`managers.rs`): the `Application` that lists the object and deploys to this
very cluster, else the marks on the object. `status.resources` names objects of every kind; Secrets
in it are not kept. For a Pod that a controller made the applications are not read, because they
list what is written in Git, and the marks of the Pod decide. A deletion of many objects reads the
applications of a cluster once, with a time limit of their own.

When the key may not read the applications, Keel asks for the list of the kinds the cluster serves,
which needs no right. Where that list has no `applications` of `argoproj.io` there is no Argo CD, and
the marks decide. When the list has them or does not come (a cluster before 1.30 does not give it in
one answer), when the reading failed, or when only the applications of some namespaces may be read,
and the marks name nobody, Keel does not know the manager. The page then names `managed` in `denied`,
or in `unread` when the reading failed, and what the manager would undo is not done.

Such a manager puts its own state back, so a change made in Keel is undone at its next check.
Editing a managed object takes **a separate confirmation** that says so, and the screen offers the
changed lines to copy into Git. Keel does not write to Git.

A workload with `keel.sh/*` annotations is marked as one whose image another program updates. Those
annotations are not ours, and nothing Keel creates in a cluster uses the `keel.sh/` prefix.

The page of a managed object shows the path in Git, the address of the source and the time of the
check. Keel reads them from the `Kustomization` or `HelmRelease` of Flux and its source, and from
the `Application` of Argo CD. None of them is asked for in a namespace that is not read: the name
comes from the labels of the workload, the address and the version stay empty, and the page says
why. The `view` and `work` roles contain the rights for this reading. Where the CRD or the right is
missing, the block holds no rows of the source. On the page of a workload the block also says that the
manager undoes changes made in Keel, and no banner above the tabs repeats it; the page of another
object says so in a banner on its overview.

## 8. Helm

Helm releases are read only. Helm keeps them in Secrets labelled `owner=helm`, so with the switch of
section 3 off the list of releases of the chosen cluster is empty and says why in place of the
table. While no cluster is chosen, the table stays and a line names the closed cluster.
Installing, upgrading and removing a release need another program beside the panel and are not done.

The poll lists those Secrets by their metadata alone: name, revision and state are labels. The chart
is not among them, so the poll reads the Secret of the newest revision once and keeps the name, the
version and the app version of its chart. The rest of the release, its values and manifest above all,
is skipped while it is being unpacked: it is not stored, not logged and not repeated in errors.
Whoever can write a Secret in the cluster writes this text, so at most 1 MiB is unpacked and at most
32 MB come out of it, counted on the way, one release at a time in the whole installation. A poll
reads at most 20 charts of a cluster, four at once, and leaves the rest to the next one. A release
whose chart could not be read is listed without it and is tried again after ten minutes. No Secret is
opened in a namespace that is not read, even when the list of the whole cluster names it.

The poll also reads the `HelmRelease` objects of Flux, within 10 seconds of its own, and marks the
releases they manage (`managed_by`). They are read wherever the account may look, a namespace that is
not chosen included: otherwise the advice to change the version in Git would be lost. The name and the
namespace of such an object are shown nowhere, and the releases themselves are listed only where Keel
reads. One that deploys to another cluster (`spec.kubeConfig`) is left out. When they cannot be read,
the former mark stays. It also stays when the account sees only some namespaces of the cluster: the
`HelmRelease` may stand in another one, so its absence proves nothing. A cluster whose stored kinds
hold no `HelmRelease` is not asked for them.

The column `New version` has a yellow dot beside a newer version and a green one beside the newest.
The line under the list counts the releases with a newer version among all its rows, loaded or not,
as far as the search and the filters go, and says what a dash means. Both need `kube.chart.read` and
a token that reaches `kube.chart.list`; without them the column is empty and the line is not there.

### Chart repositories

Keel keeps a list of chart repositories for the whole installation: at most 20, each with a name, an
address and, if the repository is closed, a login. A repository of the kind `index` is an
`index.yaml` over https; one of the kind `oci` is a single chart in a registry. The kind does not
change afterwards. The password is sealed like the other secrets of the panel, never returned and
not written to the audit. A change of the host or the port asks for it
again, and a change of the address, the login or the password forgets the ETag. A change of the
address deletes the charts read from the former one in the same transaction.

The address of an index is `https://`, without a login, a query or a fragment. A path that starts
with `//` and a host named `http` or `https` are refused: that is a scheme typed twice, and a login
may follow it. The address of a chart in a registry is `oci://`, the host and the path of the chart,
without a login, a tag or a digest: a registry has no list of its charts that every registry gives.
A login typed into it is refused with a word about the fields it belongs to, and the audit keeps the
address without it. Loopback, link-local and metadata addresses are closed, private networks are
open. This is judged when the repository is saved and again on every download, by the addresses the
name leads to at that moment, and the connection goes only to the addresses that were judged. A
repository that does not answer when it is saved is saved, and its state says why it was not read.

A download follows at most three redirects. Each step is judged like the address itself, and its name
is looked up and bound anew. A redirect leads only to `https://` without a login or a fragment, and
never from a public address to a private one. The login goes to the host and the port of the
repository alone: after the first step to another place it is not sent again, not even when a later
step leads back.

Every hour the repositories whose turn has come are put into a queue, `queued_at`. The turn is
counted from the last attempt, `tried_at`: 6 hours after a success, and 1, 2, 4 and then every 6
hours after failures in a row, `failures`. Adding a repository, changing its address or login and
`kube.chart.repository.refresh` put it there at once, whatever the pause. One worker reads the queue,
one repository at a time in the whole installation: processes on one database share an advisory lock.

A download takes at most 60 seconds and 64 MB, and at most 64 MB come out of a compressed index. An
index that starts with `{` is read as JSON, any other as YAML, both as a stream and within the same
limits: 32 levels, and 256 KB for one value. A longer value is dropped and its chart stays. An index
with more levels, or with a value or a list in brackets the parser would have to hold whole, is
refused, each with a reason of its own. Of an index Keel keeps 2000 charts and the newest 1000
versions of each, 100,000 versions in all, and says when something was left out; `versions_cut` says
it of one chart.

Of a chart in a registry Keel reads three things over https: the tags, the manifest of the newest
version and the config that manifest names, which holds the `Chart.yaml`. A tag is a version when it
is one by SemVer, with `_` read as the `+` a tag may not hold; the other tags are passed over. The
manifest must name a Helm config, and the config must have the digest named, or it is not a chart.
The facts of the chart are those of its newest version. The older versions have no app version and no
version has a date, since each would take requests of its own. A registry gives its tags by pages:
the way to the next page is taken from its `Link` as a query alone and asked of the same path, so a
registry cannot lead Keel elsewhere. More than 10,000 tags, 100 pages or 4 MB of them is an error,
not a part of the list, for tags come in no order and the newest could be missing. A manifest and a
config are at most 1 MB each. The tags take at most 30 seconds, the manifest and the config 30 more.

A registry names the address that gives out tokens. Keel asks there only when it is the host of the
registry itself or one of the few known pairs, like `docker.io` and `auth.docker.io`; any other
address is not asked at all, and the repository says so. The address is judged like every other, and
a public registry cannot name a private one. The token covers reading of this one chart and is thrown
away after it. The tags, the manifest and the config may each lie behind a redirect: `registry.k8s.io`
sends the first two to another host. They are fetched by the rules of a download, without the login and
the token on another host. A host behind a redirect that asks for a login is not asked for a token, and
the repository says so. The next page of the tags is still asked of the registry itself.

The new charts replace the former ones in one transaction. An error writes a code into `error` and
leaves the former charts, which the lists then say. When what was read cannot be saved, the
repository gets the code `unsaved` and leaves the queue like after any other failure, and the worker
goes on to the next one. What was read for a repository that has meanwhile been deleted, or whose
address, login or ETag has changed, is thrown away. A process that stops in the middle leaves the
repository in the queue, and the next start reads it.

A list of charts without a chart says which case it is: no repository, with the button to add one; not
read yet; not read, with the reason; or read and empty. The way to the form of the repository stands
beside the reason only for whoever has `kube.chart.manage` and a token that reaches the form.

The text of an index is foreign: names, descriptions and versions are cleaned and cut, a home page is
kept only if it is https, and none of it reaches an error or the log.

A release is matched by the name of its chart, since Helm does not store where a chart came from.
Only repositories that hold the installed version count. When they name different newest versions, or
none holds the installed one, nothing is said. A preview is offered only over a preview. The two
modules see each other through the traits `Releases` and `Charts` of `kube-clusters`: either works
without the other, and neither shows what its reader has no right to.

The page of a chart, `kube.chart.get`, answers from the database alone: the facts of the newest
version, every version kept, the repository, and for the cluster given the releases of this chart
with the state of each. Without a cluster, or for a reader or a token that may not see releases,
`cluster` is null and no release is named. The rows of a cluster are taken only as far as its account
may read Secrets now and Keel is set to read, not as far as the last poll did, and the list of charts
counts them the same way. When not one release of the chart is known and
the releases of the cluster are closed, denied or not read, `refusal` says so in place of "not
installed"; releases that are known are shown even while the cluster is silent. `unread` counts the
releases Keel sees whose chart it has not read: while there are any, the page says how many and does
not call the chart absent. `everywhere` is false when Keel reads only some namespaces, by its rights or
by the choice, and then the page speaks of those namespaces and not of the cluster. Until the first
poll of the releases that got an answer nobody knows whether a chart is installed, so the page says
that the releases were not read. Releases of one name are told apart as `namespace/name`.

The charts and their repositories do not depend on the choice of namespaces in the menu, and what is
said of the releases does: the column Installed, the line under the list and the page of a chart
count only the releases of the chosen namespaces. Without a choice the releases of `kube-*` count as
well, for otherwise a chart installed there would be called absent. The line names the number of the
chosen namespaces it could read, or says why it could read none of them, and the page says the same
in `namespaces` and `refusal`. The page takes the choice in `namespaces`, by the rules of
`scope.namespaces`.

The line under the list of charts counts the installed charts, one in several repositories once. It
also names the clusters whose Secrets are closed or not read, in the words of the list of releases, and
the number of releases whose chart is not read, so that a dash is not taken for an answer.

The page also gives a `helm upgrade --install` command, for Keel installs nothing itself. The chart,
the address and the version in it are foreign text, so whatever is more than letters, digits and a
few safe signs is put in single quotes, and a chart whose name does not start with a letter or a
digit is left out: it would be read as an option. A chart of an index is named with `--repo`, a chart
in a registry by its `oci://` address alone. The release and the namespace take the name of the
chart, made to fit Kubernetes. The login of the repository is not in the command. For a repository
with a login the page says under the command to log in first: with `helm registry login` for a
registry, with `helm repo add` for an index, for `helm upgrade` takes a password only as an argument,
which stays in the history of the shell.

`kube.chart.flux` tells the form of a new repository what the Flux of a cluster reads: its
`HelmRepository` and `OCIRepository` objects with the kind, the name, the namespace and the address, and
whether Keel already has that address or, for a registry, a chart below it. Choosing one only fills
in the form. The login and the query are cut out of the address, and the name of the Secret beside
it is not even read. Keel never goes to such an address by itself: otherwise whoever may write
objects in a cluster could send the panel anywhere. An object whose address is neither a site nor a
registry, or is longer than 2048 signs, is passed over, and so is one in a namespace that is not
read. The first 500 of the rest by name are shown, with `total` beside them; at most 5000 of a kind are
read, and `more` says that there are others. It takes
`kube.chart.manage` and `kube.object.read`, and a token that reaches `kube.flux_source.list`. When
one of the two kinds cannot be read, the objects of the other are shown; when nothing is known,
`refusal` says why. The objects come through the trait `HelmSources` of `kube-clusters`.

## 9. Several clusters

All clusters are in one list, and one that does not answer does not hinder the others. A cluster is
`new`, `connected`, `silent`, `refused` or `error`.

## 10. Modules, tables, functions, permissions

| Crate | Module | Functions | `requires` |
|-------|--------|-----------|------------|
| `kube-clusters` | `kube` | `kube.cluster.*`, `kube.workload.*`, `kube.pod.*`, `kube.namespace.*`, `kube.object.*`, `kube.secret.*`, `kube.flux.*`, `kube.autoscaling.*` and `kube.<kind>.list` of every section | `cron` |
| `kube-releases` | `kube_release` | `kube.release.*` | `kube`, `cron` |
| `kube-chart-store` | `kube_chart` | `kube.chart.*` | `kube`, `cron` |

`kube-client` and `kube-charts`, the reader of an index and of the tags of a chart, are libraries without a module. Rows of a cluster go with it (`ON DELETE CASCADE`).

| Table | Columns that matter |
|-------|---------------------|
| `kube_cluster` | unique `name`, `server` (`https://…`), `authority` (PEM), `credential_sealed` (never returned), `access` (`view`, `work`, `full`), `namespaces` (null: all), `secrets` and `terminal` (the switches of section 3, off by default), `reads` (`mode` `only` or `except` and `namespaces`, null: all), `namespaces_total` and `namespaces_read` (how many there are and how many of them are read, null: not known), `state`, `error`, `version`, `nodes`, `nodes_ready`, CPU and memory totals and use, `problems`, `kinds` (ids of the catalog the cluster serves, null: not known), `workloads_read` (where the last poll read all five kinds of workloads: `true` for everywhere, or namespaces, null: nowhere; cleared together with `kinds`), `seen_at` |
| `kube_cluster_load` | `cluster_id`, `at` (the start of five minutes; unique together), `cpu`, `memory` (0 to 1, null: not known), `cpu_samples`, `memory_samples` |
| `kube_workload` | `cluster_id`, `namespace`, `kind`, `name` (unique together), `uid`, `ready`, `wanted`, `status`, `image`, `images`, `manager` (`flux`, `argo`), `manager_name`, `image_updater`, `system` (namespaces such as `kube-*`), `changed_at`, `seen_at` |
| `kube_release` | `cluster_id`, `namespace`, `name` (unique together), `chart`, `chart_version`, `app_version`, `revision`, `status`, `managed_by` (`flux`, null: nobody known), `changed_at`, `seen_at` |
| `kube_chart_repository` | unique `name` and `url`, `kind` (`index`, `oci`), `login`, `password_sealed` (never returned), `etag`, `state` (`new`, `ready`, `error`), `error` (a code), `charts`, `is_cut`, `queued_at` (null: not in the queue), `read_at` (the last success), `tried_at` (the last attempt), `failures` (in a row) |
| `kube_chart` | `repository_id`, `name` (unique together), the newest `version`, `app_version`, `description`, `home`, `kube_version`, `deprecated`, `versions` (`version`, `appVersion`, `createdAt`, the newest first), `versions_cut` (older versions were left out), `changed_at` |

The read functions are `kube.cluster.list`, `kube.cluster.options`, `kube.cluster.overview`,
`kube.cluster.load`, `kube.workload.list`, `kube.release.list`, `kube.chart.list`, `kube.chart.get`,
`kube.chart.flux` and `kube.chart.repository.list`. Lists can be searched, sorted and
filtered by cluster, namespace, type, state and manager; system namespaces are left out by default,
of the releases only when a cluster is chosen, and the lists of workloads and releases say how many
rows are hidden so. They take `scope.namespaces` with `scope.cluster`. The lists of the sections and
`kube.namespace.options` read one cluster, the one in `scope.cluster`: a call without it is refused,
and an id that names no cluster gives nothing. `kube.namespace.options` gives up to 1000 names, each
with a hint of how many pods it has and a tag on `kube-*`, and `total`, the hint from the snapshot
of the Pods section; that is waited for two seconds at most, and the names then come without hints.
`kube.custom.list` takes `scope.kind` as well (section 5).
With `scope.all`, which takes `kube.cluster.manage`, it also names what is not read, without a hint,
but never what the account may not look into: only what can be saved is offered. The sections of
this sort are one table, `SECTIONS` in `kinds.rs`: a kind takes a line in `catalog.rs`, a line there
and its words. `kube.deployment.list`, `kube.stateful_set.list`, `kube.daemon_set.list`,
`kube.job.list` and `kube.cron_job.list` need `scope.cluster` as well, but their rows are the stored
workloads of one kind (`STORED` in `workloads.rs`): they open `kube.workload.get` and have those
actions of the workload list the kind takes. Secrets stand apart from the table: they have functions
of their own.

Permissions, all of level `admin`: `kube.cluster.read` and `.manage`, `kube.workload.read`,
`.operate`, `.edit` and `.logs`, `kube.object.read`, `.edit`, `.create` and `.delete`,
`kube.pod.terminal`, `kube.secret.read` and `.reveal`, `kube.release.read`, `kube.chart.read` and
`.manage`.

Three components can be turned off. `kube.cluster` closes everything of this product that names a
cluster: its lists, the pages, the YAML, the logs and the actions on objects of any kind.
`kube.release` closes the releases, `kube.chart` closes the charts and their repositories and stops
reading them, and both are off whenever the first one is.

Reading the YAML of a workload takes `kube.workload.edit`, not `.read`: the text holds the values of
`env`, which the workload page does not show. `kube.object.yaml` takes `kube.object.edit` for the
same reason.

Kubernetes is an area of the menu
([05-modules.md](05-modules.md)). On top of it stands the choice of the cluster, with the links to all
clusters, to editing the chosen one and to connecting one, and the choice of the namespaces to show
out of `kube.namespace.options`; the list of clusters has no entry of its own. The entries are Overview, Nodes, Namespaces, Events
and the branches of the table below. Each entry takes the chosen
cluster as `cluster`. A list keeps to it, and with an id that names no cluster it is empty, not an error.

A choice says how its cluster is, from what the panel has stored: green with the number of nodes,
yellow with the number of problems or when the cluster does not answer, red when it refuses or
fails, grey while it is new. Without the right to read Secrets its menu has no Releases.

| Branch | Entries |
|--------|---------|
| Workloads | All workloads, Pods, Deployments, Daemon Sets, Stateful Sets, Replica Sets, Replication Controllers, Jobs, Cron Jobs |
| Config | Config Maps, Secrets, Resource Quotas, Limit Ranges, Horizontal Pod Autoscalers, Vertical Pod Autoscalers, Pod Disruption Budgets, Priority Classes, Runtime Classes, Leases, Mutating Webhooks, Validating Webhooks, Admission Policies |
| Autoscaling | Overview, Pending Pods, Scaled Objects, Scaled Jobs, Trigger Authentications |
| Network | Services, Endpoint Slices, Endpoints, Ingresses, Ingress Classes, Network Policies |
| Gateway API | Gateway Classes, Gateways, HTTP Routes, gRPC Routes, TLS Routes, TCP Routes, UDP Routes, Listener Sets, Backend TLS Policies, Reference Grants |
| Storage | Persistent Volume Claims, Persistent Volumes, Storage Classes |
| Device Resources | Resource Claims, Resource Claim Templates, Device Classes, Resource Slices |
| Helm | Releases, Charts, Repositories |
| Flux | Overview, Kustomizations, Helm Releases, Sources, Image Automation, Notifications |
| Access | Service Accounts, Roles, Cluster Roles, Role Bindings, Cluster Role Bindings |
| Custom | Definitions, and under it the custom kinds of the chosen cluster by group |

The kinds of the last branch are not declared: it grows from `kube.custom.options`
([05-modules.md](05-modules.md)). Each is a choice with the name `<plural>.<group>` as its value,
the group beside it and the kind in words as its label (`BGPPeer` is BGP Peer), and opens
`kube.custom.list` with that name as `kind`. A kind that has a section of Keel names the list of it
in `to` and opens that one with the same `kind`, so a kind with rules of its own is not read by the
common list. They are taken from the snapshot of `kube.definition.list`, so the menu and the list
cost the cluster one reading, and are ordered by group and then by label. Only what one of these
lists shows is offered: a Secret, a name that is not valid and the kinds of the groups of Kubernetes
are left out. Without a cluster there are none. A refusal is the error of `kube.namespace.options`;
when the cluster cannot be reached or does not answer in time, the last answer it gave to the same
connection and rights is offered, for a day at most and not after a restart. A cluster that answers
and does not accept the key, or answers with an error, is told as `kube.definition.list` tells it.

What a cluster does not serve is not in its menu either: an entry is left out when the cluster has
none of its kinds, and a branch when all its entries are. The poll asks which kinds of the catalog
the cluster serves at its first turn after the cluster is connected or its connection or rights
change, and then every ten minutes, within 10 seconds of its own, so a slow answer does not fail the
poll. The answer is stored in `kinds` with the rest of the poll under the same check that the
connection is still the one that was asked, and a new set is announced as `kube.cluster.polled`. As
long as the kinds are not known, nothing is left out: before the first answer, and after a new
address or key, which clears `kinds`. An error, a cluster that does not name its kinds in one answer
and an answer without Pods change nothing that is stored, and a kind of a group the cluster marks as
stale counts as served.

| List | Columns, in order |
|------|-------------------|
| Clusters | Name, State, Address, Version, Nodes, CPU, Memory |
| Workloads | Name, Ready, Cluster, Namespace, Type, Image, Managed by, Changed |
| Releases | Name, State, Cluster, Namespace, Chart, Version, Revision, Changed |
| Deployments | those of Workloads without Cluster and Type |
| Nodes | Name, State, Roles, Version, Address, CPU, Memory, Pods, Created |
| Namespaces | Name, State, Workloads, Created |
| Events | Type, Reason, Object, Namespace, Message, Times, Last seen |
| Pods | Name, State, Namespace, Belongs to, Node, Restarts, CPU, Memory, Created |
| Pending Pods | Name, State, Namespace, Reason, Message, CPU, Memory, Belongs to, Created |
| Services | Name, Namespace, Type, Address, Ports, Leads to, Created |
| Config Maps | Name, Namespace, Keys, Created |
| Secrets | Name, Namespace, Type, Keys, Created |
| Ingresses | Name, Namespace, Class, Hosts, Address, Ports, Created |
| Stateful Sets, Daemon Sets, Jobs, Cron Jobs | those of Deployments |
| Replica Sets | Name, Namespace, Desired, Ready, Created |
| Replication Controllers | Name, Namespace, Desired, Ready, Created |
| Resource Quotas | Name, Namespace, Requests, Limits, Created |
| Horizontal Pod Autoscalers | Name, Namespace, Target, Metrics, Min, Max, Pods, Created |
| Vertical Pod Autoscalers | Name, Namespace, Mode, CPU, Memory, Recommendation, Created |
| Pod Disruption Budgets | Name, Namespace, Min available, Max unavailable, Allowed disruptions, Created |
| Priority Classes | Name, Value, Default, Created |
| Runtime Classes | Name, Handler, Created |
| Leases | Name, Namespace, Holder, Created |
| Mutating Webhooks | Name, Webhooks, Created |
| Validating Webhooks | Name, Webhooks, Created |
| Admission Policies | Name, Kind, Parameter kind, Policy, Created |
| Scaled Objects | Name, Namespace, Target, Min, Max, Ready, Active, Created |
| Scaled Jobs | Name, Namespace, Min, Max, Ready, Active, Created |
| Trigger Authentications | Name, Namespace, Kind, Created |
| Endpoint Slices | Name, Namespace, Address type, Ports, Endpoints, Created |
| Endpoints | Name, Namespace, Endpoints, Created |
| Ingress Classes | Name, Controller, Created |
| Network Policies | Name, Namespace, Pod selector, Created |
| Gateway Classes | Name, Controller, Accepted, Created |
| Gateways | Name, Namespace, Class, Address, Programmed, Created |
| HTTP Routes | Name, Namespace, Hostnames, Created |
| gRPC Routes | Name, Namespace, Hostnames, Created |
| Persistent Volume Claims | Name, Status, Namespace, Volume, Capacity, Access modes, Class, Created |
| Persistent Volumes | Name, Status, Capacity, Access modes, Reclaim policy, Claim, Class, Created |
| Storage Classes | Name, Provisioner, Reclaim policy, Binding mode, Can grow, Created |
| Resource Claims | Name, Namespace, State, Created |
| Resource Slices | Name, Node, Driver, Pool, Created |
| Kustomizations | Name, Namespace, Ready, Status, Created |
| Helm Releases | Name, Namespace, Ready, Status, Created |
| Sources | Name, Namespace, Kind, Address, Ready, Status, Created |
| Image Automation | Name, Namespace, Kind, Ready, Status, Created |
| Notifications | Name, Namespace, Kind, Ready, Created |
| Role Bindings | Name, Namespace, Role, Created |
| Cluster Role Bindings | Name, Role, Created |
| Definitions | Name, API group, Stored version, Scope, Created |
| the objects of a definition | Name, Namespace, the columns of the definition, Created |
| the others | Name, Namespace where the kind has one, Created |

## 11. What is not done, and why

| Not done | Why |
|----------|-----|
| creating clusters | a later step, on KeelVM machines: it needs a private network, a stable address, copies of etcd and an upgrade node by node. Making a cluster is easy, answering for its recovery is hard |
| installing Helm releases | needs another program beside the panel |
| every chart of a registry in one repository | registries give no common list of what they hold; each chart is added by its own address |
| a program inside the cluster that connects out, for clusters behind NAT | later; a VPN or a Keel next to the cluster for now |
| namespaces for customers, with an account of their own | later; the first release is for `admin` |
| an agent or `kubectl` on a server | the panel speaks to the API itself |

## 12. What is proven against a real cluster

CI runs the client against throwaway clusters of version 1.31 and of the latest one, with the
account manifest of all three levels applied and the token taken from it: viewing sees every kind of
the catalog except Secrets and cannot change anything, working edits a Config Map in its namespaces
and does not see Secrets, the kinds of the catalog are the ones the cluster serves, a manifest
applied over an earlier one gives its rights, a custom kind is read once it is listed, a write over a
parallel change is a conflict, a lower level takes the earlier rights away, an object with a Flux
label can be edited, logs are read and a rollback works. The table of every built-in kind
has the columns the sections take from it (`tests/columns.txt`, which a test holds to `SECTIONS`).
The columns of add-ons come from their published definitions and are not proven there.

The functions of Secrets are proven there the whole way, on a cluster connected with the manifest
and the token command the product gives: the list and the page hold no value, a shown value is only
in its answer and in no table, event or log, a value that is not text or is over 256 KiB is not
given, a deleted or replaced Secret and one of `keel-access` are refused, and with the switch off no
connection to the cluster is opened although the account may still read.

The terminal of a pod is proven there the whole way too, on a cluster connected with the switch of
the terminal on: a command runs and answers, `auto` falls to `sh` where the image has no bash, a new
size of the window reaches the shell, the code of the end and a missing shell are named, and once
the manifest without the terminal is applied the opening says that the right is gone. What was typed
is in no table and in no log.

The creation from YAML is proven there with the levels `work` and `full`: the sample of every kind of
`work` that the cluster serves passes the check, several objects of one text are created, opened and
left alone when the text is sent again, a mistyped field keeps the whole text from being created, a
warning of Pod Security reaches the person and a privileged pod waits for the consent, a quota stops a
text in the middle, and a namespace, an object in it and a custom object come from one text. The
values of the text are in no table and in no log. A Secret is refused at `work` and with the switch
off, and at `full` with it on the sample and one with `data` come to the cluster with their values.
