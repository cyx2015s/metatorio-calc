//! Keep physical enumerations independent of the optimization projection.
//!
//! Once module arrays alone would cost more than the shared cache, try to
//! prove repeated effects before allocating all of them. A successful group
//! stores only a common template and the ordinals of its witnesses. Explicit
//! rows are dealt with first, so disabled configurations cannot hide an
//! eligible alias, and enabled manual choices keep their own identity.
//!
//! Rows in these temporary LPs are metadata (machine, recipe, location, towers,
//! fuel). All budget metrics use only these fields, the *expanded* flow and
//! the cost. Always call physical() before domain expansion and restore()
//! before a winning or zero-load support row leaves the LP. An optional
//! physical index maps all recipe alternatives to actual solved activities.
//! Only the selected representative can carry a positive load.

use super::families::{
    Family, Slots, Unranked,
    effects::{self, CACHE_BYTES},
};
use super::fluids::LocalInputs;
use crate::id::MechanicId;
use metatorio_core::mechanic::{ModuleEffectKey, module_effect};
use metatorio_core::{
    Context, IdWithQuality, LocalActivity, LocatedMechanic, Location, ModuleConfig,
};
use metatorio_tasks as control;
use std::{borrow::Cow, ops::Range, sync::Arc};

pub(crate) enum Enumeration {
    Physical,
    RecipesOnly,
    Index(Box<super::RecipeIndex>),
    ForSolve(Packed),
}

#[derive(Default)]
pub(crate) struct Packed {
    prices: Option<Box<super::RecipeIndex>>,
    pending: Vec<(Option<Location>, LocalActivity, Witnesses)>,
    failure: Option<String>,
    force_physical: bool,
    // Ranges are disjoint, appended in LP order, and keyed by actual IDs.
    // Ordinary factory candidate IDs start at zero, universe IDs at one.
    ranges: Vec<(u64, Witnesses)>,
}

pub(super) struct Witnesses {
    slots: Slots,
    allowed: Arc<[IdWithQuality]>,
    pub(super) ordinals: Ordinals,
}

// Raw effect bits -> (physical witness, local position in the solved group).
// Built only for paged candidate prices. Shared by compatible groups.
pub(super) type Inverse = std::collections::HashMap<ModuleEffectKey, (usize, usize)>;

/// Most large groups need just a range. Only exact effect aliases require
/// a list of representative physical ordinals (shared by unaffected groups).
#[derive(Clone)]
pub(super) enum Ordinals {
    All(Range<usize>),
    Distinct {
        ranks: Arc<[usize]>,
        inverse: Option<Arc<Inverse>>,
    },
    Unranked(Arc<[Unranked]>),
}

impl Ordinals {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::All(range) => range.len(),
            Self::Distinct { ranks, .. } => ranks.len(),
            Self::Unranked(runs) => runs.len(),
        }
    }
}

impl Enumeration {
    pub fn exhaustive() -> Self {
        Self::ForSolve(Packed {
            force_physical: true,
            ..Default::default()
        })
    }

    /// Consumers selecting individual equipment may distinguish different
    /// physical tiles even when every current linear coefficient is identical.
    pub(super) fn exhaustive_physical(&self) -> bool {
        matches!(self, Self::ForSolve(packed) if packed.force_physical)
    }

    pub fn for_solve() -> Self {
        Self::ForSolve(Packed::default())
    }

    pub(crate) fn for_prices(prices: super::RecipeIndex) -> Self {
        Self::ForSolve(Packed {
            prices: Some(Box::new(prices)),
            ..Default::default()
        })
    }

    pub(crate) fn into_prices(
        self,
        values: super::RecipeValues,
    ) -> Result<super::RecipeIndex, crate::RuntimeError> {
        let Self::ForSolve(packed) = self else {
            unreachable!()
        };
        packed.prices.expect("candidate price index").settle(values)
    }

    pub(super) fn exclude_recipes<'a>(
        &mut self,
        disabled: impl Iterator<Item = &'a LocalActivity>,
        site: Option<&Location>,
    ) {
        let index = match self {
            Self::Index(index) => index.as_mut(),
            Self::ForSolve(packed) => {
                let Some(index) = packed.prices.as_deref_mut() else {
                    return;
                };
                index
            }
            _ => return,
        };
        for m in disabled {
            if m.components().recipe.is_some() {
                index.exclude(site.cloned(), m.clone(), true);
            }
        }
    }

    pub(crate) fn prices_mut(&mut self) -> Option<&mut super::RecipeIndex> {
        match self {
            Self::ForSolve(packed) => packed.prices.as_deref_mut(),
            _ => None,
        }
    }

    pub fn physical_rows(recipes_only: bool) -> Self {
        if recipes_only {
            Self::RecipesOnly
        } else {
            Self::Physical
        }
    }

    pub fn recipes_only(&self) -> bool {
        matches!(self, Self::RecipesOnly | Self::Index(_))
    }

    /// A family is either completely represented or completely enumerated.
    /// The size check only chooses an algorithm. It never limits slot counts.
    pub(super) fn defer(
        &mut self,
        ctx: &Context,
        family: &Family,
        inputs: &mut LocalInputs,
        location: Option<&Location>,
    ) -> bool {
        let Self::ForSolve(packed) = self else {
            return false;
        };
        let before = packed.pending.len();
        let deferred = Self::defer_into(packed, ctx, family, inputs, location);
        if packed.failure.is_none()
            && let Some(index) = &mut packed.prices
            && let Err(error) = index.record_family(
                ctx,
                family,
                location,
                inputs,
                deferred.then_some(&packed.pending[before..]),
            )
        {
            packed.failure = Some(error.to_string());
        }
        deferred
    }

    fn defer_into(
        packed: &mut Packed,
        ctx: &Context,
        family: &Family,
        inputs: &mut LocalInputs,
        location: Option<&Location>,
    ) -> bool {
        if packed.failure.is_some() {
            return true;
        }
        let kinds = family.allowed_modules.len();
        if kinds == 0 || family.slots.capacity == 0 {
            return false;
        }
        let count = family.slots.count();
        if packed.force_physical {
            // The explicit physical baseline must never silently substitute
            // a quotient, even when Vec<LocalActivity> cannot address all rows.
            let n = count
                .saturating_mul(family.qualities)
                .saturating_mul(family.beacons.len())
                .saturating_mul(family.fuels.len());
            if n > isize::MAX as usize / size_of::<LocalActivity>() {
                packed.failure = Some(format!(
                    "{}（{}）的物理候选列表超出本机可寻址范围，无法完整枚举。请改用优化规划器或减少插件种类。",
                    family.name, family.machine.id
                ));
                return true;
            }
            return false;
        }
        // C(m+s,m) multisets of s slots over m real kinds and a vacancy.
        // Across them, m / (m+1) of all slots hold an IdWithQuality.
        let bytes = count
            .saturating_mul(family.slots.capacity)
            .saturating_mul(kinds)
            .saturating_mul(size_of::<IdWithQuality>())
            / (kinds + 1);
        if bytes <= CACHE_BYTES {
            return false;
        }
        let first = packed.pending.len();
        packed.failure = packed.defer_family(ctx, family, inputs, location).err();
        if packed.failure.is_none() {
            // A zero-net catalyst may never introduce a grade. Search
            // representatives, not the possibly unrankable physical product.
            inputs.observe(ctx, family, |check| {
                for (_, template, witnesses) in &packed.pending[first..] {
                    for i in 0..witnesses.ordinals.len() {
                        if i % 256 == 0 && control::check_cancelled().is_err() {
                            return;
                        }
                        let mut row = template.clone();
                        witnesses.fill(i, &mut row);
                        if !check(row) {
                            return;
                        }
                    }
                }
            });
        }
        true
    }

    /// A thermal-fuel machine needs an earlier pass to discover possible
    /// operating points. Do not keep those provisional rows: the next pass
    /// may have new eligible fuels. Reuse the same exact witnesses here.
    pub(super) fn probe_grades(
        &mut self,
        ctx: &Context,
        family: &Family,
        inputs: &mut LocalInputs,
    ) {
        // Pricing also needs this pass when a thermal inlet exists. The
        // search for temperatures may group exact equivalents even though
        // every individual load is still addressable in the final index.
        let mut temporary;
        let packed = match self {
            Self::ForSolve(packed) => packed,
            Self::Index(_) => {
                temporary = Packed::default();
                &mut temporary
            }
            _ => return inputs.observe(ctx, family, |check| family.visit_candidates(ctx, check)),
        };
        if inputs.missing_grades(ctx, family).is_empty() {
            return;
        }
        let from = packed.pending.len();
        if Self::defer_into(packed, ctx, family, inputs, None) {
            packed.pending.truncate(from);
            let failure = packed.failure.clone();
            if let Self::Index(index) = self
                && let Some(reason) = failure
            {
                index.fail(reason);
            }
            return;
        }
        inputs.observe(ctx, family, |check| family.visit_candidates(ctx, check));
    }

    #[cfg(feature = "highs")]
    pub(crate) fn into_failure(self) -> Option<String> {
        match self {
            Self::ForSolve(packed) => packed.failure,
            _ => None,
        }
    }

    /// Append after matching enabled/disabled manual rows. Otherwise compact
    /// descriptors would spuriously compare equal to an empty machine.
    pub fn append(
        &mut self,
        mut next: u64,
        mut emit: impl FnMut(MechanicId, Option<&Location>, LocalActivity),
    ) -> Result<(), crate::RuntimeError> {
        let Self::ForSolve(packed) = self else {
            return Ok(());
        };
        if let Some(reason) = packed.failure.take() {
            return Err(crate::RuntimeError::InvalidValue(reason));
        }
        if let Some(index) = &mut packed.prices {
            index.finish_direct(next as usize)?;
        }
        for (location, template, witnesses) in packed.pending.drain(..) {
            let n = witnesses.ordinals.len();
            let entry_bytes = if location.is_some() {
                size_of::<crate::document::UniverseMechanicEntry>()
            } else {
                size_of::<LocalActivity>()
            };
            if (next as usize).saturating_add(n) > isize::MAX as usize / entry_bytes {
                return Err(crate::RuntimeError::InvalidValue(
                    "候选列表超出本机可寻址范围，无法完整展开。请减少参与枚举的插件种类。"
                        .to_owned(),
                ));
            }
            packed.ranges.push((next, witnesses));
            for _ in 0..n {
                if next % 256 == 0 {
                    crate::solve::check_solve_cancelled()?;
                }
                emit(MechanicId(next), location.as_ref(), template.clone());
                next += 1;
            }
        }
        Ok(())
    }

    fn lookup(&self, id: MechanicId) -> Option<(&Witnesses, usize)> {
        let Self::ForSolve(packed) = self else {
            return None;
        };
        let i = packed.ranges.partition_point(|(start, _)| *start <= id.0);
        let (first, rows) = packed.ranges.get(i.checked_sub(1)?)?;
        let offset = (id.0 - first) as usize;
        (offset < rows.ordinals.len()).then_some((rows, offset))
    }

    pub fn physical<'a>(
        &self,
        id: MechanicId,
        metadata: &'a LocalActivity,
    ) -> Cow<'a, LocalActivity> {
        let mut row = Cow::Borrowed(metadata);
        if let Some((witnesses, offset)) = self.lookup(id) {
            witnesses.fill(offset, row.to_mut());
        }
        row
    }

    pub fn restore(&self, id: MechanicId, row: &mut LocalActivity) {
        if let Some((witnesses, offset)) = self.lookup(id) {
            witnesses.fill(offset, row);
        }
    }

    pub fn restore_located(&self, id: MechanicId, row: &mut LocatedMechanic) {
        if let LocatedMechanic::Local(local) = row {
            self.restore(id, &mut local.mechanic);
        }
    }

    /// Keep the original batch expansion for normal-sized enumerations.
    /// A packed witness is materialized only for validation and expansion.
    pub fn expand<'a>(
        &self,
        rows: impl Iterator<Item = (MechanicId, &'a LocalActivity)> + Clone,
        ctx: &Context,
        validate: bool,
    ) -> Result<metatorio_core::Expansion<MechanicId>, crate::RuntimeError> {
        use metatorio_core::expand::expand;
        if !self.compact() {
            if validate {
                for (id, row) in rows.clone() {
                    crate::validate::configured_machine(ctx.prototype, id, row)?;
                }
            }
            return Ok(expand(rows, ctx));
        }
        let mut out = metatorio_core::Expansion::default();
        for (id, row) in rows {
            if id.0 % 256 == 0 {
                crate::solve::check_solve_cancelled()?;
            }
            let actual = self.physical(id, row);
            if validate {
                crate::validate::configured_machine(ctx.prototype, id, &actual)?;
            }
            if let Some(variable) = metatorio_core::expand::expand_one(id, actual.components(), ctx)
            {
                out.variables.push(variable);
            }
        }
        Ok(out)
    }

    pub fn compact(&self) -> bool {
        matches!(self, Self::ForSolve(packed) if !packed.ranges.is_empty())
    }
}

impl Witnesses {
    fn fill(&self, offset: usize, row: &mut LocalActivity) {
        let config = row.modules_mut().expect("packed family has modules");
        config.modules = match &self.ordinals {
            Ordinals::All(r) => self.slots.materialize(r.start + offset, &self.allowed),
            Ordinals::Distinct { ranks, .. } => {
                self.slots.materialize(ranks[offset], &self.allowed)
            }
            Ordinals::Unranked(rows) => rows[offset].materialize(&self.allowed),
        };
    }
}

impl Packed {
    fn defer_family(
        &mut self,
        ctx: &Context,
        family: &Family,
        inputs: &LocalInputs,
        location: Option<&Location>,
    ) -> Result<(), String> {
        let budget = effects::CACHE_ROWS;
        let modules: Vec<_> = family
            .allowed_modules
            .iter()
            .map(|id| module_effect(ctx, id).unwrap_or_default())
            .collect();
        let aliases =
            family.slots.count() == usize::MAX || effects::repeated_pair(&modules, budget);
        let allowed: Arc<[_]> = family.allowed_modules.as_slice().into();
        let indexed = self.prices.is_some()
            && family.slots.count() != usize::MAX
            && matches!(family.operation, super::families::Operation::Recipe { .. });
        let mut common = None;
        for q in 0..family.qualities {
            let activity = family.activity(ctx, q);
            for beacons in &family.beacons {
                for fuel in family.fuels {
                    control::check_cancelled()?;
                    // Enabled manual rows are always reinserted separately,
                    // including one with the same IDs as a disabled row.
                    let excluded = effects::exclusions(
                        inputs.disabled().chain(inputs.retained().iter().copied()),
                        &activity,
                        beacons,
                        fuel.as_deref(),
                    );
                    let select =
                        || select_ordinals(family, &modules, &excluded, aliases, indexed, budget);
                    let specific;
                    let choices = if excluded.is_empty() {
                        if common.is_none() {
                            common = Some(select()?);
                        }
                        common.as_deref().unwrap()
                    } else {
                        specific = select()?;
                        specific.as_slice()
                    };
                    for ordinals in choices {
                        let template = activity
                            .with_loadout(
                                ModuleConfig {
                                    modules: Vec::new(),
                                    beacons: beacons.clone(),
                                },
                                fuel.as_deref().cloned(),
                            )
                            .expect("loadout family");
                        self.pending.push((
                            location.cloned(),
                            template,
                            Witnesses {
                                slots: family.slots,
                                allowed: allowed.clone(),
                                ordinals: ordinals.clone(),
                            },
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

fn select_ordinals(
    family: &Family,
    modules: &[metatorio_data::types::Effect],
    excluded: &[Vec<IdWithQuality>],
    aliases: bool,
    indexed: bool,
    budget: usize,
) -> Result<Vec<Ordinals>, String> {
    if aliases && indexed {
        // Reuse the exact raw keys computed by the prefix walk. Replaying
        // every representative here would visit all its occupied slots again.
        let table = effects::collect(family, modules, excluded, budget, |ordinal, raw| {
            let key = raw.key();
            (key, (key, ordinal))
        })?;
        if table.complete {
            if table.combos.is_empty() {
                return Ok(vec![]);
            }
            let mut inverse = Inverse::with_capacity(table.combos.len());
            let mut ranks = Vec::with_capacity(table.combos.len());
            for (i, (key, ordinal)) in table.combos.into_iter().enumerate() {
                if i.is_multiple_of(1024) {
                    control::check_cancelled()?;
                }
                inverse.insert(key, (ordinal, i));
                ranks.push(ordinal);
            }
            return Ok(vec![Ordinals::Distinct {
                ranks: ranks.into(),
                inverse: Some(Arc::new(inverse)),
            }]);
        }
    } else if aliases {
        let table = effects::collect(family, modules, excluded, budget, |ordinal, raw| {
            (raw.key(), ordinal)
        })?;
        if table.complete {
            if table.combos.is_empty() {
                return Ok(Vec::new());
            }
            return Ok(vec![match table.unranked {
                Some(runs) => Ordinals::Unranked(runs),
                None => Ordinals::Distinct {
                    ranks: table.combos.into(),
                    inverse: None,
                },
            }]);
        }
    }

    // When sharing cannot be proven within the cache budget, retain all
    // physical loads in order. Split only at actual physical exclusions.
    // This also handles repeated, identical IDs in older preference lists.
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut gap = |ordinal| {
        if start < ordinal {
            ranges.push(Ordinals::All(start..ordinal));
        }
        start = ordinal + 1;
    };
    let kinds = &family.allowed_modules;
    if !excluded.is_empty()
        && kinds.iter().collect::<std::collections::HashSet<_>>().len() == kinds.len()
    {
        let mut holes: Vec<_> = excluded
            .iter()
            .filter_map(|row| family.slots.rank(kinds, row))
            .collect();
        holes.sort_unstable();
        holes.dedup();
        for ordinal in holes {
            gap(ordinal);
        }
    } else if !excluded.is_empty() {
        family.slots.visit(&[], |ordinal, load| {
            if ordinal % 256 == 0 && control::check_cancelled().is_err() {
                return false;
            }
            if excluded
                .iter()
                .any(|m| load.matches(&family.allowed_modules, m))
            {
                gap(ordinal);
            }
            true
        });
    }
    let count = family.slots.count();
    if start < count {
        ranges.push(Ordinals::All(start..count));
    }
    Ok(ranges)
}
