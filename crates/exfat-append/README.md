# exfat-append

Reads an exFAT volume over an async block device, checking every structure it reads and
refusing any volume it does not expect, and appends files to a directory in it, which is the
only thing it writes. `no_std`, no allocation, no panics, and a bounded amount of work between
sector reads and writes.

It is a narrow exFAT writer for a volume that another system owns: one whose loss would cost
someone their data, and which that system may wipe if it fails to mount. So before anything is
written, the volume must be exactly what the specification and the crate expect, and every
structure the write depends on must check out. The one write is a new file, appended as one
contiguous run of clusters to an existing directory, in an order that leaves the volume
consistent after a reset at any point, with each sector write checked before it goes out.

```rust,no_run
use exfat_append::{BlockDevice, Error, Volume};

// List a directory on the first partition of a card, and read a file in it.
async fn list<D: BlockDevice>(card: D) -> Result<(), Error<D::Error>> {
    let mut volume = Volume::open_partition(card, 0).await?;
    let Some(folder) = volume.find_path("wrist-rs/Activity").await? else { return Ok(()) };
    let Some(dir) = folder.dir() else { return Ok(()) };
    let mut entries = volume.entries(dir);
    while let Some(entry) = entries.next(&mut volume).await? {
        let mut name = [0u8; 255];
        let _name = entry.ascii_name(&mut name);
        let _size = entry.len();
    }
    if let Some(entry) = volume.find_path("wrist-rs/Activity/2026-12-01-09-30-00.fit").await? {
        let Some(mut file) = entry.file() else { return Ok(()) };
        let mut buf = [0u8; 512];
        while file.read(&mut volume, &mut buf).await? > 0 {}
    }
    Ok(())
}
```

A device implements [`BlockDevice`]: read the 512-byte sector at a logical block address. The
crate knows nothing else about the storage: a partition at a fixed offset of a larger device,
or one region of a card, is the device's to map. `&mut D` is a device too, so a volume can
borrow one. Only the write side needs [`BlockDeviceWrite`], which adds a sector write: a volume
over a device that only reads can plan an append, but never make one.

## What it reads and checks

Opening a volume, from an MBR partition or directly from its boot sector, reads:

- **The MBR**, if asked: its signature, then the partition's boot indicator, type (0x07) and
  extent. A protective MBR, or a sector that is itself an exFAT boot sector, is refused.
- **The main boot region**, all 12 sectors: `JumpBoot`, `FileSystemName`, `MustBeZero`,
  `BootSignature`; `BytesPerSectorShift` (9 only), `SectorsPerClusterShift`, `NumberOfFats`
  (1 only), `FileSystemRevision` (1.00 only), the active FAT, `PercentInUse`; the geometry,
  each region after the last and inside the volume: `VolumeLength`, `FatOffset`, `FatLength`,
  `ClusterHeapOffset`, `ClusterCount`, `FirstClusterOfRootDirectory`; `PartitionOffset` (0 or
  where the sector was read); `VolumeLength` against the partition; and **the boot checksum**,
  which must fill the checksum sector.
- **The backup boot region**, whose checksum must hold and which must say what the main region
  says, `VolumeFlags` and `PercentInUse` aside.
- **The whole root directory**, every entry set in it checked as below; exactly one allocation
  bitmap entry, for the first FAT, in the root's first cluster (where FatFs looks); exactly one
  up-case table entry; at most one volume label.
- **The allocation bitmap**: one bit for each cluster, in the heap, its clusters one run in the
  FAT (which FatFs also requires).
- **The up-case table**, read in full: its `TableChecksum`, and its mapping of the ASCII range,
  which must be the specification's.
- **The bitmap marks the bitmap, the up-case table and the root as allocated.**

Directories, the root's included, are read an entry at a time, a set at a time:

- File entry sets: `SecondaryCount`, a stream extension first, then exactly the file name entries
  `NameLength` needs, then only benign secondaries; **`SetChecksum`**; the name's characters;
  **`NameHash`** for ASCII names; `ValidDataLength` no more than `DataLength`; the clusters in
  the heap (a `NoFatChain` run inside it); a directory's length in whole clusters, at most
  256 MiB.
- Benign primary entries the crate does not use, such as a volume GUID, are skipped after their
  set's checksum is checked.
- Directories with `NoFatChain` are read as a run; others, and the root, through the FAT, each
  entry of a chain checked to be the next cluster or the end.

Files are read up to `ValidDataLength`, as a run or through the FAT.

Each check that fails has its own [`Refusal`], and a call that refuses reads no further. A
refusal prints as its variant would, and [`Refusal::name`] gives the name alone.

## What it refuses

Anything unexpected, rather than guess: TexFAT (two FATs, a padding entry), sectors other than
512 bytes, revisions other than 1.00, a bad or missing checksum, a backup boot region that
differs, an up-case table whose ASCII range is not standard, a critical entry it does not
know, an entry set that is malformed or truncated, a chain that leaves the heap, loops or ends
early. It reads volumes whose `VolumeDirty` or `MediaFailure` flag is set; they are in
[`Geometry::volume_flags`] for the caller to judge.

## Appending a file

```rust,no_run
use exfat_append::{
    BlockDeviceWrite, Found, Record, Source, Timestamp, Volume, WriteError, RECORD_LEN,
};

// Archive a file of `len` bytes from `source` into a folder made on a PC.
async fn archive<D: BlockDeviceWrite, S: Source>(
    card: D,
    len: u32,
    source: &mut S,
    kept: Option<Record>,
) -> Result<(), WriteError<D::Error, S::Error>> {
    let mut volume = Volume::open_partition(card, 0).await?;
    // First resolve whatever an earlier, interrupted append left.
    if let Some(record) = kept {
        match volume.recover(&record).await.map_err(WriteError::widen)? {
            Found::Undo(undo) => volume.undo(&undo, &mut ()).await.map_err(WriteError::widen)?,
            // Stop appending: a person has to look.
            Found::Damaged(_) => return Ok(()),
            _ => {}
        }
    }
    let dir = volume.append_dir("wrist-rs/Activity").await.map_err(WriteError::widen)?;
    let at = Timestamp::new(2026, 12, 1, 9, 30, 0).and_then(|t| t.with_utc_offset(-300));
    let Some(at) = at else { return Ok(()) };
    let plan = volume.plan_append(&dir, "2026-12-01-09-30-00.fit", len, at, at, source).await?;
    let _keep_through_a_reset: [u8; RECORD_LEN] = plan.record().to_bytes();
    volume.append(&plan, source, &mut ()).await?;
    Ok(())
}
```

**One operation.** [`Volume::plan_append`] plans a new file of `L` bytes, named in ASCII, in a
directory the caller names; [`Volume::append`] carries the plan out. There is no delete,
rename, growth, new directory, or any other write.

**The folder.** The caller names the directory by its path from the root, and
[`Volume::append_dir`] finds it: each name on the path must be there and be a directory, and
every cluster of each, the folder's own included, must be allocated in the bitmap, read through
its run or its chain. The root is refused; opening checked its clusters. What it returns is an
[`AppendDir`], which only a volume makes, and which [`Volume::plan_append`] takes only on the
open of the volume that made it: one from another volume, or from an earlier open of this one,
is refused. Since an append takes only clusters free in the bitmap, its run is then never a
cluster of the folder or of any folder above it.

**What it trusts.** The crate checks the folder and every folder on its path, but trusts the
allocation bitmap for every other cluster. A corrupt bitmap that marks another file's cluster
free can let a run land on it, and the append overwrites that file. Finding that needs a check
of the whole volume, every file's clusters against the bitmap, which is the caller's to make,
on a PC or in an occasional full walk; the crate does not make one for each append.

**What it writes, and what never.** An append writes the allocation bitmap's sectors holding
the run's bits (only those bits change), the run's sectors, and one directory sector (only the
slot's entries change), plus, at most, one more sector of the same directory (below). It never
writes the MBR, the boot regions (so never `VolumeDirty` or `PercentInUse`), the FAT (the new
file is `NoFatChain`), the up-case table or the root directory: there is no [`AppendDir`] for
the root.

**The plan.** Planning only reads: the whole directory, every entry set checked, for the name
(compared without case) and for a slot, and no entry after its end in use; the bitmap from its
start to the first run of free clusters long enough; and the source's first sector. The slot is the first run of unused entries that
holds the entry set inside one 512-byte sector, none of them after the end of the directory,
so the set is written in one sector write. If the end of the directory is too near its
sector's end for the set, the slot is the start of the next sector, and the entries from the
end to the sector's end are first rewritten as unused entries that are not the end (type 0x05,
the type of a deleted file's entry): the padding write. The directory never grows. The entry
set is a File entry (archive attribute; created, modified and last-accessed times, the last
access being the modification, each with its UTC offset in quarter hours), a Stream Extension
(`AllocationPossible` and `NoFatChain`, `ValidDataLength` = `DataLength` = `L`, the run's
first cluster, the name's `NameHash`) and the File Name entries, with its `SetChecksum`.

**The order.** [`Plan::write`] lists the sector writes in the order [`Volume::append`] makes
them:

1. the bitmap's sectors holding the run's bits, each read just before, the run's bits set, and
   read back;
2. the run's sectors, the file's bytes from the caller's [`Source`] a sector at a time (so a
   file never has to fit in memory), zeros after its end;
3. the run read back: the file's CRC-32 as read must match what was written, and the tail be
   zero;
4. the padding write, if the plan has one, read back;
5. the slot's directory sector, read just before, the entry set put into the slot: the
   commit, read back. Before it the file does not exist; after it, it does.

Before the first write it checks, from fresh reads, that the run's bits are still free and
their sectors otherwise as planned, the slot still unused and its sector otherwise as planned,
the padding still unused, and the source's first sector unchanged. Every read and write is
awaited.

**The verifier and the guard.** Every write is first checked by the plan's [`Verifier`], the
generic part of a write guard. Given what the sector held just before, it admits only the
plan's next write, and only: a data sector of the planned run; a bitmap sector where only the
run's bits change, from 0 to 1, every other byte identical; a directory sector where only the
slot's entries change, each unused before, to exactly the planned entry set (or, for the
padding, to unused entries), every other byte identical. Anything else is a [`Violation`] and
the write does not go out. The write is then shown to the caller's [`Guard`], which can refuse
it. A board adds its own limits there, or runs its own `Verifier` from below, wrapping its
block device: [`Plan::verifier`] needs only the plan, and [`Verifier::next_write`] says
whether the next write needs a before-image.

**Recovery.** The caller keeps the plan's [`Record`] ([`RECORD_LEN`], 46 bytes: the volume's
serial number and boot checksum, the run, the slot, the new file's `NameHash`, and CRCs of what
the plan read) somewhere that survives a reset, from before the append's first write until the
append returns `Ok` and the caller has marked its work done, and stores it so that a reset
leaves all of it or none. After a reset or an error, [`Volume::recover`] reads the run's bitmap
sectors, the folder's bit, the run's first sector if every bit of the run is set, and the
slot's sector, and decides on what it finds, in this order:

1. a record whose serial number or boot checksum is not the volume's is `OtherVolume`. The
   checksum covers the serial number and the whole layout, so a volume formatted again with
   the same serial number but another layout is another volume. Everything else in the record
   counts from the volume's start, so the same volume found at another start is the same;
2. a folder whose cluster holding the slot is free is gone (formatted again with the same
   boot region byte for byte, or deleted): `NotCommitted`;
3. a slot holding a valid entry set that names the run and the new file's name, every bit of
   the run set and the run's first sector what the append writes there, is `Committed`,
   whatever else has changed in the directory sector or the bitmap since. The same set over
   another first sector is another writer's file that took the run and the slot after a reset
   before the bitmap write: `NotCommitted`. The set with bits of its run clear is `Damaged`;
4. a slot holding entries in use that make no valid set, each of the type the commit writes in
   its place, as a torn commit leaves, is rewritten as unused entries if the rest of its
   sector is as planned, and is `Damaged` if not: FatFs and the crate refuse the folder until
   a checker on a PC mends it. Another writer's set that runs into the slot, or on past it, is
   left;
5. the run's bits are freed only if every one is set, the rest of their bitmap sectors is as
   planned, the run's first sector holds what the append writes there, **and** the slot's
   sector shows the commit never went out: the slot torn, or exactly as planned, and the rest
   of the sector as planned. The append sets the bits before it writes the data, so the bits
   and the first sector prove the run its own; the slot's sector proves no set names it, not
   even the append's own set moved, renamed or grown by another writer since. Anything less,
   and the bits stay set: a leak. So does a commit torn inside its entries but not across a
   type byte, which leaves them unused and not as planned. Recovery never frees a cluster it
   cannot prove its own and unnamed; a checker on a PC can free a leak;
6. what 4 and 5 will write is an [`Undo`], carried out by [`Volume::undo`] with its own
   verifier, each write read back; if they write nothing, it is `NotCommitted`, with `leaked`
   if any of the run's bits are set.

So recovery writes a sector only if every byte of it outside what the append changes is as
the plan read it, and the undo checks that again, from fresh reads, before its first write.
`Damaged` is for an inconsistency on the volume whoever made it, and recovery writes nothing.
When recovery cannot tell, it writes nothing and says `NotCommitted`: the caller, which keeps
its work until recovery or an append says it is archived, plans again, and the worst left
behind is a leak, or a second copy of a file another writer has since renamed, moved or
changed (or a name already there, which [`Volume::plan_append`] refuses). Recovery is safe to
run again: after an undo that finished it finds nothing left to do.

**Refusals.** Each its own [`WriteError`]: a path that names the root, or a name on it that
is invalid, not there or not a directory, or a directory on it with a cluster free in the
bitmap; a folder found by another volume or an earlier open; a volume with `VolumeDirty` or
`MediaFailure` set (read, never written), an invalid or too long name, a name already there,
an entry in use after the directory's end, an empty file, a file larger than the volume, no
free run long enough, no slot, a plan on another or a changed volume, a source that changed,
and any refusal of the read side.

**What the caller decides.** Whether the card's wear allows writing at all, the region of the
card the volume may lie in, and when to write: the crate knows nothing of the device.

## How it is built

**Cores without I/O.** Each call is a core: a state machine that does no I/O. It names what it
needs next, a sector read (through the cache, or fresh from the medium), the source's bytes for
a sector, or a sector write, is fed it, and keeps what it finds. Opening, listing, finding,
finding an append's folder, reading a file, checking a bit, planning, appending, recovering and
undoing are each one. Two drivers carry the requests out, awaiting each: one for calls that only
read, one for calls that write, which also fills a sector from the [`Source`] and shows each
write to the [`Guard`] just before it goes out. They are the only code that touches the device, and there is one of
each for every error type, not one for every call. Reads all land in the volume's one-sector
cache; an append or an undo also has the sector it writes, so that a write's guard sees the
sector before and after.

**The write order stays one list.** An append's core does not decide what to write next: it
asks the plan's [`Verifier`], which admits only the next write of [`Plan::write`]'s list, and
handles each by its kind. Data is filled from the source; a bitmap or directory sector is read
afresh, built by the verifier from what it held, checked, written and read back; and the run
reads back before the first directory write. An undo walks its own list the same way.

**Yielding.** Each step of a core does a bounded amount of work, at most one sector's checks:
a checksum, a CRC, a verifier's comparison, one directory entry, a FAT lookup. The drivers await
every device read and write and every source fill, but a device or a source may finish without
yielding and a read the cache serves awaits nothing, so the drivers also yield to the executor
themselves every few steps, whatever they were. Between two yields a call does at most those
few steps' work, plus what the device and the source do without yielding.

**Size.** Built for the watch (`thumbv8m.main-none-eabihf`, `opt-level = "z"`, LTO), with a
device and a source that call out to C, the crate's code is about 10.6 KB for opening a volume,
12.5 KB with `find_path`, 14.5 KB with listing and reading files, and 30.3 KB for everything:
finding an append's folder, planning, appending, recovering and undoing as well. Each includes
1.6 to 1.8 KB of the compiler's `memcpy` and `memset`. A `Volume` over a device of no size is
664 bytes, most of it its sector; the futures are 1,616 bytes for opening, 808 for `find_path`,
752 for the next entry, 896 for `append_dir`, 1,040 for `plan_append`, 816 for `append`, 776 for
`recover` and 792 for `undo`, and an append's holds its sector to write.

## Limits

- **One write.** It appends files to a directory and writes nothing else, anywhere.
- **Volumes below 2 TiB of the device**, and appended files of at most [`MAX_APPEND_LEN`]
  bytes: it counts sectors and an append's bytes in 32 bits. A volume that ends past device
  sector 2^32 is refused at open, as `VolumeLength`. Files it reads may be of any length.
- **Names of at most [`MAX_APPEND_NAME`] ASCII characters** for a new file: its set must fit
  one sector. The last may not be a dot or a space, which FatFs and Windows drop.
- **No growth.** A directory full for the set, or one whose end is in its last sector too near
  the end, has no slot.
- **Crash safety assumes** a sector write is either made or torn (new bytes and old). A sector
  of garbage in a bitmap sector or the slot's sector is left as it is, the append's part of it
  too: the run's bits leak, and a torn slot in a garbled directory sector is `Damaged`.
- **Lookup by ASCII name only**, compared without case. Names in other scripts are listed, and
  their set checksum checked, but not their `NameHash`: that needs the whole up-case table, which
  does not fit the crate's memory budget.
- **Bounded work.** Every walk has a bound: a chain no longer than the heap or the largest
  directory, a directory no longer than its length, a file no longer than its clusters. Under
  an async executor no call holds it for longer than a few steps (above). Opening a volume reads
  its boot regions, its root, the up-case table and a few FAT and bitmap sectors.
- **Memory.** A `Volume` holds its device and a one-sector cache. An [`Entry`] holds its name,
  up to 255 UTF-16 code units, and a [`Plan`] the new file's name.
- **No allocation, no panics**: indexing, arithmetic that could overflow, `unwrap` and `panic!`
  are denied by lints outside tests, and malformed images are fuzzed in its tests.

## Tests

The tests format images with ChaN's FatFs R0.15, built on the host from the author's release,
and populate them with files and directories through it, as a PC would. Images from
`mkexfatfs` are fixtures. Every check has a test that trips it, and property tests corrupt
images at random and require each open, listing and read to end, with a result or a refusal,
within a bounded number of sector reads.

Appended files are read back by the crate, by FatFs, and by `exfat-slim`, an independent
reader; FatFs then writes files of its own and the appended ones still read the same.
`fsck.exfat` (exfat-utils), where it is installed, finds nothing new after appends. Property
tests cut an append on random FatFs volumes after each of its writes, and tear each write
(new bytes then old, and old then new), then recover, and require: the volume opens; FatFs
mounts it and reads every file it held byte for byte; the new file is whole or absent; no
sector outside the plan's changed; and the only bits left set with no entry are the append's
own. Every few cuts are checked again after FatFs, standing in for stock or a PC, writes
random files of its own before recovery: recovery must write nothing unless it undoes, FatFs
must read the other writer's files too, the new file must be whole exactly when it committed,
and the append must go through again. The append runs once and each cut forks it: a
copy-on-write image with the writes before the cut applied, and the torn one, so an append's
cuts take time linear in its writes. `EXFAT_CUT_CASES` sets how many volumes; an ignored test
runs more. Every byte of every bitmap and directory write, changed, is refused by the verifier.

The crate's tests build it with `opt-level = 1` (the workspace's `Cargo.toml`), with its
overflow checks still on: they run its code through thousands of opens and recoveries.

## License

Licensed under either of
[Apache License 2.0](https://github.com/tobymurray/wrist-rs/blob/main/crates/exfat-append/LICENSE-APACHE)
or [MIT](https://github.com/tobymurray/wrist-rs/blob/main/crates/exfat-append/LICENSE-MIT), at your
option.
