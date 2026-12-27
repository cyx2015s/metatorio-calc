//! Cache typical groups. Larger groups keep a seed, a sparse set of added
//! ordinals and the inputs to the same module iterator as full enumeration.
//! Cache size affects how often a price is recomputed, never eligibility.

use super::*;
use crate::auto_plan::families::{Family, Load, Walk};
use metatorio_data::store::PrototypeGroup;
use metatorio_data::{CraftingMachineComponent, RecipeComponent};

pub(in crate::column_gen) struct EffectCache(pub(super) usize);

impl Default for EffectCache {
    fn default() -> Self {
        // Shared by all planets in a solve. Every group still needs a seed.
        Self(32 * 1024 * 1024 / size_of::<ComboCandidate>())
    }
}

#[derive(Debug, Clone)]
pub(super) struct Replay {
    modules: Arc<[Effect]>,
    beacons: Arc<[Effect]>,
    bonus: f64,
    excluded: Vec<Vec<IdWithQuality>>,
    pub(super) added: HashSet<usize>,
}

// Do not add a pre-summed beacon term or multiply a module by its count.
// One ULP of reassociation can change a net fluid grade.
fn effective(operation: Operation, bonus: f64, beacons: &[Effect], mut raw: Effect) -> Effect {
    for &effect in beacons {
        raw = raw + effect;
    }
    match operation {
        Operation::Recipe { recipe, machine } => recipe_effects(machine, recipe, bonus, raw),
        Operation::Mining(drill) => mining_effects(drill, bonus, raw),
    }
}

/// Compare physical configurations before effect deduplication. A different
/// module producing exactly the same effect may still be allowed.
pub(super) fn exclusions(
    disabled: &[&Mechanic],
    activity: &Activity,
    machine: &IdWithQuality,
    beacons: &[BeaconConfig],
    fuel: Option<&Fuel>,
) -> Vec<Vec<IdWithQuality>> {
    disabled
        .iter()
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
            (&probe == *m).then(|| config.modules.clone())
        })
        .collect()
}

#[derive(Clone)]
pub(super) struct Table {
    pub(super) combos: Arc<[ComboCandidate]>,
    pub(super) replay: Option<Box<Replay>>,
}

// A repeated two-module effect is a cheap hint that suffix sharing may
// pay off. A miss (or insufficient cache) simply uses physical replay.
fn repeated_pair(modules: &[Effect], capacity: usize) -> bool {
    let m = modules.len();
    if m.saturating_mul(m.saturating_add(1)) / 2 > capacity {
        return false;
    }
    let mut seen = HashSet::new();
    modules.iter().enumerate().any(|(i, &a)| {
        modules[i..]
            .iter()
            .any(|&b| !seen.insert(effect_key(&(a + b))))
    })
}

// Exact prefix, *before* receiver caps, research or towers. The same number
// of free slots and last type imply the same permissible sorted suffixes.
// Repeating those additions on identical raw bits gives the same final
// column. This is pricing-only: for delayed groups the machine, tower plan,
// fuel and all eligible budget rows are fixed. Physical queries still
// enumerate each requested module identity.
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
            raw: [
                e.speed,
                e.consumption,
                e.quality,
                e.productivity,
                e.pollution,
            ]
            .map(f64::to_bits),
        })
    }
}

impl EffectCache {
    pub(super) fn compile(
        &mut self,
        family: &Family,
        modules: &[Effect],
        beacons: &[Effect],
        bonus: f64,
        excluded: Vec<Vec<IdWithQuality>>,
    ) -> Table {
        let count = family.slots.count();
        let fits = count <= self.0 || count == 1;
        let share = !fits && count != usize::MAX && repeated_pair(modules, self.0);
        let mut cached = fits || share;
        let mut prefixes = HashSet::new();
        let capacity = if fits { count } else { 1 };
        let mut seen = HashSet::with_capacity(if capacity > 1 { capacity } else { 0 });
        let mut combos = Vec::with_capacity(capacity);
        let mut visited = 0usize;
        family.slots.walk(modules, |ordinal, load| {
            // Ordinals can jump over many leaves at once.
            if visited % 256 == 0 && control::check_cancelled().is_err() {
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
                if prefixes.len() > self.0 {
                    cached = false;
                }
            }
            if excluded
                .iter()
                .any(|m| load.matches(&family.allowed_modules, m))
            {
                return Walk::Continue;
            }
            let effect = effective(family.operation, bonus, beacons, load.effect());
            if !cached || count == 1 || seen.insert(effect_key(&effect)) {
                combos.push(ComboCandidate {
                    ordinal,
                    effective: effect,
                });
            }
            if !cached || (share && combos.len() > self.0) {
                cached = false;
                combos.truncate(1);
                Walk::Stop
            } else {
                Walk::Continue
            }
        });
        drop(prefixes);
        drop(seen);
        self.0 = self.0.saturating_sub(combos.len());
        // The first eligible physical configuration (possibly after several
        // disabled ones) is always group index zero, including deferred seeds.
        let replay =
            (!cached && combos.first().is_some_and(|c| c.ordinal + 1 < count)).then(|| {
                Box::new(Replay {
                    modules: modules.into(),
                    beacons: beacons.into(),
                    bonus,
                    excluded,
                    added: HashSet::new(),
                })
            });
        Table {
            combos: combos.into(),
            replay,
        }
    }
}

impl PricingGroup {
    /// Cached rows have dense indices. A replay group's seed is indexed zero
    /// as usual, its remaining indices are the original physical ordinals.
    /// No Vec, mask or table is indexed by a potentially huge replay ordinal.
    pub(super) fn visit_loadouts(
        &self,
        scalar_ctx: Option<&Context>,
        include_added: bool,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(usize, bool, Option<Effect>, Option<Load<'_>>),
    ) {
        for (idx, combo) in self.combos.iter().enumerate() {
            if idx % 256 == 0 && cancelled() {
                return;
            }
            if include_added || !self.added[idx] {
                visit(idx, self.added[idx], Some(combo.effective), None);
            }
        }
        let Some(replay) = &self.replay else { return };
        let operation = scalar_ctx.and_then(|ctx| {
            let Activity::Recipe(id) = &self.activity else {
                return None;
            };
            Some(Operation::Recipe {
                recipe: ctx
                    .prototype
                    .get(PrototypeGroup::Recipe, &id.id)?
                    .component::<RecipeComponent>()?,
                machine: ctx
                    .prototype
                    .entity(&self.machine.id)?
                    .component::<CraftingMachineComponent>()?,
            })
        });
        let modules = if operation.is_some() {
            replay.modules.as_ref()
        } else {
            &[]
        };
        self.slots.visit(modules, |ordinal, load| {
            if ordinal % 256 == 0 && cancelled() {
                return false;
            }
            if ordinal <= self.combos[0].ordinal {
                return true;
            }
            let added = !replay.added.is_empty() && replay.added.contains(&ordinal);
            if (!include_added && added)
                || replay
                    .excluded
                    .iter()
                    .any(|m| load.matches(&self.allowed_modules, m))
            {
                return true;
            }
            let effect =
                operation.map(|op| effective(op, replay.bonus, &replay.beacons, load.effect()));
            visit(ordinal, added, effect, Some(load));
            true
        });
    }
}
