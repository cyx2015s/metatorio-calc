use std::{cmp::Reverse, collections::BinaryHeap};

// Paths of similar cost dominate this queue. Keep their exact order
// (score, remaining distance estimate, arrival state) in smaller heaps.
// A move can *lower* the total estimate, so buckets can reopen at any
// time. Long paths and heavily contested tiles retain full cost keys.
pub(super) struct Open {
    active: u64,
    lanes: [BinaryHeap<Reverse<u64>>; 64],
    high: BinaryHeap<Reverse<(u32, u32, usize)>>,
}

impl Default for Open {
    fn default() -> Self {
        Self {
            active: 0,
            lanes: std::array::from_fn(|_| BinaryHeap::new()),
            high: BinaryHeap::new(),
        }
    }
}

impl Open {
    #[inline]
    pub(super) fn push(&mut self, score: u32, h: u32, s: usize) {
        let i = (score >> 6) as usize;
        if i >= 64 {
            self.high.push(Reverse((score, h, s)));
        } else {
            // h <= score. Four states per tile, including the rim,
            // fit into 32 bits under the board area cap.
            debug_assert!(h <= score && s <= u32::MAX as usize);
            let key = (u64::from(score) << 48) | (u64::from(h) << 32) | s as u64;
            self.active |= 1 << i;
            self.lanes[i].push(Reverse(key));
        }
    }
    #[inline]
    pub(super) fn pop(&mut self) -> Option<(u32, u32, usize)> {
        if self.active == 0 {
            return self.high.pop().map(|v| v.0);
        }
        let i = self.active.trailing_zeros() as usize;
        let lane = &mut self.lanes[i];
        let Reverse(key) = lane.pop()?;
        if lane.is_empty() {
            self.active &= self.active - 1;
        }
        Some((
            (key >> 48) as u32,
            (key >> 32) as u16 as u32,
            key as u32 as usize,
        ))
    }

    pub(super) fn clear(&mut self) {
        while self.active != 0 {
            self.lanes[self.active.trailing_zeros() as usize].clear();
            self.active &= self.active - 1;
        }
        self.high.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_full_key_order_including_reopened_buckets() {
        let mut queue = Open::default();
        let mut reference = BinaryHeap::new();
        for pass in 0..30usize {
            for (i, score) in [91, 4095, 4096, 65537, 63, 64, 92, 0, 91, 91, 2049, 1056]
                .into_iter()
                .enumerate()
            {
                let h = score / 2 + (pass % 2) as u32 * (score / 2);
                let s = (7 * i + pass) * 7919;
                queue.push(score, h, s);
                reference.push(Reverse((score, h, s)));
            }
            for _ in 0..5 {
                assert_eq!(queue.pop(), reference.pop().map(|v| v.0));
            }
        }
        while let Some(Reverse(key)) = reference.pop() {
            assert_eq!(queue.pop(), Some(key));
        }
        assert_eq!(queue.pop(), None);
        for key in [63, 64, 1789, 4096, 8000] {
            queue.push(key, 0, 4);
        }
        queue.clear();
        assert_eq!(queue.pop(), None);
    }
}
