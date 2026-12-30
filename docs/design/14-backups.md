# 14. Snapshots and backups

How a machine is kept and brought back: the milestone of snapshots and backups. What the agent of a
node may do is in [06-host.md](06-host.md); this document is about the copies themselves, those of
the machines and those of the panel.

## Sets of files

To install a machine anew, to go back to a snapshot and to restore a copy is the same work: several files of a
machine give way to several others at once. The disks may lie in different storages, and no rename covers two
volumes. So the files lie in a folder of their own, a **set**, and the record of the machine, one file of the
node, names the set the machine runs with:

```
<storage>/machines/<machine>/set.json   the set the machine runs with
<storage>/machines/<machine>/<set>/     <disk>.qcow2, nvram.fd, seed.iso
```

Whoever replaces the record switches every file of the machine in one step. A power cut leaves the old record
or the new one, and with it one whole set, never a disk of the one beside a disk of the other.

| Field of the record | Holds |
|---------------------|-------|
| `set` | the set the machine runs with. The first one has the number of the machine |
| `making` | a set that is being made and is not in use yet |
| `retired` | sets that were in use and have not left the storage yet, 8 at most |

`vm.machine.put` writes a new record each time and carries the three over from the one before, as it does with
the exact type of the machine. Without that a new epoch would bring a machine back to its first disks. A
quarantine keeps them too. A machine that was forgotten and comes back under a newer epoch begins with its
first set again. A record that names one set twice, as the one in use and as a retired one, is damaged like one
that is cut short, and the agent does not write it either: whatever removes retired sets may trust the record.

**One place knows where a file is.** `MachineFolder` in `vm-agent` joins the storage, the machine, the set and
the name of the file, for the paths in the description libvirt gets and for every file the agent opens itself.
It takes the set as a `FileSet`, which nothing but a record gives out, so no operation can name a file of a set
that no record names, or fall back to a set of its own choice. `nvram.fd` and `seed.iso` lie beside the first
disk, so a machine with disks in two storages has a folder of the same set in both, and these two files in one of
them.

Both levels, `machines/<machine>/` and the set in it, have mode 0711: QEMU runs as another user and has to pass
them, and nobody but root lists or writes them. The first disk makes them, each synced into the one above before
the disk is renamed into the set. They are opened one from the other, and a link in the place of a set is
`host.error.io` as anywhere in a storage. AppArmor needs nothing for it: libvirt writes the paths of the
description into the profile of the machine, whatever folder they name.

A start, a growth and the trash of one disk look into the set of the record. What takes the machine away looks
at the disks themselves, those of every folder that has the name of a set, whether a record names it or not:

- `vm.disk.trash` of a whole machine moves `machines/<machine>/` to the trash, every set at once. Before
  anything is touched it takes the lock of each disk of each set in each storage, and one that a process has
  open is `host.error.busy`. Then the seed of every set is removed, since secrets do not lie in the trash, and
  the folder is renamed, one storage after the other. What no record explains goes along, a set nobody names and
  a file of somebody else alike: the call is about all there is of the machine, and it is gone a day later.
  A storage that fails does not hold back the ones after it, and a repeat goes on with the storages that still
  have the folder. A folder with nothing but `set.json` in it is removed on the spot.
- A `put` between a call that was cut short and its repeat makes the folder anew in a storage that was done, and
  the trash has one under the number of the call already. What lies in the new one joins it there name by name.
  When a name is there twice, nothing of this storage is moved and the answer is `host.error.exists`: a call
  under a new number takes the rest.
- `vm.machine.forget` refuses with `host.error.exists` while any set has a disk.
- Both refuse with `host.error.exists` while `snapshots/` in the folder of the machine has something in it.

A disk that goes to the trash alone leaves its set where it is. `forget` removes the folders of the sets its
record names, what is made of the one in `making`, `set.json` and the folder of the machine. A folder that
holds what the node did not put there stays, `set.json` with it, and the journal of the agent has a line about
it. `vm.disk.usage` asks no record and counts all that lies in the folder of a machine.

**A record that was lost.** Each storage of a machine says in `set.json` which set the machine runs with:
`version`, which is 1, `machine` and `set`. The first `vm.machine.put` writes it into the storages of the disks
after the record, and `vm.disk.create` before the disk, so a storage has no disk without it. While there is a
record, the record decides, and `set.json` is only brought up to it, from a retired set to the one in use. It is
written after the record, so one that names any other set is newer than the record, which somebody brought back
from an old copy. The set in `making` is such a set too: no storage names it before the switch. Then the file is left as
it is, and `vm.machine.put` and `vm.disk.create` answer `vm.machine.error.files` before they change the record or
make a disk. `put` looks into the storages of the disks, those of the record and those of the new description,
and passes over one that does not open.

A `put` for a machine without a record looks at these files. No storage has anything of the machine: it begins
with its first set. Every storage that has something names the same set, and the disks of that set are those of
the description, each in its storage, under its id and of its size: the new record takes this set, and what
else lies there stays. In any other case the answer is `vm.machine.error.files`, no record is written, and not
a byte in the storages is changed. A person has to look then: a guess would start the machine with old disks or
make empty ones beside those of the client.

So it is after a `forget` that left a folder behind: a new `put` of this machine is refused until an administrator
has looked through `<storage>/machines/<machine>/` in each storage, taken out what is worth keeping and removed the
folder itself. `set.json` alone in it is enough for the refusal.

**A set beside the one in use.** Three calls give a machine other files, each under the lock of the machine and
[done once](06-host.md#what-the-node-remembers) under its number:

| Call | What it does |
|------|--------------|
| `vm.set.make` | prepares a set in `work/<set>/` of each storage it needs, disks and variables and seed, while the machine keeps the one it has |
| `vm.set.switch` | puts the prepared set in the place of the one in use, with a new description, and moves the former one to the trash. Answers with `writtenMib`, what the former one takes there |
| `vm.set.drop` | removes a prepared set, whole or not. One that is not there is a success |

A set has the number of the call that makes it, `set` and `operation` of `vm.set.make` are the same: so a set
is bound to one list of disks as the number is, and never holds a disk of an earlier attempt with other sources.
`making` in the record names it from before its first file until the switch or the drop, and as long as it does:

- `vm.machine.start` of a machine that is off answers `vm.machine.error.set`. The guest would write into disks
  that are about to leave;
- a `make` of another set answers `vm.machine.error.set` too: the first one is switched to or dropped before;
- no retired set leaves by the way.

A switch and a drop look into every storage of the policy, since a set may have come into any of them. So before a
`make` writes `making`, it opens them all, those it puts nothing into too, and each has to agree with the record on
the set in use: one that is not mounted or not prepared is `host.error.io`, one that names a set the record has
never run with is `vm.machine.error.files`, and nothing is written. Otherwise the machine would have a set that is
neither switched to nor dropped, and would not start.

`make` and `switch` need the machine off, `host.error.exists`, and owned, `vm.machine.error.epoch`. A machine
that was given up may still have its unfinished set dropped, as its disks go to the trash.

*Making.* A disk comes from an `image` of its storage, from nothing (`empty`) or from a `draft`: the file
`work/<operation>/<disk>.qcow2` another call left in the same storage, under the number the disk has in the new set. A
draft is renamed and not copied. Nothing in it is trusted: it is one file with one name, not a link, root's alone, no
process has it open, and its header names no other file. Its rights are looked at as they were left, before the agent
sets its own. The number of a set is not that of a draft: when any record of the node names it, in use, retired or in
`making`, the answer is `host.error.args`, or one machine would take the files of another, whose lock it does not
hold. The records are read before anything is written and again when the file is open, and one that cannot be read is
`vm.machine.error.damaged`. Every disk grows to its `sizeMib` by the job that shapes a
[disk](06-host.md#the-storage-and-the-disks), and one that is bigger already is `vm.disk.error.shrink`. `variables`
are `fresh`, and the first start makes them from the template, or those of a `draft`, `nvram.fd` in the storage of the
first disk of the list. The seed lies beside that disk and follows the rules of `vm.seed.write` and the interfaces of
the record. All the disks together have 3 seconds; then the answer is `host.error.busy`, and a repeat goes on after
the last disk that was finished. The disks of a set are shaped one after the other by a job of one name, and
`origin.json` says which of them it works on: a repeat that passes over a finished disk leaves the job of the next one
alone.

| Step | What a power cut before the next one leaves |
|------|---------------------------------------------|
| the retired sets leave for the trash, as below | what is said there |
| `work/<set>/`, mode 0700, in each storage of the list | empty folders the repeat takes, and a drop removes |
| the record is written with `making` | a machine that does not start, and its set in use as it was |
| a disk of a draft gets mode 0640 and is renamed into `work/<set>/`, never over another one, and both directories are synced | the draft or the disk, one file under one name |
| `origin.json` and `disk.qcow2` are written there, and the job runs | a disk that is not finished: the repeat takes it over or begins it anew |
| `disk.qcow2` is synced and renamed to `<disk>.qcow2`, over the smaller one of a draft alone | the disk, of its size |
| `disk.qcow2`, `origin.json` and the job are removed | the disk; the same for the next one |
| `nvram.fd` of a draft is renamed | the disks and the variables |
| the folder of a draft is removed when nothing is left in it | the same |
| `seed.iso` is written beside its name, synced and renamed | a set that is made to the end |

The seed comes last and stands for all the rest: a set without one was not made to the end. A `make` that is
refused for good after the record was written leaves `making`, and a drop ends it.

*Switching.* Everything is looked at before anything is moved: every storage of the policy opens and none names a set
the record has never run with, no process has a disk of the former set or of the new one open, the seed is there, in
whichever storage of the set, the disks of the set are those of the new description, each in its storage and of its
size, and the description passes the policy and the rules of a revision `vm.machine.put` has. A set that is not there,
not finished or not that of the description is `vm.set.error.gone`, and nothing is changed. When the record still
names it in `making`, a drop comes before another `make`.

A start looks for the seed and the variables beside the first disk of the description, and the description may have
its disks in another order than the list of the `make`. Then the switch brings both files into the storage of its
first disk. It does not look into the seed, which was built for the interfaces the record had at the `make`: when the
new description has others, the panel calls `vm.seed.write` after the switch and before the start.

| Step | What a power cut before the next one leaves |
|------|---------------------------------------------|
| `nvram.fd`, then `seed.iso` is written beside the first disk of the description, when another storage of the set has it | the file in both storages, the same in each |
| the one in the other storage is removed | the file beside the first disk; a repeat goes on with the next one |
| `work/<set>/` gets mode 0711 and is renamed to `machines/<machine>/<set>/`, and both directories are synced | the former set in use, the new one in either place, and a machine that does not start |
| the same in the next storage | the same |
| **the record is written:** `set`, the description and its revision are the new ones, `making` is empty, the former set is in `retired` | the new set in use, and the former one whole beside it |
| `set.json` in each storage of the disks names the new set | the same |
| the former set leaves for the trash, as below | what is said there |
| the record is written without it | nothing to do |

The one write of the record is the point of no return. Before it the machine has all of its former files, after it
all of the new ones, and in no storage a file of the other set is in use. What fails after it is `host.error.io` or
`host.error.busy`, never an answer for good, and the repeat finds the set in use and does the rest. The former
set lies in the trash for a day under the number of the switch. When another call has moved it there between a
switch that was cut short and its repeat, it lies under the number of that call, and `writtenMib` is 0.

A switch to the set in use applies no description, whatever its number. When its revision is newer than that of the
record, or the same with another description, the answer is `vm.machine.error.revision` and nothing is changed: a
success would say that the node has what it does not. An older revision is a repeat that comes after a later
`vm.machine.put`: it does the rest and is a success.

*Dropping.* Only the set in `making` is dropped. The set in use and a retired one are `host.error.exists`, another
set than the one in `making` is `vm.machine.error.set`, and files in `work/<set>/` the record does not name are
`host.error.not_found` and stay. While a storage names the set as the one in use, the record is an old copy, and
the answer is `vm.machine.error.files`: the files may be all the client has.

A drop ends the `make` too. Whatever became of it, a repeat under its number is `vm.set.error.gone` from then on, and
one that did not finish no longer counts as an operation the node waits for. An answer for good it had already stays.

| Step | What a power cut before the next one leaves |
|------|---------------------------------------------|
| the job is stopped and forgotten, `disk.qcow2` and `origin.json` are removed | the disks that were finished |
| in `work/<set>/` the seed is removed, then the other files, then the folder | a set no switch takes, still named by the record |
| the same in `machines/<machine>/<set>/`, where a switch that was cut short left it, and the folder of the machine when nothing else is in it | the same |
| the same in the next storage | the same |
| the journal of the operations has the `make` as refused | a machine without the files of the set, which the record still names |
| the record is written without `making` | nothing to do |

`vm.machine.forget` takes the same steps for a set in `making` before it removes the record. The trash of a whole
machine takes what a switch has moved and leaves `work/<set>/` to a drop or to `forget`.

**A retired set leaves.** When `vm.disk.create`, `vm.disk.grow` or `vm.disk.trash` of one disk has done its
work, and before `vm.set.make` begins its own, the agent moves the sets in `retired` to the trash. These calls
hold the lock of the machine, which the hourly `vm.disk.usage` does not. A set goes by a record alone that was
read, is `owned` and has no `making`, and while all of this holds: every storage of the policy opens, every disk of the set in use is there, no
storage names a set the record has never run with, and no process has a disk of the retired set open. All the
storages are looked at before the first one is changed. Otherwise the set stays in each of them, the journal of
the agent says why, and the call is a success all the same. Two calls do not pass over it: `vm.set.switch`
answers with the error and is repeated, and `vm.set.make` is `host.error.busy` while the record has 8 retired sets
and no place for one more.

| Step | What a power cut before the next one leaves |
|------|---------------------------------------------|
| `set.json` of the storage names the set in use | the retired set, named by the record |
| the seed of the retired set is removed | the retired set without its secrets |
| its folder is renamed into `trash/<machine>-<number>/`, and the directories are synced | a storage without the set, and a record that still names it |
| the same in the next storage | the same |
| the record is written without the set | nothing to do |

The number leaves the record last, so a set that is still there is never without a name, and a repeat takes a
storage without the folder for one that is done.

**Nothing goes because nobody names it.** A folder that no record explains may be all that is left of a client.
`vm.host.inventory` gives the `set` and the `making` of each record and lists as `strange` every name in the
folder of a machine that is neither a set of its record nor `set.json`, `snapshots` with something in it too,
16 names at most. A machine without a record, or with a damaged one, has all of its folders there, and one that
libvirt does not know either is listed for them alone. A folder that cannot be read is shown as `.`. The agent
removes any of it only with the whole machine, by `vm.disk.trash`, and the panel does not show it yet.

## Snapshots

Written with its step.

## A pause and who ends it

Written with its step.

## A copy of a machine

Written with its step.

## The stream

Written with its step.

## Targets

Written with its step.

## Passwords and generations

Written with its step.

## The queue

Written with its step.

## Keeping and erasing

Written with its step.

## Restoring a machine

Written with its step.

## A copy of the panel

Written with its step.

## The mark of a restore

Written with its step.

## Two panels

Written with its step.

## Comparing with the nodes

Written with its step.

## A lost node

Written with its step.

## Failures

Written with its step.
