//! Public tools can pass either the whole project or a detached draft.
//! Their answer must match the same settings read through Runtime.
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;
#[cfg(feature = "highs")]
use planner::PlanMode;

use metatorio_core::{Accessibility, DualVar, IdWithQuality, LocatedMechanic, Mechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    FactoryId, LocalSettings, ProjectDocument, ProjectId, ProjectImport, Runtime, UniverseDocument,
    UniverseId, UniverseSolveResult, UniverseSolveStatus,
    cluster::extract_factory_graph,
    solve_universe,
    universe::{preview_universe, solve_universe_with_progress},
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn setup() -> Runtime {
    setup_with(|_, _| {})
}

fn setup_with(edit: impl FnOnce(&mut serde_json::Value, &mut serde_json::Value)) -> Runtime {
    let mut dump = json!({
        "quality": {
            "normal": {"level":0, "next":"rare", "next_probability":1.0},
            "rare": {"level":2}
        },
        "item":{"part":{"stack_size":50}},
        "module":{"upgrade":{"category":"quality","tier":1,"effect":{"quality":0.25}}},
        "assembling-machine":{"machine":{
            "crafting_categories":["test"],"crafting_speed":1,"module_slots":1,
            "energy_source":{"type":"void"},"allowed_effects":["quality","productivity"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe":{"part":{"category":"test","enabled":true,"energy_required":1,
            "allow_productivity":true,"maximum_productivity":3,"allow_quality":true,
            "ingredients":[],"results":[{"type":"item","name":"part","amount":1}]}}
    });
    let row = json!({"type":"recipe","recipe":IdWithQuality::from("part"),
        "machine":IdWithQuality::from("machine")});
    let part = json!({"Item":IdWithQuality::from("part")});
    let space = json!({"kind":"space"});
    let bonus =
        json!({"field":"recipe_productivity","value":[{"recipe":"part","productivity":1.0}]});
    let mut raw = json!({"schema_version":3,"projects":[{"id":P,"context_id":"game",
        "factories":[{"id":F,"strict_source":true,"overrides":[bonus],
            "mechanics":[{"id":20,"enabled":true,"mechanic":row}],
            "targets":[{"id":21,"amount":1.0,"flow":part}]}],
        "universes":[{"id":U,"strict_source":true,"overrides":[bonus],
            "mechanics":[{"id":30,"enabled":true,"mechanic":{"type":"local","location":space,"mechanic":row}}],
            "targets":[{"id":31,"amount":1.0,"flow":{"location":space,"flow":part}}]}]
    }]});
    edit(&mut dump, &mut raw);
    let store = PrototypeStore::load(&dump).unwrap();
    let doc = ProjectImport::parse(&raw.to_string())
        .unwrap()
        .into_document()
        .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("game".into(), store);
    runtime
}

fn load(result: UniverseSolveResult) -> f64 {
    let UniverseSolveStatus::Solved { mechanics, .. } = result.status else {
        panic!("unexpected solution {result:?}");
    };
    mechanics[0].amount
}

fn output(store: &PrototypeStore, p: &ProjectDocument, u: &UniverseDocument, quality: &str) -> f64 {
    let preview = preview_universe(store, p, u, &Accessibility::default());
    let m = &preview.mechanics[0];
    assert!(m.error.is_none(), "{m:?}");
    let item = DualVar::Item(IdWithQuality::new("part", quality));
    m.flows
        .iter()
        .filter(|f| f.flow.flow == item)
        .map(|f| f.amount)
        .sum()
}

#[test]
fn direct_solve_preview_and_detached_draft_apply_their_own_bonus() {
    let runtime = setup();
    let snap = runtime.universe_snapshot_inputs(P, U).unwrap();
    let access = snap.resolve_accessibility();
    let expected = load(runtime.solve_universe(P, U).unwrap());
    assert_eq!(expected, 0.5);
    let project = &runtime.state().export_project(P).unwrap();
    let u = &project.universes[0];
    assert_eq!(
        load(solve_universe(&snap.store, project, u, &access).unwrap()),
        expected
    );
    assert_eq!(load(snap.solve_with(&access).unwrap()), expected);
    assert_eq!(output(&snap.store, project, u, "normal"), 2.);
    let draft_preview = preview_universe(&snap.store, project, u, &access);
    assert_eq!(draft_preview, snap.preview_with(&access));

    let mut draft = u.clone();
    draft.overrides = serde_json::from_value(json!([
        {"field":"recipe_productivity","value":[{"recipe":"part","productivity":3.0}]}
    ]))
    .unwrap();
    for id in [U, UniverseId(9)] {
        draft.id = id;
        let answer =
            solve_universe_with_progress(&snap.store, project, &draft, &access, |_| {}).unwrap();
        assert_eq!(load(answer), 0.25);
        assert_eq!(output(&snap.store, project, &draft, "normal"), 4.);
    }
    assert_eq!(output(&snap.store, project, u, "normal"), 2.);
}

#[test]
fn factory_graph_does_not_invent_an_external_source_for_local_productivity() {
    let r = setup();
    let mut snap = r.solve_snapshot_inputs(P, F).unwrap();
    // A candidate list or standalone override cannot replace the layer
    // already resolved for this calculation.
    for detached in [false, true] {
        if detached {
            snap.factory_doc.overrides = serde_json::from_value(json!([
                {"field":"recipe_productivity","value":[{"recipe":"part","productivity":3.0}]}
            ]))
            .unwrap();
        }
        let (solved, game) = snap
            .solve_with_environment(&snap.resolve_accessibility())
            .unwrap();
        let graph = extract_factory_graph(&snap, &solved.status, &game, 45.).unwrap();
        assert_eq!(graph.edges.len(), 1, "{:?}", graph.edges);
        assert_eq!(graph.edges[0].rate, 1.);
        assert_eq!(
            graph.nodes[graph.edges[0].from].mechanic_id,
            Some(snap.factory_doc.mechanics[0].id)
        );
    }
}

#[test]
fn detached_quality_uses_its_own_rows_and_only_shared_siblings() {
    let r = setup();
    let store = r.context_store(P).unwrap();
    let mut p = r.state().export_project(P).unwrap();
    let mut u = p.universes[0].clone();
    u.overrides = LocalSettings::default();
    let LocatedMechanic::Local(m) = &mut u.mechanics[0].mechanic else {
        unreachable!()
    };
    let Mechanic::Recipe(m) = &mut m.mechanic else {
        unreachable!()
    };
    m.module_config.modules.push(IdWithQuality::from("upgrade"));
    let rare = DualVar::Item(IdWithQuality::new("part", "rare"));
    // The target retained in the editor belongs to the previous draft.
    p.universes[0].targets[0].flow.flow = rare.clone();
    assert_eq!(output(store, &p, &u, "rare"), 0.);
    // A sibling still sharing the project's cap does affect this draft.
    p.factories[0].targets[0].flow = rare.clone();
    assert_eq!(output(store, &p, &u, "rare"), 0.25);
    u.overrides = serde_json::from_value(json!([{"field":"quality_limit","value":null}])).unwrap();
    assert_eq!(output(store, &p, &u, "rare"), 0.);
    u.targets[0].flow.flow = rare;
    assert_eq!(output(store, &p, &u, "rare"), 0.25);
}

#[cfg(feature = "highs")]
#[test]
fn public_column_generation_resolves_reachability_only_when_inputs_change() {
    use metatorio_runtime::column_gen::solve_universe_autoplan_column_gen;
    let runtime = setup();
    let store = runtime.context_store(P).unwrap();
    let p = &runtime.state().export_project(P).unwrap();
    let mut u = p.universes[0].clone();
    u.mechanics.clear();
    let empty = Accessibility::default();
    let plan = |doc: &ProjectDocument, u: &UniverseDocument| {
        solve_universe_autoplan_column_gen(store, doc, u, &empty, |_, _| {})
            .map(|(_, cost, _)| cost)
    };
    u.overrides = serde_json::from_value(json!([
        {"field":"all_accessible","value":true},
        {"field":"recipe_productivity","value":[{"recipe":"part","productivity":1.0}]}
    ]))
    .unwrap();
    assert_eq!(plan(p, &u).unwrap(), 0.5);
    let mut all = p.clone();
    all.settings.all_accessible = true;
    // Existing callers may intentionally supply a custom empty accessible set.
    u.overrides = LocalSettings::default();
    assert!(plan(&all, &u).is_err());
    u.overrides = p.universes[0].overrides.clone();
    assert!(plan(&all, &u).is_err());
}

#[cfg(feature = "highs")]
#[test]
fn universe_pricing_and_full_search_do_not_reinterpret_snapshot_overrides() {
    use metatorio_runtime::column_gen::solve_universe_autoplan_column_gen;

    let mut runtime = setup_with(|dump, raw| {
        raw["projects"][0]["settings"] = json!({"all_accessible": true});
        dump["recipe"]["alternate"] = json!({
            "category":"test", "enabled":true, "energy_required":0.4, "ingredients":[],
            "results":[{"type":"item","name":"part","amount":1}]
        });
    });
    let project = runtime.state().export_project(P).unwrap();
    PlanMode::Physical.install(&mut runtime);
    let mut physical = runtime.universe_snapshot_inputs(P, U).unwrap();
    PlanMode::Optimized.install(&mut runtime);
    let mut snap = runtime.universe_snapshot_inputs(P, U).unwrap();
    let access = snap.resolve_accessibility();
    assert_eq!(
        snap.selected.settings.solver,
        metatorio_runtime::LpSolver::Highs
    );
    let recipe = |selected: &[LocatedMechanic]| {
        let [LocatedMechanic::Local(local)] = selected else {
            panic!("expected one machine: {selected:?}");
        };
        let Mechanic::Recipe(row) = &local.mechanic else {
            panic!("expected a recipe: {local:?}");
        };
        row.recipe.id.clone()
    };

    // The original 1 second cycle produces two units (+100%). An alternate
    // machine at 0.4 seconds per unit beats its cost of 0.5 per unit.
    assert_eq!(load(runtime.solve_universe(P, U).unwrap()), 0.5);
    let check = |priced: &metatorio_runtime::solve::UniverseSnapshot,
                 physical: &metatorio_runtime::solve::UniverseSnapshot| {
        let priced = priced.plan(|_| {}).unwrap().0;
        let physical = physical.plan(|_| {}).unwrap().0;
        assert_eq!(recipe(&physical), "alternate");
        assert_eq!(priced, physical);
    };
    assert!(runtime.universe_document_matches(&snap));
    check(&snap, &physical);

    // Editing the raw table inside a detached snapshot does not change
    // its captured settings. It invalidates publication to the live World.
    snap.universe_doc.overrides = serde_json::from_value(json!([
        {"field":"recipe_productivity","value":[{"recipe":"part","productivity":3.0}]}
    ]))
    .unwrap();
    physical.universe_doc.overrides = snap.universe_doc.overrides.clone();
    assert!(!runtime.universe_document_matches(&snap));
    check(&snap, &physical);
    assert_eq!(load(snap.solve_with(&access).unwrap()), 0.5);
    let part = DualVar::Item(IdWithQuality::from("part"));
    let preview = snap.preview();
    assert_eq!(
        preview.mechanics[0]
            .flows
            .iter()
            .find(|f| f.flow.flow == part)
            .unwrap()
            .amount,
        2.
    );

    // The same table *as a draft* against the original project is now
    // cheaper than the alternative: four units per second cost 0.25 each.
    let (draft, cost, _) = solve_universe_autoplan_column_gen(
        &snap.store,
        &project,
        &snap.universe_doc,
        &access,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(recipe(&draft), "part");
    assert_eq!(cost, 0.25);
    assert_eq!(
        output(&snap.store, &project, &snap.universe_doc, "normal"),
        4.
    );
    assert_eq!(
        load(solve_universe(&snap.store, &project, &snap.universe_doc, &access).unwrap()),
        0.25
    );

    let committed = runtime.auto_plan_universe(P, U).unwrap();
    assert!((load(committed) - 0.4).abs() < 1e-8);
}

#[test]
fn universe_preview_reuses_only_the_matching_planets_solar_environment() {
    use metatorio_core::{LocalLocatedMechanic, Location, SolarMechanic};
    let runtime = setup_with(|dump, raw| {
        dump["planet"] = json!({
            "home":{"surface_properties":{"solar-power":100,"day-night-cycle":25200}},
            "dim":{"surface_properties":{"solar-power":20,"day-night-cycle":10800}}
        });
        dump["solar-panel"] = json!({"panel":{"production":"60kW"}});
        dump["accumulator"] = json!({
            "storage":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}
        });
        let sites = [
            Location::planet("home"),
            Location::Space,
            Location::planet("dim"),
            Location::planet("home"),
        ];
        let rows = sites
            .into_iter()
            .enumerate()
            .map(|(index, location)| {
                let mechanic = LocatedMechanic::Local(LocalLocatedMechanic {
                    location,
                    mechanic: Mechanic::Solar(SolarMechanic {
                        solar_panel: IdWithQuality::from("panel"),
                        accumulator: IdWithQuality::from("storage"),
                    }),
                });
                json!({"id": 100 + index, "enabled":true, "mechanic":mechanic})
            })
            .collect();
        raw["projects"][0]["universes"][0]["mechanics"] = serde_json::Value::Array(rows);
    });
    let snap = runtime.universe_snapshot_inputs(P, U).unwrap();
    let preview = snap.preview();
    assert_eq!(preview.mechanics.len(), 4);
    for (row, expected) in preview
        .mechanics
        .iter()
        .zip([42_000., 60_000., 8_400., 42_000.])
    {
        let power = row
            .flows
            .iter()
            .find(|f| f.flow.flow == DualVar::Electricity)
            .unwrap();
        assert!((power.amount - expected).abs() < 1e-8, "{row:?}");
        let balance = row.solar_balance.as_ref().unwrap();
        assert_eq!(balance.average_power, power.amount);
    }
}
