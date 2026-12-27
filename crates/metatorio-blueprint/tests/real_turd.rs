//! Point METATORIO_TURD_DUMPS at the directory of derived force dumps.
//! cargo test -p metatorio-blueprint --test real_turd -- --ignored --nocapture
//! Exercises the compiler's frozen output, without executing Lua or a game.
//! Optional METATORIO_TURD_BLUEPRINT_OUT must name a new directory. The
//! manifest is written last, for the independent in-game ghost check.
#![cfg(feature = "highs")]

use metatorio_blueprint::{
    Blueprint, FactoryPlan, FluidPortRegistry, LayoutOptions, LogisticsCatalog,
    build_factory_blueprint, decode_blueprint_string,
    extract::production_plan,
    schema::{INVENTORY_ASSEMBLING_MACHINE_MODULES, build_module_insert_plans},
    verify_blueprint_with_prototypes, verify_generated,
};
use metatorio_core::{DualVar, Fuel, Mechanic, RecipeMechanic};
use metatorio_data::{
    ItemComponent, profile,
    store::{PrototypeGroup, PrototypeStore},
};
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget,
    MechanicEntry, MechanicId, ProjectDocument, ProjectId, Runtime, SolveStatus, TargetId,
    solve::{
        apply_environment_to_game_state, make_game_state_with_accessibility, solve_snapshot_with,
    },
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::PathBuf,
};

fn item(name: &str) -> DualVar {
    DualVar::Item(name.into())
}

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-7 * expected.abs(),
        "{actual} vs {expected}"
    );
}

/// Each target uses exactly one fully active machine. Utilities are
/// physical fuel items/s or watts for the process, excluding logistics.
struct Line {
    machine: &'static str,
    recipe: &'static str,
    input: (&'static str, f64),
    product: (&'static str, f64),
    utility: (DualVar, f64),
}

impl Line {
    fn factory(&self, n: u64) -> FactoryDocument {
        let fuel = match &self.utility.0 {
            DualVar::Item(item) => Some(Fuel::Item { item: item.clone() }),
            DualVar::Electricity => None,
            _ => unreachable!(),
        };
        FactoryDocument {
            id: FactoryId(n),
            name: self.recipe.into(),
            strict_source: true,
            strict_sink: true,
            mechanics: vec![MechanicEntry {
                id: MechanicId(n + 1),
                enabled: true,
                mechanic: Mechanic::Recipe(RecipeMechanic {
                    machine: self.machine.into(),
                    recipe: self.recipe.into(),
                    fuel,
                    ..Default::default()
                }),
            }]
            .into(),
            targets: vec![FlowTarget {
                id: TargetId(n + 2),
                flow: item(self.product.0),
                amount: self.product.1,
            }],
            external_inputs: [item(self.input.0), self.utility.0.clone()]
                .into_iter()
                .enumerate()
                .map(|(i, flow)| ExternalInput {
                    id: ExternalInputId(n + 3 + i as u64),
                    flow,
                    penalty: 0.,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn check_plan(&self, plan: &FactoryPlan, store: &PrototypeStore) {
        assert!(plan.profile_id.is_some() && plan.profile_id == store.profile_id());
        assert!(
            plan.unverified_production.is_empty(),
            "{:?}",
            plan.unverified_production
        );
        let [row] = plan.branches.as_slice() else {
            panic!("{plan:?}")
        };
        assert_eq!(row.machine, self.machine);
        assert_eq!(row.recipe, self.recipe);
        assert_eq!(row.machine_count, 1);
        near(row.exact_machines, 1.);
        assert!(row.beacon.is_none() && row.machine_modules.is_empty());
        let rate = |ports: &[(String, f64)], name: &str| {
            ports.iter().find(|(key, _)| key == name).unwrap().1
        };
        for inputs in [&row.item_inputs, &plan.external_items] {
            near(rate(inputs, self.input.0), self.input.1);
            if let DualVar::Item(id) = &self.utility.0 {
                near(rate(inputs, &id.id), self.utility.1);
            }
        }
        for outputs in [&row.item_outputs, &plan.target_outputs] {
            near(rate(outputs, self.product.0), self.product.1);
        }
    }
}

#[test]
#[ignore = "requires METATORIO_TURD_DUMPS/path1.json from the Py 3.1.9 integration save"]
fn force_choices_survive_physical_layout_and_the_blueprint_codec() {
    let root =
        PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").expect("METATORIO_TURD_DUMPS"));
    let raw = fs::read(root.join("path1.json")).unwrap();
    let context = profile::context_id(&raw);
    let dump = serde_json::from_slice(&raw).unwrap();
    drop(raw);
    let rules = profile::provenance(&dump).unwrap().unwrap();
    assert_eq!(rules.force, "path1");
    assert_eq!(
        rules.authoring.unwrap().values["metatorio-py-turd/data-array-upgrade"],
        "booster"
    );
    let store = PrototypeStore::load(&dump).unwrap();
    let mut ports = FluidPortRegistry::from_raw_dump(&dump);
    drop(dump);
    let reactor = "advanced-bio-reactor-mk01-turd1";
    assert!(store.entity("bio-reactor-mk01").is_none());
    assert_eq!(
        store
            .item("bio-reactor-mk01")
            .unwrap()
            .component::<ItemComponent>()
            .unwrap()
            .place_result,
        reactor
    );
    assert_eq!(
        store.recipe_replacement("aeroorgan"),
        Some("aeroorgan-buffed")
    );
    assert!(store.entity("hidden-beacon-turd").is_none() && store.item("booster-module").is_none());
    let lines = [
        Line {
            machine: reactor,
            recipe: "sea-sponge-sprouts",
            // 2 crafting speed, 15 seconds, 1 kW from 1.2 MJ eggs.
            input: ("sea-sponge", 2. / 15.),
            product: ("sea-sponge-sprouts", 4. / 15.),
            utility: (item("xeno-egg"), 1. / 1200.),
        },
        Line {
            machine: "slaughterhouse-mk01",
            recipe: "aeroorgan-buffed",
            input: ("guts-numal", 1. / 40.),
            product: ("aeroorgan", 3. / 40.),
            utility: (DualVar::Electricity, 310_000.),
        },
        Line {
            machine: "data-array",
            recipe: "format-neuromorphic-chip",
            // +10% productivity, +2000% operating power, 40 kW drain.
            input: ("empty-neuromorphic-chip", 1. / 10.),
            product: ("neuromorphic-chip", 1.1 / 10.),
            utility: (DualVar::Electricity, 21. * 1_200_000. + 40_000.),
        },
    ];
    let mut project = ProjectDocument {
        id: ProjectId(1),
        context_id: Some(context.clone()),
        factories: lines
            .iter()
            .enumerate()
            .map(|(i, line)| line.factory(10 + i as u64 * 10))
            .collect(),
        ..Default::default()
    };
    // Assume ordinary research (including neuro-electronics-mk02) and
    // logistics available. Isolate production bonuses from research.
    project.settings.all_accessible = true;
    project.settings.ignore_productivity = true;
    project.settings.solver = metatorio_solver::LpSolver::Highs;
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context(context, store);
    let first = runtime
        .solve_snapshot_inputs(ProjectId(1), FactoryId(10))
        .unwrap();
    let access = first.resolve_accessibility();
    let store = &first.store;
    ports.restrict_logistics(store, &access, false);
    let catalog = LogisticsCatalog::from_store(store, &ports, Some(&access));
    let (options, _) = LayoutOptions::from_catalog(
        &catalog,
        Some("transport-belt"),
        1,
        Some("medium-electric-pole"),
    );
    let placeable: HashSet<_> = store
        .group(PrototypeGroup::Item)
        .filter_map(|p| p.component::<ItemComponent>())
        .map(|i| i.place_result.as_str())
        .collect();
    let output = std::env::var_os("METATORIO_TURD_BLUEPRINT_OUT").map(PathBuf::from);
    let mut files = Vec::new();
    let mut manifest = Vec::new();

    let factories = runtime
        .state
        .read_project(ProjectId(1))
        .unwrap()
        .factories();
    assert_eq!(factories.len(), lines.len());
    for ((id, _), line) in factories.zip(lines) {
        eprintln!("checking {} in {}", line.recipe, line.machine);
        let snapshot = runtime.solve_snapshot_inputs(ProjectId(1), id).unwrap();
        let factory = &snapshot.factory_doc;
        let status = solve_snapshot_with(&snapshot, &access).unwrap().status;
        let SolveStatus::Solved {
            mechanics, flows, ..
        } = &status
        else {
            panic!("{status:?}")
        };
        near(
            mechanics
                .iter()
                .find(|m| m.mechanic == factory.mechanics[0].id)
                .unwrap()
                .amount,
            1.,
        );
        let balance = |flow: &DualVar| flows.iter().find(|v| &v.flow == flow).unwrap().amount;
        near(balance(&item(line.input.0)), -line.input.1);
        near(balance(&line.utility.0), -line.utility.1);
        near(balance(&item(line.product.0)), line.product.1);
        let mut game = make_game_state_with_accessibility(store, &snapshot.project_doc, &access);
        apply_environment_to_game_state(
            store,
            &mut game,
            factory.settings.planet.as_deref(),
            factory.settings.surface.as_deref(),
        );
        let plan = production_plan(factory, &status, store, &ports, &game, &options).unwrap();
        line.check_plan(&plan, store);
        let built =
            build_factory_blueprint(factory, &status, store, &ports, &game, &options).unwrap();
        line.check_plan(&built.plan, store);
        assert!(built.verification.passed, "{:?}", built.verification);
        let bp = decode_blueprint_string(&built.blueprint_string).unwrap();
        let report = verify_generated(
            &bp,
            &options,
            &built.plan,
            &built.layout_report,
            store,
            &ports,
        );
        assert!(report.passed, "{report:?}");
        let machines: Vec<_> = bp
            .entities
            .iter()
            .filter(|e| e.name == line.machine)
            .collect();
        let [machine] = machines.as_slice() else {
            panic!("{bp:?}")
        };
        assert_eq!(machine.recipe.as_deref(), Some(line.recipe));
        assert!(machine.items.is_empty());
        for entity in &bp.entities {
            assert!(
                placeable.contains(entity.name.as_str()),
                "no placing item for {}",
                entity.name
            );
            assert_ne!(entity.name, "hidden-beacon-turd");
            assert!(!entity.items.iter().any(|i| i.id.name == "booster-module"));
        }
        reject_edits(&bp, line.machine, &options, &ports);
        if output.is_some() {
            let file = format!("{}.txt", line.recipe);
            let mut counts = BTreeMap::new();
            for e in &bp.entities {
                *counts.entry(e.name.as_str()).or_insert(0usize) += 1;
            }
            let utility = match &line.utility.0 {
                DualVar::Item(id) => json!({"name":id.id,"unit":"items/s"}),
                DualVar::Electricity => json!({"name":"electricity","unit":"W"}),
                _ => unreachable!(),
            };
            let mut record = json!({
                "file":file, "force":"path1", "machine":line.machine, "recipe":line.recipe,
                "placing_item":if line.machine == reactor { "bio-reactor-mk01" } else { line.machine },
                "entity_count":bp.entities.len(), "counts":counts,
                "expected_inputs":{(line.input.0):line.input.1},
                "expected_outputs":{(line.product.0):line.product.1},
                "utility":utility,
            });
            record["utility"]["amount"] = line.utility.1.into();
            if line.machine == "data-array" {
                record["unlock_technology"] = "neuro-electronics-mk02".into();
                record["hidden_beacon"] = "hidden-beacon-turd".into();
                record["hidden_module"] = "booster-module".into();
            }
            files.push((file, built.blueprint_string));
            manifest.push(record);
        }
    }
    if let Some(dir) = output {
        assert_eq!(manifest.len(), 3);
        fs::create_dir(&dir).unwrap();
        files.push((
            "manifest.json".into(),
            serde_json::to_string_pretty(&manifest).unwrap(),
        ));
        for (file, text) in files {
            fs::File::create_new(dir.join(file))
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
    }
}

// A bare import always lacks a production proof. Look for the specific
// violation rather than treating that advisory as rejection of a stale ID.
fn reject_edits(bp: &Blueprint, machine: &str, options: &LayoutOptions, ports: &FluidPortRegistry) {
    let check = |b: &Blueprint| verify_blueprint_with_prototypes(b, options, ports);
    let mut edited = bp.clone();
    let unit = edited
        .entities
        .iter_mut()
        .find(|e| e.name == machine)
        .unwrap();
    let retired = match machine {
        "advanced-bio-reactor-mk01-turd1" => {
            unit.name = "bio-reactor-mk01".into();
            "bio-reactor-mk01"
        }
        "slaughterhouse-mk01" => {
            unit.recipe = Some("aeroorgan".into());
            "aeroorgan"
        }
        "data-array" => {
            unit.items = build_module_insert_plans(
                &[("booster-module".into(), "normal".into())],
                INVENTORY_ASSEMBLING_MACHINE_MODULES,
            );
            "booster-module"
        }
        _ => unreachable!(),
    };
    let report = check(&edited);
    assert!(
        report
            .item_transport_errors
            .iter()
            .any(|s| s.contains(retired)),
        "{report:?}"
    );

    if machine == "data-array" {
        let unit = bp.entities.iter().find(|e| e.name == machine).unwrap();
        let x = unit.position.x.floor() + 0.5;
        let y = unit.position.y.floor() + 0.5;
        let next = bp.entities.iter().map(|e| e.entity_number).max().unwrap() + 1;
        let tower = |id: u32, name: &str, x: f64| {
            serde_json::from_value(json!({"entity_number":id,"name":name,"position":{"x":x,"y":y}}))
                .unwrap()
        };
        let mut changed = bp.clone();
        changed
            .entities
            .push(tower(next, "hidden-beacon-turd", x + 32.));
        let report = check(&changed);
        assert!(
            report
                .item_transport_errors
                .iter()
                .any(|s| s.contains("hidden-beacon-turd")),
            "{report:?}"
        );
        // Both empty towers reach the array, even across a wide gap.
        // Only the shared channel, not the count, disables it.
        changed.entities.pop();
        changed
            .entities
            .push(tower(next, "beacon-AM1-FM1", x - 32.));
        changed
            .entities
            .push(tower(next + 1, "beacon-AM1-FM2", x + 32.));
        let report = check(&changed);
        assert!(report.tile_collisions.is_empty(), "{report:?}");
        assert!(
            report
                .beacon_count_mismatches
                .iter()
                .any(|s| s.contains(machine) && s.contains("AM1")),
            "{report:?}"
        );
        changed.entities.last_mut().unwrap().name = "beacon-AM2-FM2".into();
        let report = check(&changed);
        assert!(
            report.beacon_count_mismatches.is_empty() && report.uncovered_beacons.is_empty(),
            "{report:?}"
        );
    }
}
