//! A read-only index of the physical recipe list. The LP's equivalence
//! classes cannot be used here: two interchangeable modules are two quotes.
//! Keep one product description per family and only the exceptional ranks.
mod candidates;
pub(crate) use candidates::RecipeValues;

use super::families::{Family, Slots, Walk};
use metatorio_core::{
    BeaconConfig, Context, Fuel, IdWithQuality, LocalActivity, Location, ModuleConfig,
    RecipeMechanic,
};
use metatorio_factorio_project::{MechanicId, RuntimeError, check_solve_cancelled};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

struct Claim {
    site: Option<Location>,
    recipe: LocalActivity,
    disabled: bool,
}

struct Hole {
    // Position at which this rank disappears from the additional list.
    next: usize,
    // Disabled configurations also disappear from the full candidate IDs.
    removed: usize,
}

struct Product {
    first: usize,
    len: usize,
    holes: Vec<Hole>,
    site: Option<Location>,
    machine: IdWithQuality,
    qualities: Vec<IdWithQuality>,
    beacons: Vec<Vec<BeaconConfig>>,
    fuels: Vec<Option<Arc<Fuel>>>,
    slots: Slots,
    allowed: Vec<IdWithQuality>,
}

pub(crate) struct RecipeIndex {
    plan: Option<Box<candidates::Plan>>,
    next: usize,
    claims: HashMap<String, Vec<Claim>>,
    products: Vec<Product>,
    failure: Option<RuntimeError>,
}

fn overflow() -> RuntimeError {
    RuntimeError::InvalidOperation(
        "物理配置数超出了可编号范围，无法返回准确的逐项报价。可使用自动规划或减少枚举种类。",
    )
}

impl RecipeIndex {
    pub fn new(located: bool) -> Self {
        Self {
            // Match the full candidate IDs, including gaps at installed rows.
            next: usize::from(located),
            plan: None,
            claims: HashMap::new(),
            products: Vec::new(),
            failure: None,
        }
    }

    pub fn exclude(&mut self, site: Option<Location>, recipe: LocalActivity, disabled: bool) {
        self.claims
            .entry(recipe.references().recipe.expect("recipe claim").id.clone())
            .or_default()
            .push(Claim {
                site,
                recipe,
                disabled,
            });
    }

    pub(super) fn collect(&mut self, ctx: &Context, family: Family<'_>, site: Option<&Location>) {
        if self.failure.is_none() {
            self.failure = self.push(ctx, family, site).err();
        }
    }

    pub(super) fn fail(&mut self, reason: String) {
        self.failure
            .get_or_insert(RuntimeError::InvalidValue(reason));
    }
    pub fn finish(mut self) -> Result<Self, RuntimeError> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        self.claims = HashMap::new();
        Ok(self)
    }

    fn push(
        &mut self,
        ctx: &Context,
        family: Family<'_>,
        site: Option<&Location>,
    ) -> Result<(), RuntimeError> {
        let slots = family.slots.count();
        if slots == usize::MAX {
            return Err(overflow());
        }
        let variants = family
            .qualities
            .checked_mul(family.beacons.len())
            .and_then(|n| n.checked_mul(family.fuels.len()))
            .ok_or_else(overflow)?;
        let count = slots.checked_mul(variants).ok_or_else(overflow)?;
        if count == 0 {
            return Ok(());
        }
        let qualities = (0..family.qualities)
            .map(|q| IdWithQuality::new(family.name, super::quality_name(ctx, q)))
            .collect::<Vec<_>>();
        let mut omitted = BTreeMap::<usize, bool>::new();
        // Inverse of visit_candidates: module multiset, quality, towers, fuel.
        if let Some(rows) = self.claims.get(family.name) {
            let allowed = &family.allowed_modules;
            let distinct = allowed.iter().collect::<HashSet<_>>().len() == allowed.len();
            for Claim {
                site: place,
                recipe,
                disabled,
            } in rows
            {
                let fields = recipe.references();
                if place.as_ref() != site || fields.machine != Some(&family.machine) {
                    continue;
                }
                let config = fields.modules.expect("recipe loadout");
                let Some(q) = qualities.iter().position(|k| Some(k) == fields.recipe) else {
                    continue;
                };
                let Some(b) = family.beacons.iter().position(|t| *t == config.beacons) else {
                    continue;
                };
                let eligible = family
                    .fuels
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.as_deref() == fields.fuel);
                if eligible.clone().next().is_none() {
                    continue;
                }
                let mut mark = |rank: usize| {
                    for (i, _) in eligible.clone() {
                        let at = rank * variants
                            + (q * family.beacons.len() + b) * family.fuels.len()
                            + i;
                        *omitted.entry(at).or_default() |= *disabled;
                    }
                };
                let installed = &config.modules;
                if distinct {
                    if let Some(rank) = family.slots.rank(allowed, installed) {
                        mark(rank)
                    }
                } else {
                    // Legacy inputs may repeat a module ID. All matching physical
                    // ranks must be excluded, not just the first occurrence.
                    matching_ranks(family.slots, allowed, installed, mark)?;
                }
            }
        }
        let mut removed = 0;
        let holes = omitted
            .into_iter()
            .enumerate()
            .map(|(i, (rank, disabled))| {
                removed += usize::from(disabled);
                Hole {
                    next: rank - i,
                    removed,
                }
            })
            .collect::<Vec<_>>();
        let first = self.next;
        self.next = first.checked_add(count - removed).ok_or_else(overflow)?;
        if holes.len() != count {
            self.products.push(Product {
                first,
                len: count - holes.len(),
                holes,
                site: site.cloned(),
                machine: family.machine,
                qualities,
                beacons: family.beacons,
                fuels: family.fuels.to_vec(),
                slots: family.slots,
                allowed: family.allowed_modules,
            });
        }
        Ok(())
    }

    /// A sizing hint for temporary module vectors. Generated IDs are
    /// owned strings. Wide families should use smaller transport batches.
    pub(crate) fn largest_loadout_bytes(&self) -> usize {
        self.products
            .iter()
            .map(|p| {
                let largest = p
                    .allowed
                    .iter()
                    .map(|id| size_of::<IdWithQuality>() + id.id.len() + id.quality.len())
                    .max()
                    .unwrap_or(0);
                largest.saturating_mul(p.slots.capacity)
            })
            .max()
            .unwrap_or(0)
            .max(self.plan.as_ref().map_or(0, |p| p.manual_bytes()))
    }

    /// Select a physical window in generator order. Filtering by recipe
    /// changes page offsets, never the ID of a configuration.
    pub fn visit(
        &self,
        filter: Option<&str>,
        mut skip: usize,
        mut take: usize,
        mut emit: impl FnMut(MechanicId, Option<&Location>, LocalActivity) -> Result<(), RuntimeError>,
    ) -> Result<usize, RuntimeError> {
        let mut total = 0;
        for product in &self.products {
            check_solve_cancelled()?;
            if filter.is_some_and(|s| !product.qualities[0].id.contains(s)) {
                continue;
            }
            total += product.len;
            if skip >= product.len || take == 0 {
                skip = skip.saturating_sub(product.len);
                continue;
            }
            let n = take.min(product.len - skip);
            for index in skip..skip + n {
                if index.is_multiple_of(256) {
                    check_solve_cancelled()?;
                }
                let (id, row) = product.select(index);
                emit(id, product.site.as_ref(), row)?;
            }
            take -= n;
            skip = 0;
        }
        if let Some(plan) = &self.plan {
            total += plan.visit_manual(filter, skip, take, emit)?;
        }
        Ok(total)
    }
}

impl Product {
    fn holes_before(&self, index: usize) -> usize {
        self.holes.partition_point(|h| h.next <= index)
    }

    fn select(&self, index: usize) -> (MechanicId, LocalActivity) {
        let before = self.holes_before(index);
        let removed = if before == 0 {
            0
        } else {
            self.holes[before - 1].removed
        };
        let rank = index + before;
        let id = MechanicId((self.first + (rank - removed)) as u64);
        let fuel = self.fuels[rank % self.fuels.len()].as_deref().cloned();
        let pitch = rank / self.fuels.len();
        let beacons = self.beacons[pitch % self.beacons.len()].clone();
        let q = pitch / self.beacons.len();
        let recipe = self.qualities[q % self.qualities.len()].clone();
        let modules = self
            .slots
            .materialize(q / self.qualities.len(), &self.allowed);
        (
            id,
            LocalActivity::recipe(RecipeMechanic {
                recipe,
                machine: self.machine.clone(),
                module_config: ModuleConfig { modules, beacons },
                fuel,
            }),
        )
    }
}

// With repeated IDs several physical ranks can match one installed row.
// Follow only its possible prefixes. A matched row and an incompatible
// prefix can both skip all extensions, including a tall empty machine.
fn matching_ranks(
    slots: Slots,
    allowed: &[IdWithQuality],
    installed: &[IdWithQuality],
    mut mark: impl FnMut(usize),
) -> Result<(), RuntimeError> {
    if installed.len() > slots.capacity {
        return Ok(());
    }
    let mut visited = 0usize;
    slots.walk(&[], |rank, load| {
        if visited.is_multiple_of(256) && check_solve_cancelled().is_err() {
            return Walk::Stop;
        }
        visited += 1;
        if load.matches(allowed, installed) {
            mark(rank);
            Walk::SkipExtensions
        } else if load.may_contain(allowed, installed) {
            Walk::Continue
        } else {
            Walk::SkipExtensions
        }
    });
    check_solve_cancelled()
}

#[cfg(all(test, feature = "highs"))]
mod rank_tests {
    use super::*;

    #[test]
    fn repeated_module_ids_skip_only_incompatible_branches() {
        let allowed = ["a", "b", "a", "a", "b"].map(IdWithQuality::from);
        let slots = Slots::new(allowed.len(), 6);
        let mut physical = HashMap::<_, Vec<usize>>::new();
        slots.visit(&[], |i, row| {
            physical
                .entry(row.materialize(&allowed))
                .or_default()
                .push(i);
            true
        });
        for (installed, expected) in physical {
            let mut actual = Vec::new();
            matching_ranks(slots, &allowed, &installed, |i| actual.push(i)).unwrap();
            assert_eq!(actual, expected, "{installed:?}");
        }

        // 2,872,408,791 ranks. An installed empty row is exactly the root.
        let tall = Slots::new(allowed.len(), 200);
        let mut actual = Vec::new();
        matching_ranks(tall, &allowed, &[], |i| actual.push(i)).unwrap();
        assert_eq!(actual, [0]);
    }
}
