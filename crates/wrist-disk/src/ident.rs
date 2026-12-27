//! The card's CID and `EXT_CSD`.

/// Which card it is (JESD84-B51 7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cid {
    pub manufacturer: u8,
    pub name: [u8; 6],
    pub serial: u32,
}

impl Cid {
    /// From an R2 response's words, the register's top bits first.
    #[must_use]
    pub const fn new(words: [u32; 4]) -> Self {
        let [a, b, c, d] = words;
        let ([manufacturer, _, _, n0], [n1, n2, n3, n4]) = (a.to_be_bytes(), b.to_be_bytes());
        let ([n5, _, s0, s1], [s2, s3, _, _]) = (c.to_be_bytes(), d.to_be_bytes());
        Self {
            manufacturer,
            name: [n0, n1, n2, n3, n4, n5],
            serial: u32::from_be_bytes([s0, s1, s2, s3]),
        }
    }

    /// Its name, if it is printable.
    #[must_use]
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name)
            .ok()
            .filter(|n| n.bytes().all(|b| b.is_ascii_graphic() || b == b' '))
            .unwrap_or("?")
    }
}

/// What the watch asks of `EXT_CSD` (JESD84-B51 7.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtCsd {
    /// `SEC_COUNT`: the user area.
    pub sectors: u32,
    /// `EXT_CSD_REV`.
    pub rev: u8,
    /// `DEVICE_LIFE_TIME_EST_TYP_A` and `_B`: 1 for up to a tenth of its life used, 2 for up to two,
    /// and so on.
    pub life: (u8, u8),
    /// `PRE_EOL_INFO`, which [`Self::spares`] reads.
    pub pre_eol: u8,
    /// `CACHE_CTRL`: whether a write may be told done before it is kept.
    pub cache_on: bool,
    /// `WR_REL_SET`'s bit for the user area: whether a cut in a write leaves what was written
    /// before as it was.
    pub keeps_written: bool,
}

impl ExtCsd {
    #[must_use]
    pub const fn new(b: &[u8; 512]) -> Self {
        Self {
            sectors: u32::from_le_bytes([b[212], b[213], b[214], b[215]]),
            rev: b[192],
            life: (b[268], b[269]),
            pre_eol: b[267],
            cache_on: b[33] & 1 != 0,
            keeps_written: b[167] & 1 != 0,
        }
    }

    /// How many of its spare blocks are left.
    #[must_use]
    pub const fn spares(&self) -> &'static str {
        match self.pre_eol {
            1 => "normal",
            2 => "warning",
            3 => "urgent",
            _ => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cid_reads_as_the_standard_lays_it_out() {
        // MID 127:120, CBX 113:112, OID 111:104, PNM 103:56, PRV 55:48, PSN 47:16, MDT 15:8.
        let cid = Cid::new([0x7001_0045, 0x4D4D_4330, 0x3412_89AB, 0xCDEF_B1FF]);
        assert_eq!(cid, Cid { manufacturer: 0x70, name: *b"EMMC04", serial: 0x89AB_CDEF });
        assert_eq!(cid.name(), "EMMC04");
        assert_eq!(Cid::new([0; 4]).name(), "?");
    }

    #[test]
    fn an_ext_csd_gives_its_fields() {
        let mut b = [0; 512];
        b[33] = 1;
        b[167] = 0x1F;
        b[192] = 8;
        b[212..216].copy_from_slice(&7_634_944u32.to_le_bytes());
        (b[267], b[268], b[269]) = (1, 2, 3);
        assert_eq!(
            ExtCsd::new(&b),
            ExtCsd {
                sectors: 7_634_944,
                rev: 8,
                life: (2, 3),
                pre_eol: 1,
                cache_on: true,
                keeps_written: true
            }
        );
        assert!(!ExtCsd::new(&[0; 512]).keeps_written);
    }

    #[test]
    fn a_healthy_cards_spares_are_not_said_to_be_one() {
        for (code, says) in [(0, "unknown"), (1, "normal"), (2, "warning"), (3, "urgent")] {
            let mut b = [0; 512];
            b[267] = code;
            assert_eq!(ExtCsd::new(&b).spares(), says);
        }
    }
}
