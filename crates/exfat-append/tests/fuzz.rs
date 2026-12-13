//! No malformed image panics or hangs: images spoiled at random, or byte by byte, are opened,
//! listed and read, and every call must end, with a result or an error, within a bound on its
//! sector reads.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use common::*;
use exfat_append::{BlockDevice, Dir, Volume, SECTOR_SIZE};
use fatfs_oracle::{CREATE_ALWAYS, WRITE};
use proptest::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

/// The most sector reads one call may take. The worst a well-bounded call can do is walk a
/// 256 MiB directory: 524,288 sectors and 65,536 FAT sectors.
const PER_CALL: u64 = 600_000;

/// A device whose read count the test can see while a volume holds it.
struct Counted {
    data: Rc<Vec<u8>>,
    reads: Rc<Cell<u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PastEnd;

impl BlockDevice for Counted {
    type Error = PastEnd;

    #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
    async fn read(&mut self, lba: u64, s: &mut [u8; SECTOR_SIZE]) -> Result<(), PastEnd> {
        self.reads.set(self.reads.get() + 1);
        let at =
            usize::try_from(lba).ok().and_then(|l| l.checked_mul(SECTOR_SIZE)).ok_or(PastEnd)?;
        s.copy_from_slice(self.data.get(at..at + SECTOR_SIZE).ok_or(PastEnd)?);
        Ok(())
    }
}

/// Runs one call and checks it stayed within its bound.
fn bounded<T>(reads: &Cell<u64>, f: impl FnOnce() -> T) -> T {
    let before = reads.get();
    let r = f();
    let took = reads.get() - before;
    assert!(took <= PER_CALL, "a call took {took} sector reads");
    r
}

/// Opens, lists every directory to a depth of three, and reads the start and end of every file.
fn exercise(image: Vec<u8>) {
    let reads = Rc::new(Cell::new(0));
    let dev = Counted { data: Rc::new(image), reads: reads.clone() };
    let opened = bounded(&reads, || block_on(Volume::open_partition(dev, 0)));
    let Ok(mut v) = opened else { return };
    let root = v.root();
    walk(&mut v, root, 0, &reads);
    let _ = bounded(&reads, || block_on(v.find_path("d/x.fit")));
    let _ = bounded(&reads, || block_on(v.find_path("chained/n59")));
}

fn walk(v: &mut Volume<Counted>, dir: Dir, depth: usize, reads: &Cell<u64>) {
    let mut entries = v.entries(dir);
    for _ in 0..64 {
        let Ok(Some(e)) = bounded(reads, || block_on(entries.next(v))) else { return };
        if let Some(d) = e.dir() {
            if depth < 3 {
                walk(v, d, depth + 1, reads);
            }
        } else if let Some(mut f) = e.file() {
            let mut buf = [0u8; 3000];
            for _ in 0..4 {
                if !matches!(bounded(reads, || block_on(f.read(v, &mut buf))), Ok(n) if n > 0) {
                    break;
                }
            }
            f.seek(f.len().saturating_sub(5000));
            let _ = bounded(reads, || block_on(f.read(v, &mut buf)));
            let _ = bounded(reads, || block_on(v.cluster_allocated(e.first_cluster())));
        }
    }
}

/// A small stock volume with every kind of structure: a label, a folder, contiguous and
/// chained files, a chained folder, a long name and a deleted file.
fn base() -> &'static Img {
    static IMAGE: OnceLock<Img> = OnceLock::new();
    IMAGE.get_or_init(|| {
        Img::new(stock(8192, |fs| {
            fs.set_label("FUZZ").unwrap();
            fs.mkdir("d").unwrap();
            fs.write_file("d/x.fit", &pattern(9000, 1)).unwrap();
            fs.write_file("gone", b"x").unwrap();
            fs.write_file(&"long name ".repeat(20), b"long").unwrap();
            fs.open(0, "c.bin", CREATE_ALWAYS | WRITE).unwrap();
            fs.open(1, "c2.bin", CREATE_ALWAYS | WRITE).unwrap();
            for _ in 0..3 {
                fs.write(0, &pattern(4096, 3)).unwrap();
                fs.write(1, &pattern(4096, 4)).unwrap();
            }
            fs.close(0).unwrap();
            fs.close(1).unwrap();
            fs.unlink("gone").unwrap();
            fs.mkdir("chained").unwrap();
            for i in 0..60 {
                fs.write_file(&format!("chained/n{i:02}"), &[i]).unwrap();
                if i % 20 == 0 {
                    fs.write_file(&format!("gap{i}"), &pattern(4096, 5)).unwrap();
                }
            }
        }))
    })
}

/// The byte ranges worth spoiling: the MBR, both boot regions, the FAT's first sectors, the
/// bitmap's first sector, the up-case table's first sectors, and the root's and the folders'
/// clusters.
fn targets(i: &Img) -> Vec<std::ops::Range<usize>> {
    let mut v = open_ok(i.data.clone());
    let d = find(&mut v, "d").first_cluster();
    let chained = find(&mut v, "chained").first_cluster();
    let chained2 = i.fat(chained);
    let cs = i.cluster_size as usize;
    vec![
        0..512,
        i.sector(0)..i.sector(24),
        i.sector(i.fat_offset)..i.sector(i.fat_offset + 2),
        i.cluster(i.bitmap)..i.cluster(i.bitmap) + 512,
        i.cluster(i.upcase)..i.cluster(i.upcase) + 1024,
        i.cluster(i.root)..i.cluster(i.root) + cs,
        i.cluster(d)..i.cluster(d) + cs,
        i.cluster(chained)..i.cluster(chained) + cs,
        i.cluster(chained2)..i.cluster(chained2) + cs,
    ]
}

#[test]
fn the_base_image_survives_its_own_exercise() {
    exercise(base().data.clone());
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 768, ..ProptestConfig::default() })]

    #[test]
    fn spoiled_metadata_never_panics_or_hangs(
        spoils in prop::collection::vec((0usize..9, any::<u32>(), any::<u8>()), 1..24),
        fix in any::<bool>(),
    ) {
        let i = base();
        let t = targets(i);
        let mut img = Img::new(i.data.clone());
        for (region, at, v) in spoils {
            let r = &t[region];
            img.data[r.start + at as usize % r.len()] = v;
        }
        if fix {
            img.fix_boot();
        }
        exercise(img.data);
    }

    #[test]
    fn spoiled_fields_never_panic_or_hang(
        spoils in prop::collection::vec((0usize..9, any::<u32>(), any::<u32>()), 1..6),
    ) {
        // Whole 32-bit fields at 4-byte boundaries, with the boot checksum fixed, reach the
        // geometry, cluster numbers and lengths behind the checks on bytes.
        let i = base();
        let t = targets(i);
        let mut img = Img::new(i.data.clone());
        for (region, at, v) in spoils {
            let r = &t[region];
            let o = r.start + (at as usize % r.len()) / 4 * 4;
            img.put_u32(o, v);
        }
        img.fix_boot();
        exercise(img.data);
    }
}

#[test]
fn every_byte_of_the_boot_sector_and_the_roots_first_sector() {
    let i = base();
    let boot = i.sector(0);
    let root = i.cluster(i.root);
    for at in (boot..boot + 512).chain(root..root + 512) {
        let x = i.data[at];
        for v in [0x00, 0xFF, x ^ 0x01, x ^ 0x80] {
            let mut img = Img::new(i.data.clone());
            img.data[at] = v;
            img.fix_boot();
            exercise(img.data);
        }
    }
}
