//! Cache typical groups. Larger groups keep a seed, a sparse set of added
//! ordinals and the inputs to the same module iterator as full enumeration.
//! Cache size affects how often a price is recomputed, never eligibility.

use super::*;
use metatorio_core::mechanic::ModuleEffects;
use metatorio_data::store::PrototypeGroup;
use metatorio_data::{CraftingMachineComponent, RecipeComponent};
use metatorio_factorio_candidates::families::{Family, effects};

pub(in crate::column_gen) struct EffectCache(pub(super) usize);

impl Default for EffectCache {
    fn default() -> Self {
        // Shared by all planets in a solve. Every group still needs a seed.
        Self(effects::CACHE_ROWS)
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
fn effective(
    operation: Operation,
    bonus: f64,
    beacons: &[Effect],
    mut raw: ModuleEffects,
) -> Effect {
    for &effect in beacons {
        raw = raw + effect;
    }
    match operation {
        Operation::Recipe { recipe, machine } => recipe_effects(machine, recipe, bonus, raw),
        Operation::Mining(drill) => mining_effects(drill, bonus, raw),
    }
}

#[derive(Clone)]
pub(super) struct Table {
    pub(super) combos: Arc<[ComboCandidate]>,
    pub(super) unranked: Option<Arc<[Unranked]>>,
    pub(super) replay: Option<Box<Replay>>,
}

impl EffectCache {
    pub(super) fn compile(
        &mut self,
        family: &Family,
        modules: &[Effect],
        beacons: &[Effect],
        bonus: f64,
        excluded: Vec<Vec<IdWithQuality>>,
    ) -> Result<Table, String> {
        let count = family.slots.count();
        let effects::Loadouts {
            combos,
            complete: cached,
            unranked,
        } = effects::collect(family, modules, &excluded, self.0, |ordinal, raw| {
            let effective = effective(family.operation, bonus, beacons, raw);
            (
                effect_key(&effective),
                ComboCandidate { ordinal, effective },
            )
        })?;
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
        Ok(Table {
            combos: combos.into(),
            unranked,
            replay,
        })
    }
}

impl PricingGroup<'_> {
    /// Cached rows have dense indices. A replay group's seed is indexed zero
    /// as usual, its remaining indices are the original physical ordinals.
    /// No Vec, mask or table is indexed by a potentially huge replay ordinal.
    pub(super) fn visit_choices(
        &self,
        scalar_ctx: Option<&Context>,
        include_added: bool,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(usize, bool, Option<Effect>, Option<Load<'_>>),
    ) {
        let Some(data) = self.loadouts() else {
            for (idx, &added) in self.added.iter().enumerate() {
                if idx % 256 == 0 && cancelled() {
                    return;
                }
                if include_added || !added {
                    visit(idx, added, None, None);
                }
            }
            return;
        };
        for (idx, combo) in data.combos.iter().enumerate() {
            if idx % 256 == 0 && cancelled() {
                return;
            }
            if include_added || !self.added[idx] {
                visit(idx, self.added[idx], Some(combo.effective), None);
            }
        }
        let Some(replay) = &data.replay else { return };
        let operation = scalar_ctx.and_then(|ctx| {
            let id = self.recipe()?;
            Some(Operation::Recipe {
                recipe: ctx
                    .prototype
                    .get(PrototypeGroup::Recipe, &id.id)?
                    .component::<RecipeComponent>()?,
                machine: ctx
                    .prototype
                    .entity(&self.machine()?.id)?
                    .component::<CraftingMachineComponent>()?,
            })
        });
        let modules = if operation.is_some() {
            replay.modules.as_ref()
        } else {
            &[]
        };
        data.slots.visit(modules, |ordinal, load| {
            if ordinal % 256 == 0 && cancelled() {
                return false;
            }
            if ordinal <= data.combos[0].ordinal {
                return true;
            }
            let added = !replay.added.is_empty() && replay.added.contains(&ordinal);
            if (!include_added && added)
                || replay
                    .excluded
                    .iter()
                    .any(|m| load.matches(&data.allowed_modules, m))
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
