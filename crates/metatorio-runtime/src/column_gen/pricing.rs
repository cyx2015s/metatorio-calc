//! A pending family stores its own witnesses: module configurations for
//! recipes/mining, or borrowed native operating points. Scalar, fully expanded
//! and frozen scans all feed the same reduced-cost and coverage checks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

mod providers;
pub(super) use providers::price_using;
pub use providers::{Algorithm, Decision, Expanded, Fast, Offer, Pricing, Proposal, Round, Scan};

use metatorio_core::expand::{
    RecipeProduct, RecipeTerms, mining_effects, quality_count, quality_limit, recipe_effects,
};
use metatorio_core::mechanic::module_effect;
use metatorio_core::quality::calc_quality_distribution;
use metatorio_core::{Accessibility, Context, DualVar, IdWithQuality, LocalActivity, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_data::types::{Effect, EnergySource};
use metatorio_solver::{AIndexMap, AIndexSet};
use metatorio_tasks as control;

mod loadouts;
mod modes;
use crate::auto_plan::families::effects::exclusions;
use crate::auto_plan::families::{Load, Operation, Slots, Unranked, visit_families};
#[cfg(test)]
use crate::auto_plan::fluids::LocalInputs;
use crate::auto_plan::{EnumerateOptions, candidates::Source, prepare_candidates};
pub(super) use loadouts::EffectCache;
use loadouts::Replay;
pub(super) use modes::Site;

#[derive(Debug, Clone)]
struct ComboCandidate {
    ordinal: usize,
    effective: Effect,
}

#[derive(Debug, Clone)]
struct RecipeItemOut {
    dual_vars: Vec<DualVar>,
    base: f64,
    prod: f64,
    affected_by_quality: bool,
}

/// 能源和吞吐可按倍率分解的配方。热缓冲器与显式燃料走完整展开。
#[derive(Debug, Clone)]
struct ScalableRecipe {
    recipe_quality: usize,
    returned_items: bool,
    returned_fixed: bool,
    fixed_cost: f64,
    heating_watts: f64,
    fixed_watts: f64,
    energy: Vec<(DualVar, f64)>,
    base_rate: f64,
    ingredients: Vec<(DualVar, f64)>,
    item_outputs: Vec<RecipeItemOut>,
    fixed_quality_outputs: Vec<(DualVar, f64, f64)>,
}

#[derive(Debug, Clone, Default)]
struct Support {
    inputs: AIndexSet<DualVar>,
    outputs: AIndexSet<DualVar>,
}

impl Support {
    fn include(&mut self, key: &DualVar, amount: f64) {
        let keys = if amount < 0. {
            &mut self.inputs
        } else if amount > 0. {
            &mut self.outputs
        } else {
            return;
        };
        if !keys.contains(key) {
            keys.insert(key.clone());
        }
    }
}

#[derive(Debug, Clone)]
enum PricingKernel<'s> {
    Scalable(ScalableRecipe, Loadouts),
    Expanded(Box<Support>, Loadouts),
    Frozen(Box<Support>, modes::Modes<'s>),
}

#[derive(Debug, Clone)]
pub(super) struct PricingGroup<'s> {
    /// A witness for family-constant components such as equipment. Never
    /// admit a template in place of a proposal's actual physical selection.
    pub(super) template: LocalActivity,
    added: Vec<bool>,
    kernel: PricingKernel<'s>,
}

#[derive(Debug, Clone)]
struct Loadouts {
    allowed_modules: Vec<IdWithQuality>,
    slots: Slots,
    replay: Option<Box<Replay>>,
    // Effective effects and slot counts are identical across recipe qualities.
    // Only the membership of the restricted master varies.
    combos: Arc<[ComboCandidate]>,
    unranked: Option<Arc<[Unranked]>>,
    expanded: Vec<PricingSlot>,
}

impl PricingGroup<'_> {
    #[inline]
    pub(super) fn machine(&self) -> &IdWithQuality {
        self.template
            .references()
            .machine
            .expect("family equipment")
    }

    #[inline]
    pub(super) fn recipe(&self) -> Option<&IdWithQuality> {
        self.template.references().recipe
    }

    fn loadouts(&self) -> Option<&Loadouts> {
        match &self.kernel {
            PricingKernel::Scalable(_, data) | PricingKernel::Expanded(_, data) => Some(data),
            PricingKernel::Frozen(..) => None,
        }
    }

    fn loadouts_mut(&mut self) -> Option<&mut Loadouts> {
        match &mut self.kernel {
            PricingKernel::Scalable(_, data) | PricingKernel::Expanded(_, data) => Some(data),
            PricingKernel::Frozen(..) => None,
        }
    }

    fn replays(&self) -> bool {
        self.loadouts().is_some_and(|data| data.replay.is_some())
    }

    pub(super) fn has_pending(&self) -> bool {
        self.replays() || self.added.contains(&false)
    }

    fn process(&self, idx: usize) -> Option<&metatorio_core::ProcessKey> {
        match &self.kernel {
            PricingKernel::Frozen(_, modes) => Some(modes.points[idx].key),
            _ => None,
        }
    }

    /// Only a one-sided local electricity rate can absorb the shadow
    /// price of gross draw into the per-watt price. Scalable recipes use
    /// -fixed_watts + operating_rate * (1 + consumption), with a nonnegative
    /// multiplier. Other families already record all signs in prepare_support.
    pub(super) fn electricity_is_load(&self) -> bool {
        match &self.kernel {
            PricingKernel::Scalable(recipe, _) => {
                recipe.fixed_watts.is_finite()
                    && recipe.fixed_watts >= 0.
                    && recipe.energy.iter().all(|(k, rate)| {
                        !matches!(k, DualVar::Electricity) || *rate <= 0. && rate.is_finite()
                    })
            }
            PricingKernel::Expanded(support, _) | PricingKernel::Frozen(support, _) => {
                !support.outputs.contains(&DualVar::Electricity)
            }
        }
    }

    /// A single local price is exact for both signs only if their slopes
    /// agree. Otherwise the complete pending family must certify one side.
    /// Pollution from a scalable recipe is the signed operating term times
    /// nonnegative consumption and pollution multipliers. Expanded families
    /// have already recorded both directions over every physical loadout.
    pub(super) fn meter_slope(
        &self,
        key: &DualVar,
        [input, output]: [f64; 2],
    ) -> Result<Option<f64>, String> {
        if input == output {
            return Ok(Some(input));
        }
        let directions = match key {
            DualVar::Electricity if self.electricity_is_load() => (true, false),
            DualVar::Electricity => {
                return Err(format!(
                    "{} 的延迟列无法确认用电方向，需要完整候选模型",
                    self.machine().id
                ));
            }
            DualVar::Pollution { .. } => match &self.kernel {
                PricingKernel::Scalable(recipe, _) => {
                    let Some((_, rate)) = recipe.energy.iter().find(|(k, _)| k == key) else {
                        return Ok(None);
                    };
                    (*rate < 0., *rate > 0.)
                }
                PricingKernel::Expanded(support, _) | PricingKernel::Frozen(support, _) => {
                    (support.inputs.contains(key), support.outputs.contains(key))
                }
            },
            _ => return Err(format!("延迟列无法为 {key:?} 计价，需要完整候选模型")),
        };
        match directions {
            (false, false) => Ok(None),
            (true, false) => Ok(Some(input)),
            (false, true) => Ok(Some(output)),
            (true, true) => Err(format!(
                "{} 的 {key:?} 可正可负，分向计量需要完整候选模型",
                self.machine().id
            )),
        }
    }

    pub(super) fn materialize(&self, combo_idx: usize) -> LocalActivity {
        self.materialize_choice(combo_idx, None)
    }

    fn materialize_choice(&self, idx: usize, load: Option<Load<'_>>) -> LocalActivity {
        let data = match &self.kernel {
            PricingKernel::Frozen(_, modes) => return modes.points[idx].materialize(),
            PricingKernel::Scalable(_, data) | PricingKernel::Expanded(_, data) => data,
        };
        let modules = match load {
            Some(load) => load.materialize(&data.allowed_modules),
            None => {
                if let Some(rows) = &data.unranked {
                    rows[idx].materialize(&data.allowed_modules)
                } else {
                    let ordinal = data.combos.get(idx).map_or(idx, |c| c.ordinal);
                    data.slots.materialize(ordinal, &data.allowed_modules)
                }
            }
        };
        let mut row = self.template.clone();
        row.modules_mut().expect("priced loadout").modules = modules;
        row
    }

    pub(super) fn mark_added(&mut self, idx: usize) -> bool {
        if let Some(added) = self.added.get_mut(idx) {
            !std::mem::replace(added, true)
        } else {
            self.loadouts_mut()
                .and_then(|d| d.replay.as_mut())
                .is_some_and(|r| r.added.insert(idx))
        }
    }

    /// A successful admission consumes a distinct selection and yields one
    /// real column. An invalid offer must not disappear from later scans.
    pub(super) fn admit(
        &mut self,
        idx: usize,
        ctx: &Context,
        costs: &crate::document::OrbitalTransportCosts,
    ) -> Result<(LocalActivity, metatorio_core::Flow, f64), String> {
        control::check_cancelled()?;
        if !self.mark_added(idx) {
            return Err("定价未完成：重复提交已进入主问题的配置".into());
        }
        let mechanic = self.materialize(idx);
        let (flow, cost) =
            physical_column(&mechanic, ctx, costs).ok_or("定价未完成：改善配置未能展开为生产列")?;
        Ok((mechanic, flow, cost))
    }

    pub(super) fn defer_seed(&mut self) {
        self.added[0] = false;
    }

    fn scalable_recipe(&self) -> Option<&ScalableRecipe> {
        let PricingKernel::Scalable(fast, _) = &self.kernel else {
            return None;
        };
        // A nearly cancelling catalyst can have enormous gross throughput
        // relative to its net row. Using gross terms would also inflate the
        // numerical tolerance and hide improving columns, even in Phase I.
        (!fast.returned_items && !fast.returned_fixed).then_some(fast)
    }

    /// Auxiliary conversions are constructed once, before pricing starts.
    /// Seed at most one real witness per newly discovered conversion key,
    /// shared across every group at this location. A zero-net catalyst is not
    /// evidence of a temperature, and must not enable a spurious cooling edge.
    fn prepare_support(
        &mut self,
        ctx: &Context,
        seeds: &mut Vec<LocalActivity>,
        seen: &mut HashSet<DualVar>,
    ) {
        if let PricingKernel::Scalable(fast, _) = &self.kernel {
            if fast.heating_watts > 0.0 && seen.insert(DualVar::Heat) && !self.added[0] {
                seeds.push(self.materialize(0));
                self.added[0] = true;
            }
            // Only a same-temperature fluid return could cancel in the seed
            // and become nonzero after productivity changes.
            if !fast.returned_fixed {
                return;
            }
        }
        let mut support = Support::default();
        let mut witnesses = Vec::new();
        self.visit_choices(
            None,
            true,
            || control::check_cancelled().is_err(),
            |idx, added, _, load| {
                let mechanic = self.materialize_choice(idx, load);
                let Some(var) = metatorio_core::expand::expand_one((), mechanic.components(), ctx)
                else {
                    return;
                };
                let mut witness = false;
                for (key, &amount) in &var.flow {
                    if matches!(self.kernel, PricingKernel::Expanded(..)) {
                        support.include(key, amount);
                    }
                    if matches!(
                        key,
                        DualVar::Heat | DualVar::HeatAt { .. } | DualVar::Fluid { .. }
                    ) && seen.insert(key.clone())
                    {
                        witness = true;
                    }
                }
                if witness && !added {
                    seeds.push(mechanic);
                    witnesses.push(idx);
                }
            },
        );
        if let PricingKernel::Expanded(out, _) = &mut self.kernel {
            **out = support;
        }
        for idx in witnesses {
            self.mark_added(idx);
        }
    }
}

fn norm_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0f64.to_bits()
    } else {
        v.to_bits()
    }
}

fn effect_key(e: &Effect) -> (u64, u64, u64, u64, u64) {
    (
        norm_f64_bits(e.speed),
        norm_f64_bits(e.productivity),
        norm_f64_bits(e.consumption),
        norm_f64_bits(e.quality),
        norm_f64_bits(e.pollution),
    )
}

/// Compile only the resources the scalar kernel knows how to price. New
/// machine energy terms take the ordinary expansion path until supported.
fn compile_recipe(
    ctx: &Context,
    template: &LocalActivity,
    recipe_quality: usize,
) -> Option<ScalableRecipe> {
    let terms = RecipeTerms::from_components(template.components(), ctx)?;
    let energy = terms.scalable_energy_flows()?;
    if energy.keys().any(|v| {
        !matches!(
            v,
            DualVar::Electricity
                | DualVar::Pollution { .. }
                | DualVar::ItemFuel { .. }
                | DualVar::FluidHeat { .. }
                | DualVar::FluidFuel { .. }
        )
    }) {
        return None;
    }

    let mut item_outputs = Vec::new();
    let mut fixed_quality_outputs = Vec::new();
    terms.for_each_product(|product| match product {
        RecipeProduct::Item(item, output) => {
            let dual_vars = if item.affected_by_quality {
                (0..quality_count(ctx).max(1))
                    .map(|q| terms.item_key(item, q))
                    .collect()
            } else {
                vec![terms.item_key(item, recipe_quality)]
            };
            item_outputs.push(RecipeItemOut {
                dual_vars,
                base: output.base,
                prod: output.productivity,
                affected_by_quality: item.affected_by_quality,
            });
        }
        RecipeProduct::Fluid(flow, output) => {
            fixed_quality_outputs.push((flow, output.base, output.productivity));
        }
        RecipeProduct::RocketCapacity(flow, capacity) => {
            fixed_quality_outputs.push((flow, capacity, capacity));
        }
    });

    let ingredients: Vec<_> = terms.ingredients().collect();
    let returned_items = !separate_item_flows(&ingredients, &item_outputs);
    let returned_fixed = fixed_quality_outputs
        .iter()
        .any(|(v, _, _)| ingredients.iter().any(|(i, _)| i == v));
    let base_rate = terms.base_rate;
    let fixed_watts = terms.fixed_watts;
    Some(ScalableRecipe {
        recipe_quality,
        returned_items,
        returned_fixed,
        fixed_cost: metatorio_core::instance_cost(ctx.prototype, template),
        heating_watts: metatorio_core::expand::mechanic_heating(ctx, template).max(0.0),
        fixed_watts,
        energy: energy.into_iter().collect(),
        base_rate,
        ingredients,
        item_outputs,
        fixed_quality_outputs,
    })
}

pub(super) struct SeedSet<'s> {
    pub seeds: Vec<LocalActivity>,
    pub unavailable: Option<String>,
    pub groups: Vec<PricingGroup<'s>>,
    pub recipe_seed_links: Vec<(usize, usize)>,
    pub raw_full_candidates: usize,
    pub total_unique_candidates: usize,
    pub coverage: crate::auto_plan::CandidateCoverage,
}

/// Keep a complete, de-duplicated set of affected loads in the master.
/// Ordinary groups may still price their empty seed again after deferral.
pub(super) fn enumerate_cached<'s>(
    store: &'s PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: &Accessibility,
    source: Source<'_>,
    cache: &mut EffectCache,
    site: Site<'_>,
) -> Result<SeedSet<'s>, String> {
    let mut probe = crate::auto_plan::Enumeration::for_solve();
    let mut pending = modes::Pending::new(&site, &source.inputs);
    let (environment, mut seeds, mut local, mut pool) = prepare_candidates(
        store,
        ctx,
        options,
        Some(accessibility),
        &mut probe,
        source,
        |point| pending.defer(point),
    )?;
    let mut groups = Vec::new();
    let delayed = pending.finish(ctx, &mut groups);
    let mut recipe_seed_links = Vec::new();
    let mut conversion_keys = HashSet::new();
    let mut raw_full_candidates = environment.fixed_aliases.saturating_add(delayed);
    let mut total_unique_candidates = delayed;
    let mut coverage = crate::auto_plan::CandidateCoverage::default();
    let mut unavailable = probe.into_failure();

    local.filter_generated(ctx, &mut seeds);
    // Only installed or admissible converters at this site can change a
    // burner's emissions. Look up each machine's compatibility once, never
    // multiply module combinations by individual fuels or their qualities.
    let mut fuels = HashSet::new();
    if site.price_emissions {
        for row in seeds.iter().chain(local.retained()) {
            if let Some((id, _)) = crate::solve::combustion::metered_supply(store, row) {
                fuels.insert(id.to_owned());
            }
        }
    }
    let mut metered = HashMap::new();
    raw_full_candidates = raw_full_candidates.saturating_add(seeds.len());
    total_unique_candidates += seeds.len();

    coverage.skipped_locked_recipes = visit_families(
        store,
        ctx,
        options,
        &environment,
        Some(accessibility),
        |family| {
            if unavailable.is_some() {
                return;
            }
            let source = match family.operation {
                Operation::Recipe { machine, .. } => &machine.energy_source,
                Operation::Mining(drill) => &drill.energy_source,
            };
            let pin = match source {
                EnergySource::Burner(source) if !fuels.is_empty() => {
                    *metered.entry(family.machine.id.clone()).or_insert_with(|| {
                        fuels.iter().any(|name| {
                            metatorio_core::energy::burner_item(store, source, name).is_ok()
                        })
                    })
                }
                _ => false,
            };
            let first_seed = seeds.len();
            let first_group = groups.len();
            family.record_machines(&mut coverage);
            let module_effects: Vec<_> = family
                .allowed_modules
                .iter()
                .map(|m| module_effect(ctx, m).unwrap_or_default())
                .collect();
            let (receiver, bonus) = match family.operation {
                Operation::Recipe { machine, .. } => (
                    machine.effect_receiver.as_ref(),
                    ctx.game
                        .recipe_productivity
                        .get(family.name)
                        .copied()
                        .unwrap_or_default(),
                ),
                Operation::Mining(drill) => {
                    (drill.effect_receiver.as_ref(), ctx.game.mining_productivity)
                }
            };
            // Recompute only affected families. Exclude *before* deduplication:
            // another physical module with identical effects can still be used.
            let affected = local.disabled().any(|mechanic| {
                let row = mechanic.components();
                row.machine == Some(&family.machine)
                    && row
                        .recipe
                        .map(|r| r.id.as_str())
                        .or(row.resource.map(String::as_str))
                        == Some(family.name)
            });
            let selections = family.selections(ctx, pool.as_deref_mut());
            let mut seeded = vec![false; family.qualities * family.fuels.len()];
            for beacons in &family.beacons {
                if control::check_cancelled().is_err() {
                    return;
                }
                let mut beacon_effects = Vec::new();
                ModuleConfig::visit_beacon_effects(
                    ctx,
                    Some(&family.machine.id),
                    receiver,
                    beacons,
                    |effect| beacon_effects.push(effect),
                );
                let count = family.slots.count();
                let mut compile = |excluded| {
                    // Pinned tables are released immediately. A depleted
                    // delayed cache must not force their entire Cartesian
                    // product into the master when exact grouping still fits.
                    let mut scratch = EffectCache::default();
                    let table = if pin { &mut scratch } else { &mut *cache };
                    table.compile(&family, &module_effects, &beacon_effects, bonus, excluded)
                };
                let common = (!affected).then(|| compile(Vec::new()));
                raw_full_candidates =
                    raw_full_candidates.saturating_add(count.saturating_mul(seeded.len()));
                for (i, seeded) in seeded.iter_mut().enumerate() {
                    if i > 0 && i % 256 == 0 && control::check_cancelled().is_err() {
                        return;
                    }
                    let q = i / family.fuels.len();
                    let fuel = &family.fuels[i % family.fuels.len()];
                    let activity = &selections[q];
                    let table = common.clone().unwrap_or_else(|| {
                        compile(exclusions(
                            local.disabled(),
                            activity,
                            beacons,
                            fuel.as_deref(),
                        ))
                    });
                    let loadouts::Table {
                        combos,
                        replay,
                        unranked,
                    } = match table {
                        Ok(table) => table,
                        Err(reason) => {
                            unavailable = Some(reason);
                            return;
                        }
                    };
                    if combos.is_empty() {
                        continue;
                    }
                    total_unique_candidates =
                        total_unique_candidates.saturating_add(if replay.is_some() {
                            count
                        } else {
                            combos.len()
                        });
                    let template = activity
                        .with_loadout(
                            ModuleConfig {
                                modules: Vec::new(),
                                beacons: beacons.clone(),
                            },
                            fuel.as_deref().cloned(),
                        )
                        .expect("loadout family");
                    // Explicit fuel can change throughput, pollution and spent
                    // outputs. Price that column by physical expansion.
                    let scalable = if !pin && fuel.is_none() {
                        compile_recipe(ctx, &template, q)
                    } else {
                        None
                    };
                    let added = vec![false; combos.len()];
                    let loads = Loadouts {
                        allowed_modules: family.allowed_modules.clone(),
                        expanded: Vec::new(),
                        slots: family.slots,
                        unranked,
                        replay,
                        combos,
                    };
                    let kernel = match scalable {
                        Some(terms) => PricingKernel::Scalable(terms, loads),
                        None => PricingKernel::Expanded(Default::default(), loads),
                    };
                    let mut group = PricingGroup {
                        template,
                        added,
                        kernel,
                    };
                    if pin {
                        // Even a zero-emission load can compete for the same
                        // fuel. Include every tower/quality and no back-edge
                        // link. The normal physical lowering prices all these
                        // columns, including the otherwise deferred seed.
                        group.visit_choices(
                            None,
                            true,
                            || control::check_cancelled().is_err(),
                            |i, _, _, load| seeds.push(group.materialize_choice(i, load)),
                        );
                        continue;
                    }
                    let recipe = group.recipe().is_some();
                    if !*seeded {
                        *seeded = true;
                        group.mark_added(0);
                        if recipe {
                            recipe_seed_links.push((seeds.len(), groups.len()));
                        }
                        seeds.push(group.materialize(0));
                    }
                    group.prepare_support(ctx, &mut seeds, &mut conversion_keys);
                    if recipe || group.has_pending() {
                        groups.push(group);
                    }
                }
            }
            // Only fully equivalent loadouts can share a thermal witness.
            // In particular, an unrankable family must not replay physical
            // loads to prove that an always-zero catalyst has no output.
            local.observe(ctx, &family, |check| {
                let cited = &groups[first_group..];
                if cited.iter().any(PricingGroup::replays) {
                    family.visit_candidates(ctx, check);
                    return;
                }
                for row in &seeds[first_seed..] {
                    if !check(row.clone()) {
                        return;
                    }
                }
                for group in cited {
                    for (i, &added) in group.added.iter().enumerate() {
                        if i % 256 == 0 && control::check_cancelled().is_err() {
                            return;
                        }
                        if !added && !check(group.materialize(i)) {
                            return;
                        }
                    }
                }
            });
        },
    )?;

    let before = seeds.len();
    coverage.merge(environment.fixed_search);
    local.add_converters(ctx, &mut seeds);
    raw_full_candidates = raw_full_candidates.saturating_add(seeds.len() - before);
    total_unique_candidates = total_unique_candidates.saturating_add(seeds.len() - before);
    Ok(SeedSet {
        seeds,
        unavailable,
        groups,
        recipe_seed_links,
        raw_full_candidates,
        total_unique_candidates,
        coverage,
    })
}

fn separate_item_flows(inputs: &[(DualVar, f64)], outputs: &[RecipeItemOut]) -> bool {
    outputs.iter().all(|out| {
        out.base >= 0.0
            && out.prod >= 0.0
            && !inputs
                .iter()
                .any(|(input, _)| out.dual_vars.contains(input))
    })
}

// Capture cancellation on the initiating thread. Rayon workers have their
// own thread-local scopes and must never interpret a partial scan as optimal.
use super::limits::Objective;
struct Prices<'a> {
    ctx: &'a Context<'a>,
    costs: &'a crate::document::OrbitalTransportCosts,
    duals: &'a AIndexMap<DualVar, f64>,
    objective: Objective,
    cancellation: Option<control::CancellationToken>,
}

impl<'a> Prices<'a> {
    fn new(
        ctx: &'a Context<'a>,
        costs: &'a crate::document::OrbitalTransportCosts,
        duals: &'a AIndexMap<DualVar, f64>,
        objective: Objective,
    ) -> Self {
        Self {
            ctx,
            costs,
            duals,
            objective,
            cancellation: control::current_token(),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(control::CancellationToken::is_cancelled)
    }
}

// Price the family constants with compensation, retaining the mass *before*
// cancellation. A small scalar residual can still differ in sign from the
// expanded column because multiplying a pre-summed value by the machine
// rate reassociates floating-point operations.
#[derive(Clone, Default)]
struct Dot {
    net: metatorio_solver::CompensatedSum,
    gross: f64,
}

impl Dot {
    fn add(&mut self, term: f64) {
        self.net.add(term);
        self.gross += term.abs();
    }

    fn add_scaled(&mut self, other: &Self, factor: f64) {
        self.net.add(factor * other.net.value());
        self.gross += factor.abs() * other.gross;
    }

    fn nonnegative(&self, guard: f64) -> bool {
        self.gross == 0. || self.net.value() > guard * self.gross
    }
}

#[derive(Clone, Copy)]
struct PerCraft {
    net: f64,
    productivity: f64,
    gross: f64,
    gross_productivity: f64,
}

// A provably non-improving group may make no calls to consider.
fn scan_recipe_prices(
    group: &PricingGroup,
    fast: &ScalableRecipe,
    prices: &Prices,
    item_penalty: f64,
    adjustment: f64,
    mut consider: impl FnMut(usize, f64, f64, f64),
) {
    let ctx = prices.ctx;
    let pi = |key: &DualVar| prices.duals.get(key).copied().unwrap_or(0.);
    let mut power = Dot::default();
    let mut emissions = Dot::default();
    for (var, rate) in &fast.energy {
        let term = -pi(var) * rate;
        if matches!(var, DualVar::Pollution { .. }) {
            emissions.add(term);
        } else {
            power.add(term);
        }
    }
    let base_cost = prices.objective.direct(fast.fixed_cost);
    let mut fixed = Dot::default();
    fixed.add(prices.objective.factor * fast.fixed_cost);
    fixed.add(adjustment);
    fixed.add(pi(&DualVar::Heat) * fast.heating_watts);
    fixed.add(pi(&DualVar::Electricity) * fast.fixed_watts);
    let mut inputs = Dot::default();
    for (var, amt) in &fast.ingredients {
        inputs.add(pi(var) * amt);
        if matches!(var, DualVar::Item(_)) {
            inputs.add(item_penalty * amt);
        }
    }

    let mut base_out = Dot::default();
    let mut prod_out = Dot::default();
    for (var, base, prod) in &fast.fixed_quality_outputs {
        let price = pi(var);
        base_out.add(price * base);
        prod_out.add(price * prod);
    }
    // This margin decides whether to re-evaluate, never whether to drop a
    // negative quote. Cover both the per-component operations and the width
    // of a recipe. Do not introduce a floor in the units of any one game.
    let width = fast.ingredients.len()
        + fast.item_outputs.len()
        + fast.fixed_quality_outputs.len()
        + fast.energy.len()
        + quality_count(ctx);
    let guard = (64. + 4. * width as f64) * f64::EPSILON;
    // Zero item prices cannot rule out profit from the output throughput
    // charge itself when a cost minimum reverses its sign.
    if item_penalty >= 0.
        && fixed.nonnegative(guard)
        && power.nonnegative(guard)
        && emissions.nonnegative(guard)
        && fast.base_rate >= 0.0
        && inputs.nonnegative(guard)
        && base_out.gross == 0.
        && prod_out.gross == 0.
        && fast
            .item_outputs
            .iter()
            .all(|out| out.dual_vars.iter().all(|v| pi(v) == 0.))
    {
        return;
    }

    let q_limit = quality_limit(ctx);
    let item_dual_tables: Vec<_> = fast
        .item_outputs
        .iter()
        .map(|out| {
            let table: Vec<_> = out.dual_vars.iter().map(pi).collect();
            (out, table)
        })
        .collect();
    // A wide mixed catalogue can have a distinct quality at almost every
    // leaf. Bound both lookup time and storage. Hash collisions just evict
    // the old entry; reuse still requires the exact same f64 bits.
    const CACHE_BITS: u32 = 5;
    let mut q_cache: [Option<(u64, PerCraft)>; 1 << CACHE_BITS] = [None; 1 << CACHE_BITS];
    let constant = fixed.net.value();
    let machine = power.net.value();
    let pollution = emissions.net.value();
    let per_input = inputs.net.value();
    group.visit_choices(
        Some(ctx),
        false,
        || prices.cancelled(),
        |idx, _, effect, load| {
            let Some(eff) = effect else {
                price_expanded(group, idx, load, prices, adjustment, &mut consider);
                return;
            };
            let q_bits = norm_f64_bits(eff.quality);
            let bucket = (q_bits.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - CACHE_BITS)) as usize;
            let outputs = if let Some((key, cached)) = q_cache[bucket]
                && key == q_bits
            {
                cached
            } else {
                let mut vb = base_out.clone();
                let mut vp = prod_out.clone();
                if !item_dual_tables.is_empty() {
                    let dist =
                        calc_quality_distribution(ctx, eff.quality, fast.recipe_quality, q_limit);
                    for (out, table) in &item_dual_tables {
                        let mut expected = Dot::default();
                        if out.affected_by_quality {
                            for (&prob, &price) in dist.iter().zip(table) {
                                expected.add(prob * price);
                                expected.add(-prob * item_penalty);
                            }
                        } else if let Some(&price) = table.first() {
                            expected.add(price);
                            expected.add(-item_penalty);
                        }
                        vb.add_scaled(&expected, out.base);
                        vp.add_scaled(&expected, out.prod);
                    }
                }
                let value = PerCraft {
                    net: vb.net.value(),
                    productivity: vp.net.value(),
                    gross: vb.gross,
                    gross_productivity: vp.gross,
                };
                q_cache[bucket] = Some((q_bits, value));
                value
            };

            let scale = fast.base_rate * (1.0 + eff.speed).max(0.0);
            let energy = machine * (1.0 + eff.consumption);
            let pollution_term = pollution * (1.0 + eff.pollution) * (1.0 + eff.consumption);
            let output = scale * (outputs.net + eff.productivity * outputs.productivity);
            let input = scale * per_input;
            let rc = constant + energy + pollution_term - (output - input);
            let gross = fixed.gross
                + (1. + eff.consumption).abs()
                    * (power.gross + (1. + eff.pollution).abs() * emissions.gross)
                + scale.abs()
                    * (inputs.gross
                        + outputs.gross
                        + eff.productivity.abs() * outputs.gross_productivity);
            if !rc.is_finite()
                || !gross.is_finite()
                || (gross > 0.
                    && (rc - super::improvement_threshold(base_cost)).abs() <= guard * gross)
            {
                price_expanded(group, idx, load, prices, adjustment, &mut consider);
                return;
            }
            let local_scale = 1.0
                + constant.abs()
                + energy.abs()
                + pollution_term.abs()
                + output.abs()
                + input.abs();
            consider(idx, rc, local_scale, base_cost);
        },
    );
}

// The game state and costs are fixed during a planning run. Allocate
// after pruning, when only the added flags can change. Share one budget
// across locations, and expand overflow candidates normally.
const MAX_PRICING_SLOTS: usize = 16_384;
type PricingSlot = std::sync::OnceLock<Option<(metatorio_core::Flow, f64)>>;
pub(super) fn reserve_pricing_slots<'a, 's: 'a>(
    groups: impl Iterator<Item = &'a mut PricingGroup<'s>>,
) {
    let mut remaining = MAX_PRICING_SLOTS;
    for group in groups {
        if group.scalable_recipe().is_some() {
            continue;
        }
        let Some(data) = group.loadouts_mut() else {
            continue;
        };
        let count = remaining.min(data.combos.len());
        data.expanded.resize_with(count, Default::default);
        remaining -= count;
        if remaining == 0 {
            break;
        }
    }
}

fn scan_expanded_prices(
    group: &PricingGroup,
    prices: &Prices,
    adjustment: f64,
    mut consider: impl FnMut(usize, f64, f64, f64),
) {
    group.visit_choices(
        None,
        false,
        || prices.cancelled(),
        |idx, _, _, load| {
            price_expanded(group, idx, load, prices, adjustment, &mut consider);
        },
    );
}

fn physical_column(
    mechanic: &LocalActivity,
    ctx: &Context,
    costs: &crate::document::OrbitalTransportCosts,
) -> Option<(metatorio_core::Flow, f64)> {
    let var = metatorio_core::expand::expand_one((), mechanic.components(), ctx)?;
    let cost = crate::solve::local_cost(&var, costs);
    Some((var.flow, cost))
}

fn price_expanded(
    group: &PricingGroup,
    idx: usize,
    load: Option<Load<'_>>,
    prices: &Prices,
    adjustment: f64,
    consider: &mut impl FnMut(usize, f64, f64, f64),
) {
    let (ctx, costs) = (prices.ctx, prices.costs);
    let expand = || {
        let mech = group.materialize_choice(idx, load);
        physical_column(&mech, ctx, costs)
    };
    let overflow;
    let column = if let Some(data) = group.loadouts()
        && let Some(slot) = data.expanded.get(idx)
    {
        slot.get_or_init(expand)
    } else {
        overflow = expand();
        &overflow
    };
    let Some((flow, full_cost)) = column else {
        return;
    };
    price_net(
        idx,
        prices,
        adjustment,
        *full_cost,
        flow.iter().map(|(k, &v)| (k, v)),
        consider,
    );
}

/// Both exact expansion and a borrowed, frozen column must accumulate
/// the same reduced cost, in the same order, using the same scale.
#[inline]
fn price_net<'a>(
    idx: usize,
    prices: &Prices,
    adjustment: f64,
    full_cost: f64,
    flow: impl Iterator<Item = (&'a DualVar, f64)>,
    consider: &mut impl FnMut(usize, f64, f64, f64),
) {
    let base_cost = prices.objective.direct(full_cost);
    let weighted = prices.objective.factor * full_cost;
    let cost = weighted + adjustment;
    let mut reduced = metatorio_solver::CompensatedSum::default();
    reduced.add(weighted);
    reduced.add(adjustment);
    let mut abs_dot = 0.0;
    for (k, v) in flow {
        if let Some(&pi) = prices.duals.get(k) {
            let term = pi * v;
            reduced.add(-term);
            abs_dot += term.abs();
        }
    }
    let rc = reduced.value();
    let local_scale = 1.0 + cost.abs() + abs_dot;
    consider(idx, rc, local_scale, base_cost);
}

/// Superset of possible signed dependencies. Keep the two directions
/// independent: a catalyst can switch signs between module configurations.
pub(super) fn pricing_group_io(
    group: &PricingGroup,
    ctx: &Context,
) -> (Vec<DualVar>, Vec<DualVar>) {
    let (fast, data) = match &group.kernel {
        PricingKernel::Expanded(support, _) | PricingKernel::Frozen(support, _) => {
            return (
                support.inputs.iter().cloned().collect(),
                support.outputs.iter().cloned().collect(),
            );
        }
        PricingKernel::Scalable(fast, data) => (fast, data),
    };
    let mut inputs = Vec::with_capacity(fast.ingredients.len() + 2);
    for (var, _) in &fast.ingredients {
        inputs.push(var.clone());
    }
    if fast.fixed_watts > 0.0 {
        inputs.push(DualVar::Electricity);
    }
    if fast.heating_watts > 0.0 {
        inputs.push(DualVar::Heat);
    }
    let mut outputs =
        Vec::with_capacity(fast.item_outputs.len() * 2 + fast.fixed_quality_outputs.len() + 1);
    // The receiver can allow negative quality. Include every reachable
    // direction before pruning, even when other loadouts only upgrade.
    let ceiling = quality_limit(ctx);
    let mut first = fast.recipe_quality;
    let mut last = first;
    if data.replay.is_some() {
        // The seed alone does not constrain quality in a replay group.
        // This is a dependency superset, not evidence of a thermal output.
        first = 0;
        last = ceiling.max(last);
    }
    for combo in data.combos.iter() {
        if combo.effective.quality < 0. {
            first = 0;
        } else if combo.effective.quality > 0. {
            last = ceiling.max(last);
        }
        if first == 0 && last >= ceiling {
            break;
        }
    }
    for out in &fast.item_outputs {
        if !out.affected_by_quality {
            outputs.extend(out.dual_vars.first().cloned());
        } else {
            let end = last.min(out.dual_vars.len() - 1);
            outputs.extend_from_slice(&out.dual_vars[first.min(end)..=end]);
        }
    }
    outputs.extend(
        fast.fixed_quality_outputs
            .iter()
            .map(|(var, _, _)| var.clone()),
    );
    for (var, rate) in &fast.energy {
        if *rate < 0. {
            if fast.fixed_watts <= 0. || !matches!(var, DualVar::Electricity) {
                inputs.push(var.clone());
            }
        } else if *rate > 0. {
            outputs.push(var.clone());
        }
    }
    (inputs, outputs)
}

fn scan_prices(
    group: &PricingGroup,
    prices: &Prices,
    adjustment: f64,
    consider: impl FnMut(usize, f64, f64, f64),
) {
    if prices.cancelled() {
        return;
    }
    if let PricingKernel::Frozen(_, modes) = &group.kernel {
        return modes.scan(&group.added, prices, adjustment, consider);
    }
    // Charge both directions, including qualities with zero dual. Returned
    // materials still use the physical column to avoid dual cancellation.
    let penalty = prices.objective.factor * prices.costs.item_flow_penalty_per_sec.max(0.0);
    match group.scalable_recipe() {
        Some(fast) => scan_recipe_prices(group, fast, prices, penalty, adjustment, consider),
        None => scan_expanded_prices(group, prices, adjustment, consider),
    }
}

#[cfg(test)]
pub(super) fn price_all_groups(
    groups: &[PricingGroup],
    ctx: &Context,
    costs: &crate::document::OrbitalTransportCosts,
    duals: &AIndexMap<DualVar, f64>,
    phase1_zero_cost: bool,
    adjustments: &[f64],
) -> Result<Vec<(usize, usize, f64)>, String> {
    price_using(
        &Fast,
        groups,
        ctx,
        costs,
        duals,
        Objective::uncapped(phase1_zero_cost),
        adjustments,
    )
}

#[cfg(test)]
mod tests;
