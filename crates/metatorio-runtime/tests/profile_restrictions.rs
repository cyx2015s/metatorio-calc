//! No recipe replacement in these fixtures. In particular, an empty alias
//! table must not turn off force restrictions in solvers or old documents.
#[path = "support/route.rs"]
mod route;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{Accessible, DualVar, IdWithQuality, LocalActivity, Location, RecipeMechanic};
use metatorio_data::profile::{context_id, prepare};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction, NewMechanic};
#[cfg(feature = "highs")]
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, RuntimeError, TargetExpression, TargetExpressionId, TargetTerm,
    TargetTermId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, HistoryAction, MechanicListAction, PlanningAction, RuntimeState,
    ScopeAction, SettingAction, TargetAction,
};
use metatorio_runtime::*;
use serde_json::{Value, json};

#[path = "support/force.rs"]
mod force;
use force::{F, LOCAL, P, ROW, U};
fn recipe(name: &str, machine: &str) -> RecipeMechanic {
    RecipeMechanic {
        recipe: name.into(),
        machine: machine.into(),
        ..Default::default()
    }
}

fn replacement() -> Value {
    json!({"machine_replacements":[{"from":"press","to":"upgraded"}]})
}

#[cfg(feature = "highs")]
fn reserved() -> Value {
    json!({"reserved_modules":["script-module"],"reserved_beacons":["script-tower"]})
}

fn load(mut selection: Value, doc: AppDocument) -> Runtime {
    let machine = json!({"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,
        "allowed_effects":["speed"],"energy_source":{"type":"void"}});
    let make = json!({"enabled":true,"energy_required":1,
        "results":[{"type":"item","name":"part","amount":1}]});
    let raw = serde_json::to_vec(&json!({
        "recipe":{"assemble":make,"locked":make},
        "item":{"part":{},"press":{"place_result":"press"}},
        "assembling-machine":{"press":machine,"upgraded":machine,
            "fixed":{"fixed_recipe":"locked","crafting_categories":["crafting"],"crafting_speed":1}},
        "beacon":{"script-tower":{"hidden":true},"normal-tower":{"module_slots":1,"allowed_effects":["speed"]}},
        "module":{"script-module":{"hidden":true,"category":"speed","effect":{"speed":0.5}}},
        "planet":{"nauvis":{}}
    })).unwrap();
    selection["source"] = "demo:assembly".into();
    selection["choice"] = "new".into();
    let rules = json!({"version":2,"base_context":context_id(&raw),"save":"fixture",
        "force":"player","revision":"1","selections":[selection]});
    let store = prepare(&raw, &rules.to_string()).unwrap().store;
    assert!(!store.has_recipe_replacements());
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("force".into(), store).unwrap();
    rt
}

fn document(row: RecipeMechanic) -> AppDocument {
    let activity = LocalActivity::recipe(row);
    let mut doc = force::pair(DualVar::item("part".into()), activity.clone(), activity);
    doc.projects[0].planning.preserve_existing_mechanics = true;
    doc
}

#[cfg(feature = "highs")]
fn factory(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, F, action)
}

#[cfg(feature = "highs")]
fn universe(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, U, action)
}

fn project(action: SettingAction) -> AppMessage {
    AppMessage::Settings {
        project: P,
        target: None,
        action,
    }
}

fn reject<T>(outcome: Result<T, RuntimeError>, name: &str) {
    let message = outcome
        .err()
        .expect("restricted prototype was accepted")
        .to_string();
    assert!(message.contains(name), "{name:?} missing in {message}");
}

#[cfg(feature = "highs")]
#[test]
fn disabled_routes_replaced_machines_and_scripted_equipment_are_repairable() {
    let disabled = json!({"disabled_recipes":["locked"]});
    let modules = |config: Value| {
        let mut row = recipe("assemble", "upgraded");
        row.module_config = serde_json::from_value(config).unwrap();
        row
    };
    let hidden_module = IdWithQuality::from("script-module");
    for (rules, stale, key) in [
        (replacement(), recipe("assemble", "press"), "upgraded"),
        (disabled.clone(), recipe("locked", "upgraded"), "locked"),
        (disabled, recipe("assemble", "fixed"), "locked"),
        (
            reserved(),
            modules(json!({"modules":[hidden_module]})),
            "script-module",
        ),
        (
            reserved(),
            modules(json!({"beacons":[{"beacon":IdWithQuality::from("script-tower")}]})),
            "script-tower",
        ),
        (
            reserved(),
            modules(
                json!({"beacons":[{"beacon":IdWithQuality::from("normal-tower"),
            "modules":[[hidden_module,1]]}]}),
            ),
            "script-module",
        ),
    ] {
        let mut rt = load(rules, document(stale.clone()));
        let before_view = rt.state().read_snapshot();
        let before = rt.state().checkpoint();
        reject(rt.solve(P, F), key);
        reject(rt.solve(P, U), key);
        reject(rt.auto_plan(P, F), key);
        reject(rt.auto_plan(P, U), key);
        reject(
            solve::factory_candidates(&rt.factory_snapshot(P, F).unwrap()),
            key,
        );
        reject(
            rt.dispatch(factory(ScopeAction::MechanicList(
                MechanicListAction::Clone { mechanic: ROW },
            ))),
            key,
        );
        reject(
            rt.dispatch(universe(ScopeAction::MechanicList(
                MechanicListAction::Clone { mechanic: LOCAL },
            ))),
            key,
        );
        assert_eq!(rt.state().checkpoint(), before);

        for (target, id) in [(F, ROW), (U, LOCAL)] {
            let review = rt
                .machine_review_snapshot(P, target)
                .unwrap()
                .inspect()
                .unwrap();
            assert_eq!(review.issues.len(), 1);
            assert_eq!(review.issues[0].mechanic, id);
            assert!(review.issues[0].diagnostic.message.contains(key));
            rt.dispatch_checked(
                &review.guard,
                AppMessage::DisableIncompatible {
                    project: P,
                    target,
                    mechanics: vec![id],
                },
            )
            .unwrap();
        }
        let disabled = rt.state().checkpoint();
        reject(
            rt.dispatch(factory(ScopeAction::MechanicList(
                MechanicListAction::SetEnabled {
                    mechanic: ROW,
                    enabled: true,
                },
            ))),
            key,
        );
        reject(
            rt.dispatch(universe(ScopeAction::MechanicList(
                MechanicListAction::SetEnabled {
                    mechanic: LOCAL,
                    enabled: true,
                },
            ))),
            key,
        );
        let edit = |recipe: &RecipeMechanic| {
            universe(metatorio_factorio_project::ScopeAction::replace(
                LOCAL,
                NewMechanic {
                    kind: MechanicKind::Recipe.into(),
                    fields: vec![
                        MechanicAction::Select(SelectionEdit::Recipe(recipe.recipe.clone())),
                        MechanicAction::Select(SelectionEdit::Machine(recipe.machine.clone())),
                        MechanicAction::Module(ModuleAction::ReplaceConfig {
                            config: recipe.module_config.clone().into(),
                        }),
                    ],
                },
            ))
        };
        reject(rt.dispatch(edit(&stale)), key);
        assert_eq!(rt.state().checkpoint(), disabled);
        rt.dispatch(edit(&recipe("assemble", "upgraded"))).unwrap();
        rt.dispatch(universe(ScopeAction::MechanicList(
            MechanicListAction::SetEnabled {
                mechanic: LOCAL,
                enabled: true,
            },
        )))
        .unwrap();
        assert!(
            rt.machine_review_snapshot(P, U)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
                .is_empty()
        );
        for _ in 0..4 {
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
        }
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            before_view.export_document()
        );
    }
}

#[test]
fn old_references_can_be_removed_without_unlocking_or_aliasing_them() {
    let mut rule = replacement();
    rule["disabled_recipes"] = json!(["locked"]);
    rule["reserved_modules"] = json!(["script-module"]);
    let mut doc = document(recipe("assemble", "upgraded"));
    let owner = &mut doc.projects[0];
    owner.planning.machine_preferences.push("press".into());
    owner
        .planning
        .enumerate_modules
        .push("script-module".into());
    owner.settings.recipe_productivity = serde_json::from_value(json!([
        {"recipe":"locked","productivity":0.5}
    ]))
    .unwrap();
    let mut rt = load(rule, doc);
    for (name, node) in [
        ("locked", Accessible::recipe("locked".into())),
        ("press", Accessible::entity("press".into())),
        ("script-module", Accessible::item("script-module".into())),
    ] {
        reject(
            rt.dispatch(project(SettingAction::AddMilestone {
                node,
                unlocked: true,
            })),
            name,
        );
    }
    for action in [
        SettingAction::Planning(PlanningAction::RemoveMachinePreference {
            machine: "press".into(),
        }),
        SettingAction::Planning(PlanningAction::RemoveEnumeratedModule {
            module: "script-module".into(),
        }),
        SettingAction::RemoveRecipeProductivity {
            recipe: "locked".into(),
        },
    ] {
        assert!(rt.dispatch(project(action)).unwrap().changed);
    }
    let exclude = |name: &str| {
        project(SettingAction::Planning(
            PlanningAction::RemoveEnumeratedModule {
                module: name.into(),
            },
        ))
    };
    // Removing the reserved module twice is safe, but removing an ordinary
    // item that was never a module must not report a successful exclusion.
    let before = rt.state().read_snapshot();
    assert!(!rt.dispatch(exclude("script-module")).unwrap().changed);
    assert!(matches!(
        rt.dispatch(exclude("part")),
        Err(RuntimeError::InvalidValue(_))
    ));
    assert!(before.is_current(rt.state()));
    // The placeable item retains its name. Only the old entity was retired.
    let target = |flow| AppMessage::edit(P, F, ScopeAction::Target(TargetAction::add(flow, 1.)));
    reject(
        rt.dispatch(target(DualVar::entity("press".into()))),
        "upgraded",
    );
    rt.dispatch(target(DualVar::item("press".into()))).unwrap();
}

#[cfg(feature = "highs")]
#[test]
fn hard_caps_in_old_documents_do_not_become_free_on_other_machines() {
    for (rules, measure, key) in [
        (replacement(), Measure::Machine("press".into()), "upgraded"),
        (
            json!({"disabled_recipes":["locked"]}),
            Measure::Recipe("locked".into()),
            "locked",
        ),
    ] {
        let cap = |location| Budget {
            metric: Indicator::Linear(Box::new(LinearIndicator {
                version: 1,
                id: "test:quota".into(),
                label: "加工上限".into(),
                unit: "台".into(),
                assumptions: vec![],
                terms: vec![LinearTerm {
                    dimensions: Default::default(),
                    location,
                    measure: measure.clone(),
                    factor: 1.,
                }],
            })),
            min: None,
            max: Some(0.),
            penalty: None,
        };
        let mut doc = document(recipe("assemble", "upgraded"));
        doc.projects[0].factories_mut().next().unwrap().budgets = vec![cap(None)];
        doc.projects[0].factories_mut().last().unwrap().budgets =
            vec![cap(Some(Location::space()))];
        let mut rt = load(rules, doc);
        reject(rt.solve(P, F), key);
        reject(rt.solve(P, U), key);
        reject(rt.auto_plan(P, F), "test:quota");
        reject(rt.auto_plan(P, U), "test:quota");
    }
}

#[cfg(feature = "highs")]
#[test]
fn protected_flows_are_caught_before_aggregation_and_in_orbital_cargo() {
    let mut doc = document(recipe("assemble", "upgraded"));
    let flow = DualVar::item("script-module".into());
    let project = &mut doc.projects[0];
    project.planning.preserve_existing_mechanics = false;
    // The item has opposite signs at two distinct ports. Dropping the
    // placement before checking availability would hide both.
    let orbit = metatorio_core::Resource::new(Location::space(), flow.clone());
    project.scopes[0].target_expressions.push(TargetExpression {
        id: TargetExpressionId(8),
        constant: 0.,
        terms: vec![
            TargetTerm {
                id: TargetTermId(9),
                flow: flow.into(),
                coefficient: 1.,
            },
            TargetTerm {
                id: TargetTermId(10),
                flow: orbit.clone(),
                coefficient: -1.,
            },
        ],
    });
    project.scopes[1].external_inputs.push(ExternalInput {
        id: ExternalInputId(11),
        flow: orbit,
        penalty: 0.,
    });
    let mut rt = load(reserved(), doc.clone());
    reject(rt.solve(P, F), "script-module");
    reject(rt.solve(P, U), "script-module");
    reject(rt.auto_plan(P, F), "script-module");
    reject(rt.auto_plan(P, U), "script-module");
    // The worker must reject this before publication, even if it would
    // otherwise choose an empty or fully regenerated list.
    let snapshot = rt.factory_snapshot(P, F).unwrap();
    reject(solve::factory_candidates(&snapshot), "script-module");
    for scope in [F, U] {
        let source = rt.factory_snapshot(P, scope).unwrap();
        reject(source.plan(|_| {}), "script-module");
    }
    let project = &mut doc.projects[0];
    project
        .factories_mut()
        .last()
        .unwrap()
        .external_inputs
        .clear();
    project.planning.preserve_existing_mechanics = true;
    for key in [
        metatorio_core::process::orbital_export(),
        metatorio_core::process::orbital_drop(),
    ] {
        project.factories_mut().last().unwrap().mechanics[0].mechanic = route::shipment(
            key,
            Location::planet("nauvis"),
            IdWithQuality::from("script-module"),
        );
        rt.replace_workspace(
            RuntimeState::new(AppDocument {
                projects: vec![project.clone()],
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        reject(rt.solve(P, U), "script-module");
        reject(rt.auto_plan(P, U), "script-module");
    }
}
