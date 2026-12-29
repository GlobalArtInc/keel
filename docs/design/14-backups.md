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
record names, `set.json` and the folder of the machine. A folder that holds what the node did not put there
stays, `set.json` with it, and the journal of the agent has a line about it. `vm.disk.usage` asks no record and
counts all that lies in the folder of a machine.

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

**A retired set leaves.** When `vm.disk.create`, `vm.disk.grow` or `vm.disk.trash` of one disk has done its
work, the agent moves the sets in `retired` to the trash. These calls hold the lock of the machine, which the
hourly `vm.disk.usage` does not. A set goes by a record alone that was read, is `owned` and has no `making`,
and while all of this holds: every storage of the policy opens, every disk of the set in use is there, no
storage names a set the record has never run with, and no process has a disk of the retired set open. All the
storages are looked at before the first one is changed. Otherwise the set stays in each of them, the journal of
the agent says why, and the call is a success all the same.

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
