// mulberry32: deterministic noise for every stem, so a bounce is a pure function of the
// film and the params. Math.random() would make two renders of the same film differ.

#[derive(Clone)]
pub struct Prng {
    state: u32,
}

impl Prng {
    pub fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    pub fn next(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b79f5);
        let mut z = self.state;
        z = (z ^ (z >> 15)).wrapping_mul(z | 1);
        z ^= z.wrapping_add((z ^ (z >> 7)).wrapping_mul(z | 61));
        ((z ^ (z >> 14)) as u32) as f64 / 4294967296.0
    }
}

pub fn create_prng(seed: u32) -> Prng {
    Prng::new(seed)
}

/// Deterministic hash of a string, for deriving per-stem noise seeds. Like the TS
/// original this hashes UTF-16 code units, not Unicode scalar values.
pub fn hash_seed(text: &str) -> u32 {
    let mut hash = 2166136261u32;
    for unit in text.encode_utf16() {
        hash ^= unit as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash
}
