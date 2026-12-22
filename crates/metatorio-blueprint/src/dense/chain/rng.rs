//! Same deterministic stream for sequence pairs and bank placement.
#[derive(Clone, Copy)]
pub(super) struct Random(u64);
impl Random {
    pub(super) fn new(seed: u32) -> Self {
        Self(0x61b53cae9f07d2d3 ^ u64::from(seed))
    }
    pub(super) fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    pub(super) fn shuffle<T>(&mut self, seq: &mut [T]) {
        for i in (1..seq.len()).rev() {
            seq.swap(i, self.index(i + 1));
        }
    }
}
