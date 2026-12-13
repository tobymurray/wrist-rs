//! A cardio sample with an optional GPS fix. Missing coordinates use `i32::MAX`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub heart_rate: Option<u8>,
    pub position: Option<(i32, i32)>,
}
impl Frame {
    #[must_use]
    pub fn encode(self) -> [u8; 9] {
        let mut out = [255; 9];
        out[0] = self.heart_rate.unwrap_or(255);
        let (lat, lon) = self.position.unwrap_or((i32::MAX, i32::MAX));
        if let Some(dst) = out.get_mut(1..5) {
            dst.copy_from_slice(&lat.to_le_bytes());
        }
        if let Some(dst) = out.get_mut(5..9) {
            dst.copy_from_slice(&lon.to_le_bytes());
        }
        out
    }
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 9 {
            return None;
        }
        let lat = i32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?);
        let lon = i32::from_le_bytes(bytes.get(5..9)?.try_into().ok()?);
        let position = ((-900_000_000..=900_000_000).contains(&lat)
            && (-1_800_000_000..=1_800_000_000).contains(&lon))
        .then_some((lat, lon));
        Some(Self { heart_rate: bytes.first().copied().filter(|&b| b != 255), position })
    }
}
