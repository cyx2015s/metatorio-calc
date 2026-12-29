//! A price address is not a solver column. Physical IDs follow the original
//! uncompressed enumeration, including non-recipes. Solve IDs skip the packed
//! families, append manual additions, then append their exact representatives.
//! Keep only scalar LP results and the correspondence, never a priced row,
//! expanded flow or cloned module vector per physical configuration.

use super::*;
use crate::auto_plan::{
    families::Operation,
    fluids::LocalInputs,
    for_solve::{Inverse, Ordinals, Witnesses},
};
use metatorio_core::mechanic::module_effect;
use metatorio_data::types::Effect;
use std::ops::Range;

fn mismatch() -> RuntimeError {
    RuntimeError::InvalidOperation("配方物理配置与候选模型不一致，无法可靠分配产量和约化成本")
}

#[derive(Default)]
pub(crate) struct RecipeValues(Vec<(f64, f64)>);

impl RecipeValues {
    pub fn record(
        &mut self,
        id: MechanicId,
        amount: f64,
        reduced: f64,
    ) -> Result<(), RuntimeError> {
        let i = id.0 as usize;
        if self.0.len() <= i {
            self.0.resize(i + 1, (0., f64::NAN));
        }
        // A recipe has one unfixed activity. Do not silently overwrite a
        // coefficient if a future expansion starts returning multiple columns.
        if !self.0[i].1.is_nan() || !reduced.is_finite() || !amount.is_finite() {
            return Err(mismatch());
        }
        self.0[i] = (amount, reduced);
        Ok(())
    }

    fn activity(&self, id: usize) -> Option<(f64, f64)> {
        self.0.get(id).copied().filter(|(_, rc)| rc.is_finite())
    }

    fn get(&self, id: usize, owner: bool) -> Result<(f64, f64), RuntimeError> {
        let (amount, rc) = self.activity(id).ok_or_else(mismatch)?;
        Ok((if owner { amount } else { 0. }, rc))
    }
}

struct Extra {
    id: MechanicId,
    column: usize,
    site: Option<Location>,
    recipe: LocalActivity,
}

pub(super) struct Plan {
    // A family not in held has a contiguous direct LP interval.
    direct: Vec<usize>,
    held: BTreeMap<usize, PackedFamily>,
    manual: Vec<Extra>,
    next: usize,
    pending: usize,
    // Used only while building; a retained mining row that was already
    // generated does not occupy a second ID in the physical order.
    retained_mines: Vec<(Option<Location>, LocalActivity)>,
    values: RecipeValues,
}

impl Plan {
    pub(super) fn visit_manual(
        &self,
        filter: Option<&str>,
        mut skip: usize,
        mut take: usize,
        mut emit: impl FnMut(MechanicId, Option<&Location>, LocalActivity) -> Result<(), RuntimeError>,
    ) -> Result<usize, RuntimeError> {
        let mut total = 0;
        for extra in &self.manual {
            check_solve_cancelled()?;
            if filter.is_some_and(|s| {
                !extra
                    .recipe
                    .references()
                    .recipe
                    .expect("manual recipe")
                    .id
                    .contains(s)
            }) {
                continue;
            }
            total += 1;
            if skip > 0 {
                skip -= 1;
            } else if take > 0 {
                emit(extra.id, extra.site.as_ref(), extra.recipe.clone())?;
                take -= 1;
            }
        }
        Ok(total)
    }

    pub(super) fn manual_bytes(&self) -> usize {
        self.manual
            .iter()
            .map(|r| {
                r.recipe
                    .references()
                    .modules
                    .expect("manual loadout")
                    .modules
                    .iter()
                    .map(|id| size_of::<IdWithQuality>() + id.id.len() + id.quality.len())
                    .sum()
            })
            .max()
            .unwrap_or(0)
    }
}

// A packed interval can either retain every physical rank or share one
// representative for equal ordered sums. An equivalent unused row has the
// exact same reduced cost, but must never inherit the representative's load.
enum Mapping {
    All(Range<usize>),
    Shared(Arc<Inverse>),
}
struct Segment {
    offset: usize,
    mapping: Mapping,
}

struct PackedFamily {
    modules: Vec<Effect>,
    variants: Vec<Vec<Segment>>,
    installed: HashMap<usize, (usize, bool)>,
}

impl PackedFamily {
    fn new(
        product: &Product,
        ctx: &Context,
        pending: &[(Option<Location>, LocalActivity, Witnesses)],
        mut offset: usize,
    ) -> Result<Self, RuntimeError> {
        let modules: Vec<_> = product
            .allowed
            .iter()
            .map(|id| module_effect(ctx, id).unwrap_or_default())
            .collect();
        let variants = product.qualities.len() * product.beacons.len() * product.fuels.len();
        let mut groups: Vec<Vec<Segment>> = (0..variants).map(|_| Vec::new()).collect();
        for (_, template, witnesses) in pending {
            check_solve_cancelled()?;
            let v = product.variant(template).ok_or_else(mismatch)?;
            let mapping = match &witnesses.ordinals {
                Ordinals::All(span) => Mapping::All(span.clone()),
                Ordinals::Unranked(_) => return Err(overflow()),
                Ordinals::Distinct {
                    inverse: Some(table),
                    ..
                } => Mapping::Shared(table.clone()),
                Ordinals::Distinct { inverse: None, .. } => return Err(mismatch()),
            };
            groups[v].push(Segment { offset, mapping });
            offset += witnesses.ordinals.len();
        }
        Ok(Self {
            modules,
            variants: groups,
            installed: HashMap::new(),
        })
    }

    fn resolve(
        &self,
        product: &Product,
        rank: usize,
        start: usize,
    ) -> Result<(usize, bool), RuntimeError> {
        if let Some(saved) = self.installed.get(&rank) {
            return Ok(*saved);
        }
        let v = rank % self.variants.len();
        let load = rank / self.variants.len();
        for segment in &self.variants[v] {
            let first = start + segment.offset;
            match &segment.mapping {
                Mapping::All(span) if span.contains(&load) => {
                    return Ok((first + (load - span.start), true));
                }
                Mapping::All(_) => continue,
                Mapping::Shared(table) => {
                    let key = product.slots.effect_at(load, &self.modules).key();
                    let &(representative, i) = table.get(&key).ok_or_else(mismatch)?;
                    return Ok((first + i, representative == load));
                }
            }
        }
        Err(mismatch())
    }
}

impl Product {
    fn variant(&self, row: &LocalActivity) -> Option<usize> {
        let fields = row.references();
        let recipe = fields.recipe?;
        let modules = fields.modules?;
        if fields.machine? != &self.machine {
            return None;
        }
        let q = self.qualities.iter().position(|id| id == recipe)?;
        let b = self.beacons.iter().position(|t| *t == modules.beacons)?;
        let f = self
            .fuels
            .iter()
            .position(|e| e.as_deref() == fields.fuel)?;
        Some((q * self.beacons.len() + b) * self.fuels.len() + f)
    }
}

impl RecipeIndex {
    pub(crate) fn for_candidates(located: bool) -> Self {
        let mut index = Self::new(located);
        index.plan = Some(Box::new(Plan {
            next: index.next,
            direct: vec![],
            held: BTreeMap::new(),
            manual: vec![],
            pending: 0,
            retained_mines: vec![],
            values: RecipeValues::default(),
        }));
        index
    }

    pub(in crate::auto_plan) fn record_family(
        &mut self,
        ctx: &Context,
        family: &Family,
        site: Option<&Location>,
        inputs: &LocalInputs,
        pending: Option<&[(Option<Location>, LocalActivity, Witnesses)]>,
    ) -> Result<(), RuntimeError> {
        if matches!(family.operation, Operation::Mining(_)) {
            if pending.is_some() {
                self.count_mine(ctx, family, site, inputs)?;
            }
        } else {
            let i = self.products.len();
            self.push(ctx, family.clone(), site)?;
            let plan = self.plan.as_mut().unwrap();
            if let Some(product) = self.products.get(i) {
                plan.direct.push(plan.next);
                if let Some(rows) = pending {
                    plan.held
                        .insert(i, PackedFamily::new(product, ctx, rows, plan.pending)?);
                } else {
                    plan.next = plan.next.checked_add(product.len).ok_or_else(overflow)?;
                }
            }
        }
        if let Some(rows) = pending {
            let plan = self.plan.as_mut().unwrap();
            for (_, _, witnesses) in rows {
                plan.pending = plan
                    .pending
                    .checked_add(witnesses.ordinals.len())
                    .ok_or_else(overflow)?;
            }
        }
        Ok(())
    }

    // Only deferred drills are absent from the direct enumeration. No mine
    // needs an actual quote. Count its eligible ranks solely to retain gaps
    // before later planets or appended recipes. A huge final suffix is harmless.
    fn count_mine(
        &mut self,
        ctx: &Context<'_>,
        family: &Family,
        site: Option<&Location>,
        inputs: &LocalInputs,
    ) -> Result<(), RuntimeError> {
        let n = family.slots.count();
        let variants = family.beacons.len() * family.fuels.len();
        let count = n.saturating_mul(variants);
        if count == usize::MAX {
            self.next = usize::MAX;
            return Ok(());
        }
        let mut excluded = HashSet::new();
        for (m, disabled) in inputs
            .disabled()
            .map(|m| (m, true))
            .chain(inputs.retained().iter().map(|&m| (m, false)))
        {
            let row = m.components();
            if row.resource.map(String::as_str) != Some(family.name)
                || row.machine != Some(&family.machine)
            {
                continue;
            }
            let config = row.modules.expect("drill loadout");
            let Some(b) = family.beacons.iter().position(|t| *t == config.beacons) else {
                continue;
            };
            let Some(f) = family
                .fuels
                .iter()
                .position(|e| e.as_deref() == row.references().fuel)
            else {
                continue;
            };
            let load = &config.modules;
            if family.slots.rank(&family.allowed_modules, load).is_none() {
                continue;
            }
            if disabled {
                matching_ranks(family.slots, &family.allowed_modules, load, |rank| {
                    excluded.insert(rank * variants + b * family.fuels.len() + f);
                })?;
            } else if inputs.exclusions.find(ctx, m).is_none() {
                // An enabled twin of an excluded drill will be appended as
                // manual work. It did not keep a rank in the physical family.
                self.plan
                    .as_mut()
                    .unwrap()
                    .retained_mines
                    .push((site.cloned(), m.clone()));
            }
        }
        self.next = self.next.saturating_add(count - excluded.len());
        Ok(())
    }

    // Account for non-recipes, including fixed, transport and thermal rows.
    // This cursor follows the same insertion sites as the complete enumerator.
    pub(crate) fn align_direct(&mut self, next: usize) -> Result<(), RuntimeError> {
        let plan = self.plan.as_mut().unwrap();
        self.next = self
            .next
            .saturating_add(next.checked_sub(plan.next).ok_or_else(mismatch)?);
        plan.next = next;
        Ok(())
    }

    pub(crate) fn record_manual(
        &mut self,
        row: Option<(Option<&Location>, &LocalActivity)>,
    ) -> Result<(), RuntimeError> {
        check_solve_cancelled()?;
        let plan = self.plan.as_mut().unwrap();
        let column = plan.next;
        plan.next += 1;
        if let Some((site, m)) = row {
            if let Some(recipe) = m.references().recipe {
                // An enabled copy of a disabled configuration was explicitly
                // re-added at the end, rather than generated at its usual rank.
                let disabled = self.claims.get(&recipe.id).is_some_and(|claims| {
                    claims
                        .iter()
                        .any(|c| c.disabled && c.site.as_ref() == site && c.recipe == *m)
                });
                if !disabled {
                    for (&i, held) in &mut plan.held {
                        let product = &self.products[i];
                        if product.site.as_ref() != site {
                            continue;
                        }
                        let Some(v) = product.variant(m) else {
                            continue;
                        };
                        let mut first = true;
                        matching_ranks(
                            product.slots,
                            &product.allowed,
                            &m.references().modules.ok_or_else(mismatch)?.modules,
                            |rank| {
                                held.installed
                                    .insert(rank * held.variants.len() + v, (column, first));
                                first = false;
                            },
                        )?;
                        if !first {
                            return Ok(());
                        }
                    }
                }
                if self.next == usize::MAX {
                    return Err(overflow());
                }
                plan.manual.push(Extra {
                    id: MechanicId(self.next as u64),
                    column,
                    site: site.cloned(),
                    recipe: m.clone(),
                });
            } else if m.components().resource.is_some()
                && plan
                    .retained_mines
                    .iter()
                    .any(|(s, v)| s.as_ref() == site && v == m)
            {
                return Ok(());
            }
        }
        self.next = self.next.saturating_add(1);
        Ok(())
    }

    pub(in crate::auto_plan) fn finish_direct(&mut self, start: usize) -> Result<(), RuntimeError> {
        let plan = self.plan.as_mut().unwrap();
        if plan.next != start {
            return Err(mismatch());
        }
        plan.retained_mines = Vec::new();
        Ok(())
    }

    pub(in crate::auto_plan) fn settle(
        mut self,
        values: RecipeValues,
    ) -> Result<Self, RuntimeError> {
        let plan = self.plan.as_mut().unwrap();
        // An unfinished manual draft can occupy a candidate ID without
        // producing an LP activity. Match the unpaged report: omit only its
        // price row and leave the IDs of following activities untouched.
        plan.manual
            .retain(|entry| values.activity(entry.column).is_some());
        plan.values = values;
        self.finish()
    }

    pub(crate) fn value(&self, id: MechanicId) -> Result<(f64, f64), RuntimeError> {
        let plan = self.plan.as_deref().ok_or_else(mismatch)?;
        if let Ok(i) = plan.manual.binary_search_by_key(&id.0, |row| row.id.0) {
            return plan.values.get(plan.manual[i].column, true);
        }
        let at = id.0 as usize;
        let i = self
            .products
            .partition_point(|p| p.first <= at)
            .checked_sub(1)
            .ok_or_else(mismatch)?;
        let product = &self.products[i];
        let index = at - product.first;
        if index >= product.len {
            return Err(mismatch());
        }
        let (column, owner) = if let Some(held) = plan.held.get(&i) {
            held.resolve(product, index + product.holes_before(index), plan.next)?
        } else {
            (plan.direct[i] + index, true)
        };
        plan.values.get(column, owner)
    }
}
