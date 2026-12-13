//! What the integration tests share: an in-memory device, images formatted and filled by
//! FatFs, and an editor that spoils them.

#![allow(dead_code, clippy::missing_panics_doc, clippy::cast_possible_truncation)]

use exfat_append::{BlockDevice, BlockDeviceWrite, Entry, Error, Volume, SECTOR_SIZE};
use fatfs_oracle::FatFs;
use std::cell::Cell;
use std::path::Path;
use std::process::Command;

/// A disk image in memory that counts its reads and fails any past its end or its budget.
pub struct Mem {
    pub data: Vec<u8>,
    pub reads: Cell<u64>,
    pub budget: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemError {
    PastEnd,
    OverBudget,
}

impl Mem {
    pub fn new(data: Vec<u8>) -> Self {
        Mem { data, reads: Cell::new(0), budget: u64::MAX }
    }
}

impl BlockDevice for Mem {
    type Error = MemError;

    #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
    async fn read(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), MemError> {
        let n = self.reads.get() + 1;
        self.reads.set(n);
        if n > self.budget {
            return Err(MemError::OverBudget);
        }
        let at = usize::try_from(lba).ok().and_then(|l| l.checked_mul(SECTOR_SIZE));
        let s = at.and_then(|a| self.data.get(a..a + SECTOR_SIZE)).ok_or(MemError::PastEnd)?;
        sector.copy_from_slice(s);
        Ok(())
    }
}

impl BlockDeviceWrite for Mem {
    #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
    async fn write(&mut self, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), MemError> {
        let at = usize::try_from(lba).ok().and_then(|l| l.checked_mul(SECTOR_SIZE));
        let s = at.and_then(|a| self.data.get_mut(a..a + SECTOR_SIZE)).ok_or(MemError::PastEnd)?;
        s.copy_from_slice(sector);
        Ok(())
    }
}

/// Runs `f` to its end, polling it again each time it yields. A call yields every few steps,
/// and none of the tests' takes more than a second or two, so one still running after a minute
/// is looping: the test fails instead of hanging.
pub fn block_on<F: core::future::Future>(f: F) -> F::Output {
    let start = std::time::Instant::now();
    let mut f = core::pin::pin!(f);
    let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
    loop {
        if let core::task::Poll::Ready(out) = f.as_mut().poll(&mut cx) {
            return out;
        }
        assert!(start.elapsed().as_secs() < 60, "still running after a minute");
    }
}

/// The cluster size stock formats with: HARDWARE.md, "eMMC regions under stock".
pub const STOCK_AU: u32 = 4096;

/// An image as the stock firmware makes one: `f_fdisk` and `f_mkfs`, 4 KiB clusters, then
/// whatever `fill` writes through FatFs, mounted.
pub fn stock(sectors: usize, fill: impl FnOnce(&mut FatFs)) -> Vec<u8> {
    formatted(sectors, true, STOCK_AU, fill)
}

pub fn formatted(
    sectors: usize,
    partitioned: bool,
    au: u32,
    fill: impl FnOnce(&mut FatFs),
) -> Vec<u8> {
    let mut fs = FatFs::blank(sectors);
    fs.format(partitioned, au).expect("f_mkfs");
    fs.mount().expect("f_mount");
    fill(&mut fs);
    fs.unmount().expect("f_unmount");
    fs.image()
}

/// Data that differs at every offset, so a misplaced sector shows.
pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1] ^ seed).collect()
}

pub fn open(image: Vec<u8>) -> Result<Volume<Mem>, Error<MemError>> {
    block_on(Volume::open_partition(Mem::new(image), 0))
}

pub fn open_ok(image: Vec<u8>) -> Volume<Mem> {
    open(image).expect("the volume opens")
}

pub fn refusal(image: Vec<u8>) -> exfat_append::Refusal {
    match open(image) {
        Err(Error::Refused(r)) => r,
        Err(e) => panic!("not a refusal: {e:?}"),
        Ok(_) => panic!("opened"),
    }
}

/// Every entry of a directory, or the error that stopped the listing.
pub fn list<D: BlockDevice>(
    v: &mut Volume<D>,
    dir: exfat_append::Dir,
) -> Result<Vec<Entry>, Error<D::Error>> {
    let mut out = Vec::new();
    let mut entries = v.entries(dir);
    while let Some(e) = block_on(entries.next(v))? {
        // A directory holds at most 256 MiB of 32-byte entries, three to a file at least.
        assert!(out.len() < (256 << 20) / 96, "a listing that never ends");
        out.push(e);
    }
    Ok(out)
}

pub fn ascii(e: &Entry) -> String {
    let mut buf = [0u8; 255];
    e.ascii_name(&mut buf).expect("an ASCII name").to_owned()
}

/// A whole file's bytes, read `chunk` bytes at a time.
pub fn read_all(v: &mut Volume<Mem>, e: &Entry, chunk: usize) -> Result<Vec<u8>, Error<MemError>> {
    let mut f = e.file().expect("a file");
    let mut out = Vec::new();
    let mut buf = vec![0; chunk];
    loop {
        let n = block_on(f.read(v, &mut buf))?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
        assert!(out.len() as u64 <= e.len(), "a read past the file's end");
    }
}

/// The folder at `path`, found for appends.
pub fn append_dir<D: BlockDevice>(v: &mut Volume<D>, path: &str) -> exfat_append::AppendDir
where
    D::Error: std::fmt::Debug,
{
    block_on(v.append_dir(path)).unwrap_or_else(|e| panic!("{path} found for appends: {e:?}"))
}

pub fn find<D: BlockDevice>(v: &mut Volume<D>, path: &str) -> Entry
where
    D::Error: std::fmt::Debug,
{
    block_on(v.find_path(path)).expect("lookup").unwrap_or_else(|| panic!("{path} found"))
}

/// An image to spoil: the geometry of its volume, read through the crate from the good image,
/// and byte offsets of its structures.
pub struct Img {
    pub data: Vec<u8>,
    pub start: u64,
    pub fat_offset: u64,
    pub heap_offset: u64,
    pub cluster_size: u64,
    pub root: u32,
    pub bitmap: u32,
    pub upcase: u32,
}

impl Img {
    pub fn new(data: Vec<u8>) -> Self {
        let v = match open(data.clone()) {
            Err(Error::Refused(exfat_append::Refusal::MbrIsVolume)) => {
                block_on(Volume::open(Mem::new(data.clone()), 0)).expect("the volume opens")
            }
            v => v.expect("the volume opens"),
        };
        let g = *v.geometry();
        Img {
            data,
            start: g.start().into(),
            fat_offset: g.fat_offset().into(),
            heap_offset: g.cluster_heap_offset().into(),
            cluster_size: g.cluster_size().into(),
            root: g.root_cluster(),
            bitmap: v.bitmap().0,
            upcase: v.upcase_table().0,
        }
    }

    /// The byte offset of a volume-relative sector.
    pub fn sector(&self, s: u64) -> usize {
        ((self.start + s) * 512) as usize
    }

    pub fn cluster(&self, c: u32) -> usize {
        self.sector(self.heap_offset) + (u64::from(c - 2) * self.cluster_size) as usize
    }

    pub fn fat(&self, c: u32) -> u32 {
        let at = self.sector(self.fat_offset) + c as usize * 4;
        u32::from_le_bytes(self.data[at..at + 4].try_into().unwrap())
    }

    pub fn set_fat(&mut self, c: u32, v: u32) {
        let at = self.sector(self.fat_offset) + c as usize * 4;
        self.data[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn set_bit(&mut self, c: u32, on: bool) {
        let bit = (c - 2) as usize;
        let at = self.cluster(self.bitmap) + bit / 8;
        if on {
            self.data[at] |= 1 << (bit % 8);
        } else {
            self.data[at] &= !(1 << (bit % 8));
        }
    }

    /// The offset of the first entry of `ty` in the cluster `c`'s entries.
    pub fn entry_in(&self, c: u32, ty: u8) -> Option<usize> {
        let base = self.cluster(c);
        (0..self.cluster_size as usize / 32).map(|i| base + i * 32).find(|&at| self.data[at] == ty)
    }

    pub fn root_entry(&self, ty: u8) -> usize {
        self.entry_in(self.root, ty).unwrap_or_else(|| panic!("a {ty:#x} entry in the root"))
    }

    /// The offset of the first free (end-of-directory) slot in cluster `c`.
    pub fn free_in(&self, c: u32) -> usize {
        self.entry_in(c, 0).expect("a free slot")
    }

    /// The entry set of the file named `name` (ASCII, at most 15 characters) in cluster `c`.
    pub fn set_in(&self, c: u32, name: &str) -> usize {
        let base = self.cluster(c);
        (0..self.cluster_size as usize / 32)
            .map(|i| base + i * 32)
            .find(|&at| {
                self.data[at] == 0x85 && self.data[at + 64] == 0xC1 && {
                    let units: Vec<u16> = (0..name.len())
                        .map(|k| {
                            u16::from_le_bytes([
                                self.data[at + 66 + 2 * k],
                                self.data[at + 67 + 2 * k],
                            ])
                        })
                        .collect();
                    units == name.encode_utf16().collect::<Vec<_>>()
                        && self.data[at + 35] as usize == name.len()
                }
            })
            .unwrap_or_else(|| panic!("{name}'s set"))
    }

    /// Recomputes the set checksum of the set at `at`.
    pub fn fix_set(&mut self, at: usize) {
        let count = usize::from(self.data[at + 1]);
        let mut sum: u16 = 0;
        for (i, &b) in self.data[at..at + 32 * (count + 1)].iter().enumerate() {
            if i != 2 && i != 3 {
                sum = sum.rotate_right(1).wrapping_add(b.into());
            }
        }
        self.data[at + 2..at + 4].copy_from_slice(&sum.to_le_bytes());
    }

    /// Rewrites both boot regions' checksum sectors to match their contents.
    pub fn fix_boot(&mut self) {
        for region in [0u64, 12] {
            let mut sum: u32 = 0;
            for s in 0..11 {
                let at = self.sector(region + s);
                for (i, &b) in self.data[at..at + 512].iter().enumerate() {
                    if !(s == 0 && matches!(i, 106 | 107 | 112)) {
                        sum = sum.rotate_right(1).wrapping_add(b.into());
                    }
                }
            }
            let at = self.sector(region + 11);
            for w in self.data[at..at + 512].as_chunks_mut::<4>().0 {
                w.copy_from_slice(&sum.to_le_bytes());
            }
        }
    }

    /// Changes a byte of both boot sectors, and their checksums to match.
    pub fn boot_byte(&mut self, at: usize, v: u8) {
        for region in [0u64, 12] {
            let s = self.sector(region);
            self.data[s + at] = v;
        }
        self.fix_boot();
    }

    pub fn boot_u32(&mut self, at: usize, v: u32) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            for region in [0u64, 12] {
                let s = self.sector(region);
                self.data[s + at + i] = b;
            }
        }
        self.fix_boot();
    }

    pub fn put_u32(&mut self, at: usize, v: u32) {
        self.data[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn put_u64(&mut self, at: usize, v: u64) {
        self.data[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

pub fn root_of<D: BlockDevice>(v: &Volume<D>) -> exfat_append::Dir {
    v.root()
}

pub fn list_root(v: &mut Volume<Mem>) -> Result<Vec<Entry>, Error<MemError>> {
    let root = v.root();
    list(v, root)
}

/// Runs `fsck.exfat -n` (relan's exfat-utils) on an image, if it is installed: `None` if it is
/// not, else whether it finished, the lines it reported as errors, and all it said. `start` is
/// the volume's first sector: the checker reads a volume, not a partitioned disk.
pub fn fsck(image: &[u8], start: u64, name: &str) -> Option<(bool, Vec<String>, String)> {
    if Command::new("fsck.exfat").arg("-V").output().is_err() {
        return None;
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, &image[start as usize * 512..]).unwrap();
    let out = Command::new("fsck.exfat").arg("-n").arg(&path).output().ok()?;
    let text =
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let errors = text.lines().filter(|l| l.starts_with("ERROR")).map(str::to_owned).collect();
    Some((text.contains("File system checking finished"), errors, text))
}
