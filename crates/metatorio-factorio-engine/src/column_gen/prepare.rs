//! Freeze the Factorio search and its conversion witnesses before the
//! first restricted solve. Only this assembly step needs the concrete indices.
use super::{
    Algorithm, ColumnGenStats, FactoryInputs, Failure, MechanicId, PlanColumn, Resource, auction,
    cone::prune_backward_cone, pricing, seeds, transport,
};
use metatorio_core::Location;
use metatorio_factorio_candidates::{CandidateCoverage, MeasuredGrades};
use metatorio_factorio_model::{FactoryFrame, ProductionEntry};
use metatorio_solver::AIndexSet;
use std::time::Instant;

/// A restricted model needs the same boundary on diagnostic replay, even
/// if its last pending choice has already been admitted.
#[derive(Default)]
pub(super) struct Boundary {
    pub connections: Vec<Location>,
    pub lifts: AIndexSet<Resource>,
}

impl Boundary {
    pub fn compile(
        &self,
        inputs: &FactoryInputs<'_>,
        document: &FactoryFrame,
    ) -> Result<crate::PhysicalProblem, Failure> {
        let source = inputs.frame();
        let budgets = &source.budgets;
        let price_emissions =
            crate::combustion::emission_sites(budgets, &source.targets, &source.target_expressions);
        crate::compile::build_problem(
            inputs,
            document,
            budgets.iter().map(|b| &b.metric),
            &metatorio_factorio_candidates::Enumeration::Physical,
            Some(crate::compile::RestrictedSites {
                connections: &self.connections,
                lifts: &self.lifts,
                price_emissions: &price_emissions,
            }),
            None,
        )
        .map_err(Failure::from)
    }
}

pub(super) struct Initial<'a> {
    pub frame: FactoryFrame,
    pub domains: Vec<Box<dyn auction::Domain + 'a>>,
    pub boundary: Boundary,
    pub model: crate::PhysicalProblem,
    pub conversions: crate::support::ConversionSupport,
    pub useful_rows: Option<AIndexSet<Resource>>,
    pub stats: ColumnGenStats,
}

/// Assign a stable column id exactly once, including manual activities and
/// witnesses that only exist to establish attainable conversion rows.
#[derive(Default)]
pub(super) struct Seeds {
    pub stats: ColumnGenStats,
    pub coverage: CandidateCoverage,
    pub boundary: Boundary,
    entries: Vec<ProductionEntry>,
}

impl Seeds {
    pub fn append(&mut self, columns: impl IntoIterator<Item = PlanColumn>) -> &[ProductionEntry] {
        let first = self.entries.len();
        for mechanic in columns {
            let id = MechanicId(self.entries.len() as u64 + 1);
            self.entries.push(ProductionEntry {
                id,
                enabled: true,
                mechanic,
            });
        }
        &self.entries[first..]
    }
    fn preserve(&mut self, inputs: &FactoryInputs<'_>) -> usize {
        let start = self.entries.len();
        if inputs.rules.planning.preserve_existing_mechanics {
            let ctx = metatorio_core::Context::new(inputs.store, &inputs.game);
            self.append(
                metatorio_factorio_model::plan::existing::additional_located(
                    &ctx,
                    inputs.frame(),
                    &self.entries,
                ),
            );
        }
        start
    }
}
pub(super) fn start<'a>(
    inputs: &'a FactoryInputs<'a>,
    pricing: &'a dyn Algorithm,
) -> Result<Option<Initial<'a>>, Failure> {
    metatorio_factorio_model::check_solve_cancelled()?;
    let t_enum = Instant::now();
    let budgets = &inputs.frame().budgets;
    let mut search = inputs.search(MeasuredGrades::saved(budgets))?;
    let mut seeds = Seeds::default();
    let placed = pricing::gather(inputs, pricing, &mut search, &mut seeds)?;
    let manual = seeds.preserve(inputs);
    let mut routes = search.routes;
    let witnesses = transport::seed(
        &mut routes,
        &seeds.entries[manual..],
        &mut seeds.boundary,
        !budgets.is_empty(),
    )?;
    seeds.append(witnesses);
    let Seeds {
        mut stats,
        coverage,
        boundary,
        entries,
    } = seeds;
    stats.enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.;
    let temp = inputs.plan_frame(entries.into());
    let (mut seed_problem, routing) = boundary.compile(inputs, &temp)?;
    if routing.ambiguous() {
        return Ok(None);
    }

    // A conversion can depend on a witness omitted from the restricted basis.
    let conversions = crate::support::ConversionSupport::collect(&seed_problem, &routing.vent)
        .map_err(Failure::invalid)?;

    // This heuristic moves columns back to their owner. It never discards
    // candidates. Only actually reachable transfers need to be followed.
    let deferred = seeds::back_edges(&seed_problem, &temp.mechanics, placed.movable(), |node| {
        transport::successors(&routes, node)
    });
    if !deferred.is_empty() {
        seed_problem.activities.retain(|id| !deferred.contains(id));
    }
    let mut domains = placed.domains(&deferred);

    if !routes.is_empty() {
        domains.push(Box::new(routes));
    }
    stats.seed_candidates = seed_problem.activities.len();
    stats.planning_notices =
        coverage.plan_notices(!temp.mechanics.is_empty() || !domains.is_empty());

    // Material reachability says nothing about production required by an
    // independent lower bound (or a negative coefficient on an upper bound).
    let useful_rows = if budgets.is_empty() {
        prune_backward_cone(&mut seed_problem, &mut domains)?
    } else {
        None
    };
    if useful_rows.is_none() {
        for domain in &mut domains {
            domain.freeze(None)?;
        }
    }
    metatorio_factorio_model::check_solve_cancelled()?;

    Ok(Some(Initial {
        frame: temp,
        boundary,
        domains,
        model: (seed_problem, routing),
        conversions,
        useful_rows,
        stats,
    }))
}
