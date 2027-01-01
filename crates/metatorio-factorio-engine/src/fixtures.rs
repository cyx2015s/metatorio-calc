use super::*;
use metatorio_core::{IdWithQuality, Location, PlanColumn};
use metatorio_factorio_model::{FactoryRules, OrbitalTransportCosts, PlanningPreferences};
#[path = "../tests/frozen/services.rs"]
mod services;
pub fn with_inputs<T>(
    store: &PrototypeStore,
    frame: &FactoryFrame,
    planning: &PlanningPreferences,
    costs: OrbitalTransportCosts,
    run: impl FnOnce(&FactoryInputs<'_>) -> T,
) -> T {
    let mut game = metatorio_core::GameState::catalog(store);
    game.max_quality = game.qualities.len().saturating_sub(1);
    let access = metatorio_core::compute_accessibility(
        store,
        &metatorio_core::AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    let games = services::games();
    let inputs = FactoryInputs::bind(
        ProjectId(1),
        &games,
        store,
        FactoryRules {
            planning,
            major_quality: "normal",
            costs,
            solver: metatorio_solver::LpSolver::Highs,
        },
        frame,
        &access,
        game,
    );
    run(&inputs)
}
pub(crate) fn shipment(
    process: metatorio_core::ProcessKey,
    planet: &Location,
    item: IdWithQuality,
) -> PlanColumn {
    PlanColumn::placed(
        metatorio_core::LocalActivity::process(metatorio_core::ProcessMechanic {
            process,
            item: Some(item),
            peer: Some(Location::space()),
            ..Default::default()
        }),
        Some(planet.clone()),
    )
}
