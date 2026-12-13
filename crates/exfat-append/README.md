# exfat-append

Reads an exFAT volume over an async block device, checking every structure it reads and
refusing any volume it does not expect. `no_std`, no allocation, no panics, and a bounded
amount of work between sector reads.

It is the read side of a narrow exFAT writer for a volume that another system owns: one whose
loss would cost someone their data, and which that system may wipe if it fails to mount. So
before anything is written, the volume must be exactly what the specification and the crate
expect, and every structure a later write depends on must check out. The write side, which
will only append contiguous files to a directory, is not here yet.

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
borrow one.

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

Each check that fails has its own [`Refusal`], and a call that refuses reads no further.

## What it refuses

Anything unexpected, rather than guess: TexFAT (two FATs, a padding entry), sectors other than
512 bytes, revisions other than 1.00, a bad or missing checksum, a backup boot region that
differs, an up-case table whose ASCII range is not standard, a critical entry it does not
know, an entry set that is malformed or truncated, a chain that leaves the heap, loops or ends
early. It reads volumes whose `VolumeDirty` or `MediaFailure` flag is set; they are in
[`Geometry::volume_flags`] for the caller to judge.

## Limits

- **Read-only.** It writes nothing, anywhere.
- **Lookup by ASCII name only**, compared without case. Names in other scripts are listed, and
  their set checksum checked, but not their `NameHash`: that needs the whole up-case table, which
  does not fit the crate's memory budget.
- **Bounded work.** Every walk has a bound: a chain no longer than the heap or a directory's
  256 MiB, a directory no longer than its length, a file no longer than its clusters. Each sector
  read is awaited, so under an async executor no call holds it for longer than one sector's
  checks. Opening a volume reads its boot regions, its root, the up-case table (at most 256
  sectors) and a few FAT and bitmap sectors.
- **Memory.** A `Volume` holds its device and about 600 bytes, including a one-sector cache. An
  [`Entry`] holds its name, up to 255 UTF-16 code units, in about 560 bytes.
- **No allocation, no panics**: indexing, arithmetic that could overflow, `unwrap` and `panic!`
  are denied by lints outside tests, and malformed images are fuzzed in its tests.

## Tests

The tests format images with ChaN's FatFs R0.15, built on the host from the author's release,
and populate them with files and directories through it, as a PC or the stock firmware of the
watch this crate was written for would. Images from `mkexfatfs` are fixtures. Every check has a
test that trips it, and property tests corrupt images at random and require each open, listing
and read to end, with a result or a refusal, within a bounded number of sector reads.

## License

Licensed under either of
[Apache License 2.0](https://github.com/tobymurray/wrist-rs/blob/main/crates/exfat-append/LICENSE-APACHE)
or [MIT](https://github.com/tobymurray/wrist-rs/blob/main/crates/exfat-append/LICENSE-MIT), at your
option.
