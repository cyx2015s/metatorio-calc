//! 宇宙工厂的机制展开与 LP 求解。
//!
//! 空间位置直接参与 LP 坐标：每个 `LocatedDualVar` 在各自的行星/太空地点独立平衡；
//! 本地机制按所在地点环境展开；火箭发运消耗本地物品与火箭重量运力，轨道投送消耗太空
//! 物品并送往指定行星；项目级估算价格分别按千克与按堆叠计入发运和空投成本。

pub(crate) mod cargo;
#[cfg(all(test, feature = "highs"))]
mod edit_bench;
mod inputs;
mod sites;
pub(crate) use inputs::UniverseInputs;
pub use sites::SourceSites;

use std::collections::{BTreeSet, HashMap};

use metatorio_core::{
    Context, DualVar, Flow, IdWithQuality, LocatedDualVar, LocatedMechanic, Location, Mechanic,
};
use metatorio_data::store::PrototypeGroup;
use metatorio_data::store::PrototypeStore;

use metatorio_solver::{Flow as SolverFlow, SolverData, SolverSolution};
use serde::{Deserialize, Serialize};

use crate::document::{ProjectDocument, UniverseDocument};
use crate::id::{MechanicId, ProjectId, UniverseId};
use crate::solve::{SolveDiagnostics, apply_environment_to_game_state};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UniverseVarId(pub u64);
fn identity_scale() -> f64 {
    1.0
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocatedMechanicSolution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_draws: Option<Vec<crate::solve::FuelDraw>>,
    pub mechanic: MechanicId,
    pub location: Location,
    pub amount: f64,
    pub rate: f64,
    #[serde(default = "identity_scale")]
    pub scale: f64,
    pub cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocatedFlow {
    pub flow: LocatedDualVar,
    pub amount: f64,
    pub rate: f64,
    #[serde(default = "identity_scale")]
    pub scale: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum UniverseSolveStatus {
    Solved {
        cost: f64,
        flows: Vec<LocatedFlow>,
        mechanics: Vec<LocatedMechanicSolution>,
    },
    NotSolved {
        description: String,
        no_provider: Vec<LocatedDualVar>,
        no_consumer: Vec<LocatedDualVar>,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniverseSolveResult {
    #[serde(default)]
    pub revision: u64,
    pub project: ProjectId,
    pub universe: UniverseId,
    pub status: UniverseSolveStatus,
    pub report: SolveDiagnostics,
}

#[derive(Debug, Clone)]
pub(crate) struct VarOrigin {
    mechanic: MechanicId,
    location: Location,
    cost: f64,
}

pub(crate) fn environment_for(location: &Location) -> (Option<&str>, Option<&str>) {
    match location {
        Location::Planet(name) => (Some(name.as_str()), None),
        Location::Space => (None, Some("space-platform")),
    }
}

pub(crate) fn locate_flow(location: &Location, flow: Flow) -> SolverFlow<LocatedDualVar> {
    flow.into_iter()
        .map(|(flow, amount)| (LocatedDualVar::new(location.clone(), flow), amount))
        .collect()
}

/// 太空环境中所有星块（asteroid-chunk）物品均作为隐式来源。
/// 这里刻意合并全部星块原型而非绑定单一太空地点名，因为宇宙工厂使用统一的抽象 `Space` 位置。
pub(crate) fn space_source_flows(store: &PrototypeStore) -> Flow {
    let mut out = Flow::default();
    for record in store.group(PrototypeGroup::AsteroidChunk) {
        let Some(chunk) = record.component::<metatorio_data::AsteroidChunkComponent>() else {
            continue;
        };
        let Some(minable) = &chunk.minable else {
            continue;
        };
        if minable.count.unwrap_or(1) == 0 {
            continue;
        }
        let mut add = |name: &str| {
            if store.item(name).is_some() {
                out.insert(
                    DualVar::Item(IdWithQuality::new(name, metatorio_core::NORMAL_QUALITY)),
                    0.0,
                );
            }
        };
        if let Some(result) = &minable.result {
            add(result);
        }
        for product in &minable.results {
            if let metatorio_data::types::Product::Item(product) = product {
                add(&product.name);
            }
        }
    }
    out
}

pub(crate) fn planet_source_flows(store: &PrototypeStore, planet: &str) -> Flow {
    crate::planet::implicit_source_flows(store, planet, None)
}

fn add_located_conversion_flows(
    flows: &mut metatorio_core::AIndexMap<UniverseVarId, (SolverFlow<LocatedDualVar>, f64)>,
    locations: &BTreeSet<Location>,
    target: &SolverFlow<LocatedDualVar>,
    sources: &SolverFlow<LocatedDualVar>,
    store: &PrototypeStore,
    next_id: &mut u64,
) {
    for location in locations {
        let mut local_flows: metatorio_core::AIndexMap<crate::solve::ExpandedVarId, (Flow, f64)> =
            metatorio_core::AIndexMap::default();
        let mut synthetic = 0u64;
        for (_, (flow, cost)) in flows.iter() {
            let mut local = Flow::default();
            for (located, value) in flow {
                if &located.location == location {
                    *local.entry(located.flow.clone()).or_insert(0.0) += *value;
                }
            }
            if !local.is_empty() {
                local_flows.insert(
                    crate::solve::ExpandedVarId::Mechanic(MechanicId(synthetic)),
                    (local, *cost),
                );
                synthetic += 1;
            }
        }
        let local_target: Flow = target
            .iter()
            .filter(|(flow, _)| &flow.location == location)
            .map(|(flow, value)| (flow.flow.clone(), *value))
            .collect();
        let local_sources: Flow = sources
            .iter()
            .filter(|(flow, _)| &flow.location == location)
            .map(|(flow, value)| (flow.flow.clone(), *value))
            .collect();
        let before = local_flows.len();
        crate::solve::add_conversion_flows(&mut local_flows, store, &local_target, &local_sources);
        let aux: Vec<Flow> = local_flows
            .iter()
            .skip(before)
            .filter(|(id, _)| matches!(id, crate::solve::ExpandedVarId::Conversion(_)))
            .map(|(_, (flow, _))| flow.clone())
            .collect();
        for flow in aux {
            let id = UniverseVarId(*next_id);
            *next_id += 1;
            flows.insert(id, (locate_flow(location, flow), 0.0));
        }
    }
}

/// 只读预览与 LP 求解复用完全相同的逐机制展开实现。
pub fn expand_located_mechanic(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &LocatedMechanic,
) -> Result<Vec<(SolverFlow<LocatedDualVar>, f64)>, String> {
    expand_located_mechanic_with_costs(store, base, mechanic, &Default::default())
}

pub fn expand_located_mechanic_with_costs(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &LocatedMechanic,
    costs: &crate::document::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<LocatedDualVar>, f64)>, String> {
    let game = entry_game(store, base, mechanic);
    expand_prepared(store, &game, mechanic, costs)
}

/// A standalone call prepares one environment. Batch callers reuse it across rows.
fn entry_game<'a>(
    store: &PrototypeStore,
    base: &'a metatorio_core::GameState,
    mechanic: &LocatedMechanic,
) -> std::borrow::Cow<'a, metatorio_core::GameState> {
    match mechanic {
        LocatedMechanic::Local(local) => {
            std::borrow::Cow::Owned(inputs::game_at(store, base, &local.location))
        }
        _ => std::borrow::Cow::Borrowed(base),
    }
}

fn expand_local(
    store: &PrototypeStore,
    game: &metatorio_core::GameState,
    location: &Location,
    mechanic: &Mechanic,
    costs: &crate::document::OrbitalTransportCosts,
) -> Vec<(SolverFlow<LocatedDualVar>, f64)> {
    let context = Context::new(store, game);
    metatorio_core::expand::expand([(0usize, mechanic)], &context)
        .variables
        .into_iter()
        .map(|v| {
            let pen = crate::solve::recipe_item_flow_penalty(mechanic, &v.flow, costs);
            (locate_flow(location, v.flow), v.cost + pen)
        })
        .collect()
}

fn expand_prepared(
    store: &PrototypeStore,
    game: &metatorio_core::GameState,
    mechanic: &LocatedMechanic,
    costs: &crate::document::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<LocatedDualVar>, f64)>, String> {
    costs.validate()?;
    crate::validate::check_located_profile_row(store, None, mechanic).map_err(|e| e.to_string())?;
    match mechanic {
        LocatedMechanic::Local(local) => Ok(expand_local(
            store,
            game,
            &local.location,
            &local.mechanic,
            costs,
        )),
        LocatedMechanic::RocketExport(cargo) | LocatedMechanic::OrbitalDrop(cargo) => {
            let route = if matches!(mechanic, LocatedMechanic::RocketExport(_)) {
                cargo::Route::Export
            } else {
                cargo::Route::Drop
            };
            let (coefficients, cost) = cargo::CargoItem::new(store, &cargo.item.id).column(
                route,
                &cargo.location,
                &cargo.item,
                cargo::spoil_multiplier(store, &cargo.item.quality),
                costs,
            )?;
            Ok(vec![(coefficients.collect(), cost)])
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, Serialize)]
pub struct UniversePreviewEntry {
    pub id: MechanicId,
    pub flows: Vec<LocatedFlow>,
    pub error: Option<String>,
    pub solar_balance: Option<metatorio_core::SolarBalance>,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, Serialize)]
pub struct UniversePreview {
    pub mechanics: Vec<UniversePreviewEntry>,
    pub sources: Vec<LocatedDualVar>,
}
fn located_solar_balance(
    store: &PrototypeStore,
    game: &metatorio_core::GameState,
    mechanic: &LocatedMechanic,
) -> Option<metatorio_core::SolarBalance> {
    let LocatedMechanic::Local(local) = mechanic else {
        return None;
    };
    let Mechanic::Solar(solar) = &local.mechanic else {
        return None;
    };
    metatorio_core::solar_balance(&Context::new(store, game), solar)
}

/// Standalone APIs accept both raw projects and settings-only snapshots.
/// The supplied universe owns its rows and overrides, even for a draft
/// with the same ID as a different version still present in the project.
/// Keep caller-provided reachability unless the local settings change its
/// inputs. Runtime snapshots already carry the matching choices and graph.
pub(crate) fn scoped_inputs<R>(
    store: &PrototypeStore,
    project: &ProjectDocument,
    universe: &UniverseDocument,
    accessibility: &metatorio_core::Accessibility,
    run: impl FnOnce(&UniverseInputs<'_>) -> R,
) -> R {
    use crate::solve::project_accessibility_options;
    let selected = project.for_universe_draft(store, universe);
    let local = if universe.overrides.is_empty() {
        None
    } else {
        let options = selected.accessibility_options();
        (options != project_accessibility_options(&project.settings, &project.planning))
            .then(|| metatorio_core::compute_accessibility(store, &options))
    };
    run(&UniverseInputs::selected(
        store,
        project.id,
        &selected,
        universe,
        local.as_ref().unwrap_or(accessibility),
    ))
}

/// Expand one saved row with the effective game and costs of its scope.
/// All physical columns remain distinct for price and coefficient queries.
pub fn expand_universe_entry(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    entry: &crate::UniverseMechanicEntry,
    costs: &crate::document::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<LocatedDualVar>, f64)>, String> {
    let game = entry_game(store, base, &entry.mechanic);
    expand_entry_at(store, &game, entry, costs)
}

fn expand_entry_at(
    store: &PrototypeStore,
    game: &metatorio_core::GameState,
    entry: &crate::UniverseMechanicEntry,
    costs: &crate::document::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<LocatedDualVar>, f64)>, String> {
    if let LocatedMechanic::Local(local) = &entry.mechanic {
        crate::validate::configured_machine(store, entry.id, &local.mechanic)
            .map_err(|e| e.to_string())?;
    }
    expand_prepared(store, game, &entry.mechanic, costs)
}

/// A page and a full preview share the same expansion, including the
/// environment of each local row. A transport always uses the base game.
pub struct PreviewRows<'a> {
    store: &'a PrototypeStore,
    base: &'a metatorio_core::GameState,
    costs: &'a crate::document::OrbitalTransportCosts,
    games: HashMap<&'a Location, metatorio_core::GameState>,
}

impl<'a> PreviewRows<'a> {
    pub fn new(
        store: &'a PrototypeStore,
        base: &'a metatorio_core::GameState,
        costs: &'a crate::document::OrbitalTransportCosts,
    ) -> Self {
        Self {
            store,
            base,
            costs,
            games: HashMap::new(),
        }
    }

    pub fn row(&mut self, entry: &'a crate::UniverseMechanicEntry) -> UniversePreviewEntry {
        let game = match &entry.mechanic {
            LocatedMechanic::Local(local) => self
                .games
                .entry(&local.location)
                .or_insert_with(|| inputs::game_at(self.store, self.base, &local.location)),
            _ => self.base,
        };
        preview_entry_at(self.store, game, entry, self.costs)
    }
}

/// The same per-row coefficients and diagnostics as [`preview_universe`].
/// Callers selecting one row need neither the other rows nor a source scan.
pub fn preview_universe_entry(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    entry: &crate::UniverseMechanicEntry,
    costs: &crate::document::OrbitalTransportCosts,
) -> UniversePreviewEntry {
    let game = entry_game(store, base, &entry.mechanic);
    preview_entry_at(store, &game, entry, costs)
}

fn preview_entry_at(
    store: &PrototypeStore,
    game: &metatorio_core::GameState,
    entry: &crate::UniverseMechanicEntry,
    costs: &crate::document::OrbitalTransportCosts,
) -> UniversePreviewEntry {
    match expand_entry_at(store, game, entry, costs) {
        Ok(variants) => {
            let mut total = SolverFlow::default();
            for (flow, _) in variants {
                for (key, amount) in flow {
                    *total.entry(key).or_insert(0.0) += amount;
                }
            }
            UniversePreviewEntry {
                id: entry.id,
                error: None,
                solar_balance: located_solar_balance(store, game, &entry.mechanic),
                flows: total
                    .into_iter()
                    .map(|(flow, amount)| LocatedFlow {
                        flow,
                        amount,
                        rate: amount,
                        scale: 1.0,
                    })
                    .collect(),
            }
        }
        Err(error) => UniversePreviewEntry {
            id: entry.id,
            flows: vec![],
            error: Some(error),
            solar_balance: None,
        },
    }
}

/// Preview using this universe's effective settings, as in [`solve_universe`].
pub fn preview_universe(
    store: &PrototypeStore,
    project: &ProjectDocument,
    universe: &UniverseDocument,
    accessibility: &metatorio_core::Accessibility,
) -> UniversePreview {
    scoped_inputs(store, project, universe, accessibility, preview_selected)
}

fn preview_selected(inputs: &UniverseInputs<'_>) -> UniversePreview {
    let (store, project, universe, accessibility) = inputs.parts();
    let mut page = PreviewRows::new(
        store,
        inputs.base(),
        &project.settings.orbital_transport_costs,
    );
    let mechanics = universe
        .mechanics
        .iter()
        .map(|entry| page.row(entry))
        .collect();
    let sources = SourceSites::document(universe, universe.budgets.iter().map(|b| &b.metric))
        .sources(store, accessibility);
    UniversePreview { mechanics, sources }
}

type UniverseProblem = (
    SolverData<LocatedDualVar, UniverseVarId>,
    HashMap<UniverseVarId, MechanicId>,
    u64,
    crate::solve::combustion::Routing<LocatedDualVar, UniverseVarId>,
);

/// Expand only the supplied rows, reusing each site's environment. Both
/// complete problems and physical quote windows retain the original IDs.
pub(crate) fn visit_universe_columns(
    inputs: &UniverseInputs<'_>,
    rows: &[crate::UniverseMechanicEntry],
    enumeration: &crate::auto_plan::Enumeration,
    mut emit: impl FnMut(
        MechanicId,
        &LocatedMechanic,
        SolverFlow<LocatedDualVar>,
        f64,
    ) -> Result<(), crate::RuntimeError>,
) -> Result<(), crate::RuntimeError> {
    let (store, project, _, _) = inputs.parts();
    let costs = &project.settings.orbital_transport_costs;
    costs
        .validate()
        .map_err(crate::RuntimeError::InvalidValue)?;
    let mut env_games = HashMap::new();
    for entry in rows.iter().filter(|row| row.enabled) {
        let expanded = match &entry.mechanic {
            LocatedMechanic::Local(local) => {
                if entry.id.0 % 256 == 0 {
                    crate::solve::check_solve_cancelled()?;
                }
                let actual = enumeration.physical(entry.id, &local.mechanic);
                crate::validate::configured_machine(store, entry.id, &actual)?;
                let game = inputs.cached(&mut env_games, &local.location);
                expand_local(store, game, &local.location, &actual, costs)
            }
            _ => expand_prepared(store, inputs.base(), &entry.mechanic, costs)
                .map_err(crate::RuntimeError::InvalidValue)?,
        };
        for (flow, cost) in expanded {
            emit(entry.id, &entry.mechanic, flow, cost)?;
        }
    }
    Ok(())
}

/// A restricted master can omit fuel allocation only at sites where the
/// accepted cost and side rows do not observe combustion emissions.
pub(crate) struct RestrictedSites<'a> {
    pub planets: &'a [Location],
    pub emissions: std::collections::HashSet<&'a Location>,
}

/// Analysis can temporarily replace saved budgets and introduce new axes.
/// A restricted master can defer all cargo columns but the corresponding
/// planets still contribute their implicit sources, just as in the full LP.
pub(crate) fn build_universe_problem<'a>(
    inputs: &UniverseInputs<'_>,
    universe: &UniverseDocument,
    metrics: impl IntoIterator<Item = &'a crate::analysis::Indicator>,
    enumeration: &crate::auto_plan::Enumeration,
    restricted: Option<RestrictedSites<'_>>,
) -> Result<UniverseProblem, String> {
    let (store, project, source, accessibility) = inputs.parts();
    debug_assert_eq!(source.id, universe.id);
    let mut locations = SourceSites::document(universe, metrics).locations(store, accessibility);
    if let Some(sites) = &restricted {
        locations.extend(sites.planets.iter().cloned());
    }
    crate::validate::universe_profile(store, universe, false, &[]).map_err(|e| e.to_string())?;
    let mut flows: metatorio_core::AIndexMap<UniverseVarId, (SolverFlow<LocatedDualVar>, f64)> =
        metatorio_core::AIndexMap::default();
    let mut var_to_mechanic: HashMap<UniverseVarId, MechanicId> = HashMap::new();
    let mut next_id = 0u64;
    let mut fuel = crate::solve::combustion::Inputs::default();

    visit_universe_columns(
        inputs,
        &universe.mechanics,
        enumeration,
        |mechanic, row, flow, cost| {
            let id = UniverseVarId(next_id);
            if let LocatedMechanic::Local(local) = row
                && restricted
                    .as_ref()
                    .is_none_or(|sites| sites.emissions.contains(&local.location))
            {
                fuel.note(store, id, &local.mechanic);
            }
            next_id += 1;
            flows.insert(id, (flow, cost));
            var_to_mechanic.insert(id, mechanic);
            Ok(())
        },
    )
    .map_err(|e| e.to_string())?;

    let mut sources: SolverFlow<LocatedDualVar> = SolverFlow::default();
    for location in &locations {
        let source_flow = match location {
            Location::Planet(name) => planet_source_flows(store, name),
            Location::Space => space_source_flows(store),
        };
        for (flow, penalty) in locate_flow(location, source_flow) {
            sources.insert(flow, penalty);
        }
    }
    let explicit =
        crate::supply::explicit_prices(&universe.external_inputs).map_err(|e| e.to_string())?;
    sources.extend(explicit);
    let targets = crate::solve::inputs::Targets::compile(
        crate::solve::inputs::targets(&universe.targets),
        &universe.target_expressions,
    )
    .map_err(|e| e.to_string())?;

    add_located_conversion_flows(
        &mut flows,
        &locations,
        &targets.conversions,
        &sources,
        store,
        &mut next_id,
    );

    let mut problem = SolverData::new_simple(targets.direct, flows);
    problem.target.extend(targets.expressions);
    problem.sources = sources;
    problem.strict_source = universe.strict_source;
    problem.strict_sink = universe.strict_sink;
    let routing = fuel
        .lower(&mut problem, || {
            let id = UniverseVarId(next_id);
            next_id += 1;
            id
        })
        .map_err(|e| e.to_string())?;
    crate::solve::classify_balances(&mut problem, |i| &i.flow);
    problem.solver = project.settings.solver;
    Ok((problem, var_to_mechanic, next_id, routing))
}

/// 使用该宇宙工厂的有效设置求解。传入的工厂可以是独立草稿。
/// 若局部设置改变了项目可达性选项，将按该工厂的里程碑等重新计算可达性。
pub fn solve_universe(
    store: &PrototypeStore,
    project: &ProjectDocument,
    universe: &UniverseDocument,
    accessibility: &metatorio_core::Accessibility,
) -> Result<UniverseSolveResult, String> {
    solve_universe_with_progress(store, project, universe, accessibility, |_| {})
}
pub fn solve_universe_with_progress(
    store: &PrototypeStore,
    project: &ProjectDocument,
    universe: &UniverseDocument,
    accessibility: &metatorio_core::Accessibility,
    progress: impl FnMut(metatorio_solver::ProblemSize),
) -> Result<UniverseSolveResult, String> {
    scoped_inputs(store, project, universe, accessibility, |inputs| {
        solve_universe_inner(inputs, universe, None, None, progress)
    })
}

/// A probe must keep the original snapshot's effective settings. Adding or
/// dropping columns must not re-resolve an implicit quality limit.
pub(crate) fn solve_universe_probe(
    inputs: &UniverseInputs<'_>,
    universe: &UniverseDocument,
) -> Result<UniverseSolveResult, String> {
    solve_universe_inner(inputs, universe, None, None, |_| {})
}

pub(crate) fn solve_universe_inner(
    inputs: &UniverseInputs<'_>,
    universe: &UniverseDocument,
    session: Option<&metatorio_solver::EditSession>,
    support: Option<(&crate::auto_plan::Enumeration, &mut Vec<MechanicId>)>,
    progress: impl FnMut(metatorio_solver::ProblemSize),
) -> Result<UniverseSolveResult, String> {
    solve_model(inputs, universe, session, support, progress, None)
}

pub(crate) struct PreparedUniverse {
    pub direct: usize,
    pub origins: HashMap<UniverseVarId, VarOrigin>,
    pub lp: metatorio_solver::PreparedTargets<LocatedDualVar, UniverseVarId>,
}

/// Only a fixed, manual solve may publish a reusable numeric template.
/// Cleanup also has a session, but tests a series of temporary row sets.
pub(crate) fn solve_for_calculation(
    inputs: &UniverseInputs<'_>,
    session: &metatorio_solver::EditSession,
) -> Result<(UniverseSolveResult, Option<PreparedUniverse>), String> {
    let mut model = None;
    let universe = inputs.parts().2;
    let result = solve_model(
        inputs,
        universe,
        Some(session),
        None,
        |_| {},
        Some(&mut model),
    )?;
    Ok((result, model))
}

fn solve_model(
    inputs: &UniverseInputs<'_>,
    universe: &UniverseDocument,
    session: Option<&metatorio_solver::EditSession>,
    support: Option<(&crate::auto_plan::Enumeration, &mut Vec<MechanicId>)>,
    progress: impl FnMut(metatorio_solver::ProblemSize),
    output: Option<&mut Option<PreparedUniverse>>,
) -> Result<UniverseSolveResult, String> {
    let (store, project, _, _) = inputs.parts();
    crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
    crate::validate::indicators(store, universe.budgets.iter().map(|b| &b.metric), true)
        .map_err(|e| e.to_string())?;
    let (problem, mapping, _, routing) = build_universe_problem(
        inputs,
        universe,
        universe.budgets.iter().map(|b| &b.metric),
        support
            .as_ref()
            .map_or(&crate::auto_plan::Enumeration::Physical, |(rows, _)| *rows),
        None,
    )?;
    let witnesses = support.map(|(_, ids)| ids);
    let conversions = witnesses
        .as_ref()
        .map(|_| {
            crate::solve::support::ConversionSupport::collect(&problem, &routing, |id| {
                mapping.contains_key(id)
            })
        })
        .transpose()
        .map_err(|e| e.to_string())?;
    let entries = universe.enabled_by_id().map_err(|e| e.to_string())?;
    let origins: HashMap<_, _> = mapping
        .iter()
        .map(|(&id, &mechanic)| {
            let location = match entries[&mechanic] {
                LocatedMechanic::Local(local) => local.location.clone(),
                LocatedMechanic::RocketExport(cargo) | LocatedMechanic::OrbitalDrop(cargo) => {
                    cargo.location.clone()
                }
            };
            (
                id,
                VarOrigin {
                    mechanic,
                    location,
                    cost: problem.flows[&id].cost,
                },
            )
        })
        .collect();
    crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
    // Explicit fuel outlets can change sign with the target. Keep the
    // entire physical expansion and routing step for those rows.
    let output = output.filter(|_| witnesses.is_none() && !routing.active());
    let mut prepared = None;
    let direct = problem.target.len() - universe.target_expressions.len();
    let (mut solution, budgets) = if universe.budgets.is_empty() && !routing.ambiguous() {
        (
            problem.solve_and_prepare(session, progress, output.as_ref().map(|_| &mut prepared)),
            vec![],
        )
    } else {
        crate::analysis::solve_universe_budgets(
            problem,
            &universe.budgets,
            &entries,
            &mapping,
            &routing.exclusive,
            session,
            progress,
        )
        .map_err(|e| e.to_string())?
    };
    crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;

    let receipts = routing
        .decode(&mut solution, |id| mapping[&id])
        .map_err(|e| e.to_string())?;
    if witnesses.is_none()
        && let SolverSolution::NotSolved { description, .. } = &mut solution
    {
        crate::auto_plan::fluids::explain_inlets(
            description,
            store,
            universe.mechanics.iter().filter_map(|e| match &e.mechanic {
                LocatedMechanic::Local(local) if e.enabled => Some(&local.mechanic),
                _ => None,
            }),
        );
    }
    if let (Some(conversions), Some(witnesses), SolverSolution::Solved { prim, .. }) =
        (conversions, witnesses, &solution)
    {
        witnesses.extend(conversions.active(prim).map(|id| mapping[id]));
    }
    let mut result = universe_result(
        solution,
        &origins,
        inputs.project_id,
        universe.id,
        project.settings.solver,
        receipts,
    );
    if matches!(result.status, UniverseSolveStatus::Solved { .. }) {
        result.report.budgets = budgets;
    }
    if let (Some(output), Some(lp)) = (output, prepared) {
        *output = Some(PreparedUniverse {
            direct,
            origins,
            lp,
        });
    }
    Ok(result)
}

pub(crate) fn universe_result(
    solution: SolverSolution<LocatedDualVar, UniverseVarId>,
    origins: &HashMap<UniverseVarId, VarOrigin>,
    project: ProjectId,
    universe: UniverseId,
    solver: metatorio_solver::LpSolver,
    mut receipts: HashMap<MechanicId, Vec<crate::solve::FuelDraw>>,
) -> UniverseSolveResult {
    let (prim, prim_scale, dual_scale, flow_totals, report, cost) = match solution {
        SolverSolution::Solved {
            prim,
            prim_scale,
            dual_scale,
            sum,
            report,
            cost,
            ..
        } => (prim, prim_scale, dual_scale, sum, report, cost),
        SolverSolution::NotSolved {
            no_provider,
            no_consumer,
            description,
        } => {
            return UniverseSolveResult {
                revision: 0,
                project,
                universe,
                status: UniverseSolveStatus::NotSolved {
                    description,
                    no_provider,
                    no_consumer,
                },
                report: SolveDiagnostics {
                    solver,
                    ..SolveDiagnostics::default()
                },
            };
        }
    };

    // Preserve first occurrence in the solver's ordered columns. Iterating
    // a HashMap here reshuffled deliveries on each read of one snapshot.
    let mut mechanic_amounts: metatorio_core::AIndexMap<MechanicId, (Location, f64, f64, f64)> =
        Default::default();
    for (id, value) in &prim {
        if let Some(origin) = origins.get(id) {
            let entry = mechanic_amounts
                .entry(origin.mechanic)
                .or_insert_with(|| (origin.location.clone(), 0.0, 0.0, origin.cost));
            entry.1 += value;
            entry.2 += value / prim_scale.get(id).copied().unwrap_or(1.0).max(1e-12);
        }
    }

    UniverseSolveResult {
        revision: 0,
        project,
        universe,
        status: UniverseSolveStatus::Solved {
            cost,
            flows: flow_totals
                .into_iter()
                .map(|(flow, amount)| {
                    let scale = dual_scale.get(&flow).copied().unwrap_or(1.0);
                    LocatedFlow {
                        flow,
                        amount,
                        rate: amount / scale.max(1e-12),
                        scale,
                    }
                })
                .collect(),
            mechanics: mechanic_amounts
                .into_iter()
                .map(
                    |(mechanic, (location, amount, rate, cost))| LocatedMechanicSolution {
                        fuel_draws: receipts.remove(&mechanic),
                        mechanic,
                        location,
                        amount,
                        rate,
                        scale: if rate != 0.0 { amount / rate } else { 1.0 },
                        cost,
                    },
                )
                .collect(),
        },
        report: SolveDiagnostics::from_solver(report),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{LocatedTarget, ProjectSettings, UniverseMechanicEntry};
    use metatorio_core::{LocalLocatedMechanic, LocatedMechanic, Mechanic, RecipeMechanic};
    use serde_json::json;

    fn item(name: &str) -> IdWithQuality {
        IdWithQuality::new(name, "normal")
    }

    #[test]
    fn local_recipe_and_explicit_orbital_drop_solve() {
        let store = PrototypeStore::load(&json!({
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore", "stack_size": 50 }
            },
            "recipe": {
                "free-ore": {
                    "type": "recipe", "name": "free-ore",
                    "energy_required": 1,
                    "ingredients": [],
                    "results": [{ "type": "item", "name": "iron-ore", "amount": 1 }]
                }
            },
            "assembling-machine": {
                "assembling-machine-1": {
                    "type": "assembling-machine", "name": "assembling-machine-1",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" }
                }
            }
        }))
        .expect("store");
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let mechanic = |location: Location| UniverseMechanicEntry {
            id: MechanicId(2),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location,
                mechanic: Mechanic::Recipe(RecipeMechanic {
                    recipe: item("free-ore"),
                    machine: item("assembling-machine-1"),
                    module_config: Default::default(),
                    fuel: None,
                }),
            }),
        };
        let universe = UniverseDocument {
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: UniverseId(3),
            name: "test".into(),
            mechanics: vec![
                mechanic(Location::Space),
                UniverseMechanicEntry {
                    id: MechanicId(5),
                    enabled: true,
                    mechanic: LocatedMechanic::OrbitalDrop(metatorio_core::OrbitalCargoMechanic {
                        location: Location::planet("nauvis"),
                        item: item("iron-ore"),
                    }),
                },
            ]
            .into(),
            targets: vec![LocatedTarget {
                id: crate::id::TargetId(4),
                flow: LocatedDualVar::new(
                    Location::planet("nauvis"),
                    DualVar::Item(item("iron-ore")),
                ),
                amount: 1.0,
            }],
            target_expressions: vec![crate::document::LocatedTargetExpression {
                id: crate::id::TargetExpressionId(6),
                constant: 2.0,
                terms: vec![
                    crate::document::LocatedTargetTerm {
                        id: crate::id::TargetTermId(7),
                        flow: LocatedDualVar::new(
                            Location::planet("nauvis"),
                            DualVar::Item(item("iron-ore")),
                        ),
                        coefficient: 1.0,
                    },
                    crate::document::LocatedTargetTerm {
                        id: crate::id::TargetTermId(8),
                        flow: LocatedDualVar::new(Location::Space, DualVar::Item(item("iron-ore"))),
                        coefficient: 1.0,
                    },
                ],
            }],
            external_inputs: vec![],
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = solve_universe(&store, &project, &universe, &Default::default()).unwrap();
        let UniverseSolveStatus::Solved { cost, flows, .. } = result.status else {
            panic!("universe should solve: {result:?}");
        };
        assert!(cost >= 0.0);
        assert!(flows.iter().any(|flow| {
            flow.flow.location == Location::planet("nauvis")
                && flow.flow.flow == DualVar::Item(item("iron-ore"))
                && flow.amount > 0.9
        }));

        #[cfg(feature = "highs")]
        {
            let session = metatorio_solver::EditSession::default();
            let mut r = crate::Runtime::from_document(crate::AppDocument {
                schema_version: crate::DOCUMENT_SCHEMA_VERSION,
                projects: vec![ProjectDocument {
                    context_id: Some("drop".into()),
                    universes: vec![universe.clone()],
                    ..project.clone()
                }],
            })
            .unwrap();
            r.install_context("drop".into(), store.clone());
            let mut draft = r.universe_snapshot_inputs(project.id, universe.id).unwrap();
            let access = draft.resolve_accessibility();
            let mut edited = universe;
            for amount in [1.0, 4.0, 0.25, 1.0] {
                edited.targets[0].amount = amount;
                edited.target_expressions[0].constant = 2.0 * amount;
                let warm =
                    scoped_inputs(&store, &project, &edited, &Default::default(), |inputs| {
                        solve_universe_inner(inputs, &edited, Some(&session), None, |_| {})
                    })
                    .unwrap();
                let cold = solve_universe(&store, &project, &edited, &Default::default()).unwrap();
                draft.universe_doc.targets[0].amount = amount;
                draft.universe_doc.target_expressions[0].constant = 2.0 * amount;
                let prepared = draft.solve_with(&access).unwrap();
                // Compare the full ordered mapping, including the space
                // producer and the drop amount, site, physical rate and cost.
                assert_eq!(prepared.status, cold.status);
                let UniverseSolveStatus::Solved { cost, flows, .. } = warm.status else {
                    panic!("expected feasible edit");
                };
                let UniverseSolveStatus::Solved { cost: expected, .. } = cold.status else {
                    panic!("expected feasible reference");
                };
                assert!((cost - expected).abs() < 1e-8 * expected.abs().max(1.0));
                for term in &edited.target_expressions[0].terms {
                    let actual = flows.iter().find(|f| f.flow == term.flow).unwrap();
                    assert!((actual.amount - amount).abs() < 1e-8);
                }
            }
        }
    }
    #[test]
    fn transfer_consumes_local_rocket_weight_capacity() {
        let store = PrototypeStore::load(&json!({
            "utility-constants": {"default": {"default_item_weight": 100, "default_rocket_lift_weight": 1200}},
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore", "stack_size": 50, "weight": 1000 }
            },
            "recipe": {
                "free-ore": {
                    "type": "recipe", "name": "free-ore",
                    "energy_required": 1,
                    "ingredients": [],
                    "results": [{ "type": "item", "name": "iron-ore", "amount": 1 }]
                }
            },
            "rocket-silo": {
                "silo": {
                    "type": "rocket-silo", "name": "silo",
                    "energy_usage": "1MW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "crafting_speed": 1,
                    "crafting_categories": ["crafting"],
                    "launch_to_space_platforms": true,
                    "lift_weight": 1200,
                    "rocket_parts_required": 1
                }
            }
        }))
        .expect("store");
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let universe = UniverseDocument {
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: UniverseId(3),
            name: "transfer".into(),
            mechanics: vec![
                UniverseMechanicEntry {
                    id: MechanicId(2),
                    enabled: true,
                    mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                        location: Location::planet("nauvis"),
                        mechanic: Mechanic::Recipe(RecipeMechanic {
                            recipe: item("free-ore"),
                            machine: item("silo"),
                            module_config: Default::default(),
                            fuel: None,
                        }),
                    }),
                },
                UniverseMechanicEntry {
                    id: MechanicId(4),
                    enabled: true,
                    mechanic: LocatedMechanic::RocketExport(metatorio_core::OrbitalCargoMechanic {
                        location: Location::planet("nauvis"),
                        item: item("iron-ore"),
                    }),
                },
            ]
            .into(),
            targets: vec![LocatedTarget {
                id: crate::id::TargetId(5),
                flow: LocatedDualVar::new(Location::Space, DualVar::Item(item("iron-ore"))),
                amount: 1.0,
            }],
            target_expressions: Vec::new(),
            external_inputs: vec![],
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = solve_universe(&store, &project, &universe, &Default::default()).unwrap();
        let UniverseSolveStatus::Solved {
            cost,
            flows,
            mechanics,
        } = result.status
        else {
            panic!("transfer universe should solve: {result:?}");
        };
        assert!(cost >= 0.0);
        assert!(flows.iter().any(|flow| {
            flow.flow.location == Location::Space
                && flow.flow.flow == DualVar::Item(item("iron-ore"))
                && flow.amount > 0.9
        }));
        // 零成本等价最优解下 LP 可能选取过剩运力；运输量不得超过本地实际运力供给。
        let amount = |id| {
            mechanics
                .iter()
                .find(|m| m.mechanic == MechanicId(id))
                .map_or(0.0, |m| m.amount)
        };
        let expected_capacity = 1200.0 * amount(2) - 1000.0 * amount(4);
        assert!(
            flows.iter().any(|flow| {
                flow.flow.location == Location::planet("nauvis")
                    && flow.flow.flow == DualVar::RocketWeightCapacity
                    && flow.amount >= -0.01
                    && (flow.amount - expected_capacity).abs() < 0.01
            }),
            "{flows:?}"
        );
    }
    #[test]
    fn space_implicit_source_requires_explicit_drop_to_reach_planet() {
        let store = PrototypeStore::load(&json!({
            "item": {
                "iron-chunk": { "type": "item", "name": "iron-chunk", "stack_size": 50 }
            },
            "asteroid-chunk": {
                "direct": { "minable": { "mining_time": 1, "result": "iron-chunk" } }
            }
        }))
        .expect("store");
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let mut universe = UniverseDocument {
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: UniverseId(3),
            name: "source".into(),
            mechanics: Default::default(),
            targets: vec![LocatedTarget {
                id: crate::id::TargetId(5),
                flow: LocatedDualVar::new(
                    Location::planet("nauvis"),
                    DualVar::Item(item("iron-chunk")),
                ),
                amount: 1.0,
            }],
            target_expressions: Vec::new(),
            external_inputs: vec![],
            strict_source: true,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = solve_universe(&store, &project, &universe, &Default::default()).unwrap();
        assert!(matches!(
            result.status,
            UniverseSolveStatus::NotSolved { .. }
        ));
        universe.mechanics.push(UniverseMechanicEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: LocatedMechanic::OrbitalDrop(metatorio_core::OrbitalCargoMechanic {
                location: Location::planet("nauvis"),
                item: item("iron-chunk"),
            }),
        });
        let result = solve_universe(&store, &project, &universe, &Default::default()).unwrap();
        assert!(
            matches!(result.status, UniverseSolveStatus::Solved { .. }),
            "{result:?}"
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    fn vanilla_factory_auto_plan_iron_plate() {
        use crate::document::{
            AppDocument, DOCUMENT_SCHEMA_VERSION, FactoryDocument, FactorySettings, FlowTarget,
            ProjectDocument, ProjectSettings,
        };
        use crate::id::FactoryId;
        use crate::id::ProjectId;
        use crate::solve::Runtime;
        use crate::{analysis::AnalysisScope, state::read::ReadContent};
        use metatorio_data::{RecipeComponent, types::Product};

        let dump: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/data-raw-dump.json")).unwrap();
        let store = PrototypeStore::load(&dump).expect("vanilla store");
        let factory = FactoryDocument {
            id: FactoryId(2),
            name: "iron".to_string(),
            settings: FactorySettings {
                planet: Some("nauvis".to_string()),
                ..FactorySettings::default()
            },
            targets: vec![FlowTarget {
                id: crate::id::TargetId(3),
                flow: DualVar::Item(item("iron-plate")),
                amount: 1.0,
            }],
            ..FactoryDocument::default()
        };
        let project = ProjectDocument {
            id: ProjectId(1),
            name: "vanilla".to_string(),
            context_id: Some("vanilla".to_string()),
            settings: ProjectSettings {
                all_accessible: true,
                ..ProjectSettings::default()
            },
            factories: vec![factory],
            ..ProjectDocument::default()
        };
        let document = AppDocument {
            schema_version: DOCUMENT_SCHEMA_VERSION,
            projects: vec![project],
        };
        let mut runtime = Runtime::from_document(document).unwrap();
        runtime.install_context("vanilla".to_string(), store);
        runtime.set_active_context(Some("vanilla".to_string()));
        let result = runtime
            .auto_plan(ProjectId(1), FactoryId(2))
            .expect("factory auto plan");
        assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
        let crate::SolveStatus::Solved { mechanics, .. } = result.status else {
            panic!("written factory did not solve")
        };
        let rows = runtime
            .state()
            .read_scope(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
            .unwrap();
        let store = runtime.context_store(ProjectId(1)).unwrap();
        // An iron ore input or an idle machine with "iron" in its name is insufficient.
        let active_recipes = mechanics
            .iter()
            .filter(|m| !m.is_virtual && m.amount > 0.0)
            .filter_map(|m| {
                let row = rows.row(rows.index(m.mechanic).unwrap());
                assert!(row.enabled);
                let ReadContent::Local(local) = row.content else {
                    panic!("expected a local row")
                };
                local.recipe
            });
        assert!(
            active_recipes
                .filter_map(|id| store
                    .get(PrototypeGroup::Recipe, &id.id)?
                    .component::<RecipeComponent>())
                .any(|recipe| recipe
                    .results
                    .iter()
                    .any(|product| matches!(product, Product::Item(p) if p.name == "iron-plate"))),
            "factory auto plan produced no iron plate"
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    #[ignore = "full global strict LP; Rust backend takes minutes, run with --release --ignored"]
    fn vanilla_universe_auto_plan_iron_plate() {
        use crate::document::{
            AppDocument, DOCUMENT_SCHEMA_VERSION, LocatedTarget, ProjectDocument, ProjectSettings,
            UniverseDocument,
        };
        use crate::id::ProjectId;
        use crate::solve::Runtime;

        let dump: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/data-raw-dump.json")).unwrap();
        let store = PrototypeStore::load(&dump).expect("vanilla store");
        let universe = UniverseDocument {
            id: UniverseId(2),
            name: "iron".to_string(),
            targets: vec![LocatedTarget {
                id: crate::id::TargetId(3),
                flow: LocatedDualVar::new(
                    Location::planet("nauvis"),
                    DualVar::Item(item("iron-plate")),
                ),
                amount: 1000.0,
            }],
            ..UniverseDocument::default()
        };
        let project = ProjectDocument {
            id: ProjectId(1),
            name: "vanilla".to_string(),
            context_id: Some("vanilla".to_string()),
            settings: ProjectSettings {
                all_accessible: true,
                solver: metatorio_solver::LpSolver::Highs,
                ..ProjectSettings::default()
            },
            universes: vec![universe],
            ..ProjectDocument::default()
        };
        let document = AppDocument {
            schema_version: DOCUMENT_SCHEMA_VERSION,
            projects: vec![project],
        };
        let mut runtime = Runtime::from_document(document).unwrap();
        runtime.install_context("vanilla".to_string(), store);
        runtime.set_active_context(Some("vanilla".to_string()));
        let result = runtime
            .auto_plan_universe(ProjectId(1), UniverseId(2))
            .expect("universe auto plan");
        let UniverseSolveStatus::Solved { flows, .. } = result.status else {
            panic!("iron plate should be planned: {result:?}");
        };
        assert!(
            flows.iter().any(|flow| {
                flow.flow.location == Location::planet("nauvis")
                    && flow.flow.flow == DualVar::Item(item("iron-plate"))
                    && flow.amount > 0.9
            }),
            "{flows:?}"
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    #[ignore = "full vanilla universe auto-plan (33k candidates); run with --release --ignored"]
    fn vanilla_auto_plan_finds_quantum_processor_without_target_location() {
        use crate::document::{
            AppDocument, DOCUMENT_SCHEMA_VERSION, LocatedTargetExpression, LocatedTargetTerm,
            ProjectDocument, ProjectSettings, UniverseDocument,
        };
        use crate::id::ProjectId;
        use crate::solve::Runtime;

        let dump: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/data-raw-dump.json")).unwrap();
        let store = PrototypeStore::load(&dump).expect("vanilla store");
        let quantum = item("quantum-processor");
        let universe = UniverseDocument {
            id: UniverseId(2),
            name: "vanilla quantum".to_string(),
            target_expressions: vec![LocatedTargetExpression {
                id: crate::id::TargetExpressionId(3),
                constant: 1.0,
                terms: vec![
                    LocatedTargetTerm {
                        id: crate::id::TargetTermId(4),
                        flow: LocatedDualVar::new(
                            Location::planet("aquilo"),
                            DualVar::Item(quantum.clone()),
                        ),
                        coefficient: 1.0,
                    },
                    LocatedTargetTerm {
                        id: crate::id::TargetTermId(5),
                        flow: LocatedDualVar::new(
                            Location::planet("nauvis"),
                            DualVar::Item(quantum.clone()),
                        ),
                        coefficient: 1.0,
                    },
                ],
            }],
            ..UniverseDocument::default()
        };
        let project = ProjectDocument {
            id: ProjectId(1),
            name: "vanilla".to_string(),
            context_id: Some("vanilla".to_string()),
            settings: ProjectSettings {
                all_accessible: true,
                solver: metatorio_solver::LpSolver::Highs,
                ..ProjectSettings::default()
            },
            universes: vec![universe],
            ..ProjectDocument::default()
        };
        let document = AppDocument {
            schema_version: DOCUMENT_SCHEMA_VERSION,
            projects: vec![project],
        };
        let mut runtime = Runtime::from_document(document).unwrap();
        runtime.install_context("vanilla".to_string(), store);
        runtime.set_active_context(Some("vanilla".to_string()));
        let result = runtime
            .auto_plan_universe(ProjectId(1), UniverseId(2))
            .expect("universe auto plan");
        let UniverseSolveStatus::Solved { flows, .. } = result.status else {
            panic!("quantum processor should be planned: {result:?}");
        };
        assert!(
            flows.iter().any(|flow| {
                flow.flow.location == Location::planet("aquilo")
                    && flow.flow.flow == DualVar::Item(quantum.clone())
                    && flow.amount > 0.9
            }),
            "{flows:?}"
        );
    }
}
