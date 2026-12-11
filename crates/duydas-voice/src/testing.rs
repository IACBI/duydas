//! What the tests share.

/// SplitMix64: seeded, so that every run is the same.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `data` with a few bytes changed, and perhaps cut short or run on.
    pub(crate) fn mutate(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        for _ in 0..1 + self.next() % 4 {
            if out.is_empty() {
                break;
            }
            let at = (self.next() % out.len() as u64) as usize;
            out[at] = self.next() as u8;
        }
        match self.next() % 4 {
            0 => out.truncate((self.next() % (out.len() as u64 + 1)) as usize),
            1 => out.extend((0..self.next() % 16).map(|_| self.next() as u8)),
            _ => {}
        }
        out
    }
}
