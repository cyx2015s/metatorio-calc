//! Manual, automatic and imported configurations share physical eligibility.
#[path = "support/route.rs"]
mod route;
use metatorio_core::{Context, GameState, IdWithQuality, expand::expand_components};
use metatorio_core::{beacon::BeaconLayoutStrategy, mechanic::MechanicKind};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction};
use metatorio_factorio_catalog::preset::{NewMechanic, TemperatureEdit};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    AutoBeaconPlan, ExternalInputId, MechanicId, PlanningPreferences, ProductionEntry, TargetId,
};
use metatorio_factorio_project::validate;
use metatorio_factorio_project::{
    AppDocument, AppMessage, HistoryAction, MachineIssue, ProjectDocument, RuntimeCommand,
    RuntimeState, ScopeAction, SettingAction, editor, settings,
};
use metatorio_runtime::*;
use metatorio_solver::LpSolver;
use serde_json::{Value, json};

#[path = "../../../tests/support/factorio.rs"]
mod factorio;

#[path = "machine_categories/channels.rs"]
mod channels;
#[path = "machine_categories/inputs.rs"]
mod inputs;
#[path = "machine_categories/inventory.rs"]
mod inventory;
#[path = "machine_categories/modules.rs"]
mod modules;
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;
#[path = "machine_categories/review.rs"]
mod review;

#[path = "../../../tests/support/order.rs"]
mod order;
use order::{F, P, U};

fn recipe(machine: &str, name: &str) -> Value {
    json!({"type":"recipe","machine":IdWithQuality::from(machine),"recipe":IdWithQuality::from(name)})
}

fn project(
    row: Value,
    enabled: bool,
    supplies: impl IntoIterator<Item = ([ExternalInputId; 2], metatorio_core::DualVar, f64)>,
) -> ProjectDocument {
    let mut project = order::project_at(
        metatorio_core::Location::space(),
        "game",
        [(
            [6, 7].map(TargetId),
            metatorio_core::DualVar::item("part".into()),
            1.,
        )],
        supplies,
    );
    project.planning.alternative_count = Some(8);
    project.planning.machine_preferences = vec!["preset".into()];
    order::add_local(
        &mut project,
        [4, 5].map(MechanicId),
        serde_json::from_value(row).unwrap(),
        enabled,
    );
    project
}

fn document(row: Value, enabled: bool) -> AppDocument {
    AppDocument::from_projects(vec![project(row, enabled, [])])
}

fn runtime(row: Value, enabled: bool) -> Runtime {
    let p = project(
        row,
        enabled,
        [(
            [8, 9].map(ExternalInputId),
            metatorio_core::DualVar::item("blank".into()),
            1.,
        )],
    );
    let out = json!([{"type":"item","name":"part","amount":1}]);
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{}},
        "item":{"part":{"stack_size":50},"blank":{}},
        "recipe":{
            "plain":{"results":out},
            "fixed":{"enabled":false,"results":out},
            "mixed":{"ingredients":[{"type":"item","name":"blank","amount":1}],"category":"alien","additional_categories":["smelting"],"results":out},
            "alien":{"categories":["alien"],"results":out},
            "wet":{"categories":["smelting"],"ingredients":[{"type":"fluid","name":"water","amount":1}],"results":out}
        },
        "assembling-machine":{
            "preset":{"crafting_categories":["crafting"],"fixed_recipe":"fixed","crafting_speed":9,"energy_source":{"type":"void"}},
            "assembler":{"crafting_categories":["crafting"],"crafting_speed":1,"energy_source":{"type":"void"}},
            "legacy":{"crafting_speed":1,"energy_source":{"type":"void"}}
        },
        "furnace":{"oven":{"source_inventory_size":1,"result_inventory_size":1,"crafting_categories":["smelting"],"crafting_speed":1,"energy_source":{"type":"void"}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"mining_speed":1,"energy_source":{"type":"void"}}},
        "resource":{
            "ore":{"category":"","minable":{"mining_time":1,"result":"part"}},
            "hard":{"category":"hard-solid","minable":{"mining_time":1,"result":"part"}}
        }
    })).unwrap();
    order::install_store(store, p)
}

fn first_row(rt: &Runtime) -> metatorio_core::mechanic::MechanicComponents<'_> {
    rt.state().read_scope(P, F).unwrap().row(0).content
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
    let factory = rt.solve(P, F).unwrap_err().to_string();
    let universe = rt.solve(P, U).unwrap_err().to_string();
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
            rt.auto_plan(P, U)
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
        for (target, mechanic) in [(F, MechanicId(4)), (U, MechanicId(5))] {
            let mut rt = runtime(row.clone(), true);
            let mut offered = metatorio_factorio_model::validate::category::allowed_machines(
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
                    let local = rt.state().read_scope(P, target).unwrap().row(0).content;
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
    assert!(!rt.state().read_scope(P, F).unwrap().row(0).enabled);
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
    assert!(rt.solve(P, F).unwrap_err().to_string().contains("alien"));
    rt.undo().unwrap();
    assert!(has(&rt, "assembler", "plain"));
    rt.dispatch(set("mixed")).unwrap();
    assert!(has(&rt, "oven", "mixed"));
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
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
        rt.solve(P, F).unwrap();
        rt.solve(P, U).unwrap();
        assert!(expanded(&rt));
    }
    for rt in [
        runtime(recipe("assembler", "alien"), false),
        runtime(recipe("preset", ""), true),
    ] {
        assert!(matches!(
            rt.solve(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        assert!(matches!(
            rt.solve(P, U).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
    let mut rt = runtime(recipe("assembler", "alien"), true);
    let candidates = solve::factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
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
        let metatorio_data::dump::Parsed {
            dump: raw, store, ..
        } = factorio::load(file);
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
        let mut oversize = std::collections::BTreeMap::<String, usize>::new();
        for recipe in store.group(PrototypeGroup::Recipe) {
            let component = recipe.component::<RecipeComponent>().unwrap();
            let source = &raw["recipe"][&recipe.name];
            let inputs = required(&source["ingredients"]);
            let outputs = required(&source["results"]);
            // Cross-check the actual declared records, before aggregating
            // any yield or applying quality/productivity/return rules.
            let count = |side: &str| {
                source[side]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["type"] == "item")
                    .count() as u64
            };
            let feed = count("ingredients");
            let products = count("results");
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
                let device = &raw[&machine.type_][&machine.name];
                let within = |key: &str, n| device[key].as_u64().is_none_or(|maximum| n <= maximum);
                let inventory = within("ingredient_count", feed)
                    && within("source_inventory_size", feed)
                    && within("max_item_product_count", products)
                    && within("result_inventory_size", products)
                    && (machine.type_ != "furnace" || inputs > 0 || feed > 0);
                let eligible = machine
                    .candidate_for_recipe(&recipe.name, component)
                    .is_some();
                let fixed_other = machine
                    .component::<AssemblingMachineComponent>()
                    .is_some_and(|m| !m.fixed_recipe.is_empty() && m.fixed_recipe != recipe.name);
                assert_eq!(
                    eligible,
                    category && fits && !fixed_other && inventory,
                    "{file}: {} / {}",
                    machine.name,
                    recipe.name
                );
                if category && fits && !fixed_other && !inventory {
                    *oversize.entry(machine.name.clone()).or_default() += 1;
                }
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
            // Both spacecraft machines can assemble a two-input circuit,
            // but neither may synthesize three-input circuits or modules.
            for name in [
                "kr-spaceship-material-fabricator-1",
                "kr-spaceship-material-fabricator-2",
            ] {
                let device = store.entity(name).unwrap();
                assert!(oversize.contains_key(name));
                for (id, allowed) in [
                    ("electronic-circuit", true),
                    ("advanced-circuit", false),
                    ("speed-module", false),
                ] {
                    let recipe = store
                        .get(PrototypeGroup::Recipe, id)
                        .unwrap()
                        .component::<RecipeComponent>()
                        .unwrap();
                    assert_eq!(
                        device.candidate_for_recipe(id, recipe).is_some(),
                        allowed,
                        "{name} / {id}"
                    );
                }
            }
        } else {
            assert!(oversize.is_empty());
        }
        eprintln!(
            "{file}: checked {pairs} pairs, retained {kept}, excluded {removed} non-preset recipes and {blocked} with insufficient fluid slots missed by the old inlet check. Further mismatches by inventory: {oversize:?}"
        );
    }
}
