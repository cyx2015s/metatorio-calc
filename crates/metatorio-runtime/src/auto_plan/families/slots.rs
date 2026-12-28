//! A physical loadout is a multiset of at most s allowed modules. Keep one
//! cursor, not a count vector for every leaf of the Cartesian product.

use metatorio_core::IdWithQuality;
use metatorio_core::mechanic::ModuleEffects;
use metatorio_data::types::Effect;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Slots {
    pub capacity: usize,
    kinds: usize,
}

struct Run {
    index: usize,
    copies: usize,
    // The exact sum through this run, so backtracking never subtracts
    // floats. Always add one module at a time, in document order.
    through: ModuleEffects,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Walk {
    Continue,
    SkipExtensions,
    Stop,
}

/// When C(k+s,k) does not fit a machine word, the exact quotient can
/// still fit. Store the run list of each distinct representative instead
/// of assigning a physical rank which could overflow.
#[derive(Debug)]
pub(crate) struct Unranked(Box<[(usize, usize)]>);

impl Unranked {
    pub fn materialize(&self, allowed: &[IdWithQuality]) -> Vec<IdWithQuality> {
        self.0
            .iter()
            .flat_map(|&(i, n)| std::iter::repeat_n(&allowed[i], n))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Load<'a> {
    runs: &'a [Run],
    filled: usize,
}

impl Load<'_> {
    fn modules<'a>(self, allowed: &'a [IdWithQuality]) -> impl Iterator<Item = &'a IdWithQuality> {
        self.runs
            .iter()
            .flat_map(move |r| std::iter::repeat_n(&allowed[r.index], r.copies))
    }

    pub fn materialize(self, allowed: &[IdWithQuality]) -> Vec<IdWithQuality> {
        let mut modules = Vec::with_capacity(self.filled);
        modules.extend(self.modules(allowed).cloned());
        modules
    }

    pub fn matches(self, allowed: &[IdWithQuality], modules: &[IdWithQuality]) -> bool {
        modules.len() == self.filled && self.modules(allowed).eq(modules)
    }

    pub fn unranked(self) -> Unranked {
        Unranked(self.runs.iter().map(|r| (r.index, r.copies)).collect())
    }

    pub fn prefix(self) -> Option<(usize, usize)> {
        self.runs.last().map(|run| (self.filled, run.index))
    }

    /// A legacy module list can repeat an ID. For existence checks take
    /// the earliest admissible index of each physical module. All suffixes
    /// possible at a later equal ID are also possible at that first index.
    /// The caller has already pruned noncanonical parents.
    pub(super) fn first_extension(self, allowed: &[IdWithQuality]) -> bool {
        let Some((last, prefix)) = self.runs.split_last() else {
            return true;
        };
        let start = prefix.last().map_or(0, |run| run.index);
        last.copies > 1 || !allowed[start..last.index].contains(&allowed[last.index])
    }

    pub fn may_contain(self, allowed: &[IdWithQuality], disabled: &[IdWithQuality]) -> bool {
        disabled.len() >= self.filled && self.matches(allowed, &disabled[..self.filled])
    }

    pub fn effect(self) -> ModuleEffects {
        self.runs.last().map(|r| r.through).unwrap_or_default()
    }
}

impl Slots {
    pub fn new(kinds: usize, capacity: usize) -> Self {
        Self { capacity, kinds }
    }

    /// Visit in lexicographic count order, including all partially filled
    /// machines. Every advance adds exactly one physical module after at
    /// most one pop. No recursion, allocations per leaf or depth per socket.
    /// Pass empty effects when only the physical modules are needed.
    pub fn visit(self, effects: &[Effect], mut visit: impl FnMut(usize, Load<'_>) -> bool) {
        self.walk(effects, |ordinal, load| {
            if visit(ordinal, load) {
                Walk::Continue
            } else {
                Walk::Stop
            }
        });
    }

    /// Pruned traversal for callers able to prove equivalence of an entire
    /// subtree. Ordinals refer to the *unpruned* physical order. For
    /// unrankable families use Load::unranked(), never a saturated rank.
    pub fn walk(self, effects: &[Effect], mut visit: impl FnMut(usize, Load<'_>) -> Walk) {
        debug_assert!(effects.is_empty() || effects.len() == self.kinds);
        let mut runs: Vec<Run> = Vec::new();
        let mut free = self.capacity;
        let mut ordinal = 0usize;
        loop {
            let load = Load {
                runs: &runs,
                filled: self.capacity - free,
            };
            let step = visit(ordinal, load);
            if step == Walk::Stop || self.kinds == 0 || self.capacity == 0 {
                return;
            }
            let index = if free > 0 && step != Walk::SkipExtensions {
                self.kinds - 1
            } else {
                let Some(last) = runs.pop() else { return };
                // A nonempty prefix may only be extended with its last
                // module kind or a later kind, in catalogue order.
                if free > 0 {
                    ordinal = ordinal
                        .saturating_add(Self::new(self.kinds - last.index, free).count() - 1);
                }
                if last.index == 0 {
                    return;
                }
                free += last.copies;
                last.index - 1
            };
            let through = if effects.is_empty() {
                ModuleEffects::default()
            } else {
                runs.last().map(|r| r.through).unwrap_or_default() + effects[index]
            };
            if let Some(last) = runs.last_mut().filter(|r| r.index == index) {
                last.copies += 1;
                last.through = through;
            } else {
                runs.push(Run {
                    index,
                    copies: 1,
                    through,
                });
            }
            free -= 1;
            ordinal = ordinal.saturating_add(1);
        }
    }

    /// Number of physical multisets C(m+s,m), saturated for reporting.
    /// Never bound the iterator by this value. Saturated counts force
    /// representatives to retain runs instead of using ordinal lookup.
    pub fn count(self) -> usize {
        let small = self.capacity.min(self.kinds);
        let big = self.capacity.max(self.kinds) as u128;
        let mut n = 1u128;
        for i in 1..=small as u128 {
            let Some(product) = n.checked_mul(big + i) else {
                return usize::MAX;
            };
            n = product / i;
            if n >= usize::MAX as u128 {
                return usize::MAX;
            }
        }
        n as usize
    }

    /// Inverse of materialize for a catalogue of distinct module IDs.
    /// Never sort the user's array: physical identity includes the order.
    pub fn rank(self, allowed: &[IdWithQuality], modules: &[IdWithQuality]) -> Option<usize> {
        debug_assert_eq!(allowed.len(), self.kinds);
        if modules.len() > self.capacity {
            return None;
        }
        let mut ordinal = 0usize;
        let mut first = 0usize;
        for (depth, module) in modules.iter().enumerate() {
            first += allowed[first..].iter().position(|id| id == module)?;
            // All fills using only later kinds precede this prefix.
            let suffix = Self::new(self.kinds - first - 1, self.capacity - depth);
            ordinal = ordinal.checked_add(suffix.count())?;
        }
        (ordinal < usize::MAX).then_some(ordinal)
    }

    /// Recover a winner without retaining counts for every column. There
    /// are C(k+s,k) loadouts using only the final k module kinds. Find
    /// the shortest such suffix containing our ordinal, peel off its first
    /// module and repeat on the remaining sockets.
    fn runs_at(self, mut ordinal: usize, mut emit: impl FnMut(usize, usize)) {
        let mut left = self.capacity;
        let mut kinds = self.kinds;
        while ordinal > 0 {
            let mut lo = 0;
            let mut hi = kinds;
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if Self::new(mid, left).count() <= ordinal {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if lo == 0 {
                // All remaining copies are the last kind. Avoid a rank
                // calculation for each position of a tall single-kind fill.
                emit(self.kinds - 1, ordinal);
                break;
            }
            ordinal -= Self::new(lo, left).count();
            kinds = hi;
            emit(self.kinds - kinds, 1);
            left -= 1;
        }
    }

    pub fn effect_at(self, ordinal: usize, effects: &[Effect]) -> ModuleEffects {
        debug_assert_eq!(effects.len(), self.kinds);
        let mut raw = ModuleEffects::default();
        self.runs_at(ordinal, |i, n| {
            // Reproduce the same prefix state as the forward walk.
            for _ in 0..n {
                raw = raw + effects[i];
            }
        });
        raw
    }

    pub fn materialize(self, ordinal: usize, allowed: &[IdWithQuality]) -> Vec<IdWithQuality> {
        debug_assert_eq!(allowed.len(), self.kinds);
        let mut modules = Vec::new();
        self.runs_at(ordinal, |i, n| {
            modules.extend(std::iter::repeat_n(&allowed[i], n).cloned());
        });
        modules
    }
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn catalogue(n: usize) -> Vec<IdWithQuality> {
        (0..n).map(|i| IdWithQuality::from(i.to_string())).collect()
    }

    #[test]
    fn availability_visits_every_physical_load_once_even_with_repeated_module_ids() {
        // A legacy duplicate cannot simply be removed from the catalogue:
        // both [a,b] and [b,a] are physical layouts with independent exclusions.
        let allowed = ["a", "b", "a", "b", "b", "c", "a"].map(IdWithQuality::from);
        let slots = Slots::new(allowed.len(), 5);
        let mut expected = HashSet::new();
        slots.visit(&[], |_, load| {
            expected.insert(load.materialize(&allowed));
            true
        });
        slots.walk(&[], |_, load| {
            if !load.first_extension(&allowed) {
                return Walk::SkipExtensions;
            }
            assert!(expected.remove(&load.materialize(&allowed)));
            Walk::Continue
        });
        assert!(expected.is_empty());
    }

    #[test]
    fn each_small_slot_assignment_has_one_multiset_including_empty_positions() {
        // Independent oracle: label each physical slot, then forget slot order.
        for modules in 0..=7usize {
            for slots in 0..=4usize {
                let mut expected = HashSet::new();
                for mut code in 0..(modules + 1).pow(slots as u32) {
                    let mut counts = vec![0; modules];
                    for _ in 0..slots {
                        let option = code % (modules + 1);
                        if option != modules {
                            counts[option] += 1;
                        }
                        code /= modules + 1;
                    }
                    expected.insert(counts);
                }
                let pool = Slots::new(modules, slots);
                let allowed = catalogue(modules);
                let effects: Vec<_> = (0..modules)
                    .map(|i| Effect {
                        speed: if i % 2 == 0 { 0.1 } else { -0.3 },
                        quality: (i as f64 - 2.) * 0.03,
                        ..Default::default()
                    })
                    .collect();
                assert_eq!(pool.count(), expected.len());
                let mut previous = None;
                pool.visit(&effects, |ordinal, load| {
                    let values = load.materialize(&allowed);
                    assert_eq!(pool.materialize(ordinal, &allowed), values);
                    assert_eq!(pool.rank(&allowed, &values), Some(ordinal));
                    let mut counts = vec![0; modules];
                    let mut speed = 0.;
                    let mut quality_ticks = 0i64;
                    for m in &values {
                        let i = m.id.parse::<usize>().unwrap();
                        counts[i] += 1;
                        speed += effects[i].speed;
                        // Independently add this fixture's 0.03 increments.
                        quality_ticks += (i as i64 - 2) * 300;
                    }
                    let recovered = pool.effect_at(ordinal, &effects);
                    assert_eq!(recovered.key(), load.effect().key());
                    for raw in [recovered, load.effect()] {
                        assert_eq!(raw.total().speed.to_bits(), speed.to_bits());
                        assert_eq!(
                            raw.total().quality.to_bits(),
                            (quality_ticks as f64 / 10000.).to_bits()
                        );
                    }
                    if let Some(p) = previous.take() {
                        assert!(p < counts);
                    } else {
                        assert!(values.is_empty());
                    }
                    assert!(expected.remove(&counts));
                    previous = Some(counts);
                    true
                });
                assert!(expected.is_empty());
            }
        }
    }

    #[test]
    fn slot_count_and_catalogue_size_never_change_physical_capacity() {
        for (m, s, count) in [
            (2, 25, 351),
            (3, 17, 1140),
            (3, 24, 2925),
            (3, 25, 3276),
            (6, 0, 1),
            (6, 6, 924),
            (6, 7, 1716),
            (6, 30, 1_947_792),
            (1, usize::from(u16::MAX), 65536),
        ] {
            let slots = Slots::new(m, s);
            let allowed = catalogue(m);
            assert_eq!(slots.count(), count);
            assert_eq!(
                slots.materialize(count - 1, &allowed),
                vec![allowed[0].clone(); s]
            );
            // A full machine of any one type is still reachable.
            for i in 0..m {
                let last = Slots::new(m - i, s).count() - 1;
                assert_eq!(
                    slots.materialize(last, &allowed),
                    vec![allowed[i].clone(); s]
                );
            }
            let mut visited = 0;
            slots.visit(&[], |i, _| {
                assert_eq!(visited, i);
                visited += 1;
                true
            });
            assert_eq!(visited, count);
        }
        let huge = Slots::new(usize::MAX, usize::MAX);
        assert_eq!(huge.count(), usize::MAX);
        let mut visited = 0;
        huge.visit(&[], |_, _| {
            visited += 1;
            visited < 3
        });
        assert_eq!(visited, 3);
    }
}
