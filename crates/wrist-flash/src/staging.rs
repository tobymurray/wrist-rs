//! Where a whole image waits in RAM before flash is touched, in two parts that are not adjacent: the
//! head is all of SRAM3, the tail the top of SRAM1.

use crate::plan::PAGE_SIZE;
use crate::sram::{StopBits, PAGE, PWR_CR4_SRAM1_STAGING, SRAM1, SRAM3};
use crate::vectors::Target;

pub const SIZE: usize = Target::Application.size() as usize;
pub const HEAD: usize = (SRAM3.end - SRAM3.start) as usize;
/// `memory.x`'s STAGING holds it.
pub const TAIL: usize = SIZE - HEAD;
/// No flash page is in both parts.
const _: () = assert!(HEAD.is_multiple_of(PAGE_SIZE) && TAIL.is_multiple_of(PAGE_SIZE));
const _: () = {
    let tail = Target::Application.size() - (SRAM3.end - SRAM3.start);
    let bits = StopBits::sram1_from(SRAM1.end - tail.next_multiple_of(PAGE));
    assert!(bits.cr2 == 0 && bits.cr4 == PWR_CR4_SRAM1_STAGING);
};

/// Bytes staged, the tail's after the head's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Staged<'a> {
    head: &'a [u8],
    tail: &'a [u8],
}

impl<'a> Staged<'a> {
    #[must_use]
    pub const fn new(head: &'a [u8], tail: &'a [u8]) -> Self {
        Self { head, tail }
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.head.len() + self.tail.len()
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Where an image's vector table is.
    #[must_use]
    pub const fn head(self) -> &'a [u8] {
        self.head
    }

    /// The first `len` bytes; `None` if there are fewer.
    #[must_use]
    pub fn first(self, len: usize) -> Option<Self> {
        let in_head = len.min(self.head.len());
        Some(Self { head: &self.head[..in_head], tail: self.tail.get(..len - in_head)? })
    }

    /// In order, `size` bytes each but the last: `size` divides [`HEAD`].
    pub fn pieces(self, size: usize) -> impl Iterator<Item = &'a [u8]> {
        debug_assert!(self.tail.is_empty() || self.head.len().is_multiple_of(size));
        self.head.chunks(size).chain(self.tail.chunks(size))
    }

    /// Up to `n` bytes from `at`.
    pub fn bytes(self, at: usize, n: usize) -> impl Iterator<Item = u8> + 'a {
        self.head.iter().chain(self.tail).skip(at).take(n).copied()
    }
}

/// The same two parts, to write.
#[derive(Debug)]
pub struct Staging<'a> {
    head: &'a mut [u8],
    tail: &'a mut [u8],
}

impl<'a> Staging<'a> {
    #[must_use]
    pub const fn new(head: &'a mut [u8], tail: &'a mut [u8]) -> Self {
        Self { head, tail }
    }

    #[must_use]
    pub const fn staged(&self) -> Staged<'_> {
        Staged { head: self.head, tail: self.tail }
    }

    /// Copies `data` in from `at`, across the two parts where it reaches both.
    ///
    /// # Panics
    /// If it does not fit.
    pub fn put(&mut self, at: usize, data: &[u8]) {
        let (first, rest) = data.split_at(data.len().min(self.head.len().saturating_sub(at)));
        if !first.is_empty() {
            self.head[at..at + first.len()].copy_from_slice(first);
        }
        if !rest.is_empty() {
            let at = at + first.len() - self.head.len();
            self.tail[at..at + rest.len()].copy_from_slice(rest);
        }
    }

    /// The `n`th flash page's worth.
    ///
    /// # Panics
    /// If it is past the end.
    pub fn page(&mut self, n: usize) -> &mut [u8] {
        let at = n * PAGE_SIZE;
        match at.checked_sub(self.head.len()) {
            None => &mut self.head[at..at + PAGE_SIZE],
            Some(at) => &mut self.tail[at..at + PAGE_SIZE],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counted(len: usize) -> Vec<u8> {
        (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
    }

    /// `image` sent in packets of `packet`, which do not end where the head does.
    fn sent(image: &[u8], packet: usize) -> (Vec<u8>, Vec<u8>) {
        let (mut head, mut tail) = (vec![0xEE; HEAD], vec![0xEE; TAIL]);
        let mut staging = Staging::new(&mut head, &mut tail);
        for (i, data) in image.chunks(packet).enumerate() {
            staging.put(i * packet, data);
        }
        (head, tail)
    }

    #[test]
    fn the_linker_keeps_the_tail_a_place_at_the_top_of_sram1() {
        let app = include_str!("../../../apps/standalone-boot/memory.x");
        let region = app.lines().find_map(|l| l.trim().strip_prefix("STAGING ")).unwrap();
        let (origin, length) = region.split_once("ORIGIN = 0x").unwrap().1.split_once(", LENGTH = ").unwrap();
        let origin = u32::from_str_radix(origin, 16).unwrap();
        let length = length.strip_suffix('K').unwrap().parse::<u32>().unwrap() * 1024;
        assert_eq!(length, u32::try_from(TAIL).unwrap().next_multiple_of(PAGE));
        assert_eq!(origin + length, SRAM1.end);
        assert!(app.contains(&format!("ASSERT(LENGTH(FLASH) <= {}K + LENGTH(STAGING),", HEAD / 1024)));
    }

    #[test]
    fn an_image_that_fills_the_slot_comes_out_as_it_went_in() {
        let image = counted(SIZE);
        for packet in [61, 244, 512] {
            let (head, tail) = sent(&image, packet);
            let staged = Staged::new(&head, &tail);
            assert_eq!(staged.len(), Target::Application.size() as usize);
            for size in [2048, 4096, PAGE_SIZE] {
                let pieces: Vec<&[u8]> = staged.pieces(size).collect();
                assert!(pieces.iter().all(|p| p.len() == size));
                assert_eq!(pieces.concat(), image);
            }
        }
    }

    #[test]
    fn an_image_ends_in_either_part() {
        let image = counted(SIZE);
        let (head, tail) = sent(&image, 512);
        let staged = Staged::new(&head, &tail);
        for len in [0, 1, HEAD - 1, HEAD, HEAD + 1, HEAD + 5000, SIZE] {
            let cut = staged.first(len).unwrap();
            assert_eq!((cut.len(), cut.is_empty()), (len, len == 0));
            assert_eq!(cut.pieces(2048).collect::<Vec<_>>().concat(), image[..len]);
            assert_eq!(cut.pieces(2048).count(), len.div_ceil(2048));
        }
        assert_eq!(staged.first(SIZE + 1), None);
    }

    #[test]
    fn an_image_the_head_holds_leaves_the_tail_alone() {
        let (_, tail) = sent(&counted(HEAD), 61);
        assert!(tail.iter().all(|&b| b == 0xEE));
    }

    #[test]
    fn bytes_are_read_across_the_parts() {
        let image = counted(SIZE);
        let (head, tail) = sent(&image, 512);
        let staged = Staged::new(&head, &tail);
        for at in [0, HEAD - 64, HEAD - 3, HEAD, SIZE - 64] {
            assert!(staged.bytes(at, 64).eq(image[at..at + 64].iter().copied()));
        }
        assert_eq!(staged.bytes(SIZE - 3, 64).count(), 3);
        assert_eq!(staged.bytes(usize::MAX, 64).count(), 0);
    }

    #[test]
    fn each_page_is_written_where_it_is_read() {
        let image = counted(SIZE);
        let (mut head, mut tail) = (vec![0; HEAD], vec![0; TAIL]);
        let mut staging = Staging::new(&mut head, &mut tail);
        for (n, page) in image.chunks(PAGE_SIZE).enumerate() {
            staging.page(n).copy_from_slice(page);
        }
        assert_eq!(staging.staged().pieces(PAGE_SIZE).collect::<Vec<_>>().concat(), image);
    }
}
