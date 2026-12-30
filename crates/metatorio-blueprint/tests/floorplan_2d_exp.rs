//! Large production plans must retain the solved work of every operation.
#![cfg(feature = "highs")]

use metatorio_blueprint::{
    FactoryPlan, FluidPortRegistry, LayoutOptions, ProductionDemand, boundary,
};
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::{
    AppDocument, ExternalInput, FactoryDocument, FactorySettings, FlowTarget, PlanningPreferences,
    ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_runtime::solve::Runtime;
use metatorio_solver::LpSolver;
use std::collections::HashMap;
use std::path::PathBuf;
// Count solved work separately from the physical rounding needed for each
// independent production line. Recipe names alone conflate equipment variants.
type WorkKey<'a> = (&'a str, &'a str, &'a str, &'a str, &'a [(String, String)]);
fn solved_work(plan: &FactoryPlan) -> HashMap<WorkKey<'_>, f64> {
    let mut work = HashMap::new();
    for b in &plan.branches {
        assert!(b.exact_machines > 0. && b.exact_machines <= b.machine_count as f64 + 1e-7);
        let key = (
            b.recipe.as_str(),
            b.recipe_quality.as_str(),
            b.machine.as_str(),
            b.machine_quality.as_str(),
            b.machine_modules.as_slice(),
        );
        *work.entry(key).or_default() += b.exact_machines;
    }
    work
}

fn check_material_balance(plan: &FactoryPlan) {
    let mut balance = HashMap::<(bool, &str), f64>::new();
    for (fluid, list, sign) in [
        (false, &plan.external_items, 1.),
        (true, &plan.external_fluids, 1.),
        (false, &plan.overflow_items, -1.),
        (true, &plan.overflow_fluids, -1.),
        (false, &plan.terrain_demand_items, -1.),
        (true, &plan.terrain_demand_fluids, -1.),
    ] {
        for (key, rate) in list {
            *balance.entry((fluid, key)).or_default() += rate * sign;
        }
    }
    for (key, rate) in &plan.target_outputs {
        let name = key.strip_prefix("fluid:");
        *balance
            .entry((name.is_some(), name.unwrap_or(key)))
            .or_default() -= rate;
    }
    for (i, b) in plan.branches.iter().enumerate() {
        assert_eq!(i, b.index);
        for (fluid, list, sign) in [
            (false, &b.item_inputs, -1.),
            (true, &b.fluid_inputs, -1.),
            (false, &b.item_outputs, 1.),
            (true, &b.fluid_outputs, 1.),
        ] {
            for (key, rate) in list {
                *balance.entry((fluid, key)).or_default() += rate * sign;
            }
        }
    }
    for (key, residual) in balance {
        assert!(residual.abs() < 1e-7, "{key:?} residual {residual}");
    }
}
fn load_store_and_ports() -> (PrototypeStore, FluidPortRegistry) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dump_path = manifest_dir.join("../../assets/data-raw-dump.json");
    let raw = std::fs::read(&dump_path).expect("读取 data-raw-dump.json 失败");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 JSON 失败");
    let store = PrototypeStore::load(&dump).expect("加载 PrototypeStore 失败");
    let ports = FluidPortRegistry::for_store(&store);
    (store, ports)
}

fn build_nauvis_doc(name: &str, targets: Vec<(DualVar, f64)>) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);
    let settings = ProjectSettings {
        all_accessible: true,
        quality_limit: Some("normal".to_string()),
        major_quality: "normal".to_string(),
        solver: LpSolver::Highs,
        ..ProjectSettings::default()
    };

    let planning = PlanningPreferences {
        alternative_count: Some(1),
        machine_preferences: Vec::new(),
        enumerate_modules: vec![IdWithQuality::new("productivity-module-3", "normal")],
        enumerate_beacons: Vec::new(),
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
    };

    let flow_targets = targets
        .into_iter()
        .enumerate()
        .map(|(i, (flow, amount))| FlowTarget {
            id: TargetId((i + 1) as u64),
            flow,
            amount,
        })
        .collect();

    let external_inputs = vec![
        ExternalInput {
            id: ExternalInputId(1),
            flow: DualVar::Entity(IdWithQuality::new("iron-ore", "normal")),
            penalty: 1.0,
        },
        ExternalInput {
            id: ExternalInputId(2),
            flow: DualVar::Entity(IdWithQuality::new("copper-ore", "normal")),
            penalty: 1.0,
        },
        ExternalInput {
            id: ExternalInputId(3),
            flow: DualVar::Entity(IdWithQuality::new("coal", "normal")),
            penalty: 1.0,
        },
        ExternalInput {
            id: ExternalInputId(4),
            flow: DualVar::Entity(IdWithQuality::new("crude-oil", "normal")),
            penalty: 1.0,
        },
        ExternalInput {
            id: ExternalInputId(5),
            flow: DualVar::Entity(IdWithQuality::new("stone", "normal")),
            penalty: 1.0,
        },
        ExternalInput {
            id: ExternalInputId(6),
            flow: DualVar::Electricity,
            penalty: 1e-6,
        },
    ];

    let factory = FactoryDocument {
        id: factory_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: name.to_string(),
        settings: FactorySettings {
            planet: Some("nauvis".to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        budgets: Vec::new(),
        targets: flow_targets,
        target_expressions: Vec::new(),
        external_inputs,
        mechanics: Default::default(),
    };

    AppDocument {
        origin: Default::default(),
        projects: vec![ProjectDocument {
            row_annotations: Default::default(),
            inspection_settings: Default::default(),
            id: project_id,
            name: "fp-exp".to_string(),
            settings,
            planning,
            context_id: Some("real".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
    }
}

#[test]
fn six_sciences_keep_the_solved_recipe_mix_and_minimal_boundary() {
    let (store, ports) = load_store_and_ports();
    let doc = build_nauvis_doc(
        "Nauvis 六瓶科研包 (各 2/s)",
        vec![
            (
                DualVar::Item(IdWithQuality::new("automation-science-pack", "normal")),
                2.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("logistic-science-pack", "normal")),
                2.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("military-science-pack", "normal")),
                2.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("chemical-science-pack", "normal")),
                2.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("production-science-pack", "normal")),
                2.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("utility-science-pack", "normal")),
                2.0,
            ),
        ],
    );

    let project_id = doc.projects[0].id;
    let factory_id = doc.projects[0].factories[0].id;
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("real".to_string(), store.clone())
        .unwrap();
    let solve_res = rt.auto_plan(project_id, factory_id).unwrap();
    let snapshot = rt.solve_snapshot_inputs(project_id, factory_id).unwrap();
    let factory = snapshot.frame();
    let game = snapshot.game_state();
    let options = LayoutOptions::default();
    let render = || {
        ProductionDemand::from_solution(snapshot.delivery(&solve_res, &game).unwrap(), &ports)
            .unwrap()
            .build(&options)
            .unwrap()
    };
    let pool = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    };
    let divided = pool(1).install(render);

    let original = pool(4).install(render);
    assert!(original.verification.passed, "{:?}", original.verification);
    assert_eq!(original.blueprint_string, divided.blueprint_string);
    assert_eq!(original.plan.target_outputs.len(), 6);
    let (width, height) = original.layout_report.dimensions();
    let budget = boundary::measure(&original.plan, &original.layout_report, &options);
    assert!(budget.is_minimal(), "{budget:?}");
    assert_eq!(budget.output_ports, 6);
    let work = solved_work(&original.plan);
    let metatorio_runtime::solve::SolveStatus::Solved { mechanics, .. } = &solve_res.status else {
        panic!("solve")
    };
    let mut expected = HashMap::new();
    for sol in mechanics.iter().filter(|s| s.amount > 1e-9) {
        let m = factory
            .mechanics
            .iter()
            .find(|m| m.id == sol.mechanic)
            .unwrap();
        if let Some(recipe) = m.mechanic.components().recipe {
            *expected.entry(recipe.id.as_str()).or_insert(0.) += sol.amount;
        }
    }
    for ((recipe, _, _, _, _), value) in work {
        *expected.entry(recipe).or_insert(0.) -= value;
    }
    for (recipe, gap) in expected {
        assert!(gap.abs() < 1e-6, "{recipe} work {gap}");
    }
    check_material_balance(&original.plan);
    println!(
        "Six sciences {width} × {height}, {} machines",
        original.layout_report.total_machines
    );
}
