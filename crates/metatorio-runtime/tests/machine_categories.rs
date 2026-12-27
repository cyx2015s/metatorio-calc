//! Manual, automatic and imported configurations share physical eligibility.
use metatorio_core::{Context, GameState, IdWithQuality, Mechanic, expand::expand};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_runtime::*;
use serde_json::{Value, json};

#[path = "machine_categories/channels.rs"]
mod channels;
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
    rt.install_context("game".into(), store);
    rt
}

fn first_row(rt: &Runtime) -> metatorio_core::mechanic::MechanicComponents<'_> {
    rt.state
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
    let m = &first_row(rt).to_mechanic().unwrap();
    !expand([((), m)], &ctx).variables.is_empty()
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
    rt.dispatch(AppMessage::Project {
        project: P,
        action: ProjectAction::Planning(PlanningAction::SetPreserveExistingMechanics {
            preserve: true,
        }),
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
        let before = rt.state.clone();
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
        assert_eq!(before, rt.state);
    }
}

#[test]
fn editor_preserves_the_unmatched_row_and_replaces_only_with_a_compatible_machine() {
    let mut rt = runtime(recipe("assembler", "plain"), true);
    let set = |name: &str| AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Mechanic {
            mechanic: MechanicId(4),
            action: MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::from(name),
            }),
        },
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
    rt.state.undo().unwrap();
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
        let mut rt = runtime(row, true);
        rt.solve_factory(P, F).unwrap();
        rt.solve_universe(P, U).unwrap();
        assert!(expanded(&rt));
    }
    for mut rt in [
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
        candidates
            .iter()
            .any(|m| matches!(m, Mechanic::Recipe(r) if r.machine.id == id && r.recipe.id == name))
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
fn dump_differential_only_excludes_other_fixed_recipes() {
    use metatorio_data::{AssemblingMachineComponent, CraftingMachineComponent, RecipeComponent};
    for file in ["data-raw-dump.json", "data-raw-dump-heavily-modded.json"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(file);
        let raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let store = PrototypeStore::load(&raw).unwrap();
        let crafters: Vec<_> = store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| Some((r, r.component::<CraftingMachineComponent>()?)))
            .collect();
        let (mut pairs, mut kept, mut removed) = (0, 0, 0);
        for recipe in store.group(PrototypeGroup::Recipe) {
            let component = recipe.component::<RecipeComponent>().unwrap();
            let required = component
                .categories
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec!["crafting".into()]);
            for &(machine, component_m) in &crafters {
                pairs += 1;
                let old = component_m
                    .crafting_categories
                    .iter()
                    .any(|c| required.contains(c))
                    && component_m.supports_recipe_fluid_input(component);
                let eligible = machine
                    .candidate_for_recipe(&recipe.name, component)
                    .is_some();
                let fixed_other = machine
                    .component::<AssemblingMachineComponent>()
                    .is_some_and(|m| !m.fixed_recipe.is_empty() && m.fixed_recipe != recipe.name);
                assert_eq!(
                    eligible,
                    old && !fixed_other,
                    "{file}: {} / {}",
                    machine.name,
                    recipe.name
                );
                kept += usize::from(eligible);
                removed += usize::from(old && !eligible);
            }
        }
        assert!(kept > 0);
        if file.contains("modded") {
            assert!(removed > 0);
            modules::check_core_miner(&store);
        }
        eprintln!(
            "{file}: checked {pairs} pairs, retained {kept}, excluded {removed} non-preset recipes"
        );
    }
}
