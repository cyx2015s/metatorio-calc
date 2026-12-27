//! Exact equality only. Full physical catalogues and quotes do not use this.
//! Over budget, the caller must revisit the physical sequence, never solve on
//! the partial table. Both enumerated LPs and delayed pricing use this rule.

use super::{Activity, Family, Load, Unranked, Walk};
use metatorio_core::{BeaconConfig, Fuel, IdWithQuality, Mechanic};
use metatorio_data::types::Effect;
use metatorio_solver::control;
use std::collections::HashSet;
use std::sync::Arc;

pub(crate) const CACHE_BYTES: usize = 32 * 1024 * 1024;

// Use the same grouping budget with or without a delayed pricing backend.
// The enumeration path keeps just the ordinal, with no duplicate effect vector.
pub(crate) const CACHE_ROWS: usize = CACHE_BYTES / size_of::<(usize, Effect)>();

/// Compare physical configurations before effect deduplication. A different
/// module producing exactly the same effect may still be allowed.
pub(crate) fn exclusions<'a>(
    disabled: impl IntoIterator<Item = &'a Mechanic>,
    activity: &Activity,
    machine: &IdWithQuality,
    beacons: &[BeaconConfig],
    fuel: Option<&Fuel>,
) -> Vec<Vec<IdWithQuality>> {
    disabled
        .into_iter()
        .filter_map(|m| {
            let refs = m.references();
            let config = refs.modules?;
            if refs.machine != Some(machine) || refs.fuel != fuel || config.beacons != beacons {
                return None;
            }
            let probe =
                activity
                    .clone()
                    .materialize(machine.clone(), config.clone(), fuel.cloned());
            (&probe == m).then(|| config.modules.clone())
        })
        .collect()
}

// A repeated two-module effect is a cheap hint that suffix sharing may
// pay off. A miss (or insufficient cache) simply uses physical replay.
pub(crate) fn repeated_pair(modules: &[Effect], capacity: usize) -> bool {
    let m = modules.len();
    if m.saturating_mul(m.saturating_add(1)) / 2 > capacity {
        return false;
    }
    let mut seen = HashSet::new();
    modules
        .iter()
        .enumerate()
        .any(|(i, &a)| modules[i..].iter().any(|&b| !seen.insert(raw_key(a + b))))
}

pub(crate) fn raw_key(e: Effect) -> [u64; 5] {
    [
        e.speed,
        e.consumption,
        e.quality,
        e.productivity,
        e.pollution,
    ]
    .map(f64::to_bits)
}

// Exact prefix, *before* receiver caps, research or towers. The same number
// of free slots and last type imply the same permissible sorted suffixes.
// Repeating those ordered additions on identical bits gives identical
// receiver inputs. Never compare partial sums after applying caps or rounding.
#[derive(Hash, PartialEq, Eq)]
struct Prefix {
    filled: usize,
    last: usize,
    raw: [u64; 5],
}

impl Prefix {
    fn new(load: Load<'_>, slots: usize) -> Option<Self> {
        let (filled, last) = load.prefix()?;
        if filled == slots {
            return None;
        }
        let e = load.effect();
        Some(Self {
            filled,
            last,
            raw: raw_key(e),
        })
    }
}

pub(crate) struct Loadouts<T> {
    pub combos: Vec<T>,
    pub complete: bool,
    pub unranked: Option<Arc<[Unranked]>>,
}

/// The projection must depend only on the ordered raw sum and on inputs
/// fixed throughout this family. Enumerated LPs keep all five raw components,
/// while pricing can compare effects after towers and receiver caps.
pub(crate) fn collect<K: std::hash::Hash + Eq, T>(
    family: &Family,
    modules: &[Effect],
    excluded: &[Vec<IdWithQuality>],
    budget: usize,
    project: impl Fn(usize, Effect) -> (K, T),
) -> Result<Loadouts<T>, String> {
    let count = family.slots.count();
    // A previous group's cache use cannot make a representable family
    // unavailable. Unlike ordinary replay, an unrankable family needs
    // physical witnesses for its winners even when the cache is exhausted.
    let wide = count == usize::MAX;
    let mut witnesses = wide.then(Vec::new);
    let budget = if wide { CACHE_ROWS } else { budget };
    let fits = count <= budget || count == 1;
    let share = wide || (!fits && repeated_pair(modules, budget));
    let capacity = if fits { count } else { 1 };
    let mut cached = fits || share;
    let mut prefixes = HashSet::new();
    let mut seen = HashSet::with_capacity(if capacity > 1 { capacity } else { 0 });
    let mut combos = Vec::with_capacity(capacity);
    let mut visited = 0usize;
    family.slots.walk(modules, |ordinal, load| {
        // Ordinals can jump over many leaves at once.
        if visited % 256 == 0 && control::check_cancelled().is_err() {
            cached = false;
            return Walk::Stop;
        }
        visited += 1;
        // Only a fully eligible subtree may stand in for another.
        // A disabled module must never erase an allowed module with
        // identical effects and a different ID.
        if share
            && let Some(key) = Prefix::new(load, family.slots.capacity)
            && !excluded
                .iter()
                .any(|m| load.may_contain(&family.allowed_modules, m))
        {
            if !prefixes.insert(key) {
                return Walk::SkipExtensions;
            }
            if prefixes.len() > budget {
                cached = false;
            }
        }
        if excluded
            .iter()
            .any(|m| load.matches(&family.allowed_modules, m))
        {
            return Walk::Continue;
        }
        let (key, row) = project(ordinal, load.effect());
        if !cached || count == 1 || seen.insert(key) {
            if let Some(runs) = &mut witnesses {
                runs.push(load.unranked());
            }
            combos.push(row);
        }
        if !cached || (share && combos.len() > budget) {
            cached = false;
            combos.truncate(1);
            Walk::Stop
        } else {
            Walk::Continue
        }
    });

    if wide && !cached {
        control::check_cancelled()?;
        return Err(format!(
            "{}（{}）的插件组合超过本机可编号范围，精确合并也超出可用缓存，无法安全回放所有装填。请减少参与枚举的插件种类。",
            family.name, family.machine.id
        ));
    }
    Ok(Loadouts {
        combos,
        complete: cached,
        unranked: witnesses.map(Arc::from),
    })
}
