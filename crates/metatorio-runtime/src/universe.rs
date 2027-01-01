//! One production table, one set of conservation coordinates. Placement
//! determines the ambient physics of a device, while each port may point
//! at a distinct inventory, including one addressed by another provider.
use metatorio_core::PlanColumn;
#[cfg(all(test, feature = "highs"))]
mod edit_bench;
mod inputs;
use metatorio_factorio_candidates::FactoryInputs;
use metatorio_factorio_project::frame::SourceSites;

use metatorio_core::mechanic::MechanicComponents;
use metatorio_factorio_project::editor::{MechanicPreview, PreviewRows};
use metatorio_factorio_project::state::read::ReadRow;
use std::collections::HashMap;

use metatorio_core::{Context, DualVar, Location, Resource};
#[cfg(test)]
use metatorio_core::{
    IdWithQuality,
    process::{orbital_drop, orbital_export},
};
#[cfg(test)]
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

#[cfg(test)]
use metatorio_data::store::PrototypeGroup;
use metatorio_data::store::PrototypeStore;

use metatorio_production::ProductionSolution;
use metatorio_solver::Sparse as SolverFlow;
use serde::Serialize;

use crate::solve::{ExpandedVarId, PhysicalProblem};
use crate::solve::{SolveResult, SolveStatus, conversion::Origins};
use metatorio_factorio_project::FactoryFrame;
#[cfg(test)]
use metatorio_factorio_project::document::{FactoryDocument, ProjectDocument};
use metatorio_factorio_project::id::MechanicId;
#[cfg(test)]
use metatorio_factorio_project::id::{FactoryId, ProjectId};

/// 只读预览与 LP 求解复用完全相同的逐机制展开实现。
pub fn expand_located_mechanic(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &PlanColumn,
) -> Result<Vec<(SolverFlow<Resource>, f64)>, String> {
    expand_located_mechanic_with_costs(store, base, mechanic, &Default::default())
}

pub fn expand_located_mechanic_with_costs(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &PlanColumn,
    costs: &metatorio_factorio_project::document::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<Resource>, f64)>, String> {
    costs.validate()?;
    metatorio_factorio_project::validate::check_profile_row(store, None, &mechanic.activity)
        .map_err(|e| e.to_string())?;
    let game = mechanic.location().map(|l| base.at(store, l));
    let expanded = column(
        &Context::new(store, game.as_ref().unwrap_or(base)),
        mechanic.location(),
        mechanic.components(),
        costs,
        None,
    )?;
    Ok(expanded.into_iter().collect())
}

type PhysicalColumn = (SolverFlow<Resource>, f64);

/// One lowering for every placed activity. The only model-specific
/// substitution is the compatible lift class for an indivisible debit.
pub(crate) fn column(
    context: &Context<'_>,
    location: Option<&Location>,
    fields: MechanicComponents<'_>,
    costs: &metatorio_factorio_project::document::OrbitalTransportCosts,
    lifts: Option<&metatorio_factorio_candidates::lifts::Lifts>,
) -> Result<Option<PhysicalColumn>, String> {
    let debit = |mass| lifts.map_or_else(DualVar::rocket_weight, |l| l.debit(mass).port());
    let v =
        metatorio_core::expand::priced_at((), fields, context, location, costs.handling(), debit)?;
    Ok(v.map(|v| {
        let cost = crate::solve::local_cost(&v, costs);
        (v.flow, cost)
    }))
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, Serialize)]
pub struct UniversePreview {
    pub mechanics: Vec<MechanicPreview>,
    pub sources: Vec<Resource>,
}

fn preview_selected(inputs: &FactoryInputs<'_>) -> UniversePreview {
    let store = inputs.store;
    let universe = inputs.frame();
    let accessibility = inputs.access;
    let local = inputs.environment(None);
    let mut page =
        PreviewRows::new(store, &local).with_home(universe.environment.default_location());
    let mechanics = universe
        .mechanics
        .iter()
        .map(|entry| page.row(ReadRow::from(entry)))
        .collect();
    let sources = SourceSites::frame(store, universe, universe.budgets.iter().map(|b| &b.metric))
        .sources(store, accessibility);
    UniversePreview { mechanics, sources }
}

/// Expand only the supplied rows, reusing each site's environment. Both
/// complete problems and physical quote windows retain the original IDs.
pub(crate) fn visit_universe_columns(
    inputs: &FactoryInputs<'_>,
    rows: &[metatorio_factorio_project::ProductionEntry],
    enumeration: &metatorio_factorio_candidates::Enumeration,
    mut emit: impl FnMut(
        MechanicId,
        &PlanColumn,
        SolverFlow<Resource>,
        f64,
    ) -> Result<(), metatorio_factorio_project::RuntimeError>,
) -> Result<(), metatorio_factorio_project::RuntimeError> {
    let store = inputs.store;
    let project = inputs.settings;
    let costs = &project.settings.orbital_transport_costs;
    costs
        .validate()
        .map_err(metatorio_factorio_project::RuntimeError::InvalidValue)?;
    let mut env_games = HashMap::new();
    let lifts = inputs.lifts();
    for entry in rows.iter().filter(|row| row.enabled) {
        if entry.id.0 % 256 == 0 {
            metatorio_factorio_project::check_solve_cancelled()?;
        }
        let row = &entry.mechanic;
        let actual = enumeration.physical(entry.id, &row.activity);
        metatorio_factorio_project::validate::configured_machine(store, entry.id, &actual)?;
        let game = inputs.cached(&mut env_games, row.location());
        let expanded = column(
            &lifts.context(store, game),
            row.location(),
            actual.components(),
            costs,
            Some(lifts),
        )
        .map_err(metatorio_factorio_project::RuntimeError::InvalidValue)?;
        if let Some((flow, cost)) = expanded {
            emit(entry.id, &entry.mechanic, flow, cost)?;
        }
    }
    Ok(())
}

/// A restricted master can omit fuel allocation only at sites where the
/// accepted cost and side rows do not observe combustion emissions.
pub(crate) struct RestrictedSites<'a> {
    pub connections: &'a [Location],
    pub lifts: &'a metatorio_solver::AIndexSet<Resource>,
    pub price_emissions: &'a dyn Fn(Option<&Location>) -> bool,
}

/// Analysis can temporarily replace saved budgets and introduce new axes.
/// A restricted master can defer all cargo columns but the corresponding
/// planets still contribute their implicit sources, just as in the full LP.
pub(crate) fn build_universe_problem<'a>(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
    metrics: impl IntoIterator<Item = &'a metatorio_factorio_project::budget::Indicator>,
    enumeration: &metatorio_factorio_candidates::Enumeration,
    restricted: Option<RestrictedSites<'_>>,
    mut origins: Option<&mut Origins>,
) -> Result<PhysicalProblem, metatorio_factorio_project::RuntimeError> {
    let store = inputs.store;
    let project = inputs.settings;
    let source = inputs.frame();
    let accessibility = inputs.access;
    debug_assert_eq!(source.id, universe.id);
    metatorio_factorio_project::validate::frame_profile(store, universe, false)?;
    let sources = universe.source_prices(
        store,
        accessibility,
        metrics,
        restricted.as_ref().map_or(&[], |s| s.connections),
    )?;
    let mut problem = crate::solve::inputs::balances(universe, project.settings.solver, sources)?;
    let mut fuel = crate::solve::combustion::Inputs::default();

    visit_universe_columns(
        inputs,
        &universe.mechanics,
        enumeration,
        |mechanic, row, flow, cost| {
            let id = ExpandedVarId::Mechanic(mechanic);
            if restricted
                .as_ref()
                .is_none_or(|sites| (sites.price_emissions)(row.location()))
            {
                fuel.note(store, id, &row.activity);
            }
            problem.activities.activity(id, cost, flow).map_err(|_| {
                metatorio_factorio_project::RuntimeError::InvalidValue(format!(
                    "重复的工序编号 #{}",
                    mechanic.0
                ))
            })?;
            if let Some(rows) = origins.as_deref_mut() {
                rows.machines
                    .insert(mechanic, (row.location().cloned(), cost));
            }
            Ok(())
        },
    )?;

    let freight = restricted
        .into_iter()
        .flat_map(|sites| sites.lifts.iter().cloned());
    let routing = crate::solve::routing::with_conversions(
        store,
        &mut problem,
        fuel,
        freight,
        origins.map(|o| &mut o.connections),
    )?;
    Ok((problem, routing))
}

/// A probe must keep the original snapshot's effective settings. Adding or
/// dropping columns must not re-resolve an implicit quality limit.
pub(crate) fn solve_universe_probe(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
) -> Result<SolveResult, metatorio_factorio_project::RuntimeError> {
    solve_universe_inner(inputs, universe, None, None, None)
}

pub(crate) struct PreparedUniverse {
    pub direct: usize,
    pub origins: Origins,
    pub lp: crate::solve::Prepared,
}

/// Only a fixed, manual solve may publish a reusable numeric template.
/// Cleanup also has a session, but tests a series of temporary row sets.
pub(crate) fn solve_for_calculation(
    inputs: &FactoryInputs<'_>,
    session: &metatorio_solver::EditSession,
) -> Result<(SolveResult, Option<PreparedUniverse>), metatorio_factorio_project::RuntimeError> {
    let mut model = None;
    let universe = inputs.frame();
    let result = solve_universe_inner(inputs, universe, Some(session), None, Some(&mut model))?;
    Ok((result, model))
}

/// Manual edits and cleanup already carry physical rows. Compact or
/// provider-selected candidates never enter the editor readout pipeline.
pub(crate) fn solve_universe_inner(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
    session: Option<&metatorio_solver::EditSession>,
    witnesses: Option<&mut Vec<MechanicId>>,
    output: Option<&mut Option<PreparedUniverse>>,
) -> Result<SolveResult, metatorio_factorio_project::RuntimeError> {
    let store = inputs.store;
    let project = inputs.settings;
    metatorio_factorio_project::check_solve_cancelled()?;
    metatorio_factorio_project::validate::indicators(
        store,
        universe.budgets.iter().map(|b| &b.metric),
    )?;
    let mut origins = Origins::default();
    let (problem, routing) = build_universe_problem(
        inputs,
        universe,
        universe.budgets.iter().map(|b| &b.metric),
        &metatorio_factorio_candidates::Enumeration::Physical,
        None,
        Some(&mut origins),
    )?;
    let conversions = witnesses
        .as_ref()
        .map(|_| crate::solve::support::ConversionSupport::collect(&problem, &routing.vent))
        .transpose()?;
    metatorio_factorio_project::check_solve_cancelled()?;
    // Explicit fuel outlets can change sign with the target. Keep the
    // entire physical expansion and routing step for those rows.
    let output = output.filter(|_| witnesses.is_none() && !routing.active());
    let mut prepared = None;
    let direct = problem.target.len() - universe.target_expressions.len();
    let boundary = crate::boundary::Boundary::of(
        &universe.requirements,
        universe.strict_sink,
        problem.target.iter().map(|t| t.constant),
    );
    let (mut solution, budgets) = routing.solve_document(
        problem,
        universe,
        session,
        output.as_ref().map(|_| &mut prepared),
    )?;
    metatorio_factorio_project::check_solve_cancelled()?;

    let receipts = routing.decode(&mut solution)?;
    if witnesses.is_none()
        && let ProductionSolution::NotSolved { description, .. } = &mut solution
    {
        metatorio_factorio_candidates::fluids::explain_inlets(
            description,
            store,
            universe
                .mechanics
                .iter()
                .filter(|e| e.enabled)
                .map(|e| &e.mechanic.activity),
        );
    }
    if let (Some(conversions), Some(witnesses), ProductionSolution::Solved { prim, .. }) =
        (conversions, witnesses, &solution)
    {
        witnesses.extend(conversions.active(prim).filter_map(|id| id.mechanic()));
    }
    let mut result = origins.result(
        solution,
        boundary,
        (inputs.project, universe.id),
        project.settings.solver,
        receipts,
    );
    if matches!(result.status, SolveStatus::Solved { .. }) {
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

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) fn mount(
        store: &PrototypeStore,
        project: &ProjectDocument,
        universe: &FactoryDocument,
    ) -> crate::Runtime {
        let mut runtime = crate::Runtime::from_document(metatorio_factorio_project::AppDocument {
            projects: vec![ProjectDocument {
                scopes: vec![universe.clone().into()],
                context_id: Some("test".into()),
                ..project.clone()
            }],
            ..Default::default()
        })
        .unwrap();
        runtime
            .install_context("test".into(), store.clone())
            .unwrap();
        runtime
    }

    use super::*;
    use metatorio_core::{LocalActivity, RecipeMechanic};
    use metatorio_factorio_project::document::{FlowTarget, ProductionEntry, ProjectSettings};
    use serde_json::json;

    fn item(name: &str) -> IdWithQuality {
        IdWithQuality::new(name, "normal")
    }

    fn orbit(mut data: serde_json::Value) -> PrototypeStore {
        data["planet"] = json!({"nauvis": {}});
        PrototypeStore::load(&data).unwrap()
    }

    fn free_ore() -> serde_json::Value {
        json!({"free-ore": {
            "energy_required": 1,
            "ingredients": [],
            "results": [{"type":"item", "name":"iron-ore","amount":1}]
        }})
    }

    #[test]
    fn local_recipe_and_explicit_orbital_drop_solve() {
        let store = orbit(json!({
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore", "stack_size": 50 }
            },
            "recipe":free_ore(),
            "assembling-machine": {
                "assembling-machine-1": {
                    "type": "assembling-machine", "name": "assembling-machine-1",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" }
                }
            }
        }));
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let mechanic = |location: Location| ProductionEntry {
            id: MechanicId(2),
            enabled: true,
            mechanic: PlanColumn::placed(
                LocalActivity::recipe(RecipeMechanic {
                    recipe: item("free-ore"),
                    machine: item("assembling-machine-1"),
                    module_config: Default::default(),
                    fuel: None,
                }),
                Some(location),
            ),
        };
        let universe = FactoryDocument {
            discover_sites: true,
            settings: Default::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: FactoryId(3),
            name: "test".into(),
            mechanics: vec![
                mechanic(Location::space()),
                ProductionEntry {
                    id: MechanicId(5),
                    enabled: true,
                    mechanic: shipment(
                        orbital_drop(),
                        &Location::planet("nauvis"),
                        item("iron-ore"),
                    ),
                },
            ]
            .into(),
            targets: vec![FlowTarget {
                id: metatorio_factorio_project::id::TargetId(4),
                flow: Resource::new(Location::planet("nauvis"), DualVar::item(item("iron-ore"))),
                amount: 1.0,
            }],
            target_expressions: vec![metatorio_factorio_project::document::TargetExpression {
                id: metatorio_factorio_project::id::TargetExpressionId(6),
                constant: 2.0,
                terms: vec![
                    metatorio_factorio_project::document::TargetTerm {
                        id: metatorio_factorio_project::id::TargetTermId(7),
                        flow: Resource::new(
                            Location::planet("nauvis"),
                            DualVar::item(item("iron-ore")),
                        ),
                        coefficient: 1.0,
                    },
                    metatorio_factorio_project::document::TargetTerm {
                        id: metatorio_factorio_project::id::TargetTermId(8),
                        flow: Resource::new(Location::space(), DualVar::item(item("iron-ore"))),
                        coefficient: 1.0,
                    },
                ],
            }],
            external_inputs: vec![],
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = mount(&store, &project, &universe)
            .solve(project.id, universe.id)
            .unwrap()
            .into_result();
        let SolveStatus::Solved { cost, flows, .. } = result.status else {
            panic!("universe should solve: {result:?}");
        };
        assert!(cost >= 0.0);
        assert!(flows.iter().any(|flow| {
            flow.resource.location == Some(Location::planet("nauvis"))
                && flow.resource.flow == DualVar::item(item("iron-ore"))
                && flow.amount > 0.9
        }));

        #[cfg(feature = "highs")]
        {
            let session = metatorio_solver::EditSession::default();

            use metatorio_factorio_project::{AppMessage, TargetAction, TargetExpressionAction};
            let mut r = mount(&store, &project, &universe);
            for amount in [1.0, 4.0, 0.25, 1.0] {
                for action in [
                    metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
                        target: universe.targets[0].id,
                        amount,
                    }),
                    metatorio_factorio_project::ScopeAction::TargetExpression(
                        TargetExpressionAction::SetConstant {
                            expression: universe.target_expressions[0].id,
                            constant: 2.0 * amount,
                        },
                    ),
                ] {
                    r.dispatch(AppMessage::edit(project.id, universe.id, action))
                        .unwrap();
                }
                let snap = r.factory_snapshot(project.id, universe.id).unwrap();
                let inputs = snap.factory_inputs();
                let warm = solve_universe_inner(&inputs, snap.frame(), Some(&session), None, None)
                    .unwrap();
                let cold = solve_universe_inner(&inputs, snap.frame(), None, None, None).unwrap();
                let prepared = r.solve(project.id, universe.id).unwrap();
                // Compare the full ordered mapping, including the space
                // producer and the drop amount, site, physical rate and cost.
                assert_eq!(prepared.status, cold.status);
                let SolveStatus::Solved { cost, flows, .. } = warm.status else {
                    panic!("expected feasible edit");
                };
                let SolveStatus::Solved { cost: expected, .. } = cold.status else {
                    panic!("expected feasible reference");
                };
                assert!((cost - expected).abs() < 1e-8 * expected.abs().max(1.0));
                for term in &universe.target_expressions[0].terms {
                    let actual = flows
                        .iter()
                        .find(|f| f.resource.is_balance(&term.flow))
                        .unwrap();
                    assert!((actual.amount - amount).abs() < 1e-8);
                }
            }
        }
    }
    #[test]
    fn transfer_consumes_local_rocket_weight_capacity() {
        let store = orbit(json!({
            "utility-constants": {"default": {"default_item_weight": 100, "default_rocket_lift_weight": 1200}},
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore", "stack_size": 50, "weight": 1000 }
            },
            "recipe":free_ore(),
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
        }));
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let universe = FactoryDocument {
            discover_sites: true,
            settings: Default::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: FactoryId(3),
            name: "transfer".into(),
            mechanics: vec![
                ProductionEntry {
                    id: MechanicId(2),
                    enabled: true,
                    mechanic: PlanColumn::placed(
                        LocalActivity::recipe(RecipeMechanic {
                            recipe: item("free-ore"),
                            machine: item("silo"),
                            module_config: Default::default(),
                            fuel: None,
                        }),
                        Some(Location::planet("nauvis")),
                    ),
                },
                ProductionEntry {
                    id: MechanicId(4),
                    enabled: true,
                    mechanic: shipment(
                        orbital_export(),
                        &Location::planet("nauvis"),
                        item("iron-ore"),
                    ),
                },
            ]
            .into(),
            targets: vec![FlowTarget {
                id: metatorio_factorio_project::id::TargetId(5),
                flow: Resource::new(Location::space(), DualVar::item(item("iron-ore"))),
                amount: 1.0,
            }],
            target_expressions: Vec::new(),
            external_inputs: vec![],
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = mount(&store, &project, &universe)
            .solve(project.id, universe.id)
            .unwrap()
            .into_result();
        let SolveStatus::Solved {
            cost,
            flows,
            mechanics,
        } = result.status
        else {
            panic!("transfer universe should solve: {result:?}");
        };
        assert!(cost >= 0.0);
        assert!(flows.iter().any(|flow| {
            flow.resource.location == Some(Location::space())
                && flow.resource.flow == DualVar::item(item("iron-ore"))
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
                flow.resource.location == Some(Location::planet("nauvis"))
                    && flow.resource.flow == DualVar::rocket_weight()
                    && flow.amount >= -0.01
                    && (flow.amount - expected_capacity).abs() < 0.01
            }),
            "{flows:?}"
        );
    }
    #[test]
    fn space_implicit_source_requires_explicit_drop_to_reach_planet() {
        let store = orbit(json!({
            "item": {
                "iron-chunk": { "type": "item", "name": "iron-chunk", "stack_size": 50 }
            },
            "asteroid-chunk": {
                "direct": { "minable": { "mining_time": 1, "result": "iron-chunk" } }
            }
        }));
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings::default(),
            ..ProjectDocument::default()
        };
        let mut universe = FactoryDocument {
            discover_sites: true,
            settings: Default::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            id: FactoryId(3),
            name: "source".into(),
            mechanics: Default::default(),
            targets: vec![FlowTarget {
                id: metatorio_factorio_project::id::TargetId(5),
                flow: Resource::new(
                    Location::planet("nauvis"),
                    DualVar::item(item("iron-chunk")),
                ),
                amount: 1.0,
            }],
            target_expressions: Vec::new(),
            external_inputs: vec![],
            strict_source: true,
            strict_sink: false,
            budgets: Vec::new(),
        };
        let result = mount(&store, &project, &universe)
            .solve(project.id, universe.id)
            .unwrap();
        assert!(matches!(result.status, SolveStatus::NotSolved { .. }));
        universe.mechanics.push(ProductionEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: shipment(
                orbital_drop(),
                &Location::planet("nauvis"),
                item("iron-chunk"),
            ),
        });
        let result = mount(&store, &project, &universe)
            .solve(project.id, universe.id)
            .unwrap();
        assert!(
            matches!(result.status, SolveStatus::Solved { .. }),
            "{result:?}"
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    fn vanilla_factory_auto_plan_iron_plate() {
        use crate::solve::Runtime;
        use metatorio_factorio_project::document::{
            AppDocument, FactoryDocument, FactorySettings, FlowTarget, ProjectDocument,
            ProjectSettings,
        };
        use metatorio_factorio_project::id::FactoryId;
        use metatorio_factorio_project::id::ProjectId;

        use metatorio_data::{RecipeComponent, types::Product};

        let factory = FactoryDocument {
            id: FactoryId(2),
            name: "iron".to_string(),
            settings: FactorySettings {
                planet: Some("nauvis".to_string()),
                ..FactorySettings::default()
            },
            targets: vec![FlowTarget {
                id: metatorio_factorio_project::id::TargetId(3),
                flow: DualVar::item(item("iron-plate")).into(),
                amount: 1.0,
            }],
            ..FactoryDocument::default()
        };
        let project = ProjectDocument {
            scopes: vec![factory.into()],
            id: ProjectId(1),
            name: "vanilla".to_string(),
            context_id: Some("vanilla".to_string()),
            settings: ProjectSettings {
                all_accessible: true,
                ..ProjectSettings::default()
            },
            ..ProjectDocument::default()
        };
        let mut runtime =
            Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
        runtime
            .install_context("vanilla".to_string(), crate::test_dumps::VANILLA.clone())
            .unwrap();
        runtime.set_active_context(Some("vanilla".to_string()));
        let result = runtime
            .auto_plan(ProjectId(1), FactoryId(2))
            .expect("factory auto plan")
            .into_result();
        assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
        let crate::SolveStatus::Solved { mechanics, .. } = result.status else {
            panic!("written factory did not solve")
        };
        let rows = runtime
            .state()
            .read_scope(ProjectId(1), FactoryId(2))
            .unwrap();
        let store = runtime.context_store(ProjectId(1)).unwrap();
        // An iron ore input or an idle machine with "iron" in its name is insufficient.
        let active_recipes = mechanics.iter().filter(|m| m.amount > 0.0).filter_map(|m| {
            let row = rows.row(rows.index(m.mechanic).unwrap());
            assert!(row.enabled);
            row.content.recipe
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
    fn plan_vanilla_universe(universe: FactoryDocument) -> SolveResult {
        let project = ProjectDocument {
            id: ProjectId(1),
            settings: ProjectSettings {
                all_accessible: true,
                solver: metatorio_solver::LpSolver::Highs,
                ..ProjectSettings::default()
            },
            ..ProjectDocument::default()
        };
        mount(&crate::test_dumps::VANILLA, &project, &universe)
            .auto_plan(project.id, universe.id)
            .expect("universe auto plan")
            .into_result()
    }

    #[cfg(feature = "highs")]
    #[test]
    #[ignore = "full global strict LP; run with --release --ignored"]
    fn vanilla_universe_auto_plan_iron_plate() {
        let iron = Resource::new(
            Location::planet("nauvis"),
            DualVar::item(item("iron-plate")),
        );
        let amount = 1000.0;
        let result = plan_vanilla_universe(FactoryDocument {
            discover_sites: true,
            id: FactoryId(2),
            name: "iron".to_string(),
            targets: vec![FlowTarget {
                id: metatorio_factorio_project::id::TargetId(3),
                flow: iron.clone(),
                amount,
            }],
            ..FactoryDocument::default()
        });
        let SolveStatus::Solved { flows, .. } = result.status else {
            panic!("iron plate should be planned: {result:?}");
        };
        assert!(
            flows.iter().any(|flow| flow.resource.is_balance(&iron)
                && flow.amount.is_finite()
                && flow.amount >= amount * (1.0 - 1e-7)),
            "{flows:?}"
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    #[ignore = "full vanilla universe auto-plan (33k candidates); run with --release --ignored"]
    fn vanilla_auto_plan_finds_quantum_processor_without_target_location() {
        use metatorio_factorio_project::document::{TargetExpression, TargetTerm};

        let quantum = item("quantum-processor");
        let result = plan_vanilla_universe(FactoryDocument {
            discover_sites: true,
            id: FactoryId(2),
            name: "vanilla quantum".to_string(),
            target_expressions: vec![TargetExpression {
                id: metatorio_factorio_project::id::TargetExpressionId(3),
                constant: 1.0,
                terms: vec![
                    TargetTerm {
                        id: metatorio_factorio_project::id::TargetTermId(4),
                        flow: Resource::new(
                            Location::planet("aquilo"),
                            DualVar::item(quantum.clone()),
                        ),
                        coefficient: 1.0,
                    },
                    TargetTerm {
                        id: metatorio_factorio_project::id::TargetTermId(5),
                        flow: Resource::new(
                            Location::planet("nauvis"),
                            DualVar::item(quantum.clone()),
                        ),
                        coefficient: 1.0,
                    },
                ],
            }],
            ..FactoryDocument::default()
        });
        let SolveStatus::Solved { flows, .. } = result.status else {
            panic!("quantum processor should be planned: {result:?}");
        };
        assert!(
            flows.iter().any(|flow| {
                flow.resource.location == Some(Location::planet("aquilo"))
                    && flow.resource.flow == DualVar::item(quantum.clone())
                    && flow.amount > 0.9
            }),
            "{flows:?}"
        );
    }
}
