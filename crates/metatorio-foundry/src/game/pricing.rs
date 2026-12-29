//! An optional HiGHS planner. Only explicit purchases are in the initial
//! master. Mixer alternatives stay in native units until priced or admitted.
//! The game owns the coefficients and certifies completion independently of
//! the chosen search strategy. A catalog of expanded columns is unnecessary.

use super::{
    Document, Estimate, Solution,
    candidates::{Candidates, Pool},
};
use crate::{Activity, Exclusion, Item, LOADER_ID, Machine, Mixer, Project, Resource};
use ecs_app::App;
use metatorio_games::{Capability, Games, Provider, Selected};
use metatorio_solver::{
    CompensatedSum, Error, LpSolver,
    activities::{Plan, PlanValues, Row},
    master::{
        Coverage, FamilyId, Generated, Generation, GenerationLimits, Offers, Phase, Prices,
        Pricing, Restricted,
    },
    matrix::{Bounds, ColumnId, RowId},
};
use metatorio_tasks::check_cancelled;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Select up to [Round::limit] improving keys from [Round::omitted].
/// An empty batch claims that none can improve the current objective.
pub struct Pricer;

impl Capability for Pricer {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "pricing";
    type Provider = dyn Fn(&Round<'_, '_>) -> Result<Vec<usize>, Error> + Send + Sync;
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnDemand {
    /// Accept continuous steady-state estimates, time-averaged fuel and
    /// unlimited unworn tools. No startup inventory or layout guarantee.
    #[serde(default)]
    pub allow_approximate: bool,
}

impl Document {
    /// Authorize this order and price it once. A dependent service can pass
    /// the pricer selected by its own session and borrow the resulting
    /// [Allocation::solution] for several consumers, including an exporter.
    pub fn allocate(
        &self,
        selected: Selected<'_, Pricer>,
        input: OnDemand,
    ) -> Result<Estimate<Allocation<'_>>, String> {
        let project = self.project();
        let model = project.authorized(input.allow_approximate)?;
        let answer = project
            .plan_selected(selected, GenerationLimits::default())
            .map_err(|e| e.to_string())?;
        Ok(Estimate { model, answer })
    }
}

impl metatorio_games::Operation for Pricer {
    type Document = Document;
    type Input = OnDemand;
    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        input: OnDemand,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let Estimate { model, answer: run } = document.allocate(selected, input)?;
        Ok(Estimate {
            model,
            answer: run.project.report(&run.plan, &run.excluded),
        })
    }
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Pricer>(
            "scan",
            "按声明顺序",
            "在每轮批次装满时停止搜索",
            Arc::new(|round| {
                let mut keys = Vec::new();
                for (key, _) in round.omitted() {
                    if round.reduced_cost(key)? < 0. {
                        keys.push(key);
                        if keys.len() == round.limit() {
                            break;
                        }
                    }
                }
                Ok(keys)
            }),
        )
        .preferred(),
    );
}

#[derive(Default)]
struct Rows {
    materials: BTreeMap<Item, RowId>,
    networks: BTreeMap<String, RowId>,
    bounds: Vec<Row>,
}

impl Rows {
    fn keys(&self) -> impl Iterator<Item = (Resource, RowId)> + '_ {
        self.materials
            .iter()
            .map(|(item, &id)| (Resource::Material(item.clone()), id))
            .chain(
                self.networks
                    .iter()
                    .map(|(name, &id)| (Resource::Stress(name.clone()), id)),
            )
    }

    fn terms(&self, mix: Mixer<'_>) -> impl Iterator<Item = (RowId, f64)> {
        mix.terms(
            |item| self.materials[item],
            self.networks[&mix.machine.network],
        )
    }
}

/// Keys are positions in this solve's eligible mixers, never persistent IDs.
pub struct Round<'a, 'master> {
    mixers: &'a [Mixer<'a>],
    rows: &'a Rows,
    prices: Prices<'a>,
    offers: &'a Offers<'master>,
}

impl Round<'_, '_> {
    /// The native recipe, requested output, fuel and network capacities
    /// for this solve. At least one mixer passed physical validation.
    pub fn project(&self) -> &Project {
        self.mixers[0].project
    }

    pub fn phase(&self) -> Phase {
        self.prices.phase()
    }

    pub fn limit(&self) -> usize {
        self.offers.remaining()
    }

    pub fn omitted(&self) -> impl Iterator<Item = (usize, &Machine)> {
        self.mixers
            .iter()
            .enumerate()
            .filter_map(|(i, mix)| (!self.offers.contains(i)).then_some((i, mix.machine)))
    }

    /// Signed prices for domain-specific bounds in the original game units.
    pub fn price(&self, resource: &Resource) -> Result<f64, Error> {
        let row = match resource {
            Resource::Material(item) => self.rows.materials.get(item),
            Resource::Stress(network) => self.rows.networks.get(network),
        }
        .ok_or(Error::Other("unknown foundry resource"))?;
        self.prices.get(*row)
    }

    /// The exact same lazily expanded terms go into the LP. In feasibility
    /// recovery the master prices every real activity with zero cost.
    pub fn reduced_cost(&self, key: usize) -> Result<f64, Error> {
        check_cancelled().map_err(Error::Str)?;
        let &mix = self
            .mixers
            .get(key)
            .filter(|_| !self.offers.contains(key))
            .ok_or(Error::Other("unknown or already admitted mixer"))?;
        self.prices
            .reduced_cost(mix.machine.cost, self.rows.terms(mix))
    }
}

struct Family<'a> {
    rows: &'a Rows,
    mixers: &'a [Mixer<'a>],
    provider: &'a <Pricer as Capability>::Provider,
    submitted: usize,
}

impl Pricing for Family<'_> {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
        let round = Round {
            mixers: self.mixers,
            rows: self.rows,
            prices,
            offers,
        };
        let batch = (self.provider)(&round)?;
        if batch.is_empty() {
            // The adapter can afford a complete pass on termination. A
            // heuristic alone must not certify optimality or infeasibility.
            for (key, machine) in round.omitted() {
                if round.reduced_cost(key)? < 0. {
                    return Err(Error::Str(format!(
                        "incomplete pricing: omitted improving mixer {:?}",
                        machine.id
                    )));
                }
            }
            return Ok(Coverage::NoImprovement);
        }
        if batch.len() > round.limit() {
            return Err(Error::Other("mixer batch exceeds pricing limit"));
        }
        for &key in &batch {
            if round.reduced_cost(key)? >= 0. {
                return Err(Error::Other("mixer has no improving reduced cost"));
            }
        }
        for key in batch {
            let mix = self.mixers[key];
            offers.add(
                key,
                Bounds::NONNEGATIVE,
                mix.machine.cost,
                self.rows.terms(mix),
            )?;
            self.submitted += 1;
        }
        Ok(if self.submitted == self.mixers.len() {
            Coverage::Exhausted
        } else {
            Coverage::Pending
        })
    }
}

/// The input stays borrowed for the whole lifetime of the result. Reuse
/// it with any foundry exporter, without inventing a finite program owner.
#[derive(Debug)]
pub struct Allocation<'a> {
    project: &'a Project,
    plan: PlanValues<Resource, Activity>,
    excluded: Vec<Exclusion<'a>>,
}

impl Allocation<'_> {
    pub fn solution(&self) -> Solution<'_> {
        Solution {
            project: self.project,
            plan: &self.plan,
            excluded: &self.excluded,
        }
    }
}

struct Run<'a> {
    project: &'a Project,
    result: Generated,
    family: FamilyId,
    imports: Vec<ColumnId>,
    rows: Rows,
    mixers: Vec<Mixer<'a>>,
    excluded: Vec<Exclusion<'a>>,
}

impl crate::Compiled<'_> {
    /// The native editor promises a specific, reviewed finite LP. Reuse
    /// native search but verify its witness against precisely that LP
    /// before publishing anything under the preview's revision.
    pub fn generate_with(
        &self,
        candidates: &<Candidates as Capability>::Provider,
        pricer: &<Pricer as Capability>::Provider,
        limits: GenerationLimits,
    ) -> Result<Plan<Resource, Activity>, Error> {
        let run = self.project.optimize(candidates, pricer, limits)?;
        let imports = self
            .project
            .supplies
            .iter()
            .zip(run.imports)
            .map(|(s, col)| (Activity::Import(s.item.clone()), col));
        let mixes = run
            .result
            .columns(run.family)?
            .map(|(key, col)| (Activity::Mix(run.mixers[key].machine.id.clone()), col));
        self.program
            .verify_generated(&run.result, run.rows.keys(), imports.chain(mixes))
    }
}

impl Project {
    /// Explicit native optimization under the same steady-state assumptions as
    /// [Project::compile]. The portable editor and archive still use all columns.
    pub fn plan_on_demand(
        &self,
        games: &Games,
        provider: Option<&str>,
        limits: GenerationLimits,
    ) -> Result<Allocation<'_>, Error> {
        let selected = games.select::<Pricer>(provider).map_err(Error::Str)?;
        self.plan_selected(selected, limits)
    }

    fn plan_selected(
        &self,
        selected: Selected<'_, Pricer>,
        limits: GenerationLimits,
    ) -> Result<Allocation<'_>, Error> {
        let candidates = selected.required::<Candidates>().map_err(Error::Str)?;
        self.optimize(candidates.provider, selected.provider, limits)?
            .allocation()
    }

    fn optimize(
        &self,
        candidates: &<Candidates as Capability>::Provider,
        provider: &<Pricer as Capability>::Provider,
        limits: GenerationLimits,
    ) -> Result<Run<'_>, Error> {
        let mut lp = Restricted::new();
        let mut rows = Rows::default();
        let networks = self
            .declare_rows(|key, bound| {
                let range = match bound {
                    Row::Equal(v) => Bounds::fixed(v),
                    Row::AtMost(v) => Bounds::at_most(v),
                    Row::AtLeast(v) => Bounds::at_least(v),
                };
                let row = lp.add_row(range).map_err(|e| e.to_string())?;
                rows.bounds.push(bound);
                match key {
                    Resource::Material(item) => {
                        rows.materials.insert(item, row);
                    }
                    Resource::Stress(name) => {
                        rows.networks.insert(name, row);
                    }
                }
                Ok(())
            })
            .map_err(Error::Str)?;
        let Pool { mixers, excluded } = self
            .generate(&networks, candidates, |_| {})
            .map_err(Error::Str)?;
        let mut imports = Vec::new();
        for supply in &self.supplies {
            check_cancelled().map_err(Error::Str)?;
            let row = rows.materials[&supply.item];
            imports.push(lp.add_column(Bounds::NONNEGATIVE, supply.cost_per_unit, [(row, 1.)])?);
        }
        let mut generation = Generation::new(lp);
        let family = generation.register(Family {
            rows: &rows,
            mixers: &mixers,
            provider,
            submitted: 0,
        });
        let result = generation.solve_with(limits)?;
        Ok(Run {
            project: self,
            result,
            family,
            imports,
            rows,
            mixers,
            excluded,
        })
    }
}

impl<'a> Run<'a> {
    fn allocation(self) -> Result<Allocation<'a>, Error> {
        let Self {
            project,
            result,
            family,
            imports,
            rows,
            mixers,
            excluded,
        } = self;
        let mut plan = PlanValues {
            solver: LpSolver::Highs,
            column_generation: true,
            cost: result.point.cost,
            amounts: Default::default(),
            totals: Default::default(),
            max_violation: 0.,
            submitted: result.point.primal().len(),
            pricing_passes: result.pricing_passes,
        };
        // The master checked all native bounds. Reconstruct balances only
        // from used activities to report load and residuals in game units.
        let mut totals = vec![CompensatedSum::default(); rows.bounds.len()];
        for (supply, column) in project.supplies.iter().zip(imports) {
            let x = result.point.value(column)?;
            if x != 0. {
                totals[rows.materials[&supply.item].index()].add(x);
                plan.amounts
                    .insert(Activity::Import(supply.item.clone()), x);
            }
        }
        for (key, column) in result.columns(family)? {
            let x = result.point.value(column)?;
            if x != 0. {
                let mix = mixers[key];
                for (row, rate) in rows.terms(mix) {
                    totals[row.index()].add(x * rate);
                }
                plan.amounts
                    .insert(Activity::Mix(mix.machine.id.clone()), x);
            }
        }
        if plan.amounts.values().any(|&x| x < 0.) {
            return Err(Error::Other("negative foundry activity in master solution"));
        }
        for (key, row) in rows.keys() {
            let i = row.index();
            let total = totals[i].value();
            if !total.is_finite() {
                return Err(Error::Other("non-finite foundry balance"));
            }
            plan.max_violation = plan.max_violation.max(rows.bounds[i].violation(total));
            plan.totals.insert(key, total);
        }
        Ok(Allocation {
            project,
            plan,
            excluded,
        })
    }
}
