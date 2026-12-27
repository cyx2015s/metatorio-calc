//! Exercise the complete LP outside the delayed pricing path. Keep an
//! independent physical comparison small enough to run without a Py dump.
use super::*;
use metatorio_core::{LocatedDualVar, LocatedMechanic, Location, Mechanic, RecipeMechanic};
use metatorio_runtime::{
    MechanicEntry, MechanicId, UniverseId,
    analysis::{AnalysisQuery, AnalysisResult, AnalysisScope, Budget, Indicator, PlanColumn},
    document::{LocatedExternalInput, LocatedTarget, UniverseDocument},
};
use serde_json::json;

pub(super) fn with_cap_and_universe(doc: &mut AppDocument, cap: f64) {
    let p = &mut doc.projects[0];
    let f = &mut p.factories[0];
    // Neither CG implementation currently handles a total cost row.
    f.budgets = vec![Budget {
        metric: Indicator::Cost,
        min: None,
        max: Some(cap),
        penalty: None,
    }];
    let located = |v: &DualVar| LocatedDualVar::new(Location::planet("nauvis"), v.clone());
    p.universes = vec![UniverseDocument {
        id: UniverseId(3),
        strict_source: true,
        budgets: f.budgets.clone(),
        targets: f
            .targets
            .iter()
            .map(|t| LocatedTarget {
                id: t.id,
                flow: located(&t.flow),
                amount: t.amount,
            })
            .collect(),
        external_inputs: f
            .external_inputs
            .iter()
            .map(|i| LocatedExternalInput {
                id: i.id,
                flow: located(&i.flow),
                penalty: i.penalty,
            })
            .collect(),
        ..Default::default()
    }];
}

pub(super) fn frontier(rt: &Runtime, scope: AnalysisScope, expected: f64, slots: usize) {
    let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
    let q = AnalysisQuery::Frontier {
        x: Indicator::Cost,
        y: Indicator::Machines,
        budgets: Vec::new(),
        budget: 5,
        tolerance: 1e-6,
    };
    let result = snap.analyze(true, &q, |_, _| {}).unwrap();
    let AnalysisResult::Frontier(f) = result.result else {
        panic!()
    };
    assert!(!f.points.is_empty());
    for point in f.points {
        assert!((point.cost - expected).abs() < 1e-7, "{point:?}");
        let row = point
            .mechanics
            .iter()
            .find_map(|usage| match &usage.column {
                PlanColumn::Factory(row) => Some(row),
                PlanColumn::Universe(LocatedMechanic::Local(local)) => Some(&local.mechanic),
                _ => None,
            })
            .unwrap();
        let m = row.references().modules.unwrap();
        assert_eq!(m.modules.len(), slots);
    }
}

fn press(slots: usize) -> serde_json::Value {
    json!({
        "planet":{"nauvis":{}},
        "item":{"sample":{"stack_size":50,"weight":1000}},
        "quality":{"normal":{"level":0}},
        "module": {
            "a":{"category":"alias","stack_size":50,"weight":1000,"tier":1,"effect":{"speed":1}},
            "b":{"category":"alias","stack_size":50,"weight":1000,"tier":2,"effect":{"speed":1}}
        },
        "assembling-machine":{"press":{
            "crafting_speed":1,"crafting_categories":["pressing"],
            "module_slots":slots,"allowed_effects":["speed"],"allowed_module_categories":["alias"],
            "energy_usage":"0W","energy_source":{"type":"void"},
            "collision_box":[[-0.4,-0.4],[0.4,0.4]]
        }},
        "recipe":{"stamp":{"enabled":true,"category":"pressing","energy_required":1,
            "ingredients":[],"results":[{"type":"item","name":"sample","amount":1}]}}
    })
}

fn saved(id: u64, enabled: bool, recipe: &str, n: usize) -> MechanicEntry {
    MechanicEntry {
        id: MechanicId(id),
        enabled,
        mechanic: Mechanic::Recipe(RecipeMechanic {
            recipe: recipe.into(),
            machine: "press".into(),
            fuel: None,
            module_config: ModuleConfig {
                modules: vec!["b".into(); n],
                beacons: vec![],
            },
        }),
    }
}

#[test]
fn exact_aliases_survive_disabled_rows_budgets_and_frontier_witnesses() {
    let _guard = column_generation_session();
    // 8,646 physical choices, 131 effects. The first fastest physical
    // choice is disabled. Another load with the same effect is required.
    const S: usize = 130;
    let store = PrototypeStore::load(&press(S)).unwrap();
    let mut d = make_nauvis_project("sample", "normal", "normal", 131., vec![]);
    let p = &mut d.projects[0];
    p.planning.enumerate_modules = vec!["a".into(), "b".into()];
    p.planning.preserve_existing_mechanics = true;
    p.factories[0].external_inputs.clear();
    p.factories[0].mechanics = vec![saved(79, false, "stamp", S)];
    with_cap_and_universe(&mut d, 1.01);
    let factory = || {
        let mut rt = Runtime::from_document(d.clone()).unwrap();
        rt.install_context("bench".into(), store.clone());
        let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("{:?}", result.status)
        };
        let rows = &rt.state.document().projects[0].factories[0].mechanics;
        assert!(
            !rows
                .iter()
                .find(|r| r.id == MechanicId(79))
                .unwrap()
                .enabled
        );
        let m = rows
            .iter()
            .find(|r| r.enabled)
            .unwrap()
            .mechanic
            .references()
            .modules
            .unwrap();
        assert_eq!(m.modules.len(), S);
        assert!(m.modules.iter().any(|v| v.id == "a"));
        (cost, result.report.candidates_total)
    };
    let (cost, compressed) = factory();
    let (raw, physical) = with_full_enumeration(factory);
    assert!((cost - 1.).abs() < 1e-8 && (raw - cost).abs() < 1e-8);
    assert_eq!(physical - compressed, (S + 1) * (S + 2) / 2 - 1 - (S + 1));

    let mut rt = Runtime::from_document(d).unwrap();
    rt.install_context("bench".into(), store);
    frontier(&rt, AnalysisScope::Factory(FactoryId(2)), 1., S);
    frontier(&rt, AnalysisScope::Universe(UniverseId(3)), 1., S);
    let result = rt.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
    let metatorio_runtime::universe::UniverseSolveStatus::Solved { cost, .. } = result.status
    else {
        panic!()
    };
    assert!((cost - 1.).abs() < 1e-8);
    let rows = &rt.state.document().projects[0].universes[0].mechanics;
    assert!(rows.iter().any(|r| matches!(&r.mechanic, LocatedMechanic::Local(m)
        if m.location==Location::planet("nauvis") && m.mechanic.references().modules.unwrap().modules.len()==S)));
}

// One kind has no duplicate effect pair. A physical list repeats 720,600
// module IDs. The exact LP still needs every intermediate count, including
// the single eligible row between the two disabled fills.
#[test]
fn lazy_ranges_keep_the_interior_optimum_and_manual_ids() {
    let _guard = column_generation_session();
    let mut data = press(1200);
    data["module"]["b"]["effect"] = json!({"speed":-1./2048., "productivity":1./1024.});
    data["assembling-machine"]["press"]["allowed_effects"] = json!(["speed", "productivity"]);
    data["recipe"]["stamp"]["maximum_productivity"] = json!(8);
    data["recipe"]["stamp"]["allow_productivity"] = json!(true);
    // (1-x/2048)*(1+x/1024) peaks at x=512, with output 9/8.
    let mut d = make_nauvis_project("sample", "normal", "normal", 9. / 8., vec![]);
    let p = &mut d.projects[0];
    p.planning.enumerate_modules = vec!["b".into()];
    p.planning.preserve_existing_mechanics = true;
    p.factories[0].external_inputs.clear();
    p.factories[0].mechanics = vec![
        saved(61, false, "stamp", 0),
        saved(62, true, "stamp", 100),
        saved(63, false, "stamp", 511),
        saved(64, false, "stamp", 513),
    ];
    with_cap_and_universe(&mut d, 1.01);
    let mut rt = Runtime::from_document(d).unwrap();
    rt.install_context("bench".into(), PrototypeStore::load(&data).unwrap());
    let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{:?}", result.status)
    };
    assert!((cost - 1.).abs() < 1e-8);
    assert_eq!(result.report.candidates_total, 1201 - 3);
    let rows = &rt.state.document().projects[0].factories[0].mechanics;
    assert!(rows.contains(&saved(62, true, "stamp", 100)));
    assert!(
        rows.iter()
            .any(|row| row.enabled
                && row.mechanic.references().modules.unwrap().modules.len() == 512)
    );
}

#[test]
fn zero_load_temperature_witness_has_the_actual_modules_after_apply() {
    let _guard = column_generation_session();
    let mut data = press(130);
    data["fluid"] =
        json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
    data["assembling-machine"]["press"]["fluid_boxes"] =
        json!([{"production_type":"output","volume":100,"pipe_connections":[]}]);
    data["recipe"]["witness"] = json!({"category":"pressing","energy_required":1,"enabled":true,
        "ingredients":[], "results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
    let steam = |temperature| DualVar::Fluid {
        name: "steam".into(),
        temperature,
    };
    let mut d = make_nauvis_project("sample", "normal", "normal", 131., vec![]);
    let p = &mut d.projects[0];
    p.planning.enumerate_modules = vec!["a".into(), "b".into()];
    p.planning.preserve_existing_mechanics = true;
    let f = &mut p.factories[0];
    f.targets.push(FlowTarget {
        id: TargetId(2),
        flow: steam([120, 200]),
        amount: 1.,
    });
    f.external_inputs = vec![ExternalInput {
        id: ExternalInputId(8),
        flow: steam([500, 500]),
        penalty: 0.,
    }];
    // The LP can downcast its free 500 °C supply via 165 °C without
    // operating this recipe. Its empty configuration is not eligible.
    // Also disable the other physical 165 °C interface. Otherwise a
    // standalone heat converter can witness the same grade by itself.
    f.mechanics = vec![
        saved(81, false, "witness", 0),
        MechanicEntry {
            id: MechanicId(82),
            enabled: false,
            mechanic: Mechanic::FluidHeat(metatorio_core::mechanic::FluidHeatMechanic {
                fluid: "steam".into(),
                temperature: Some(165),
            }),
        },
    ];
    with_cap_and_universe(&mut d, 1.01);
    let store = PrototypeStore::load(&data).unwrap();
    for apply in [false, true] {
        let mut rt = Runtime::from_document(d.clone()).unwrap();
        rt.install_context("bench".into(), store.clone());
        if apply {
            let scope = AnalysisScope::Factory(FactoryId(2));
            let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
            let q = AnalysisQuery::Frontier {
                x: Indicator::Cost,
                y: Indicator::Machines,
                budgets: vec![],
                budget: 5,
                tolerance: 1e-6,
            };
            let report = snap.analyze(true, &q, |_, _| {}).unwrap();
            let AnalysisResult::Frontier(points) = &report.result else {
                panic!()
            };
            let witness = points.points[0]
                .mechanics
                .iter()
                .find(|m| m.amount == 0.)
                .unwrap();
            assert!(
                matches!(&witness.column,PlanColumn::Factory(Mechanic::Recipe(r))
                if r.recipe.id=="witness" && !r.module_config.modules.is_empty())
            );
            snap.apply(&mut rt, true, &q, &report, 0).unwrap();
        } else {
            let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            assert_eq!(result.report.temperature_witnesses, Some(1));
        }
        let rows = &rt.state.document().projects[0].factories[0].mechanics;
        assert!(
            rows.iter().any(|row| row.enabled
                && matches!(&row.mechanic,Mechanic::Recipe(r)
            if r.recipe.id=="witness" && !r.module_config.modules.is_empty())),
            "apply={apply} {rows:?}"
        );
    }
}

// C(220,20) exceeds u64. Even a wide physical rank cannot distinguish the
// many later loads, but there are only 201 exact effects. Disabling the
// first full fill forces a different physical witness at the same optimum.
#[test]
fn more_than_usize_loads_can_still_have_a_small_exact_solution() {
    let _guard = column_generation_session();
    let mut data = press(200);
    let names: Vec<String> = (0..20).map(|i| format!("m{i:02}")).collect();
    let template = data["module"]["b"].clone();
    data["module"] = serde_json::Value::Object(
        names
            .iter()
            .map(|s| (s.clone(), template.clone()))
            .collect(),
    );
    // A second family cannot supply its named outlet. Proving that from
    // the physical product would never finish even though costs compress.
    data["fluid"] =
        json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
    data["assembling-machine"]["press"]["fluid_boxes"] = json!([
        {"production_type":"input","volume":100,"pipe_connections":[]},
        {"production_type":"output","volume":100,"pipe_connections":[]}]);
    data["recipe"]["catalyst"] = json!({"category":"pressing","energy_required":1,"enabled":true,
        "ingredients":[{"type":"fluid","name":"steam","temperature":165,"amount":1}],
        "results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
    // Also force the fuel-binding pass to inspect possible temperatures.
    data["assembling-machine"]["thermal-inlet"] = json!({
        "crafting_speed":1,"crafting_categories":["other"],"energy_usage":"1kW",
        "energy_source":{"type":"fluid","burns_fluid":false,
            "fluid_box":{"filter":"steam"},"effectivity":1,"maximum_temperature":500}});
    let store = PrototypeStore::load(&data).unwrap();
    let mut d = make_nauvis_project("sample", "normal", "normal", 201., vec![]);
    let p = &mut d.projects[0];
    p.planning.enumerate_modules = names
        .iter()
        .map(|name| IdWithQuality::new(name, "normal"))
        .collect();
    p.planning.preserve_existing_mechanics = true;
    p.factories[0].external_inputs.clear();
    let mut disabled = saved(70, false, "stamp", 200);
    disabled.mechanic.components_mut().modules.unwrap().modules = vec!["m19".into(); 200];
    p.factories[0].mechanics = vec![disabled];
    with_cap_and_universe(&mut d, 1.01);
    with_full_enumeration(|| {
        let mut rt = Runtime::from_document(d.clone()).unwrap();
        rt.install_context("bench".into(), store.clone());
        let before = rt.state.document().clone();
        let err = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap_err();
        assert!(err.to_string().contains("物理候选列表"), "{err}");
        assert_eq!(rt.state.document(), &before);
    });
    for budget in [false, true] {
        let mut doc = d.clone();
        if !budget {
            doc.projects[0].factories[0].budgets.clear();
            doc.projects[0].universes[0].budgets.clear();
        }
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("bench".into(), store.clone());
        let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        assert!(matches!(result.status,SolveStatus::Solved{cost,..} if (cost-1.).abs()<1e-8));
        let rows = &rt.state.document().projects[0].factories[0].mechanics;
        let m = rows
            .iter()
            .find(|r| r.enabled)
            .unwrap()
            .mechanic
            .references()
            .modules
            .unwrap();
        assert_eq!(m.modules.len(), 200);
        assert!(m.modules.iter().any(|i| i.id != "m19"));
        let result = rt.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
        assert!(
            matches!(result.status,metatorio_runtime::universe::UniverseSolveStatus::Solved{cost,..}
            if (cost-1.).abs()<1e-8)
        );
    }
}
