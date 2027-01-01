use super::*;
#[cfg(feature = "highs")]
use ecs_app::App;
use metatorio_production::Phase;
use metatorio_solver::Sparse;
use serde_json::json;

const BRASS: &str = include_str!("../fixtures/brass.json");

fn brass() -> Project {
    serde_json::from_str(BRASS).unwrap()
}

#[test]
fn native_export_requires_the_original_program_and_solver_method() {
    let project = brass();
    let compiled = project.compile().unwrap();
    let solver = LpSolver::default();
    let plan = compiled.program().solve(solver).unwrap();
    assert!(matches!(
        compiled.export(&plan, solver, false),
        Some(NativeExport::Ready { .. })
    ));
    assert!(matches!(
        compiled.export(&plan, solver, true),
        Some(NativeExport::Unavailable { .. })
    ));

    // Both projects use the same Rust key types and same public recipe ID.
    // A target edit used to silently relabel a 100/s solution as 200/s.
    let mut changed = brass();
    changed.target_per_second = 200.;
    changed.networks[0].capacity = 2000.;
    let reject = |p: &Project| {
        let other = p.compile().unwrap();
        assert!(matches!(
            other.export(&plan, solver, false),
            Some(NativeExport::Unavailable { .. })
        ));
    };
    reject(&changed);
    // Same mathematical program, different port geometry. Reusing a plan
    // from another compile must not relabel the equipment export either.
    reject(&serde_json::from_str(include_str!("../fixtures/brass-oriented.json")).unwrap());
    // A new network has no total in the old plan. Reject before indexing it.
    changed.networks[1].id = "different".into();
    for machine in &mut changed.machines {
        if machine.network == "aux" {
            machine.network = "different".into();
        }
    }
    reject(&changed);
}

fn close(value: f64, expected: f64) {
    assert!(
        (value - expected).abs() < 1e-6 * expected.abs().max(1.0),
        "{value} != {expected}"
    );
}

fn assert_mix(report: &Report, expected: [f64; 3]) {
    let amount = |id: &str| {
        report
            .equipment
            .iter()
            .find(|e| e.machine.id == id)
            .map_or(0.0, |e| e.equivalents)
    };
    for (id, x) in ["mixer@1", "mixer@2", "mixer@3"].into_iter().zip(expected) {
        close(amount(id), x);
    }
    assert_eq!(amount("cold"), 0.0);
    let [a, b, c] = expected;
    close(report.stress[0].used, a + 4.0 * b + 10.0 * c);
    close(report.stress[1].used, 0.0);
    close(report.cost, a + b + c);
    assert!(report.max_violation < 1e-6);
    assert_eq!(report.imports.len(), 3);
    for (id, expected) in [
        ("metatorio:copper_ingot", 50.0),
        ("metatorio:zinc_ingot", 50.0),
        ("minecraft:coal", 9.375),
    ] {
        let import = report
            .imports
            .iter()
            .find(|i| i.supply.item.id == id)
            .unwrap();
        close(import.per_second, expected);
    }
}

#[test]
fn capacity_changes_the_optimum_without_changing_the_recipe() {
    let mut project = brass();
    // Independent two-equation oracle. With 100 ingots/s the service demand
    // a+2b+3c=750 is exact, and a+4b+10c must not exceed the active network.
    for (capacity, mix) in [
        (750.0, [750., 0., 0.]),
        (999.0, [501., 124.5, 0.]),
        (1000.0, [500., 125., 0.]),
        (1001.0, [499., 125.5, 0.]),
        (1500.0, [0., 375., 0.]),
        (2500.0, [0., 0., 250.]),
    ] {
        project.networks[0].capacity = capacity;
        let compiled = project.compile().unwrap();
        assert_mix(&compiled.solve(LpSolver::default()).unwrap(), mix);
        #[cfg(feature = "highs")]
        {
            let result = compiled.solve_generated().unwrap();
            assert!(result.pricing_passes > 0);
            assert_mix(&result, mix);
        }
    }
}

#[test]
fn stress_dual_changes_sign_of_last_candidate_price() {
    let project = brass();
    let compiled = project.compile().unwrap();
    let program = &compiled.program;
    let mut prices: Sparse<_> = program.rows().keys().map(|r| (r.clone(), 0.0)).collect();
    let mill = Resource::Stress("mill".into());
    prices[&Resource::Material(project.recipe.output.item.clone())] = 11.25;
    prices[&mill] = -0.5;
    let price = program.quote(&prices, Phase::Cost).unwrap();
    let preview = compiled.preview();
    assert_eq!(preview.columns.len(), 6); // three valid machines plus three explicit imports
    assert_eq!(preview.excluded[0].machine, "cold");
    assert_eq!(preview.excluded[0].reason, "unsupported heat mode");
    for (column, &rc) in preview.columns.iter().zip(&price) {
        let slow = column.terms.iter().fold(column.cost, |total, (key, rate)| {
            total - prices[*key] * rate
        });
        close(rc, slow);
    }
    let i = preview
        .columns
        .iter()
        .position(|c| *c.activity == Activity::Mix("mixer@3".into()))
        .unwrap();
    close(price[i], 1.5);
    close(program.quote(&prices, Phase::Feasibility).unwrap()[i], 0.5);
    prices[&mill] = 0.0;
    close(program.quote(&prices, Phase::Cost).unwrap()[i], -3.5);
    prices.shift_remove(&mill);
    assert!(program.quote(&prices, Phase::Cost).is_err());
}

fn assert_infeasible(project: &Project) {
    let compiled = project.compile().unwrap();
    assert_eq!(
        compiled.solve(LpSolver::default()).unwrap_err(),
        ResolutionError::Infeasible
    );
    #[cfg(feature = "highs")]
    assert_eq!(
        compiled.solve_generated().unwrap_err(),
        ResolutionError::Infeasible
    );
}

#[test]
fn fuel_variants_and_networks_cannot_cover_each_other() {
    let mut project = brass();
    project.networks[0].capacity = 749.0; // 5000 idle units on aux are unusable
    assert_infeasible(&project);
    project.networks[0].capacity = 1000.0;
    project.supplies[2].item.variant = "wet".into();
    for remove in [false, true] {
        if remove {
            project.supplies.pop();
        }
        assert_infeasible(&project);
        let compiled = project.compile().unwrap();
        assert_eq!(compiled.preview().missing_supplies, [&project.fuel.item]);
    }
}

#[test]
fn one_material_used_as_ingredient_and_fuel_is_charged_twice() {
    let mut project = brass();
    project.recipe.inputs[0].item = project.fuel.item.clone();
    project.supplies[2].cost_per_unit = 2.0;
    let report = project
        .compile()
        .unwrap()
        .solve(LpSolver::default())
        .unwrap();
    let coal = report
        .imports
        .iter()
        .find(|i| i.supply.item == project.fuel.item)
        .unwrap();
    close(coal.per_second, 50.0 + 9.375);
    close(report.cost, 625.0 + 2.0 * (50.0 + 9.375));
}

#[test]
fn manual_selection_reloads_and_revalidates_before_export() {
    let mut project = brass();
    project.selected_machine = Some("cold".into());
    assert!(project.compile().unwrap_err().contains("unsupported heat"));
    project.selected_machine = Some("mixer@1".into());
    let data = serde_json::to_string(&project).unwrap();
    let mut reloaded: Project = serde_json::from_str(&data).unwrap();
    reloaded.machines.reverse(); // a catalog refresh can reorder its entries
    let report = reloaded
        .compile()
        .unwrap()
        .solve(LpSolver::default())
        .unwrap();
    assert_mix(&report, [750., 0., 0.]);
    let export = serde_json::to_value(report).unwrap();
    assert_eq!(export["selected_machine"], "mixer@1");
    assert!(serde_json::from_value::<Project>(export.clone()).is_err());
    assert_eq!(export["equipment"][0]["machine"]["id"], "mixer@1");
    assert!(export["equipment"][0].get("layout").is_none());
    assert!(
        export["equipment"][0]["machine"]["footprint"]
            .get("orientation")
            .is_none()
    );
    assert_eq!(
        export["equipment"][0]["exterior_tiles"],
        json!([[0, -1], [4, -1], [0, 3]])
    );
    assert_eq!(export["recipe"]["installed_tool"]["id"], "example:whisk");

    let chosen = reloaded
        .machines
        .iter_mut()
        .find(|m| m.id == "mixer@1")
        .unwrap();
    chosen.heat_modes.clear();
    assert!(reloaded.compile().unwrap_err().contains("unsupported heat"));
    reloaded.selected_machine = None;
    assert_infeasible(&reloaded); // the remaining heated machines need at least 1500 stress
}

#[test]
fn a_hot_machine_does_not_upgrade_the_selected_fuel() {
    let mut project = brass();
    project.recipe.heat = Heat::Superheated;
    project.networks[0].capacity = 2500.0;
    assert!(
        project
            .compile()
            .unwrap_err()
            .contains("requires Superheated")
    );
    project.selected_machine = Some("mixer@3".into());
    assert!(
        project
            .compile()
            .unwrap_err()
            .contains("requires Superheated")
    );

    project.fuel = Fuel {
        item: Item {
            id: "create:blaze_cake".into(),
            variant: "plain".into(),
        },
        provides: Heat::Superheated,
        burn_ticks: NonZeroU32::new(6400).unwrap(),
    };
    assert_infeasible(&project); // selecting a fuel does not permit importing it
    project.supplies[2].item = project.fuel.item.clone();
    let report = project
        .compile()
        .unwrap()
        .solve(LpSolver::default())
        .unwrap();
    close(report.cost, 250.0);
    let cake = report
        .imports
        .iter()
        .find(|i| i.supply.item == project.fuel.item)
        .unwrap();
    close(cake.per_second, 50.0 * 300.0 / 6400.0);
}

#[test]
fn changing_tick_units_preserves_native_rates_and_pricing_inputs() {
    let original = brass();
    let mut rescaled = original.clone();
    rescaled.ticks_per_second = NonZeroU32::new(60).unwrap();
    rescaled.recipe.ticks = NonZeroU32::new(900).unwrap();
    rescaled.fuel.burn_ticks = NonZeroU32::new(4800).unwrap();
    let before = original.compile().unwrap();
    let after = rescaled.compile().unwrap();
    assert_eq!(
        serde_json::to_value(before.preview()).unwrap(),
        serde_json::to_value(after.preview()).unwrap()
    );
    let report = after.solve(LpSolver::default()).unwrap();
    assert_eq!(report.ticks_per_second.get(), 60);
    assert_mix(&report, [500.0, 125.0, 0.0]);
}

#[test]
fn materials_and_networks_with_matching_names_remain_independent() {
    let mut project = brass();
    let network = &project.networks[0].id;
    project.recipe.inputs[0].item.id.clone_from(network);
    project.supplies[0].item.id.clone_from(network);
    let saved = serde_json::to_vec(&project).unwrap();
    let mut replay: Project = serde_json::from_slice(&saved).unwrap();
    let report = replay
        .compile()
        .unwrap()
        .solve(LpSolver::default())
        .unwrap();
    close(report.cost, 625.0);
    close(report.imports[0].per_second, 50.0);
    close(report.stress[0].used, 1000.0);
    replay.networks[0].capacity = 749.0;
    assert_infeasible(&replay);
}

#[test]
fn two_active_networks_force_three_machine_types_and_priced_imports() {
    let mut project = brass();
    project.machines[1].network = "aux".into();
    project.networks[0].capacity = 900.0;
    project.networks[1].capacity = 400.0;
    for (supply, price) in project.supplies.iter_mut().zip([0.5, 0.1, 2.0]) {
        supply.cost_per_unit = price;
    }
    // a+2b+3c=750, a+10c<=900, 4b<=400. Combining both networks would
    // illegally lower the equipment cost from 550 to 475.
    let check = |r: Report<'_>| {
        close(r.cost, 550.0 + 50.0 * 0.6 + 9.375 * 2.0);
        assert_eq!(r.equipment.len(), 3);
        for (used, expected) in r.equipment.iter().zip([400., 100., 50.]) {
            close(used.equivalents, expected);
        }
        close(r.stress[0].used, 900.0);
        close(r.stress[1].used, 400.0);
    };
    let compiled = project.compile().unwrap();
    check(compiled.solve(LpSolver::default()).unwrap());
    #[cfg(feature = "highs")]
    {
        use metatorio_production::GenerationLimits;
        let plan = compiled
            .program
            .solve_generated_with(GenerationLimits {
                max_passes: 16,
                batch_size: 1,
            })
            .unwrap();
        assert!(plan.pricing_passes >= 6);
        check(project.report(&plan, &compiled.excluded));
        let games = App::new()
            .add(game::install)
            .try_finish(Games::assemble)
            .unwrap();
        let allocation = project
            .plan_on_demand(
                &games,
                None,
                metatorio_solver::master::GenerationLimits {
                    max_passes: 16,
                    batch_size: 1,
                },
            )
            .unwrap();
        check(allocation.solution().report());
    }
}

#[test]
fn rectangular_ports_are_exclusive_and_must_fit() {
    let mut p = brass();
    assert_eq!(
        p.machines[1].footprint.exterior_tiles(),
        [[0, -1], [2, -1], [1, 2]]
    );
    assert_eq!(
        p.machines[2].footprint.exterior_tiles(),
        [[0, -1], [2, -1], [0, 3], [1, 3], [2, 3]]
    );
    p.machines[0].footprint.north_inputs.pop();
    assert_eq!(
        p.compile().unwrap().preview().excluded[0].reason,
        "insufficient ports"
    );
    p.selected_machine = Some("mixer@1".into());
    assert!(p.compile().unwrap_err().contains("insufficient ports"));
    p.selected_machine = None;
    for bad in [vec![0, 0], vec![0, 5]] {
        p.machines[0].footprint.north_inputs = bad;
        assert!(p.compile().unwrap_err().contains("port"));
    }
}

#[test]
fn named_records_require_objects_and_modes_require_strings() {
    use serde_json::Value;

    for (path, keys) in [
        (
            "",
            &[
                "version",
                "ticks_per_second",
                "recipe",
                "fuel",
                "target_per_second",
                "networks",
                "machines",
                "supplies",
                "selected_machine",
            ][..],
        ),
        (
            "/recipe",
            &[
                "id",
                "ticks",
                "inputs",
                "output",
                "heat",
                "fuel_rule",
                "installed_tool",
                "tool_stock",
            ],
        ),
        ("/recipe/inputs/0", &["item", "count"]),
        ("/recipe/inputs/0/item", &["id", "variant"]),
        ("/fuel", &["item", "provides", "burn_ticks"]),
        ("/networks/0", &["id", "capacity"]),
        // Accidental interchange of speed and cost also used to parse.
        (
            "/machines/1",
            &[
                "id",
                "cost",
                "speed",
                "heat_modes",
                "network",
                "stress",
                "footprint",
            ],
        ),
        (
            "/machines/1/footprint",
            &["width", "height", "north_inputs", "south_outputs"],
        ),
        ("/supplies/0", &["item", "cost_per_unit"]),
    ] {
        let mut input = serde_json::to_value(brass()).unwrap();
        let record = input.pointer_mut(path).unwrap();
        *record = Value::Array(keys.iter().map(|&key| record[key].clone()).collect());
        assert!(
            serde_json::from_str::<Project>(&input.to_string()).is_err(),
            "{path}"
        );
        assert!(serde_json::from_value::<Project>(input).is_err(), "{path}");
    }
    for field in ["heat", "fuel_rule", "tool_stock"] {
        let mut input = serde_json::to_value(brass()).unwrap();
        let mode = &mut input["recipe"][field];
        *mode = json!({(mode.as_str().unwrap()): null});
        assert!(
            serde_json::from_str::<Project>(&input.to_string()).is_err(),
            "{field}"
        );
        assert!(serde_json::from_value::<Project>(input).is_err(), "{field}");
    }
    let duplicate = BRASS.replacen(r#""speed": 1"#, r#""speed": 2, "speed": 1"#, 1);
    assert!(serde_json::from_reader::<_, Project>(duplicate.as_bytes()).is_err());
    serde_json::from_reader::<_, Project>(BRASS.as_bytes()).unwrap();
}

#[test]
fn reject_unsupported_semantics_instead_of_restoring_defaults() {
    for (field, value) in [
        ("tool_stock", json!("limited")),
        ("fuel_rule", json!("per-tick")),
        ("additional_power", json!(42)),
        ("ticks", json!(0)),
    ] {
        let mut json: serde_json::Value = serde_json::from_str(BRASS).unwrap();
        json["recipe"][field] = value;
        assert!(serde_json::from_value::<Project>(json).is_err());
    }
    for path in ["/machines/0", "/fuel", "/networks/0", "/supplies/0"] {
        let mut input: serde_json::Value = serde_json::from_str(BRASS).unwrap();
        input.pointer_mut(path).unwrap()["additional_power"] = json!(42);
        assert!(serde_json::from_value::<Project>(input).is_err());
    }
    let duplicate_id = BRASS.replacen("\"version\": 1", "\"version\": 2, \"version\": 1", 1);
    assert!(serde_json::from_str::<Project>(&duplicate_id).is_err());
    let mut project = brass();
    project.version = 2;
    assert!(project.compile().is_err());
    let mut project = brass();
    project.supplies.push(project.supplies[0].clone());
    assert!(project.compile().is_err());
    let mut project = brass();
    project.machines[0].network = "unknown".into();
    assert!(project.compile().is_err());
    let mut project = brass();
    project.networks[0].capacity = f64::NAN;
    assert!(project.compile().is_err());
}

// A solver can accept a whole missing flow at its absolute feasibility tolerance.
// Numerical refusal is safe here. A proof of infeasibility for a feasible target
// or a published plan that omits a required resource is not.
fn check_tiny_case(project: &Project, feasible: bool) {
    let compiled = project.compile().unwrap();
    let check = |result: Result<Report<'_>, ResolutionError>| match result {
        Ok(report) => {
            assert!(feasible, "violated a hard constraint: {report:?}");
            // Check ratios in native units so zero cannot pass an absolute tolerance.
            let target = project.target_per_second;
            close(report.cost / target, 2.5);
            close(report.stress[0].used / target, 25.0);
            assert_eq!(report.imports.len(), 3);
            for import in report.imports {
                let rate = if import.supply.item == project.fuel.item {
                    0.09375
                } else {
                    0.5
                };
                close(import.per_second / target, rate);
            }
        }
        Err(ResolutionError::Infeasible) => assert!(!feasible, "a small target is feasible"),
        Err(ResolutionError::Unbounded) => panic!("all costs are nonnegative"),
        Err(error) => assert!(
            !error.to_string().is_empty(),
            "expected a numerical diagnostic"
        ),
    };
    for solver in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        check(compiled.solve(solver));
    }
    #[cfg(feature = "highs")]
    {
        check(compiled.solve_generated());
        let games = App::new()
            .add(game::install)
            .try_finish(Games::assemble)
            .unwrap();
        match project.plan_on_demand(&games, None, Default::default()) {
            Ok(allocation) => check(Ok(allocation.solution().report())),
            Err(error) => check(Err(error)),
        }
    }
}

#[test]
fn missing_fuel_is_not_free_at_a_small_rate() {
    let mut project = brass();
    project.supplies.pop();
    project.recipe.ticks = NonZeroU32::new(1).unwrap();
    project.fuel.burn_ticks = NonZeroU32::MAX;
    check_tiny_case(&project, false);
}

#[test]
fn tiny_target_must_still_match_the_optimal_cost_and_material_balance() {
    let mut project = brass();
    project.target_per_second = 1e-10;
    check_tiny_case(&project, true);
}

#[test]
fn tiny_stress_coefficients_still_obey_the_capacity_limit() {
    let mut project = brass();
    for machine in &mut project.machines {
        machine.stress = 1e-13;
    }
    for cap in [0.0, 1.25e-11] {
        // the fastest eligible machine needs 2.5e-11
        project.networks[0].capacity = cap;
        check_tiny_case(&project, false);
    }
}
