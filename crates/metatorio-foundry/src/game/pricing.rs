//! The native domain keeps mixers borrowed. Only purchases are seeded.
//! Production owns row identities, pricing checks, admission and replay.

use super::{
    Document, Estimate, Solution,
    candidates::{Candidates, Pool},
};
use crate::{Activity, Exclusion, LOADER_ID, Mixer, Project, Resource};
use ecs_app::App;
use metatorio_games::{Capability, Games, Provider, Selected};
use metatorio_production::{
    ActivityTable, Admitted, GenerationLimits, Plan, PlanValues, PriceRound,
};
use metatorio_solver::Error;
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

/// Search can inspect native mixers and their project. The same interface
/// is available to a game with an already frozen activity catalog.
pub type Round<'a, 'project> = PriceRound<'a, Resource, Mixer<'project>>;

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
        let (admitted, _) = self.project.optimize(candidates, pricer, limits)?;
        admitted.verify(&self.program)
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
        let (admitted, excluded) = self.optimize(candidates.provider, selected.provider, limits)?;
        Ok(Allocation {
            project: self,
            plan: admitted.into_values()?,
            excluded,
        })
    }

    fn optimize(
        &self,
        candidates: &<Candidates as Capability>::Provider,
        provider: &<Pricer as Capability>::Provider,
        limits: GenerationLimits,
    ) -> Result<(Admitted<Resource, Activity>, Vec<Exclusion<'_>>), Error> {
        let mut table = ActivityTable::new();
        let networks = self
            .declare_rows(|key, bound| table.row(key, bound))
            .map_err(Error::Str)?;
        let Pool { mixers, excluded } = self
            .generate(&networks, candidates, |_| {})
            .map_err(Error::Str)?;
        self.imports(&mut table).map_err(Error::Str)?;
        let result = table.generate_by(&mixers, limits, |mix| mix.activity(), provider)?;
        Ok((result, excluded))
    }
}
