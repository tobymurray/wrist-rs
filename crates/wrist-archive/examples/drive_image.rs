//! `drive_image OUT DIR`: the drive an archive the size of the watch's gives, holding DIR's files,
//! as an image to check and mount.

use std::io::{Seek, SeekFrom, Write};

use embassy_futures::block_on;
use wrist_archive::fake::{card, turns, Alone, FakeCard};
use wrist_archive::{claim, Archive, AreaId, Facts, File, New, Part, Raw, Sector, Shape, Volume};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

fn main() {
    let mut args = std::env::args().skip(1);
    let (out, dir) = (args.next().expect("OUT"), args.next().expect("DIR"));
    let shape = Shape::new(204_800, 4096, 128, 11_264).unwrap();
    let mut new = FakeCard::new(shape.sectors());
    let mut unit = [Sector::ZERO; 8];
    block_on(claim(&mut new, 409_600, shape, AreaId([1; 16]), &mut unit)).unwrap();
    let mount = |card, part| {
        block_on(Archive::mount(card, 409_600, shape.sectors(), part, turns())).unwrap()
    };
    let mut archive = mount(new, Part::Workouts);
    let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    for (id, path) in (1..).zip(&paths) {
        let fit = std::fs::read(path).unwrap();
        let raw = [7; 16];
        let header = Header {
            nonce: Nonce::new(id).unwrap(),
            start_utc: 1_798_000_000 + id * 3600,
            zone_quarters: Some(-20),
            sport: 10,
            sub_sport: 26,
            channels: Channels::from_bits(1),
        };
        let fit_len = u32::try_from(fit.len()).unwrap();
        let new = New {
            header,
            facts: Facts::default(),
            fit_len,
            raw: Raw { len: 16, crc: crc32(&raw) },
        };
        block_on(async {
            let turn = archive.turns().turn().await;
            let mut draft = archive.draft(turn, &mut unit, new).await?;
            archive.write(&mut draft, &fit).await?;
            archive.write(&mut draft, &raw).await?;
            while !archive.verify(&mut draft).await? {}
            archive.commit(draft).await
        })
        .unwrap();
        println!("{id} {}", path.display());
    }
    let mut table = vec![File::default(); 1024];
    let mut captures = mount(card(&archive).clone(), Part::Captures);
    let (archive, captures) = (Alone::new(&mut archive), Alone::new(&mut captures));
    let volume = block_on(Volume::open(&archive, &captures, &mut table)).unwrap();
    let mut image = std::fs::File::create(out).unwrap();
    image.set_len(u64::from(volume.sectors()) * 512).unwrap();
    let mut buf = vec![Sector::ZERO; 2048];
    for at in (0..volume.sectors()).step_by(buf.len()) {
        let n = buf.len().min((volume.sectors() - at) as usize);
        block_on(volume.read(&archive, &captures, at, &mut buf[..n])).unwrap();
        for (at, s) in (at..).zip(&buf[..n]).filter(|(_, s)| **s != Sector::ZERO) {
            image.seek(SeekFrom::Start(u64::from(at) * 512)).unwrap();
            image.write_all(&s.0).unwrap();
        }
    }
}
