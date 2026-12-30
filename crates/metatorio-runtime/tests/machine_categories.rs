//! Manual, automatic and imported configurations share physical eligibility.
use metatorio_core::{Context, GameState, IdWithQuality, expand::expand_components};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::*;
use serde_json::{Value, json};

#[path = "../../../tests/support/factorio.rs"]
mod factorio;

#[path = "machine_categories/channels.rs"]
mod channels;
#[path = "machine_categories/inputs.rs"]
mod inputs;
#[path = "machine_categories/modules.rs"]
mod modules;
#[path = "machine_categories/review.rs"]
mod review;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn recipe(machine: &str, name: &str) -> Value {
    json!({"type":"recipe","machine":IdWithQuality::from(machine),"recipe":IdWithQuality::from(name)})
}

fn document(row: Value, enabled: bool) -> AppDocument {
    let target = json!({"Item":IdWithQuality::from("part")});
    let space = json!({"kind":"space"});
    serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"game","settings":{"all_accessible":true},
        "planning":{"alternative_count":8,"machine_preferences":[IdWithQuality::from("preset")]},
        "factories":[{"id":F,"strict_source":true,
            "targets":[{"id":6,"flow":target,"amount":1}],
            "mechanics":[{"id":4,"enabled":enabled,"mechanic":row}]}],
        "universes":[{"id":U,"strict_source":true,
            "targets":[{"id":7,"flow":{"location":space,"flow":target},"amount":1}],
            "mechanics":[{"id":5,"enabled":enabled,"mechanic":{"type":"local","location":space,"mechanic":row}}]}]
    }]})).unwrap()
}

fn runtime(row: Value, enabled: bool) -> Runtime {
    let mut rt = Runtime::from_document(document(row, enabled)).unwrap();
    let out = json!([{"type":"item","name":"part","amount":1}]);
    let store = PrototypeStore::load(&json!({
        "item":{"part":{}},
        "recipe":{
            "plain":{"results":out},
            "fixed":{"enabled":false,"results":out},
            "mixed":{"category":"alien","additional_categories":["smelting"],"results":out},
            "alien":{"categories":["alien"],"results":out},
            "wet":{"categories":["smelting"],"ingredients":[{"type":"fluid","name":"water","amount":1}],"results":out}
        },
        "assembling-machine":{
            "preset":{"crafting_categories":["crafting"],"fixed_recipe":"fixed","crafting_speed":9,"energy_source":{"type":"void"}},
            "assembler":{"crafting_categories":["crafting"],"crafting_speed":1,"energy_source":{"type":"void"}},
            "legacy":{"crafting_speed":1,"energy_source":{"type":"void"}}
        },
        "furnace":{"oven":{"crafting_categories":["smelting"],"crafting_speed":1,"energy_source":{"type":"void"}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"mining_speed":1,"energy_source":{"type":"void"}}},
        "resource":{
            "ore":{"category":"","minable":{"mining_time":1,"result":"part"}},
            "hard":{"category":"hard-solid","minable":{"mining_time":1,"result":"part"}}
        }
    })).unwrap();
    rt.install_context("game".into(), store).unwrap();
    rt
}

fn first_row(rt: &Runtime) -> metatorio_core::mechanic::MechanicComponents<'_> {
    rt.state()
        .read_scope(P, analysis::AnalysisScope::Factory(F))
        .unwrap()
        .row(0)
        .local()
        .unwrap()
}

fn expanded(rt: &Runtime) -> bool {
    let store = rt.context_arc(P).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    !expand_components([((), first_row(rt))], &ctx)
        .variables
        .is_empty()
}

fn check_error(rt: &mut Runtime, problem: &str) {
    let factory = rt.solve_factory(P, F).unwrap_err().to_string();
    let universe = rt.solve_universe(P, U).unwrap_err().to_string();
    assert!(
        factory.contains(problem) && factory.contains("机制 4"),
        "{factory}"
    );
    assert!(
        universe.contains(problem) && universe.contains("机制 5"),
        "{universe}"
    );
    assert!(!expanded(rt));
}

#[cfg(feature = "highs")]
fn preserve_existing(rt: &mut Runtime) {
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::PreserveExistingMechanics>(true),
    })
    .unwrap();
}

#[cfg(feature = "highs")]
#[test]
fn no_phantom_output_and_no_preserved_plan_commit_for_invalid_active_rows() {
    for (row, problem) in [
        (recipe("assembler", "alien"), "类别"),
        (recipe("preset", "plain"), "固定使用配方 fixed"),
        (recipe("oven", "wet"), "流体输入口"),
        (
            json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":"hard"}),
            "hard-solid",
        ),
    ] {
        let mut rt = runtime(row, true);
        check_error(&mut rt, problem);
        preserve_existing(&mut rt);
        let before = rt.state().checkpoint();
        assert!(
            rt.auto_plan(P, F)
                .unwrap_err()
                .to_string()
                .contains(problem)
        );
        assert!(
            rt.auto_plan_universe(P, U)
                .unwrap_err()
                .to_string()
                .contains(problem)
        );
        assert_eq!(before, rt.state().checkpoint());
    }
}

#[test]
fn explicit_machine_choices_and_manual_picker_share_the_same_physical_pairs() {
    use MechanicKind::{Mining, Recipe};
    use analysis::AnalysisScope::{Factory, Universe};
    let crafting = &["assembler", "legacy", "oven", "preset"][..];
    for (role, work, expected) in [
        (Recipe, "", crafting),
        (Recipe, "plain", &["assembler", "legacy"]),
        (Recipe, "fixed", &["assembler", "legacy", "preset"]),
        (Recipe, "mixed", &["legacy", "oven"]),
        (Recipe, "wet", &[]),
        (Mining, "ore", &["drill"]),
        (Mining, "hard", &[]),
        (Mining, "", &["drill"]),
    ] {
        let row = if role == Recipe {
            recipe("", work)
        } else {
            json!({"type":"mining","resource":work})
        };
        for (target, mechanic) in [(Factory(F), MechanicId(4)), (Universe(U), MechanicId(5))] {
            let mut rt = runtime(row.clone(), true);
            let mut offered = validate::allowed_machines(
                rt.context_store(P).unwrap(),
                serde_json::from_value::<metatorio_core::LocalActivity>(row.clone())
                    .unwrap()
                    .components(),
            )
            .unwrap();
            offered.sort();
            assert_eq!(offered, expected, "{role:?} {work}");
            for machine in ["assembler", "legacy", "oven", "preset", "drill"] {
                let before = rt.state().read_snapshot();
                let result = rt.dispatch(AppMessage::edit(
                    P,
                    target,
                    ScopeAction::Mechanic {
                        mechanic,
                        action: MechanicAction::Select(SelectionEdit::Machine(machine.into())),
                    },
                ));
                if expected.contains(&machine) {
                    assert!(result.unwrap().changed);
                    let local = rt
                        .state()
                        .read_scope(P, target)
                        .unwrap()
                        .row(0)
                        .local()
                        .unwrap();
                    assert_eq!(local.machine.unwrap().id, machine);
                    rt.undo().unwrap();
                } else {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains(machine), "{error}");
                    assert!(before.is_current(rt.state()));
                }
            }
        }
    }
}

#[test]
fn disabled_incompatible_row_rejects_an_invalid_reselection_and_can_be_repaired() {
    let mut rt = runtime(recipe("preset", "plain"), false);
    let pick = |machine: &str| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::Select(SelectionEdit::Machine(machine.into())),
            },
        )
    };
    let before = rt.state().read_snapshot();
    let error = rt.dispatch(pick("preset")).unwrap_err().to_string();
    assert!(error.contains("固定使用配方 fixed"), "{error}");
    assert!(before.is_current(rt.state()));
    rt.dispatch(pick("assembler")).unwrap();
    assert_eq!(first_row(&rt).machine.unwrap().id, "assembler");
    assert!(!rt.state().read_scope(P, F.into()).unwrap().row(0).enabled);
    rt.undo().unwrap();
    assert_eq!(first_row(&rt).machine.unwrap().id, "preset");
}

#[test]
fn editor_preserves_the_unmatched_row_and_replaces_only_with_a_compatible_machine() {
    let mut rt = runtime(recipe("assembler", "plain"), true);
    let set = |name: &str| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::Select(SelectionEdit::Recipe(IdWithQuality::from(name))),
            },
        )
    };
    let has = |rt: &Runtime, machine: &str, name: &str| {
        let row = first_row(rt);
        row.machine.is_some_and(|m| m.id == machine) && row.recipe.is_some_and(|r| r.id == name)
    };
    rt.dispatch(set("alien")).unwrap();
    assert!(has(&rt, "assembler", "alien"));
    assert!(
        rt.solve_factory(P, F)
            .unwrap_err()
            .to_string()
            .contains("alien")
    );
    rt.undo().unwrap();
    assert!(has(&rt, "assembler", "plain"));
    rt.dispatch(set("mixed")).unwrap();
    assert!(has(&rt, "oven", "mixed"));
    assert!(matches!(
        rt.solve_factory(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    rt.dispatch(set("plain")).unwrap();
    assert!(
        has(&rt, "assembler", "plain"),
        "a fixed machine is ineligible even when preferred"
    );
}

#[cfg(feature = "highs")]
#[test]
fn fixed_recipe_and_partial_legacy_prototypes_do_not_turn_into_blanket_exclusions() {
    for row in [
        recipe("preset", "fixed"),
        recipe("legacy", "plain"),
        recipe("oven", "mixed"),
        json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":"ore"}),
    ] {
        let rt = runtime(row, true);
        rt.solve_factory(P, F).unwrap();
        rt.solve_universe(P, U).unwrap();
        assert!(expanded(&rt));
    }
    for rt in [
        runtime(recipe("assembler", "alien"), false),
        runtime(recipe("preset", ""), true),
    ] {
        assert!(matches!(
            rt.solve_factory(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        assert!(matches!(
            rt.solve_universe(P, U).unwrap().status,
            UniverseSolveStatus::NotSolved { .. }
        ));
    }
    let mut rt = runtime(recipe("assembler", "alien"), true);
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let pair = |id: &str, name: &str| {
        candidates.iter().any(|m| {
            let r = m.components();
            r.recipe.is_some_and(|recipe| recipe.id == name) && r.machine.unwrap().id == id
        })
    };
    assert!(pair("assembler", "plain"));
    assert!(pair("preset", "fixed"));
    assert!(pair("oven", "mixed"));
    assert!(!pair("legacy", "plain"));
    assert!(!pair("preset", "plain"));
    assert!(!pair("assembler", "alien"));
    assert!(!pair("oven", "wet"));
    assert!(matches!(
        rt.auto_plan(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
}

#[test]
#[ignore = "checks every recipe and machine pair in both repository dumps"]
fn dump_differential_checks_fixed_recipes_and_physical_boxes() {
    use metatorio_data::{AssemblingMachineComponent, CraftingMachineComponent, RecipeComponent};
    // Independent oracle for the two dumps. There are no optional assignments,
    // duplicate fixed claims or bidirectional boxes in these particular assets.
    fn required(entries: &Value) -> usize {
        let mut fixed = std::collections::BTreeSet::new();
        let mut count = 0;
        for fluid in entries
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["type"] == "fluid")
        {
            assert!(fluid["optional_fluidbox_indexes"].is_null());
            count += 1;
            if let Some(i) = fluid["fluidbox_index"].as_u64().filter(|i| *i != 0) {
                assert!(fixed.insert(i as usize));
            }
        }
        count.max(fixed.last().copied().unwrap_or_default())
    }
    for file in ["data-raw-dump.json", "data-raw-dump-heavily-modded.json"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(file);
        let raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let store = PrototypeStore::load(&raw).unwrap();
        let crafters: Vec<_> = store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| {
                let component = r.component::<CraftingMachineComponent>()?;
                let boxes = &raw[&r.type_][&r.name]["fluid_boxes"];
                let mut inputs = 0;
                let mut outputs = 0;
                for b in boxes.as_array().into_iter().flatten() {
                    match b["production_type"].as_str() {
                        Some("input") => inputs += 1,
                        Some("output") => outputs += 1,
                        other => panic!("unexpected storage {other:?}"),
                    }
                }
                Some((r, component, inputs, outputs))
            })
            .collect();
        let (mut pairs, mut kept, mut removed, mut blocked) = (0, 0, 0, 0);
        for recipe in store.group(PrototypeGroup::Recipe) {
            let component = recipe.component::<RecipeComponent>().unwrap();
            let source = &raw["recipe"][&recipe.name];
            let inputs = required(&source["ingredients"]);
            let outputs = required(&source["results"]);
            let categories = component
                .categories
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec!["crafting".into()]);
            for &(machine, component_m, in_slots, out_slots) in &crafters {
                pairs += 1;
                let category = component_m
                    .crafting_categories
                    .iter()
                    .any(|c| categories.contains(c));
                let fits = inputs <= in_slots && outputs <= out_slots;
                let eligible = machine
                    .candidate_for_recipe(&recipe.name, component)
                    .is_some();
                let fixed_other = machine
                    .component::<AssemblingMachineComponent>()
                    .is_some_and(|m| !m.fixed_recipe.is_empty() && m.fixed_recipe != recipe.name);
                assert_eq!(
                    eligible,
                    category && fits && !fixed_other,
                    "{file}: {} / {}",
                    machine.name,
                    recipe.name
                );
                kept += usize::from(eligible);
                removed += usize::from(category && fits && fixed_other);
                let passed_old_inlet_check = inputs == 0 || in_slots > 0;
                blocked += usize::from(category && !fixed_other && passed_old_inlet_check && !fits);
            }
        }
        assert!(kept > 0);
        if file.contains("modded") {
            assert!(removed > 0);
            assert!(blocked > 0);
            modules::check_core_miner(&store);
        }
        eprintln!(
            "{file}: checked {pairs} pairs, retained {kept}, excluded {removed} non-preset recipes and {blocked} with insufficient fluid slots missed by the old inlet check"
        );
    }
}
