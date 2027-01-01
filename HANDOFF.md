# Handoff

Where the work on Keel stopped and how to continue it on another machine. The state is that of
`keel-v0.8.0-rc.91`: `main` and `dev` are the same commit, its full CI is green, and no pull request
is open.

Keep this file true: change a line of work in the pull request that moves it, and delete what is done.

## Before you start

1. Read [CLAUDE.md](CLAUDE.md), [docs/design/01-overview.md](docs/design/01-overview.md) and
   [docs/development/README.md](docs/development/README.md). The design of each part is in
   [docs/design/](docs/design/), and it wins over this file.
2. Ask the owner for the private notes. They hold what does not belong in a public repository: the
   detailed plan of every line below, the approved mockups, the briefs, the release scripts, the
   branches that were never pushed, and the findings that touch security.
3. One coordinator at a time. Merging into `dev`, publishing words and releasing are not guarded
   against a second one.
4. Builds and tests run in GitHub Actions. A pull request is merged after it was read in full and
   its checks are green.
5. The words of the interface are not in git. They are published in the translation projects named in
   [contracts/i18n.json](contracts/i18n.json), English and Russian, before the checks of the pull
   request run. After new words restart all the jobs of a run, not only the failed ones.

## What the releases carry

A release is built with `--no-default-features --features dns,kube,panel,containers`. These parts are
in `dev` and are checked by CI, but no release has them:

| Feature | What it is | What keeps it out |
|---|---|---|
| `access` | tasks that run by the clock, SSH by keys for site accounts | the screens and the keys in the agent are not written |
| `guard` | the firewall | the invitation of a server has to say that the port for servers is closed, or offer to open it |
| `vm` | virtual machines | the list under KeelVM below |

## Lines of work

The order is a proposal. The first line was agreed to go on without a question. Every other one was
stopped by the owner, so ask which to take up before writing code.

### 1. Shared interface library

Keel is on `@globalart/phoenix-ui` 0.9.1. New common parts of the interface go into the library, not
into `frontend/`.

- First the debts: tools that do not fit the one-row heading move to a second row instead of under an
  arrow; a long detail of a closed tab must not push out its place; the search on a phone hides the
  key hint; only one of two palettes on a page opens; the width rule of the main column moves from
  Keel into the library.
- Then what Keel already has and other products could use, one pull request each, with the same look
  before and after: small cards, counters, the command line with a copy button and sparklines; the
  resizable side panel; the comparison of two texts; the log; the terminal as an entry point of its
  own; the chart of the home page; the card view of a list on a phone.
- The first load of the panel is 2.07 MB and the limit is 2.1 MB.

### 2. Kernel

- `TaskSet::spawn` in `crates/kernel/src/loader/lifecycle.rs` keeps what it should let go.
- Two checks fail now and then without a cause in the change: the panel test
  `a_certificate_without_files_stays_as_it_is_until_its_server_block_can_be_read`, and a race in
  `hack/components-stand/turn-on.sh`.

### 3. Tasks by the clock and SSH (`access`)

Done: a job runs as a hosting account (#295), the store and the clock in the agent (#303, #312), the
tables and functions of the panel (#314), SSH for site accounts prepared on the server (#311).

Next: the screens of the tasks, whose mockups are approved; then the SSH keys in the agent, the keys
and the shell in the panel, the SSH screen, whose mockups are approved too, and the last sign-in.
Ubuntu and LXC were not tried.

### 4. Firewall (`guard`)

Done: the rules with a rollback the kernel does by itself, the agent, the functions, the stand on two
machines and the screen (#269, #272, #275, #281, #286, #305, #309). See
[docs/design/17-guard.md](docs/design/17-guard.md).

Next: the word about the port for servers, then protection from password guessing for SSH, mail and
FTP. Rules for connected servers are only designed.

### 5. Application catalog

Done: the catalog installs, retries, removes and brings back applications on Podman and Docker (#298),
and tells its screens what they need (#304).

Next: the branch `feat/apps-5b-entry` holds the entry from the panel. It was not reviewed and has no
pull request. Move it to `dev`, then write the screens, whose mockups are approved. After that: a new
password for the administrator of an application, backups that include its data.

### 6. Mail

Done: DNS records and their check, signing of outgoing mail, the screen of the key (#267, #270, #274,
#280, #291, #299, #306, #307).

Next: the change of a key with the old record taken down later, whose mockups are approved; then the
spam filter, the auto-reply and webmail.

### 7. Virtual machines (`vm`)

Done: a server is prepared by the installer or by `keel vm setup`; an image is delivered; a machine is
created from the screen, started, powered off, started again after a reboot and deleted; its card
exists (#276 to #332). The stand in CI makes a real machine and signs in to it over SSH.

Next, in this order:

1. Walk the whole way in the browser on a real server: create, sign in over SSH with the shown
   password, delete with the button.
2. Before the first release: check the hold and the suspension of the account again when a machine
   starts; bound a start that hangs; give a server with many machines more than two minutes; count
   the machines being deleted in the limits; delete the machines of a deleted client; say what an
   update from a channel without `vm` does.
3. Disks, network and history on the card, shutdown and restart, reinstall, change of size, console.
4. Snapshots and backups are designed and partly written, never pushed.

The screen "Add a server" waits for the owner's answer on its mockups.

### 8. Connected servers

Done: a server is installed with `install.sh --node` and connected (#244, #254), containers run on it
(#249, #256), and it refuses to leave while it holds something (#262).

Next: remove a container record of a server that left, then the button "Add a server" in the list of
containers.

### 9. Backups

Done: the button that brings all sites back to a rebuilt server (#222 to #253).

Next: a restore that skips a deleted database has to say so in its result; look at a filled list of a
rebuilt server with your own eyes; the smaller findings are in the private notes.

### 10. Installation image

`.github/workflows/iso.yml` builds the image as an artifact of a run. It is not published with the
releases. Next: hand the verified archive to the installer instead of downloading it twice, a signed
index of versions, RAID 1, a bridge. Only on the owner's word.

### 11. Not started

A site or a set of containers from Git, and a copy of a site on a subdomain with the way back.

## Releasing

1. Every change is in `dev` and its CI is green.
2. The version is raised in one commit, `dev` and `main` move to it together, and the tag
   `keel-v<version>` with the notes as its message is set on it. The tag starts the Release workflow,
   which signs the build and publishes it: a candidate goes to the beta channel.
3. Servers are updated one by one, the demo first, with a check of the services and of the DNS answers
   before and after.

The scripts that do this, and the list of servers, are in the private notes. A stable release is cut
only on the owner's word. A candidate with a fix the owner asked for is released without a question.
