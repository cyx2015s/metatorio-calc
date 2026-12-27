//! One layout input for a scenario, taken after the optional plan writeback.
//! Each scenario keeps its own Runtime and solver session.
use metatorio_blueprint::{
    FluidPortRegistry, GeneratedBlueprint, LayoutOptions, build_factory_blueprint,
};
use metatorio_core::GameState;
use metatorio_runtime::{
    FactoryId, ProjectId, Runtime, RuntimeError, SolveResult, SolveSnapshot, solve::FixedSnapshot,
};

pub(super) struct SolvedFactory {
    pub snapshot: FixedSnapshot<SolveSnapshot>,
    pub result: SolveResult,
    pub game: GameState,
}

impl SolvedFactory {
    pub fn run(
        rt: &mut Runtime,
        project: ProjectId,
        factory: FactoryId,
        auto_plan: bool,
    ) -> Result<Self, RuntimeError> {
        let result = if auto_plan {
            rt.auto_plan(project, factory)?
        } else {
            rt.solve_factory(project, factory)?
        };
        // A plan can change the production rows and the effective quality
        // ceiling. Read that exact factory, using the final solve's access cache.
        let snapshot = rt.factory_task(result.project, result.factory)?.resolve()?;
        let game = snapshot.game_state(&snapshot.resolve_accessibility());
        Ok(Self {
            snapshot,
            result,
            game,
        })
    }

    pub fn build(
        &self,
        ports: &FluidPortRegistry,
        options: &LayoutOptions,
    ) -> Result<GeneratedBlueprint, String> {
        build_factory_blueprint(
            &self.snapshot.factory_doc,
            &self.result.status,
            &self.snapshot.store,
            ports,
            &self.game,
            options,
        )
    }
}
