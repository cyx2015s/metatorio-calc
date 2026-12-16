use super::*;

// Exercise the same auto-planner, prototype dump and options as the
// headless suite. No Factorio install is needed for these regressions.
fn generate_case(prefix: &str) -> metatorio_blueprint::GeneratedBlueprint {
    generate_scaled(prefix, 1.)
}

fn generate_scaled(prefix: &str, scale: f64) -> metatorio_blueprint::GeneratedBlueprint {
    generate_configured(prefix, scale, |_| {})
}

fn data() -> &'static (PrototypeStore, FluidPortRegistry) {
    use std::sync::OnceLock;
    static DATA: OnceLock<(PrototypeStore, FluidPortRegistry)> = OnceLock::new();
    DATA.get_or_init(load_store_and_ports)
}

fn generate_configured(
    prefix: &str,
    scale: f64,
    settings: impl FnOnce(&mut LayoutOptions),
) -> metatorio_blueprint::GeneratedBlueprint {
    generate_with(prefix, scale, settings, false)
}

fn generate_with(
    prefix: &str,
    scale: f64,
    settings: impl FnOnce(&mut LayoutOptions),
    bus_only: bool,
) -> metatorio_blueprint::GeneratedBlueprint {
    generate_using(prefix, scale, settings, bus_only, None)
}

fn generate_using(
    prefix: &str,
    scale: f64,
    settings: impl FnOnce(&mut LayoutOptions),
    bus_only: bool,
    dense_trials: Option<usize>,
) -> metatorio_blueprint::GeneratedBlueprint {
    let (store, ports) = data();
    let cfg = scale_scenario(
        build_scenarios()
            .into_iter()
            .chain(throughput::scenarios())
            .chain(recovery::scenarios())
            .chain(recovery::renewal())
            .find(|s| s.slug.starts_with(prefix))
            .unwrap(),
        scale,
    );
    let mut rt = Runtime::from_document(build_doc(&cfg));
    rt.install_context("demo".into(), store.clone());
    let solve = solve_case(&mut rt, &cfg).unwrap();
    let project = &rt.state.document.projects[0];
    let factory = &project.factories[0];
    let mut game = metatorio_runtime::solve::make_game_state(store, project);
    metatorio_runtime::solve::apply_environment_to_game_state(
        store,
        &mut game,
        factory.settings.planet.as_deref(),
        factory.settings.surface.as_deref(),
    );
    let mut options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    settings(&mut options);
    let build = if bus_only {
        metatorio_blueprint::build_bus_blueprint
    } else {
        build_factory_blueprint
    };
    let out = if let Some(trials) = dense_trials {
        metatorio_blueprint::dense::build_with_budget(
            factory,
            &solve.status,
            store,
            ports,
            &game,
            &options,
            trials,
        )
        .unwrap()
    } else {
        build(factory, &solve.status, store, ports, &game, &options).unwrap()
    };
    assert!(out.verification.passed, "{:?}", out.verification);
    assert_eq!(out.plan.target_outputs.len(), cfg.targets.len());
    for (target, rate) in &cfg.targets {
        assert!(
            out.plan
                .target_outputs
                .iter()
                .any(|(key, amount)| key == target && (amount - rate).abs() < 1e-8)
        );
    }
    out
}

#[test]
fn only_real_catalyst_inputs_can_seed_a_measured_product() {
    let mut bp = generate_case("x08_");
    assert!(bp.layout_report.dense);
    let mut seed = bp.plan.cold_start_loops[0].seeds[0].clone();
    assert_eq!((seed.machines, seed.per_machine), (4, 1));
    assert!(recovery::internal_seed(&seed, &bp.plan));
    seed.fuel = true;
    assert!(!recovery::internal_seed(&seed, &bp.plan));
    seed.fuel = false;
    bp.plan.external_items.push((seed.item.clone(), 1.));
    assert!(!recovery::internal_seed(&seed, &bp.plan));
}

#[test]
fn scrap_needs_a_physical_route_for_every_byproduct() {
    let mut bp = generate_case("x02_");
    assert!(bp.layout_report.dense);
    assert_eq!(bp.plan.overflow_items.len(), 11);
    let (store, ports) = data();
    let spec = recovery::scenarios().into_iter().find(|c| c.slug.starts_with("x02_")).unwrap();
    let options = layout_options(&spec, &LogisticsCatalog::from_store(store, ports, None));
    let splitter = bp.blueprint.entities.iter_mut().find(|e| e.filter.is_some()).unwrap();
    splitter.filter = None;
    let check = metatorio_blueprint::verify_generated(
        &bp.blueprint, &options, &bp.plan, &bp.layout_report, store, ports,
    );
    assert!(!check.passed);
}

#[test]
fn repeated_groups_have_one_global_boundary_and_preserve_installed_counts() {
    for (slug, machines, belts, fluid_count, max_area) in [
        ("r01_", 13, 4, 1, 550),
        ("r08_", 64, 5, 1, 2200),
        ("r09_", 13, 1, 2, 500),
        ("r10_", 16, 3, 1, 525),
        ("r12_", 24, 3, 1, 925),
        ("r14_", 43, 4, 1, 1250),
        ("r16_", 49, 5, 1, 2500),
        ("r20_", 128, 8, 1, 4800),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        assert!(r.dense, "{slug}");
        let (x, y, right, bottom) = r.bounding_box;
        assert!((right - x + 1) * (bottom - y + 1) <= max_area, "{slug}");
        assert_eq!((r.total_machines, r.additional_machines), (machines, 0), "{slug}");
        assert_eq!(r.bus_fluid_lanes.len(), fluid_count, "{slug}");
        let ports = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(ports.is_minimal(), "{slug}: {ports:?}");
        assert_eq!(ports.actual_belts, belts, "{slug}");
        for (fluid, total) in &bp.plan.external_fluids {
            let sum: f64 = bp.plan.branches.iter().flat_map(|b| &b.fluid_inputs)
                .filter(|(k, _)| k == fluid).map(|(_, r)| *r).sum();
            assert!((sum - total).abs() < 1e-8, "{slug} {fluid}");
        }
        if slug == "r14_" {
            for (recipe, count) in [
                ("iron-gear-wheel", 1),
                ("pipe", 2),
                ("engine-unit", 20),
                ("electric-engine-unit", 20),
            ] {
                let installed: usize = bp.plan.branches.iter().filter(|b| b.recipe == recipe)
                    .map(|b| b.machine_count).sum();
                assert_eq!(installed, count, "{recipe}");
            }
            assert!(bp.plan.external_items.iter().all(|(k, _)|
                matches!(k.as_str(), "iron-plate" | "steel-plate" | "electronic-circuit")));
        }
    }
}

#[test]
fn faces_red_pair_makes_cable_instead_of_recycling_green_circuits() {
    let bp = generate_case("f15_");
    let mut recipes: Vec<_> = bp
        .plan
        .branches
        .iter()
        .map(|b| {
            assert_eq!(b.machine, "assembling-machine-3");
            b.recipe.as_str()
        })
        .collect();
    recipes.sort_unstable();
    assert_eq!(recipes, ["advanced-circuit", "copper-cable"]);
    // 0.2 circuits/s need 0.8 wire/s made from 0.4 copper plates/s.
    for key in ["copper-plate", "electronic-circuit", "plastic-bar"] {
        let (_, rate) = bp
            .plan
            .external_items
            .iter()
            .find(|(k, _)| k == key)
            .unwrap();
        assert!((*rate - 0.4).abs() < 1e-8, "{key}: {rate}");
    }
}

#[test]
fn compact_face_search_preserves_rate_and_minimal_ports_with_external_fluids() {
    for (slug, machines, fluid_count, upper_bound) in [
        ("f03_", 6, 1, 180),
        ("f07_", 2, 2, 48),
        ("f08_", 5, 2, 120),
        ("f12_", 4, 1, 128),
        ("f13_", 4, 1, 120),
        ("f16_", 5, 1, 175),
        ("f21_", 3, 1, 70),
        ("f22_", 4, 1, 90),
        ("f23_", 3, 1, 75),
        ("d17_", 4, 0, 75),
        ("d18_", 3, 0, 65),
        ("s14_", 1, 1, 80),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        assert!(r.dense, "{slug}");
        let (x, y, right, bottom) = r.bounding_box;
        assert!(
            (right - x + 1) * (bottom - y + 1) <= upper_bound,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert_eq!(
            (r.total_machines, r.additional_machines),
            (machines, 0),
            "{slug}"
        );
        let ports = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(ports.is_minimal(), "{slug}: {ports:?}");
        // None of the intermediates in these cases needs a boundary belt.
        assert_eq!(
            ports.actual_belts,
            bp.plan.external_items.len() + 1,
            "{slug}"
        );
        if slug.starts_with('d') {
            assert!(!ports.items.iter().any(|b| b.item == "iron-gear-wheel"));
            assert_eq!(ports.actual_belts, if slug == "d17_" { 3 } else { 2 });
        }
        assert_eq!(r.bus_fluid_lanes.len(), fluid_count, "{slug}");
        for (fluid, rate) in &bp.plan.external_fluids {
            let sum: f64 = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.fluid_inputs)
                .filter(|(name, _)| name == fluid)
                .map(|(_, r)| r)
                .sum();
            assert!((rate - sum).abs() < 1e-8, "{slug} {fluid}");
            let lane = r
                .bus_fluid_lanes
                .iter()
                .find(|l| &l.fluid == fluid)
                .unwrap();
            assert!((lane.rate_per_sec - rate).abs() < 1e-8);
        }
    }
}

#[test]
fn orthogonal_engine_transfers_are_physical_and_individually_necessary() {
    use metatorio_blueprint::schema::Direction;
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("f22_", 1., |o| options = o.clone());
    let entities = &bp.blueprint.entities;
    let center = &entities
        .iter()
        .find(|e| e.recipe.as_deref() == Some("engine-unit"))
        .unwrap()
        .position;
    let mut transfers = std::collections::BTreeSet::new();
    let mut directions = std::collections::BTreeSet::new();
    // Every direct hand has two 3x3 machine endpoints, including the
    // engine assembler. None can be bypassed by any of the external belts.
    for arm in entities.iter().filter(|e| e.name == options.inserter_name) {
        let side = Direction::from_u8(arm.direction.unwrap_or_default()).unwrap();
        let (dx, dy) = side.delta();
        let machine = |sign: f64| {
            entities.iter().find(|e| {
                e.recipe.is_some()
                    && (e.position.x - arm.position.x - sign * f64::from(dx)).abs() <= 1.
                    && (e.position.y - arm.position.y - sign * f64::from(dy)).abs() <= 1.
            })
        };
        let (Some(from), Some(to)) = (machine(1.), machine(-1.)) else {
            continue;
        };
        transfers.insert((from.recipe.as_deref().unwrap(), to.recipe.as_deref().unwrap()));
        let dx = (arm.position.x - center.x) as i32;
        let dy = (arm.position.y - center.y) as i32;
        directions.insert(if dx.abs() == 2 { (dx, 0) } else { (0, dy) });
        let mut cut = bp.blueprint.clone();
        cut.entities
            .retain(|e| e.entity_number != arm.entity_number);
        let v = metatorio_blueprint::verify_generated(
            &cut,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            meta,
        );
        assert!(!v.passed && !v.item_transport_errors.is_empty());
    }
    assert_eq!(transfers, std::collections::BTreeSet::from([
        ("pipe", "engine-unit"),
        ("iron-gear-wheel", "engine-unit"),
        ("engine-unit", "electric-engine-unit"),
    ]));
    assert!(directions.iter().any(|p| p.0 != 0) && directions.iter().any(|p| p.1 != 0));
    assert_eq!(bp.blueprint_string, generate_case("f22_").blueprint_string);
}

#[test]
fn dual_fluid_labels_and_sandbox_keep_the_same_machine_ports() {
    let clean = generate_case("f07_");
    let bp = generate_configured("f07_", 1., |o| {
        o.include_sandbox_io = true;
        o.include_port_labels = true;
    });
    assert!(bp.layout_report.dense && bp.verification.passed);
    assert_eq!(clean.plan.external_fluids, bp.plan.external_fluids);
    assert_eq!(bp.layout_report.bus_fluid_lanes.len(), 2);
    assert_eq!(clean.plan.fluid_temperatures, bp.plan.fluid_temperatures);
    assert!(bp.blueprint.entities.len() > clean.blueprint.entities.len());
}

#[test]
fn heavily_loaded_shared_belts_reserve_the_minor_ingredient() {
    let bp = generate_with("s04_", 1., |_| {}, true);
    assert!(bp.layout_report.paced_output.is_none());
    let arms = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            e.name.ends_with("inserter")
                && e.use_filters == Some(true)
                && e.filters.iter().any(|f| f.name == "iron-plate")
        })
        .count();
    let branches = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "electronic-circuit")
        .count();
    assert!(branches > 0);
    assert_eq!(arms, branches);
}

#[test]
fn distributed_wet_columns_preserve_one_global_delivery_and_pipeline_extent() {
    let (store, ports) = data();
    for (prefix, scale) in [("s05_", 2.5), ("s19_", 1.5), ("s24_", 1.5), ("s24_", 1.75)] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(prefix, scale, |o| options = o.clone(), false, Some(1));
        let layout = &bp.layout_report;
        assert!(
            layout.dense
                && bp.verification.max_pipe_extent > 0
                && bp.verification.max_pipe_extent <= ports.pipeline_extent()
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &options).is_minimal());
        let exported = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
        let checked = metatorio_blueprint::verify_generated(
            &exported, &options, &bp.plan, layout, store, ports,
        );
        assert!(checked.passed, "{prefix} x {scale} {checked:?}");
        if prefix == "s24_" {
            let mut contacts = std::collections::BTreeSet::new();
            let meters: Vec<_> = layout
                .metered_inputs
                .iter()
                .filter(|m| m.item == "biter-egg")
                .collect();
            assert!(meters.iter().any(|m| m.terminal));
            assert!(meters.iter().any(|m| !m.terminal));
            assert!(meters.iter().all(|m| contacts.insert(m.gate)));
        }
        if prefix == "s19_" {
            assert!(
                layout
                    .fluid_controls
                    .iter()
                    .any(|c| c.reserve_input && c.fluid == "heavy-oil")
            );
        }
    }
}

#[test]
fn tall_wet_banks_can_use_the_space_above_shorter_neighbours() {
    for (prefix, max) in [
        ("s11_", 6400),
        ("s19_", 9100),
        ("s20_", 15800),
        ("s24_", 43500),
        ("s25_", 55000),
    ] {
        let out = generate_using(prefix, 1., |_| {}, false, Some(1));
        assert!(out.layout_report.dense);
        let (l, t, r, b) = out.layout_report.bounding_box;
        assert!(
            (r - l + 1) * (b - t + 1) <= max,
            "{prefix} {:?}",
            out.layout_report.bounding_box
        );
        assert!(out.layout_report.unmetered_inputs.is_empty());
    }
}

#[test]
fn fuel_recirculation_keeps_its_own_burners_and_private_seed_returns() {
    for cfg in recovery::renewal() {
        let bp = generate_using(cfg.slug, 1., |_| {}, false, Some(5));
        let layout = &bp.layout_report;
        assert!(layout.dense && layout.cleanup_chests > 0 && layout.unsorted_exports.is_empty());
        assert_eq!(layout.bus_item_lanes.len(), 4 + cfg.targets.len());
        let mut inventory = BTreeMap::new();
        for seed in bp.plan.cold_start_loops.iter().flat_map(|c| &c.seeds) {
            assert!(!bp.plan.external_items.iter().any(|(k, _)| k == &seed.item));
            let installed: usize = bp
                .plan
                .branches
                .iter()
                .filter(|b| b.recipe == seed.recipe && b.machine == seed.machine)
                .map(|b| b.machine_count)
                .sum();
            assert_eq!(seed.machines, installed);
            *inventory
                .entry((seed.item.as_str(), seed.fuel))
                .or_insert(0usize) += seed.per_machine as usize * installed;
        }
        let returns = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| {
                e.input_priority.as_deref() == Some("right")
                    && e.output_priority.as_deref() == Some("right")
            })
            .count();
        assert!(returns > 0);
        assert_eq!(inventory[&("pentapod-egg", false)], returns);
        assert!(inventory[&("nutrients", true)] > 0);
        assert!(
            layout
                .metered_inputs
                .iter()
                .any(|feed| feed.item == "pentapod-egg" && feed.terminal && feed.limit == 1)
        );
        assert_eq!(
            layout.cleanup_chests,
            bp.blueprint
                .entities
                .iter()
                .filter(|e| e.name == "steel-chest")
                .count()
        );
        if cfg.targets.len() == 2 {
            let quota = layout.export_quota.as_ref().unwrap();
            assert_eq!(quota.gates.len(), 1);
            let id = quota.gates["nutrients"];
            let arm = bp
                .blueprint
                .entities
                .iter()
                .find(|e| e.entity_number == id)
                .unwrap();
            assert!(arm.name.ends_with("inserter") && arm.control_behavior.is_some());
        } else {
            assert!(layout.export_quota.is_none());
        }
        if cfg.slug == "g11_full" {
            let quota = layout
                .bank_quotas
                .iter()
                .find(|q| q.counter.supplies.contains("nutrients"))
                .unwrap();
            let branch = &bp.plan.branches[quota.branch];
            assert_eq!(branch.recipe, "pentapod-egg");
            assert!((branch.exact_machines - 2. / 3.).abs() < 1e-6);
            let id = quota.counter.gates["nutrients"];
            let mut changed = bp.blueprint.clone();
            changed
                .entities
                .iter_mut()
                .find(|e| e.entity_number == id)
                .unwrap()
                .control_behavior = None;
            let (store, ports) = data();
            let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
            let checked = metatorio_blueprint::verify_generated(
                &changed, &options, &bp.plan, layout, store, ports,
            );
            assert!(!checked.invalid_wires.is_empty());
        }
        if cfg.slug == "g04_standard" {
            assert_eq!(inventory[&("nutrients", true)], 30);
            assert_eq!(inventory[&("pentapod-egg", false)], 4);
            assert_eq!(
                layout
                    .metered_inputs
                    .iter()
                    .filter(|m| m.terminal && m.item == "nutrients")
                    .count(),
                3
            );
            let (x, y, x2, y2) = layout.bounding_box;
            assert!((x2 - x + 1) * (y2 - y + 1) <= 700);
        }
    }
}

#[test]
fn fuel_gate_and_egg_priority_are_independently_protected() {
    let bp = generate_case("s07_");
    assert!(bp.layout_report.dense);
    let (store, ports) = data();
    let cfg = recovery::renewal().remove(3);
    let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    let rejects = |blueprint: &metatorio_blueprint::schema::Blueprint| {
        let v = metatorio_blueprint::verify_generated(
            blueprint,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!v.passed);
    };
    let mut damaged = bp.blueprint.clone();
    let relay = damaged
        .entities
        .iter()
        .position(|e| {
            e.name == options.long_inserter_name
                && e.direction == Some(12)
                && [-2., 2.].into_iter().all(|dx| {
                    damaged.entities.iter().any(|belt| {
                        belt.name == options.effective_belt_spec().belt_name
                            && belt.position.x == e.position.x + dx
                            && belt.position.y == e.position.y
                    })
                })
        })
        .expect("two belts joined across the bins");
    damaged.entities.remove(relay);
    rejects(&damaged);
    let gate = bp.layout_report.export_quota.as_ref().unwrap().gates["nutrients"];
    let mut damaged = bp.blueprint.clone();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.entity_number == gate)
        .unwrap()
        .control_behavior = None;
    rejects(&damaged);
    let mut damaged = bp.blueprint.clone();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.output_priority.is_some())
        .unwrap()
        .output_priority = None;
    rejects(&damaged);
    let mut damaged = bp.blueprint.clone();
    let terminal = bp
        .layout_report
        .metered_inputs
        .iter()
        .find(|m| m.item == "pentapod-egg")
        .unwrap();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.entity_number == terminal.readers[0])
        .unwrap()
        .control_behavior = None;
    rejects(&damaged);
    for (i, e) in bp.blueprint.entities.iter().enumerate() {
        if e.filters.iter().any(|f| f.name == "spoilage") {
            let mut damaged = bp.blueprint.clone();
            damaged.entities[i].filters[0].name = "pentapod-egg".into();
            rejects(&damaged);
        }
    }
}

#[test]
fn bus_gleba_has_finite_startup_stock_and_controlled_recirculation() {
    let bp = generate_with("s07_", 1., |_| {}, true);
    let mut inventory = BTreeMap::new();
    for component in &bp.plan.cold_start_loops {
        assert!(!component.seeds.is_empty());
        for seed in &component.seeds {
            assert!(
                !bp.plan
                    .external_items
                    .iter()
                    .chain(&bp.plan.target_outputs)
                    .any(|(k, _)| k == &seed.item)
            );
            *inventory
                .entry((seed.item.as_str(), seed.fuel))
                .or_insert(0) += seed.per_machine as usize * seed.machines;
        }
    }
    assert_eq!(
        inventory,
        BTreeMap::from([(("nutrients", true), 50), (("pentapod-egg", false), 4)])
    );
    let layout = &bp.layout_report;
    assert!(layout.cleanup_chests > 0 && layout.unsorted_exports.is_empty());
    assert!(layout.unmetered_inputs.is_empty());
    let gate = layout
        .metered_inputs
        .iter()
        .find(|m| m.item == "pentapod-egg")
        .unwrap();
    assert_eq!(
        gate.readers.len(),
        2,
        "both sides of the split feed need monitoring"
    );
    let outlet = gate.outlet.as_ref().unwrap();
    assert_eq!(outlet.arms.len(), 4);
    assert!(!gate.readers.contains(&outlet.reader));
    assert!(
        layout
            .metered_inputs
            .iter()
            .any(|m| m.item == "nutrients" && m.outlet.is_none())
    );
}

#[test]
fn bus_renewable_lines_share_only_the_solved_boundary() {
    for (scale, copies) in [(0.5, 1), (0.9, 1), (0.925, 1), (1.5, 2), (1.85, 2)] {
        let bp = generate_with("s07_", scale, |_| {}, true);
        let plan = &bp.plan;
        let layout = &bp.layout_report;
        assert_eq!(plan.bus_opt.lines.len().max(1), copies);
        if (scale / copies as f64 - 0.925).abs() < 1e-7 {
            let flows = plan
                .bus_opt
                .segment_flows
                .iter()
                .filter(|f| f.resource == "nutrients");
            assert_eq!(flows.filter(|f| f.east_lanes >= 2).count(), copies);
        }
        assert!(layout.unmetered_inputs.is_empty() && layout.unsorted_exports.is_empty());
        let eggs: Vec<_> = layout
            .metered_inputs
            .iter()
            .filter(|m| m.item == "pentapod-egg")
            .collect();
        assert_eq!(eggs.len(), copies);
        assert!(eggs.iter().all(|m| m.limit >= 16 && m.output_arm.is_none()));
        let mut circuits = std::collections::BTreeSet::new();
        for m in eggs {
            let outlet = m.outlet.as_ref().unwrap();
            assert!(!outlet.arms.is_empty());
            assert!(circuits.insert(m.gate) && circuits.insert(outlet.reader));
            assert!(m.readers.iter().all(|id| circuits.insert(*id)));
            assert!(outlet.arms.iter().all(|(id, _)| circuits.insert(*id)));
        }
        for seed in plan.cold_start_loops.iter().flat_map(|c| &c.seeds) {
            let installed = plan
                .branches
                .iter()
                .filter(|b| {
                    b.recipe == seed.recipe
                        && b.recipe_quality == seed.recipe_quality
                        && b.machine == seed.machine
                        && b.machine_quality == seed.machine_quality
                })
                .map(|b| b.machine_count)
                .sum::<usize>();
            assert_eq!(seed.machines, installed);
        }
        for (item, demand) in &plan.terrain_demand_items {
            let returns: Vec<_> = layout
                .bus_item_lanes
                .iter()
                .filter(|l| &l.item == item)
                .collect();
            assert_eq!(returns.len(), copies);
            assert!((returns.iter().map(|l| l.rate_per_sec).sum::<f64>() - demand).abs() < 1e-8);
        }
        let egg_rate = plan
            .branches
            .iter()
            .filter(|b| b.recipe == "pentapod-egg")
            .flat_map(|b| &b.item_inputs)
            .filter(|(k, _)| k == "nutrients")
            .map(|(_, rate)| *rate)
            .sum::<f64>();
        assert!((egg_rate - (85. / 6.) * scale).abs() < 1e-7);
        for (i, line) in plan.bus_opt.lines.iter().enumerate() {
            let ports = layout.production_ports(plan, i).unwrap();
            for (item, amount) in &line.terrain_demand_items {
                assert!(
                    ports
                        .iter()
                        .any(|p| p.output && p.resource == item && (p.rate - amount).abs() < 1e-7)
                );
            }
            for (local, global) in [
                (&line.targets, &plan.target_outputs),
                (&line.terrain_demand_items, &plan.terrain_demand_items),
                (&line.external_items, &plan.external_items),
                (&line.external_fluids, &plan.external_fluids),
            ] {
                assert_eq!(local.len(), global.len());
                for (k, rate) in global {
                    assert!(
                        local
                            .iter()
                            .any(|(x, r)| x == k && (r * copies as f64 - rate).abs() < 1e-8)
                    );
                }
            }
            let returning = plan.branches[line.branches.clone()]
                .iter()
                .find(|b| b.recipe == "pentapod-egg")
                .unwrap();
            assert!(returning.item_inputs.iter().all(|(_, r)| *r <= 15.));
        }
    }
}

#[test]
fn fast_intermediate_unloading_is_parallel_even_at_half_factory_rate() {
    use metatorio_blueprint::schema::Direction;
    let bp = generate_with("s04_", 0.5, |_| {}, true);
    let cables: Vec<_> = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| e.recipe.as_deref() == Some("copper-cable"))
        .collect();
    assert!(!cables.is_empty());
    for machine in cables {
        let arms = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| {
                e.name.ends_with("inserter")
                    && e.position.x == machine.position.x + 2.5
                    && (e.position.y - machine.position.y).abs() < 2.
                    && e.direction == Some(Direction::West.as_u8())
            })
            .count();
        assert!(arms >= 2);
    }
}

#[test]
fn bus_co_product_intake_precedes_cracking() {
    use metatorio_blueprint::schema::Direction;
    let bp = generate_with("s19_", 1.5, |_| {}, true);
    let branch = bp
        .layout_report
        .branch_layouts
        .iter()
        .find(|a| a.recipe == "lubricant")
        .unwrap();
    assert!(bp.blueprint.entities.iter().any(|e| {
        e.name == "pump"
            && (branch.x_start..=branch.x_end).contains(&(e.position.x.floor() as i32))
            && e.direction
                == Some(
                    if branch.rotated {
                        Direction::North
                    } else {
                        Direction::South
                    }
                    .as_u8(),
                )
    }));
}

#[test]
fn shared_raw_materials_do_not_prime_the_entire_first_output_belt() {
    // This topology meters the output arms, unlike the dense bank counters.
    let bp = generate_with("s22_", 1., |_| {}, true);
    let plan = &bp.plan;
    let limits: Vec<_> = bp
        .layout_report
        .metered_inputs
        .iter()
        .filter(|m| m.item == "grenade" && m.output_arm.is_some())
        .collect();
    let machines = plan
        .branches
        .iter()
        .filter(|b| b.recipe == "grenade")
        .map(|b| b.machine_count)
        .sum::<usize>();
    assert!(machines > 0);
    assert_eq!(limits.len(), machines);
    let rate = plan
        .branches
        .iter()
        .flat_map(|b| &b.item_outputs)
        .find(|(k, _)| k == "grenade")
        .unwrap()
        .1;
    assert!(
        limits
            .iter()
            .all(|m| m.limit as f64 <= 45. * rate && m.limit as f64 > rate)
    );
    for (k, total) in &plan.external_items {
        let input = plan
            .branches
            .iter()
            .flat_map(|b| &b.item_inputs)
            .filter(|(name, _)| name == k)
            .map(|(_, r)| r)
            .sum::<f64>();
        assert!((total - input).abs() < 1e-7, "{k}");
    }
    for m in &bp.layout_report.metered_inputs {
        assert!(!plan.target_outputs.iter().any(|(k, _)| k == &m.item));
    }
}

#[test]
fn rare_parts_do_not_have_to_fill_a_chain_of_priority_splitters() {
    let bp = generate_with("s13_", 1., |_| {}, true);
    let key = "fission-reactor-equipment";
    let ports: Vec<_> = bp
        .layout_report
        .bus_item_lanes
        .iter()
        .filter(|l| l.item == key)
        .collect();
    assert!(ports.len() >= 2);
    let mut total = 0.;
    for p in ports {
        assert!(p.rate_per_sec <= 0.2 * 2. / 3. + 1e-8);
        total += p.rate_per_sec;
    }
    assert!((total - 0.2).abs() < 1e-8);
}

#[test]
fn port_labels_and_map_use_boundary_flow_even_after_folding() {
    for (prefix, key, expected) in [("s19_", "battery", 2.), ("s21_", "holmium-ore", 0.)] {
        let bp = generate_with(prefix, 1., |o| o.include_port_labels = true, true);
        let layout = &bp.layout_report;
        assert!(bp.plan.bus_opt.lines.is_empty());
        assert!(layout.production_ports(&bp.plan, 1).is_none());
        let ports = layout.production_ports(&bp.plan, 0).unwrap();
        let get = |name: &str| {
            ports
                .iter()
                .filter(|p| p.output && p.resource == name)
                .map(|p| p.rate)
                .sum::<f64>()
        };
        assert!(ports.iter().any(|p| p.output && p.resource == key));
        assert!((get(key) - expected).abs() < 1e-6);
        assert!(
            layout
                .bus_item_lanes
                .iter()
                .any(|l| l.item == key && l.rate_per_sec > expected + 0.1)
        );
        let counts: Vec<_> = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == "constant-combinator")
            .filter_map(|e| {
                e.control_behavior
                    .as_ref()?
                    .pointer("/sections/sections/0/filters/0")
            })
            .filter(|filter| filter["name"] == key)
            .map(|filter| filter["count"].as_i64().unwrap())
            .collect();
        assert_eq!(counts, [(expected * 60.).round() as i64]);
        for (name, rate) in &bp.plan.overflow_items {
            let target = bp
                .plan
                .target_outputs
                .iter()
                .filter(|(k, _)| k == name)
                .map(|(_, r)| r)
                .sum::<f64>();
            assert!((get(name) - rate - target).abs() < 1e-6, "{name}");
        }
        for (name, rate) in &bp.plan.external_fluids {
            let input = ports
                .iter()
                .filter(|p| !p.output && p.fluid && p.resource == name)
                .map(|p| p.rate)
                .sum::<f64>();
            assert!((input - rate).abs() < 1e-6, "{name}");
        }
    }
}

#[test]
fn dense_capacity_cuts_cover_parallel_imports_and_large_chains() {
    for (slug, ports, ceiling) in [
        ("s12_", 14, 900),
        ("s13_", 9, 650),
        ("s10_", 6, 3500),
        ("s16_", 4, 3300),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!(
            r.dense && (x - l + 1) * (y - t + 1) <= ceiling,
            "{slug} {:?}",
            r.bounding_box
        );
        let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(check.is_minimal());
        assert_eq!(check.actual_belts, ports);
        assert_eq!(
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>(),
            r.total_machines
        );
        if slug == "s12_" || slug == "s13_" {
            assert!(
                (bp.plan
                    .branches
                    .iter()
                    .map(|b| b.exact_machines)
                    .sum::<f64>()
                    - 4.8)
                    .abs()
                    < 1e-7
            );
        }
    }
}

#[test]
fn dense_fluid_networks_cover_competing_consumers_and_long_transfers() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for slug in ["s19_", "s20_", "s24_", "s25_"] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(slug, 1., |o| options = o.clone(), false, Some(1));
        let r = &bp.layout_report;
        assert!(
            r.dense && metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal()
        );
        assert!((1..=ports.pipeline_extent()).contains(&bp.verification.max_pipe_extent));
        let mut broken = bp.blueprint.clone();
        let check = |test: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(test, &options, &bp.plan, r, store, ports)
        };
        match slug {
            "s19_" => {
                let priority = r
                    .fluid_controls
                    .iter()
                    .find(|g| g.reserve_input && g.fluid == "heavy-oil")
                    .unwrap();
                broken
                    .wires
                    .retain(|w| w[0] != priority.gate && w[2] != priority.gate);
                assert!(!check(&broken).invalid_wires.is_empty());
            }
            "s20_" => {
                let lane = r
                    .bus_fluid_lanes
                    .iter()
                    .find(|l| l.inlet_side.is_some())
                    .unwrap();
                {
                    let mut moved = r.clone();
                    let inlet = moved
                        .bus_fluid_lanes
                        .iter_mut()
                        .find(|l| l.fluid == lane.fluid)
                        .unwrap();
                    inlet.inlet_side = None;
                    assert!(
                        !metatorio_blueprint::verify_generated(
                            &broken, &options, &bp.plan, &moved, store, ports
                        )
                        .passed
                    );
                }
            }
            "s24_" => {
                let inlet = r
                    .bus_item_lanes
                    .iter()
                    .find(|l| l.item == "biter-egg")
                    .unwrap();
                assert_eq!(inlet.direction, Direction::South.as_u8());
                let meter = r
                    .metered_inputs
                    .iter()
                    .find(|g| g.item == "biter-egg" && !g.terminal)
                    .unwrap();
                assert!(meter.limit > 1 && !meter.readers.is_empty());
                let tail = r
                    .metered_inputs
                    .iter()
                    .find(|g| g.item == "biter-egg" && g.terminal)
                    .unwrap();
                assert_eq!((tail.limit, tail.readers.len()), (1, 1));
                let mut wrong = bp.blueprint.clone();
                let sensor = wrong
                    .entities
                    .iter_mut()
                    .find(|e| e.entity_number == tail.readers[0])
                    .unwrap();
                let mode =
                    &mut sensor.control_behavior.as_mut().unwrap()["circuit_contents_read_mode"];
                assert_eq!(*mode, 1);
                *mode = serde_json::json!(2);
                assert!(
                    !check(&wrong).passed,
                    "an entire-line reader would lock its own upstream gate"
                );
                let (x, y, l, t) = r.bounding_box;
                assert!((l - x + 1) * (t - y + 1) < 70000);
                broken
                    .wires
                    .retain(|w| w[0] != meter.gate && w[2] != meter.gate);
                assert!(!check(&broken).passed);
            }
            _ => {
                let pump = broken
                    .entities
                    .iter_mut()
                    .find(|e| e.name == "pump")
                    .unwrap();
                pump.direction = Some((pump.direction.unwrap_or(0) + 8) % 16);
                assert!(
                    !check(&broken).passed,
                    "inverted pressure should invalidate the link"
                );
                let mut cut = bp.blueprint.clone();
                let (x, y, l, t) = r.bounding_box;
                assert!((l - x + 1) * (t - y + 1) < 80000);
                assert!(
                    r.bank_quotas
                        .iter()
                        .any(|q| q.splitter.is_none() && q.counter.gates.contains_key("sulfur"))
                );
                let quota = r
                    .bank_quotas
                    .iter()
                    .find(|q| q.splitter.is_some() && q.counter.gates.contains_key("engine-unit"))
                    .unwrap();
                let meter = &quota.counter;
                let mut fork = bp.blueprint.clone();
                let contact = fork
                    .entities
                    .iter_mut()
                    .find(|e| Some(e.entity_number) == quota.splitter)
                    .unwrap();
                contact.output_priority = None;
                assert!(!check(&fork).passed);
                cut.wires
                    .retain(|w| w[0] != meter.balance && w[2] != meter.balance);
                assert!(!check(&cut).invalid_wires.is_empty());
            }
        }
    }
}

#[test]
fn dense_beacons_keep_the_full_receiver_loadout() {
    let (store, ports) = data();
    for (slug, ceiling) in [("s04_", 1500), ("s18_", 1550)] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!(r.dense && (x - l + 1) * (y - t + 1) <= ceiling, "{slug}");
        let towers = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == "beacon")
            .count();
        assert!(towers > 0 && towers == r.total_beacons);
        assert_eq!(
            r.total_machines,
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>()
        );
        assert_eq!(
            towers,
            r.branch_layouts
                .iter()
                .map(|b| b.beacon_count)
                .sum::<usize>()
        );
        let mut broken = bp.blueprint.clone();
        let tower = broken
            .entities
            .iter_mut()
            .find(|e| e.name == "beacon")
            .unwrap();
        tower.items.clear();
        let check =
            metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, ports);
        assert!(!check.passed);
        assert!(
            check
                .beacon_count_mismatches
                .iter()
                .any(|m| m.contains("loadout"))
        );
    }
}

#[test]
fn terminating_belts_can_feed_large_batches_without_rounding_each_pair_up() {
    use metatorio_blueprint::bus_opt::Allocation;
    for (slug, machines, max_area) in [("s12_", 8, 4000), ("s13_", 5, 2200)] {
        // Exercise the original terminating bulk pickup explicitly.
        let bp = generate_with(slug, 1., |_| {}, true);
        let layout = &bp.layout_report;
        let plan = &bp.plan;
        assert_eq!(plan.bus_opt.allocation, Allocation::Individual);
        assert_eq!(layout.total_machines, machines);
        assert_eq!(plan.branches.len(), machines);
        assert!(layout.mixed_belt_inputs.is_empty());
        let (x0, y0, x1, y1) = layout.bounding_box;
        assert!((x1 - x0 + 1) * (y1 - y0 + 1) <= max_area);
        let work: f64 = plan.branches.iter().map(|b| b.exact_machines).sum();
        assert!((work - 4.8).abs() < 1e-7);
        let ports = layout.production_ports(plan, 0).unwrap();
        for (key, rate) in &plan.external_items {
            let input: f64 = ports
                .iter()
                .filter(|p| !p.output && p.resource == key)
                .map(|p| p.rate)
                .sum();
            let consumed: f64 = plan
                .branches
                .iter()
                .flat_map(|b| &b.item_inputs)
                .filter(|(k, _)| k == key)
                .map(|(_, r)| r)
                .sum();
            assert!(
                (input - rate).abs() < 1e-7 && (consumed - rate).abs() < 1e-7,
                "{key}"
            );
        }
        for (i, b) in plan.branches.iter().enumerate() {
            assert_eq!(b.index, i);
            assert_eq!(b.machine_count, 1);
        }
        let north = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == "bulk-inserter" && e.direction.unwrap_or(0) == 0)
            .count();
        assert_eq!(north, 3 * machines);
    }
}

#[test]
fn heavily_loaded_fluid_machines_have_enough_independent_pickups() {
    // In a shared column the near pickup needed two slots, and four
    // long arms occupied the other edge positions. It capped output
    // at 0.9/s even though two foundries can produce 1.2/s.
    for (scale, machines) in [(1., 1), (2., 2), (3., 3)] {
        // Preserve the shared-column regression on the bus backend.
        let bp = generate_with("s14_", scale, |_| {}, true);
        assert_eq!(bp.layout_report.total_machines, machines);
        assert_eq!(bp.plan.branches.len(), machines);
        assert!(bp.layout_report.mixed_belt_inputs.is_empty());
        let pickups = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == "bulk-inserter")
            .count();
        assert!(pickups >= 6 * machines, "only {pickups} fast pickups");
        let (x0, y0, x1, y1) = bp.layout_report.bounding_box;
        assert!(i64::from(x1 - x0 + 1) * i64::from(y1 - y0 + 1) < 500 * machines as i64);
    }
}

#[test]
fn bus_slow_final_ingredients_share_at_most_one_optional_split() {
    // Rails already require two columns at 2.25x. Splitting each half
    // again left the last assemblers without modules for 19 minutes.
    // At 2x the frames can still be divided once, saving floor space.
    for (slug, scale, recipe, machines) in [
        ("s10_", 2.25, "production-science-pack", 19),
        ("s19_", 2., "flying-robot-frame", 32),
    ] {
        let bp = generate_with(slug, scale, |_| {}, true);
        let counts: Vec<_> = bp
            .plan
            .branches
            .iter()
            .filter(|b| b.recipe == recipe)
            .map(|b| b.machine_count)
            .collect();
        assert_eq!(counts.len(), 2, "{slug} {counts:?}");
        assert_eq!(counts.iter().sum::<usize>(), machines);
        assert!(counts[0].abs_diff(counts[1]) <= 1);
    }
}

#[test]
fn dense_parallel_frame_banks_share_supply_at_twice_the_default_rate() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s19_", 2., |o| options = o.clone());
    let r = &bp.layout_report;
    let (x, y, right, bottom) = r.bounding_box;
    assert!(r.dense && (right - x + 1) * (bottom - y + 1) < 20880);
    let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(check.is_minimal() && check.actual_belts == 5);
    let banks: Vec<_> = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "flying-robot-frame")
        .map(|b| b.machine_count)
        .collect();
    assert_eq!(banks.iter().sum::<usize>(), 32);
    assert!(banks.len() <= 3);
    assert!(banks.iter().max().unwrap() - banks.iter().min().unwrap() <= 1);
}

#[test]
fn bus_folding_must_not_join_overlong_pipeline_extents() {
    // The smallest original fold reached 336 tiles through the tall
    // refinery column. A valid alternative lets height splitting run.
    // At 2.5x even the unfurled baseline exceeded the limit (346).
    let limit = data().1.pipeline_extent();
    for scale in [2., 2.5, 3., 4.] {
        let bp = generate_with("s05_", scale, |_| {}, true);
        assert!(bp.verification.max_pipe_extent > 0 && bp.verification.max_pipe_extent <= limit);
        assert!(bp.layout_report.height_splits > 0);
        assert!(
            bp.layout_report
                .compaction
                .as_ref()
                .is_some_and(|c| c.topology.max_pipe_extent <= limit)
        );

        // Each local delivery must balance independently. In particular
        // the two liquid conversion recipes may not compete for a single
        // outgoing belt even when their combined rate fits on the bus.
        let mut routes = std::collections::BTreeSet::new();
        let mut delivered = 0.;
        for lane in bp
            .plan
            .bus_opt
            .item_tracks
            .iter()
            .filter(|t| t.resource == "solid-fuel")
        {
            let rows = &bp.plan.branches[lane.start_cut..lane.end_cut];
            let rate = |items: &[(String, f64)]| {
                items
                    .iter()
                    .filter(|(k, _)| k == "solid-fuel")
                    .map(|(_, r)| r)
                    .sum::<f64>()
            };
            let made = rows.iter().map(|b| rate(&b.item_outputs)).sum::<f64>();
            let used = rows.iter().map(|b| rate(&b.item_inputs)).sum::<f64>();
            assert!((made - used).abs() < 1e-7 && (made - lane.rate_per_sec).abs() < 1e-7);
            let processes = rows
                .iter()
                .filter(|b| rate(&b.item_outputs) > 0.)
                .map(|b| b.recipe.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(processes.len(), 1, "mixed fuel supply on {lane:?}");
            routes.extend(processes);
            delivered += used;
        }
        assert_eq!(routes.len(), 2);
        let total = bp
            .plan
            .branches
            .iter()
            .flat_map(|b| &b.item_inputs)
            .filter(|(k, _)| k == "solid-fuel")
            .map(|(_, r)| r)
            .sum::<f64>();
        assert!((delivered - total).abs() < 1e-7);
        assert_eq!(
            metatorio_blueprint::band_pressure(&bp.plan).split_transfers,
            0
        );
    }
}

#[test]
fn dense_export_uses_both_sides_and_powers_flush_rows() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("d02_", 1., |o| options = o.clone());
    let r = &bp.layout_report;
    assert!(r.dense);
    assert_eq!((r.total_machines, r.additional_machines), (6, 0));
    let (x, y, right, bottom) = r.bounding_box;
    assert!((right - x + 1) * (bottom - y + 1) <= 99);
    let ports = r.production_ports(&bp.plan, 0).unwrap();
    assert_eq!(ports.len(), 2);
    let exit = ports.iter().find(|p| p.output).unwrap();
    assert_eq!(exit.resource, "copper-cable");
    assert!((exit.rate - 30.).abs() < 1e-8);
    assert!(exit.rate > options.effective_belt_spec().items_per_sec / 2.);
    for row in &r.branch_layouts {
        assert_eq!(row.x_end - row.x_start + 1, 3 * row.machine_count as i32);
    }
    let (store, meta) = data();
    let mut broken = bp.blueprint.clone();
    broken.entities.retain(|e| e.name != options.long_inserter_name);
    let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
    assert!(!v.passed && !v.item_transport_errors.is_empty());
    for o in [false, true] {
        let forced = generate_configured("d02_", 1., |options| {
            options.keep_bus_straight = o;
            options.single_bus = !o;
        });
        assert!(!forced.layout_report.dense);
    }
}

#[test]
fn dense_stacked_factory_contains_all_distribution_and_collection() {
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s17_", 1., |o| options = o.clone());
    let r = &bp.layout_report;
    let spec = options.effective_belt_spec();
    assert!(r.dense);
    assert_eq!(spec.items_per_sec, 240.);
    let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(budget.is_minimal(), "{budget:?}");
    assert_eq!((budget.input_ports, budget.output_ports), (2, 2));
    assert_eq!(r.total_machines, 230);
    let (x0, y0, x1, y1) = r.bounding_box;
    assert!((x1 - x0 + 1) * (y1 - y0 + 1) <= 4400);
    let ports = r.production_ports(&bp.plan, 0).unwrap();
    for port in ports {
        assert_eq!(port.x, if port.output { x1 } else { x0 });
        assert!(port.rate > 0. && port.rate <= spec.items_per_sec);
    }
    for e in &bp.blueprint.entities {
        assert!(e.position.x >= x0 as f64 && e.position.x < (x1+1) as f64);
        assert!(e.position.y >= y0 as f64 && e.position.y < (y1+1) as f64);
    }
    // Leave the declared ports and production rows intact. The verifier
    // must still detect a cut to either side of the production rectangle.
    let middle = f64::from(x0 + x1 + 1) / 2.;
    for inlet in [true, false] {
        let mut broken = bp.blueprint.clone();
        let i = broken.entities.iter().position(|e|
            e.name == spec.splitter_name && (e.position.x < middle) == inlet
        ).unwrap();
        broken.entities.remove(i);
        let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
        assert!(!v.passed && !v.item_transport_errors.is_empty());
    }
}

#[test]
fn interleaved_strips_preserve_disjoint_recipe_regions_at_an_odd_lane_split() {
    let (store, meta) = data();
    for (key, machines, belts, area) in [("d06_", 15, 4, 450), ("d13_", 8, 2, 154)] {
        let mut opts = LayoutOptions::default();
        let bp = generate_using(key, 1., |o| opts = o.clone(), false, Some(0));
        let r = &bp.layout_report;
        let (x, y, right, bottom) = r.bounding_box;
        assert!((right - x + 1) * (bottom - y + 1) <= area);
        assert_eq!(r.total_machines, machines);
        let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &opts);
        assert!(budget.is_minimal() && budget.actual_belts == belts);
        for (i, a) in r.branch_layouts.iter().enumerate() {
            for b in &r.branch_layouts[..i] {
                if a.machine_rows == b.machine_rows {
                    assert!(a.x_end < b.x_start || b.x_end < a.x_start);
                }
            }
        }
        let mut broken = bp.blueprint.clone();
        let hand = broken
            .entities
            .iter()
            .position(|e| e.name == opts.inserter_name && matches!(e.direction, Some(4 | 12)))
            .unwrap();
        broken.entities.remove(hand);
        let bad = metatorio_blueprint::verify_generated(&broken, &opts, &bp.plan, r, store, meta);
        assert!(!bad.passed && !bad.item_transport_errors.is_empty());
    }
}

#[test]
fn dense_direct_cable_survives_labels_and_rejects_missing_handoffs() {
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s15_", 1., |o| {
        o.include_port_labels = true;
        options = o.clone();
    });
    let r = &bp.layout_report;
    assert!(r.dense);
    assert_eq!(r.total_machines, 35);
    let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(budget.is_minimal(), "{budget:?}");
    assert_eq!((budget.input_ports, budget.output_ports), (7, 3));
    assert!(!r.bus_item_lanes.iter().any(|l| l.item == "copper-cable"));
    let connections = r.production_ports(&bp.plan, 0).unwrap();
    assert_eq!(connections.len(), bp.blueprint.entities.iter()
        .filter(|e| e.name == "constant-combinator").count());
    for (key, rate) in [("iron-plate", 35.), ("copper-plate", 52.5), ("electronic-circuit", 35.)] {
        let sum: f64 = connections.iter().filter(|p| p.resource == key).map(|p| p.rate).sum();
        assert!((sum - rate).abs() < 1e-8);
    }
    let mut broken = bp.blueprint.clone();
    let arms: Vec<_> = broken.entities.iter().filter(|e| {
        let y = e.position.y.floor() as i32;
        e.name == options.inserter_name
            && r.branch_layouts.iter().any(|b| b.machine_rows.unwrap().1 == y - 1)
            && r.branch_layouts.iter().any(|b| b.machine_rows.unwrap().0 == y + 1)
    }).map(|e| e.entity_number).collect();
    assert!(arms.len() >= 28);
    broken.entities.retain(|e| e.entity_number != arms[0]);
    let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
    assert!(!v.passed && v.item_transport_errors.iter().any(|e| e.contains("dense:")));
}

#[test]
fn dense_offsets_keep_direct_transfers_together_and_tunnel_below_machines() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s15_", 1., |o| options = o.clone());
    let r = &bp.layout_report;
    let (x, y, right, bottom) = r.bounding_box;
    assert!(r.dense && (right - x + 1) * (bottom - y + 1) <= 900);
    let cables: Vec<_> = r.branch_layouts.iter().filter(|b| b.recipe == "copper-cable").collect();
    assert!(cables.iter().any(|b| b.x_start != cables[0].x_start));
    let spec = options.effective_belt_spec();
    // The two mouths of a vertical tunnel bracket an occupied machine span.
    let mouths: Vec<_> = bp.blueprint.entities.iter().filter(|e| e.name == spec.underground_name)
        .map(|e| (e.position.x.floor() as i32, e.position.y.floor() as i32)).collect();
    assert!(cables.iter().any(|b| {
        let (top, bottom) = b.machine_rows.unwrap();
        (b.x_start..=b.x_end).any(|x|
            mouths.contains(&(x, top - 1)) && mouths.contains(&(x, bottom + 1)))
    }));
    assert_eq!(bp.blueprint_string, generate_case("s15_").blueprint_string);
}

#[test]
fn dense_serial_routes_keep_intermediates_internal_and_share_only_disjoint_tracks() {
    let (store, meta) = data();
    for (slug, machines, ports, max_area) in [("d14_", 11, 3, 264), ("d19_", 4, 4, 108)] {
        let mut options = LayoutOptions::default();
        // Exercise the serial packer even if a free placement is smaller.
        let bp = generate_using(slug, 1., |o| options = o.clone(), false, Some(0));
        let r = &bp.layout_report;
        let (x, y, right, bottom) = r.bounding_box;
        assert!(
            r.dense && (right - x + 1) * (bottom - y + 1) <= max_area,
            "{slug}"
        );
        assert_eq!(r.total_machines, machines, "{slug}");
        let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(budget.is_minimal() && budget.actual_belts == ports, "{slug} {budget:?}");
        assert!(!budget.items.iter().any(|b| b.item == "iron-gear-wheel"));
        for pair in r.branch_layouts.windows(2) {
            assert_eq!(pair[0].machine_rows, pair[1].machine_rows);
            assert_eq!(pair[0].x_end + 1, pair[1].x_start);
        }
        if slug == "d14_" {
            let lanes = r.production_ports(&bp.plan, 0).unwrap();
            assert!(lanes.iter().any(|p| p.output && lanes.iter().any(|q| !q.output && p.y == q.y)));
            let mut broken = bp.blueprint.clone();
            let belt = options.effective_belt_spec().belt_name;
            // Cut only the local gear belt, leaving every external tile intact.
            let local_y = broken.entities.iter().filter(|e| e.name == belt)
                .map(|e| e.position.y.floor() as i32)
                .find(|&v| !lanes.iter().any(|p| p.y == v)).unwrap();
            let before = broken.entities.len();
            broken.entities.retain(|e| e.name != belt || e.position.y.floor() as i32 != local_y);
            assert!(broken.entities.len() < before);
            assert!(!metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta).passed);
        }
    }
}

#[test]
fn dense_rounded_furnaces_do_not_take_the_last_assembler_share() {
    let bp = generate_case("d11_");
    let r = &bp.layout_report;
    let rows = &r.branch_layouts;
    assert!(r.dense && rows.len() == 3);
    let furnace = rows.iter().find(|b| b.recipe == "steel-plate").unwrap();
    assert!(furnace.exact_machines < furnace.machine_count as f64);
    for b in rows.iter().filter(|b| b.recipe != "steel-plate") {
        assert_eq!(b.machine_rows, furnace.machine_rows);
        assert!(b.x_end < furnace.x_start);
    }
}

#[test]
fn dense_full_side_uses_a_spare_drop_site_at_the_end_of_the_row() {
    use metatorio_blueprint::schema::Direction;
    let bp = generate_case("d16_");
    let r = &bp.layout_report;
    let (left, top, right, bottom) = r.bounding_box;
    assert!(r.dense && (right - left + 1) * (bottom - top + 1) <= 198);
    let mut drops = 0;
    let output = r.production_ports(&bp.plan, 0).unwrap().into_iter().find(|p| p.output).unwrap();
    assert!((output.rate - 60.).abs() < 1e-8);
    for e in &bp.blueprint.entities {
        if e.name.ends_with("inserter") && e.position.x >= (right - 2) as f64 {
            let dy = if e.name == "long-handed-inserter" { 2 } else { 1 };
            let y = e.position.y.floor() as i32;
            if e.direction == Some(Direction::North.as_u8()) && y + dy == output.y
                || e.direction == Some(Direction::South.as_u8()) && y - dy == output.y
            {
                drops += 1;
            }
        }
    }
    assert!(drops >= 4);
}

#[test]
fn dense_results_are_repeatable_and_respect_area_ordering() {
    for slug in ["d01_", "d03_", "d04_", "d05_"] {
        let bp = generate_case(slug);
        assert!(bp.layout_report.dense, "{slug}");
        let area = |bp: &metatorio_blueprint::GeneratedBlueprint| {
            let (x,y,r,b) = bp.layout_report.bounding_box;
            (r-x+1)*(b-y+1)
        };
        assert!(area(&bp) < area(&generate_with(slug, 1., |_| {}, true)));
        assert_eq!(bp.blueprint_string, generate_case(slug).blueprint_string);
    }
}

#[test]
fn full_belts_allow_local_transfers_and_repeated_lines_without_extra_machines() {
    for (single, straight, lines, max_area) in [
        (false, false, 2, 5500),
        (true, false, 1, 6500),
        (false, true, 1, 6500),
    ] {
        let bp = generate_with("s15_", 1., |o| {
            o.single_bus = single;
            o.keep_bus_straight = straight;
        }, true);
        let r = &bp.layout_report;
        assert_eq!(bp.plan.bus_opt.lines.len().max(1), lines);
        assert_eq!((r.total_machines, r.additional_machines), (42, 0));
        let (x0, y0, x1, y1) = r.bounding_box;
        assert!((x1 - x0 + 1) * (y1 - y0 + 1) <= max_area);
        assert_eq!(
            metatorio_blueprint::band_pressure(&bp.plan).split_transfers,
            0
        );
        for index in 0..lines {
            let ports = r.production_ports(&bp.plan, index).unwrap();
            let rate = ports
                .iter()
                .filter(|p| p.output && p.resource == "electronic-circuit")
                .map(|p| p.rate)
                .sum::<f64>();
            assert!((rate - 35. / lines as f64).abs() < 1e-7);
        }
    }
    assert!(generate_case("s01_").plan.bus_opt.lines.is_empty());
}

#[test]
fn large_regular_factories_reuse_the_template_beyond_the_subset_search_limit() {
    let bp = generate_with("s15_", 10., |_| {}, true);
    let layout = &bp.layout_report;
    let (left, top, right, bottom) = layout.bounding_box;
    let width = right - left + 1;
    let height = bottom - top + 1;
    assert_eq!(
        (layout.total_machines, layout.additional_machines),
        (420, 0)
    );
    assert!(layout.line_bounds.len() > 8);
    assert!(width.max(height) < 520 && width * height < 56_000);
    assert_eq!(
        metatorio_blueprint::band_pressure(&bp.plan).split_transfers,
        0
    );
    let mut ports = 0;
    let mut circuits = 0.;
    for i in 0..layout.line_bounds.len() {
        for p in layout.production_ports(&bp.plan, i).unwrap() {
            ports += 1;
            if p.output {
                assert_eq!(p.resource, "electronic-circuit");
                circuits += p.rate;
            }
        }
    }
    // At most one additional connection per three unavoidable ports.
    // 35 copper belts + 24 iron belts + 47 single-lane exports.
    assert!(ports * 3 <= (35 + 24 + 47) * 4);
    assert!((circuits - 350.).abs() < 1e-7);
}

#[test]
fn repeated_lines_balance_each_physical_port_including_partial_exports() {
    for (slug, count) in [("s19_", 2), ("s10_", 3)] {
        let bp = generate_with(slug, 4., |_| {}, true);
        let plan = &bp.plan;
        let r = &bp.layout_report;
        assert_eq!(plan.bus_opt.lines.len(), count, "{slug}");
        let inlets = prefill::inlets(&bp).unwrap();
        let mut expected = Vec::new();
        for i in 0..count {
            expected.extend(
                r.production_ports(plan, i)
                    .unwrap()
                    .into_iter()
                    .filter(|port| !port.fluid && !port.output)
                    .map(|port| (port.x, port.y, port.resource)),
            );
        }
        assert!(expected.len() >= count);
        assert_eq!(
            inlets
                .iter()
                .map(|p| (p.x, p.y, p.item.as_str()))
                .collect::<Vec<_>>(),
            expected
        );
        assert!(r.additional_machines * 9 <= r.total_machines);
        for (index, line) in plan.bus_opt.lines.iter().enumerate() {
            let ports = r.production_ports(plan, index).unwrap();
            for (totals, output, fluid) in [
                (&plan.external_items, false, false),
                (&plan.external_fluids, false, true),
                (&plan.target_outputs, true, false),
            ] {
                for (item, rate) in totals {
                    let delivered = ports
                        .iter()
                        .filter(|p| p.resource == item && p.output == output && p.fluid == fluid)
                        .map(|p| p.rate)
                        .sum::<f64>();
                    assert!(
                        (delivered * count as f64 - rate).abs() < 1e-7,
                        "{slug} {index} {item}"
                    );
                }
            }
            if slug == "s19_" {
                let controls: Vec<_> = r
                    .fluid_controls
                    .iter()
                    .filter(|c| line.branches.contains(&c.branch))
                    .collect();
                assert!(!controls.is_empty());
                assert!(
                    controls
                        .iter()
                        .all(|c| c.reserve_input && c.fluid == "heavy-oil")
                );
                // The internal row carries 8/s. Four go into frames,
                // leaving only 4/s for this particular outlet.
                let produced = plan.branches[line.branches.clone()]
                    .iter()
                    .flat_map(|b| &b.item_outputs)
                    .filter(|(key, _)| key == "battery")
                    .map(|(_, v)| v)
                    .sum::<f64>();
                assert!((produced - 8.).abs() < 1e-7);
                assert!(
                    ports
                        .iter()
                        .any(|p| p.output && p.resource == "battery" && (p.rate - 4.).abs() < 1e-7)
                );
            }
        }
    }
}

#[test]
fn blue_science_keeps_both_fluid_feeds_with_substations() {
    // An early substation between the gas and water rows used to
    // displace two water pipes at each booster. Every sulfur plant
    // was unreachable, even after the compactor moved the substation.
    let bp = generate_configured("s23_", 6., |o| o.single_bus = true);
    assert!(bp.blueprint.entities.iter().any(|e| e.name == "substation"));
    assert!(bp.plan.branches.iter().any(|b| b.recipe == "sulfur"));
    assert!(
        bp.verification.max_pipe_extent > 0
            && bp.verification.max_pipe_extent <= data().1.pipeline_extent()
    );
}

#[test]
fn export_uses_the_reduced_grid_and_checks_the_last_connection() {
    use metatorio_blueprint::schema::WIRE_CONNECTOR_POLE_COPPER as COPPER;
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s01_", 1., |opt| options = opt.clone());
    let mut decoded = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert_eq!(decoded, bp.blueprint);
    let poles = decoded
        .entities
        .iter()
        .filter(|e| e.name == options.pole_name)
        .count();
    // This small line used to need 24 poles for five machines.
    assert!((2..=10).contains(&poles), "{poles}");
    let r = &bp.layout_report;
    assert_eq!(poles, r.total_poles);
    assert_eq!(r.total_entities, decoded.entities.len());
    assert_eq!(r.total_wires, decoded.wires.len());
    assert_eq!(
        decoded
            .wires
            .iter()
            .filter(|w| w[1] == COPPER && w[3] == COPPER)
            .count(),
        poles - 1
    );
    let i = decoded
        .wires
        .iter()
        .position(|w| w[1] == COPPER && w[3] == COPPER)
        .unwrap();
    decoded.wires.remove(i);
    let (store, ports) = data();
    let result =
        metatorio_blueprint::verify_generated(&decoded, &options, &bp.plan, r, store, ports);
    assert!(!result.passed);
    assert_eq!(result.power_grid_components, 2);
}

#[test]
fn substations_fit_inside_the_blue_science_equipment_bounds() {
    let mut options = LayoutOptions::default();
    let bp = generate_with("s23_", 1., |opt| options = opt.clone(), true);
    assert_eq!(options.pole_name, "substation");
    let (x, y, right, bottom) = bp.layout_report.bounding_box;
    // The assembly rows and pipe spurs fit in 29 rows. An overhanging
    // substation used to make an extra row across the whole panel.
    assert!(
        right - x < 159 && bottom - y < 29,
        "{:?}",
        bp.layout_report.bounding_box
    );
    assert_eq!(bp.verification.power_grid_components, 1);
    assert!(bp.verification.unpowered_entities.is_empty());
    let decoded = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert_eq!(decoded, bp.blueprint);
}

#[test]
fn dense_equipment_includes_the_substations_and_output_control() {
    for slug in ["s22_", "s23_"] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(slug, 1., |opt| options = opt.clone(), false, Some(440));
        let r = &bp.layout_report;
        let (left, top, right, bottom) = r.bounding_box;
        assert!(
            r.dense && (right - left + 1) * (bottom - top + 1) <= 159 * 29,
            "{slug} {:?}",
            r.bounding_box
        );
        assert_eq!(bp.verification.power_grid_components, 1);
        assert!(bp.verification.unpowered_entities.is_empty());
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert_eq!(
            bp.blueprint,
            metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap()
        );
    }
}

#[test]
fn sandbox_loaders_and_filters_are_part_of_the_verified_path() {
    let (store, ports) = data();
    let mut opts = LayoutOptions::default();
    let bp = generate_configured("s01_", 1., |o| {
        o.include_sandbox_io = true;
        opts = o.clone();
    });
    assert_eq!(
        bp.layout_report.total_poles,
        bp.blueprint
            .entities
            .iter()
            .filter(|e| e.name == opts.pole_name)
            .count()
    );
    let mut detached = bp.blueprint.clone();
    let source = detached
        .entities
        .iter_mut()
        .find(|e| e.name == "electric-energy-interface")
        .unwrap();
    source.position.x -= 1000.;
    let check = metatorio_blueprint::verify_generated(
        &detached,
        &opts,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(
        !check.passed
            && check
                .unpowered_entities
                .iter()
                .any(|s| s.contains("electric-energy-interface"))
    );
    let rejected = |bad: &metatorio_blueprint::schema::Blueprint| {
        let result = metatorio_blueprint::verify_generated(
            bad,
            &opts,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!result.passed && !result.item_transport_errors.is_empty());
    };
    for mode in ["input", "output"] {
        let mut bad = bp.blueprint.clone();
        let e = bad
            .entities
            .iter_mut()
            .find(|e| e.io_type.as_deref() == Some(mode) && e.name.ends_with("loader"))
            .unwrap();
        e.direction = Some((e.direction.unwrap_or(0) + 8) % 16);
        rejected(&bad);
    }
    let mut bad = bp.blueprint.clone();
    let filter = bad
        .entities
        .iter_mut()
        .filter_map(|e| e.infinity_settings.as_mut())
        .find(|s| s.get("filters").is_some())
        .unwrap();
    filter["filters"][0]["quality"] = serde_json::json!("rare");
    rejected(&bad);
}

#[test]
fn stacked_inlet_clears_the_fold_and_is_verified_after_attachment() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let mut bp = generate_with(
        "s06b_",
        2.,
        |o| {
            o.include_sandbox_io = true;
            o.include_port_labels = true;
            options = o.clone();
        },
        true,
    );
    let start = bp
        .layout_report
        .bus_item_lanes
        .iter()
        .find(|lane| lane.item == "scrap" && lane.x_start == 0)
        .unwrap()
        .path[0];
    let inlets = prefill::inlets(&bp).unwrap();
    // Several stack inserters supply each belt. Only the actual production
    // tile on each belt should be probed when the machine hold is active.
    assert_eq!(
        inlets
            .iter()
            .filter(|p| p.item == "scrap" && (p.x, p.y) == start)
            .count(),
        1
    );
    let scrap = bp
        .plan
        .external_items
        .iter_mut()
        .find(|(k, _)| k == "scrap")
        .unwrap();
    let flow = scrap.1;
    scrap.1 *= 2.;
    assert!(prefill::inlets(&bp).is_err());
    bp.plan
        .external_items
        .iter_mut()
        .find(|(k, _)| k == "scrap")
        .unwrap()
        .1 = flow;
    // Break just the feeder. A clean-only check would still see a valid input.
    let tile = (start.0 - 1, start.1);
    let before = bp.blueprint.entities.len();
    bp.blueprint
        .entities
        .retain(|e| (e.position.x.floor() as i32, e.position.y.floor() as i32) != tile);
    assert_eq!(before, bp.blueprint.entities.len() + 1);
    let broken = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!broken.passed);
    assert!(
        broken
            .item_transport_errors
            .iter()
            .any(|error| error.contains("sandbox feed for scrap")),
        "{:?}",
        broken.item_transport_errors
    );
}

#[test]
fn all_fluid_inputs_skip_the_belt_hold() {
    let bp = generate_case("s05_");
    assert!(bp.plan.external_items.is_empty());
    assert!(!bp.plan.external_fluids.is_empty());
    assert!(prefill::inlets(&bp).unwrap().is_empty());
}

// Trace only uninterrupted belts, stopping *before* the first sorter. A
// shared export downstream of a splitter does not count as a shared drop.
fn recycler_collectors(
    bp: &metatorio_blueprint::GeneratedBlueprint,
    opposed: bool,
) -> (Vec<usize>, BTreeMap<&str, u32>) {
    use metatorio_blueprint::schema::{BlueprintEntity, Direction};
    use std::collections::HashSet;

    let entities = &bp.blueprint.entities;
    let direction = |e: &BlueprintEntity| Direction::from_u8(e.direction.unwrap_or(0)).unwrap();
    let tile = |e: &BlueprintEntity| (e.position.x.floor() as i32, e.position.y.floor() as i32);
    let recycler = |x, y| {
        bp.layout_report
            .branch_layouts
            .iter()
            .find(|r| r.machine == "recycler" && r.contains_machine(x, y))
    };
    let belts: BTreeMap<_, _> = entities
        .iter()
        .filter(|e| e.name.ends_with("transport-belt"))
        .map(|e| (tile(e), direction(e).delta()))
        .collect();
    let offset = metatorio_blueprint::catalog::direct_drop_vector(&data().0, "recycler").unwrap();
    let mut feeds = BTreeMap::<_, HashSet<_>>::new();
    let mut groups = BTreeMap::<_, usize>::new();
    for e in entities.iter().filter(|e| e.name == "recycler") {
        let (x, y) = (e.position.x, e.position.y);
        let primary = recycler(x, y).unwrap().recipe == "scrap-recycling";
        let dir = direction(e);
        let (dx, dy) = metatorio_blueprint::fluid_ports::rotate_offset(offset, dir);
        let mut p = ((x + dx).floor() as i32, (y + dy).floor() as i32);
        for _ in 0..belts.len() {
            let (dx, dy) = belts[&p];
            if primary {
                feeds.entry(p).or_default().insert(dir);
            }
            let next = (p.0 + dx, p.1 + dy);
            if !belts.contains_key(&next) {
                break;
            }
            p = next;
        }
        if !primary {
            *groups.entry(p).or_default() += 1;
        }
    }
    let mut taps = BTreeMap::new();
    for arm in entities
        .iter()
        .filter(|e| e.use_filters == Some(true) && e.name.ends_with("inserter"))
    {
        let (x, y) = tile(arm);
        let (dx, dy) = direction(arm).delta();
        let Some(sources) = feeds.get(&(x + dx, y + dy)) else {
            continue;
        };
        let row = recycler(f64::from(x - dx) + 0.5, f64::from(y - dy) + 0.5).unwrap();
        let item = row.recipe.strip_suffix("-recycling").unwrap();
        assert_eq!(arm.filters.len(), 1);
        assert_eq!(arm.filters[0].name, item);
        if opposed {
            assert!(
                sources.iter().any(|d| sources.contains(&d.opposite())),
                "{item}"
            );
        }
        taps.insert(item, arm.entity_number);
    }
    let mut sizes: Vec<_> = groups.into_values().collect();
    sizes.sort_unstable();
    (sizes, taps)
}

#[test]
fn dense_mixed_tap_cannot_bypass_local_demand() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s06_", 1., |o| options = o.clone());
    let spec = options.effective_belt_spec();
    let splitters: BTreeMap<_, _> = bp
        .blueprint
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.name == spec.splitter_name && e.direction == Some(Direction::East.as_u8())
        })
        .map(|(i, e)| {
            (
                (e.position.x.floor() as i32, e.position.y.floor() as i32),
                i,
            )
        })
        .collect();
    let pickups: Vec<_> = splitters
        .iter()
        .filter_map(|(&(x, y), &i)| {
            bp.blueprint.entities[i].filter.as_ref()?;
            Some([
                i,
                *splitters.get(&(x + 1, y + 1))?,
                *splitters.get(&(x + 2, y))?,
            ])
        })
        .collect();
    // Two consumers must be able to draw the same item from the stream.
    let mut stops = BTreeMap::new();
    for &[i, _, _] in &pickups {
        let item = &bp.blueprint.entities[i].filter.as_ref().unwrap().name;
        *stops.entry(item.as_str()).or_insert(0) += 1;
    }
    assert_eq!(stops.get("battery"), Some(&2));
    assert_eq!(stops.get("stone"), Some(&2));
    let [sort, branch, merge] = pickups[0];
    for (i, priority) in [
        (sort, Some("left")),
        (branch, Some("left")),
        (branch, None),
        (merge, Some("right")),
    ] {
        let mut broken = bp.blueprint.clone();
        broken.entities[i].output_priority = priority.map(str::to_owned);
        let check = metatorio_blueprint::verify_generated(
            &broken,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(
            !check.passed
                && check
                    .item_transport_errors
                    .iter()
                    .any(|s| s.contains("mixed tap")),
            "{i} {priority:?}: {:?}",
            check.item_transport_errors
        );
    }
}

#[test]
fn dense_scrap_factories_route_the_full_chain_including_relief_and_internal_fluids() {
    for (prefix, feeds, limit) in [("s06_", 2, 7_448), ("s06b_", 1, 7_182), ("s21_", 3, 11_544)] {
        let bp = generate_case(prefix);
        let report = &bp.layout_report;
        let (l, t, r, b) = report.bounding_box;
        assert!(
            report.dense && (r - l + 1) * (b - t + 1) < limit,
            "{prefix}"
        );
        let (_, taps) = recycler_collectors(&bp, true);
        assert_eq!(
            taps.into_keys().collect::<Vec<_>>(),
            [
                "advanced-circuit",
                "iron-gear-wheel",
                "low-density-structure",
                "processing-unit"
            ],
            "{prefix}"
        );
        let ports = report.production_ports(&bp.plan, 0).unwrap();
        assert_eq!(
            ports
                .iter()
                .filter(|p| !p.output && p.resource == "scrap")
                .count(),
            feeds
        );
        assert_eq!(
            ports
                .iter()
                .filter(|p| p.fluid)
                .map(|p| p.resource)
                .collect::<Vec<_>>(),
            ["heavy-oil"]
        );
        for key in [
            "copper-plate",
            "electronic-circuit",
            "plastic-bar",
            "holmium-ore",
        ] {
            assert!(
                ports
                    .iter()
                    .any(|p| p.resource == key && p.output && p.rate == 0.),
                "{prefix} {key}"
            );
        }
        for key in ["iron-plate", "supercapacitor", "accumulator"] {
            assert!(!ports.iter().any(|p| p.resource == key), "{prefix} {key}");
        }
        assert_eq!(
            ports
                .iter()
                .filter(|p| p.output && p.resource == "iron-gear-wheel")
                .count(),
            1
        );
        assert!(bp.plan.bus_opt.segment_flows.is_empty());
        assert!(report.unmetered_inputs.is_empty());
        for item in ["holmium-plate", "superconductor", "supercapacitor"] {
            let meter = report
                .metered_inputs
                .iter()
                .find(|m| m.item == item)
                .unwrap();
            let entity = |id| {
                bp.blueprint
                    .entities
                    .iter()
                    .find(|e| e.entity_number == id)
                    .unwrap()
            };
            let arm = entity(meter.gate);
            let reader = entity(meter.readers[0]);
            let reach = if item == "holmium-plate" { 1. } else { 2. };
            assert_eq!(reader.position.x - arm.position.x, reach, "{prefix} {item}");
            assert_eq!(reader.position.y, arm.position.y);
        }
    }
}

fn dense_demand(
    matrix: &str,
    slug: &str,
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    // These regressions exercise the structured fallback, including its
    // individual feedback clocks and the shape of the sorter diamonds.
    demand_with_trials(matrix, slug, 0)
}

fn demand_with_trials(
    matrix: &str,
    slug: &str,
    trials: usize,
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    let (store, ports) = data();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../docs/blueprint-vanilla-{matrix}-matrix.json"));
    let spec = matrix::Matrix::load(&path).unwrap();
    let cases = spec.auto_plan.as_ref().unwrap().scenarios(store).unwrap();
    let options = spec
        .logistics(&LogisticsCatalog::from_store(store, ports, None))
        .unwrap();
    let cfg = cases.iter().find(|c| c.slug == slug).unwrap();
    let mut rt = Runtime::from_document(build_doc(cfg));
    rt.install_context("demo".into(), store.clone());
    let solve = solve_case(&mut rt, cfg).unwrap();
    let project = &rt.state.document.projects[0];
    let game = metatorio_runtime::solve::make_game_state(store, project);
    let bp = metatorio_blueprint::dense::build_with_budget(
        &project.factories[0],
        &solve.status,
        store,
        ports,
        &game,
        &options,
        trials,
    )
    .unwrap();
    assert!(bp.layout_report.dense && bp.verification.passed, "{slug}");
    (bp, options)
}

#[test]
fn free_floorplans_pack_dry_wet_and_larger_chains_reproducibly() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    // Absolute envelopes include every contact, counter and pole. For
    // comparison the old dry layouts used 1045, 2340 and 3312 tiles.
    for (slug, ceiling, machines) in [
        ("fp02_junctions", 260, 7),
        ("fp22_trains", 640, 13),
        ("fp23_logistics", 620, 16),
        ("fp28_drive", 470, 10),
    ] {
        let (bp, options) = demand_with_trials("floorplan", slug, TRIALS);
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!(
            (x - l + 1) * (y - t + 1) <= ceiling,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert_eq!(
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>(),
            machines
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        if slug == "fp02_junctions" {
            let (again, _) = demand_with_trials("floorplan", slug, TRIALS);
            assert_eq!(bp.blueprint_string, again.blueprint_string);
        }
    }
}

#[test]
fn one_shared_counter_requires_each_pulse_path_and_isolated_feedback() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "floorplan",
        "fp02_junctions",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let counter = report.export_quota.as_ref().unwrap();
    assert_eq!(counter.gates.len(), 2);
    assert!(counter.diversions.is_empty());
    let verify = |test: &metatorio_blueprint::Blueprint| {
        metatorio_blueprint::verify_generated(test, &options, &bp.plan, report, store, ports)
    };
    let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(verify(&original).passed);
    let a = counter.gates["splitter"];
    for id in [
        counter.balance,
        counter.multiply,
        counter.rates,
        a,
        counter.gates["underground-belt"],
    ] {
        let mut missing = original.clone();
        missing.wires.retain(|w| w[0] != id && w[2] != id);
        assert!(!verify(&missing).invalid_wires.is_empty());
        let mut stale = original.clone();
        stale
            .entities
            .iter_mut()
            .find(|e| e.entity_number == id)
            .unwrap()
            .control_behavior = None;
        assert!(!verify(&stale).invalid_wires.is_empty());
    }
    let mut crossed = original.clone();
    crossed
        .wires
        .push([counter.balance, 4, counter.multiply, 2]);
    assert!(!verify(&crossed).invalid_wires.is_empty());
    let mut altered = original.clone();
    let c = altered
        .entities
        .iter_mut()
        .find(|e| e.entity_number == counter.rates)
        .unwrap()
        .control_behavior
        .as_mut()
        .unwrap();
    c["sections"]["sections"][0]["filters"][0]["count"] = serde_json::json!(-1);
    assert!(!verify(&altered).invalid_wires.is_empty());
}

#[test]
fn one_sparse_beacon_serves_five_distinct_operations_in_a_powered_sandbox() {
    let (store, ports) = data();
    let (mut bp, mut options) = demand_with_trials(
        "tower",
        "vt03_lab",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    assert_eq!(bp.layout_report.total_machines, 5);
    assert_eq!(bp.layout_report.total_beacons, 1);
    assert!(bp.plan.branches.iter().all(|b| {
        b.beacon
            .as_ref()
            .is_some_and(|bc| bc.count_per_machine == 1)
    }));
    let mut broken = bp.blueprint.clone();
    broken.entities.retain(|e| e.name != "beacon");
    let result = metatorio_blueprint::verify_generated(
        &broken,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert_eq!(result.beacon_count_mismatches.len(), 5);

    let catalog = LogisticsCatalog::from_store(store, ports, None);
    options.include_sandbox_io = true;
    metatorio_blueprint::sandbox_io::attach_port_helpers(
        &mut bp.blueprint,
        &mut bp.layout_report,
        &bp.plan,
        store,
        Some(&catalog),
        &options,
    );
    let result = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(result.unpowered_entities.is_empty());
    assert!(result.passed);
}

#[test]
fn slow_batch_pulses_are_bound_to_the_unique_arm_and_secondary_drop() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    let (store, ports) = data();
    for (slug, key, arm) in [
        ("vn04_track", "rail-ramp", true),
        ("vn23_em", "low-density-structure", false),
    ] {
        let (bp, options) = demand_with_trials("network", slug, TRIALS);
        let q = bp.layout_report.export_quota.as_ref().unwrap();
        assert_eq!(q.diversions.contains(key), !arm);
        let mut edited = bp.blueprint.clone();
        let e = edited
            .entities
            .iter_mut()
            .find(|e| e.entity_number == q.gates[key])
            .unwrap();
        assert_eq!(
            e.name == options.inserter_name || e.name == options.long_inserter_name,
            arm
        );
        if arm {
            e.control_behavior.as_mut().unwrap()["circuit_hand_read_mode"] = serde_json::json!(1);
        } else {
            e.control_behavior = None;
        }
        let check = metatorio_blueprint::verify_generated(
            &edited,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!check.passed && !check.invalid_wires.is_empty(), "{slug}");
    }
}

#[test]
fn mixed_target_rations_its_consumer_without_stopping_the_collector() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "cluster",
        "vk30_recycle",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let q = report.export_quota.as_ref().unwrap();
    let key = "low-density-structure";
    assert!(q.diversions.contains(key));
    let gate = q.gates[key];
    let e = bp
        .blueprint
        .entities
        .iter()
        .find(|e| e.entity_number == gate)
        .unwrap();
    let lane = report
        .bus_item_lanes
        .iter()
        .find(|l| l.item == key)
        .unwrap();
    assert!((lane.rate_per_sec - 0.06).abs() < 1e-8);
    assert_ne!(
        (e.position.x.floor() as i32, e.position.y.floor() as i32),
        lane.path[0]
    );
    let mut flipped = bp.blueprint.clone();
    let priority = flipped
        .entities
        .iter_mut()
        .find(|e| {
            e.name == options.effective_belt_spec().splitter_name
                && e.filter.is_none()
                && e.output_priority.is_some()
        })
        .unwrap();
    priority.output_priority = None;
    let check =
        metatorio_blueprint::verify_generated(&flipped, &options, &bp.plan, report, store, ports);
    assert!(
        !check.passed
            && check
                .item_transport_errors
                .iter()
                .any(|err| err.contains(key))
    );
}

#[test]
fn a_shortfall_inlet_must_yield_to_local_production() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "network",
        "vn14_landfill",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    assert!(bp.plan.external_items.iter().any(|p| p.0 == "stone"));
    assert!(
        metatorio_blueprint::boundary::measure(&bp.plan, &bp.layout_report, &options).is_minimal()
    );
    let mut broken = bp.blueprint.clone();
    let merger = broken
        .entities
        .iter_mut()
        .find(|e| e.input_priority.is_some())
        .unwrap();
    merger.input_priority = None;
    let check = metatorio_blueprint::verify_generated(
        &broken,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(
        !check.passed
            && check
                .item_transport_errors
                .iter()
                .any(|s| s.contains("stone"))
    );
}

#[test]
fn direct_drops_can_share_a_belt_but_still_need_filtered_pickups() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "local",
        "vl06_four_feeds",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let (l, t, r, b) = report.bounding_box;
    assert!((r - l + 1) * (b - t + 1) < 600);
    let mut broken = bp.blueprint.clone();
    let arm = broken
        .entities
        .iter_mut()
        .find(|e| !e.filters.is_empty())
        .unwrap();
    arm.filters[0].name = "scrap".into();
    let check =
        metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, report, store, ports);
    assert!(!check.passed && !check.item_transport_errors.is_empty());
}

#[test]
fn dense_secondary_recyclers_share_drops_and_require_their_pickup_filters() {
    // Pairing every possible drop can lose to shorter independent outlets.
    for (slug, count, paired_area) in [
        ("vl06_four_feeds", 4, 1050),
        ("vl10_five_feeds", 5, 1170),
        ("vl11_six_feeds", 6, 1500),
    ] {
        let (bp, _) = dense_demand("local", slug);
        let (l, t, r, b) = bp.layout_report.bounding_box;
        assert!((r - l + 1) * (b - t + 1) < paired_area, "{slug}");
        let (sizes, _) = recycler_collectors(&bp, false);
        assert_eq!(sizes.iter().sum::<usize>(), count, "{slug}");
    }

    let (store, ports) = data();
    let (bp, options) = dense_demand("local", "vl19_capacitor");
    let pace = bp.layout_report.paced_output.as_ref().unwrap();
    assert_eq!(pace.item, "battery");
    assert!((pace.rate_per_sec - 4. / 75.).abs() < 1e-7);
    let (sizes, taps) = recycler_collectors(&bp, false);
    assert_eq!(sizes, [4]);
    assert_eq!(taps.len(), 4);
    for (item, id) in taps {
        let mut broken = bp.blueprint.clone();
        let arm = broken
            .entities
            .iter_mut()
            .find(|e| e.entity_number == id)
            .unwrap();
        arm.filters[0].name = "scrap".into();
        let check = metatorio_blueprint::verify_generated(
            &broken,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(
            !check.passed && check.item_transport_errors.iter().any(|s| s.contains(item)),
            "{item}: {:?}",
            check.item_transport_errors
        );
    }
}

#[test]
fn dense_shared_supplies_pace_the_export_or_the_recovery_feed() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for (slug, item, rate, period) in [
        ("vk26_water", "offshore-pump", 0.1, 450),
        ("vk30_recycle", "low-density-structure", 0.03, 1500),
    ] {
        let (bp, options) = dense_demand("cluster", slug);
        let report = &bp.layout_report;
        let clock = report.paced_output.as_ref().unwrap();
        assert_eq!(clock.item, item);
        assert!((clock.rate_per_sec - rate).abs() < 1e-8);
        assert_eq!((clock.open_ticks, clock.cycle_ticks), (2, period));
        let verify = |test: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(test, &options, &bp.plan, report, store, ports)
        };
        let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
        assert!(verify(&original).passed);
        let mut broken = original.clone();
        broken
            .wires
            .retain(|w| w[0] != clock.gate && w[2] != clock.gate);
        assert!(!verify(&broken).invalid_wires.is_empty(), "{slug}");

        let lane = report
            .bus_item_lanes
            .iter()
            .find(|l| l.item == item && !l.is_overflow)
            .unwrap();
        let gate = original
            .entities
            .iter()
            .find(|e| e.entity_number == clock.gate)
            .unwrap();
        let tile = (
            gate.position.x.floor() as i32,
            gate.position.y.floor() as i32,
        );
        if slug == "vk26_water" {
            // Both products need pipe. Pace the lighter consumer at its outlet.
            assert_eq!(tile, lane.path[0]);
            assert!((clock.rate_per_sec - lane.rate_per_sec).abs() < 1e-8);
        } else {
            // The target itself is also an ingredient. Keep the export open
            // and pace only the internal share after the sorting splitter.
            assert!((lane.rate_per_sec - 0.06).abs() < 1e-8);
            assert_eq!(gate.direction, Some(Direction::South.as_u8()));
            assert_eq!(tile.1, lane.y + 2);
            let outlet = original
                .entities
                .iter()
                .find(|e| {
                    (e.position.x.floor() as i32, e.position.y.floor() as i32) == lane.path[0]
                })
                .unwrap();
            assert!(outlet.control_behavior.is_none());
            let mut reversed = original.clone();
            let tap = reversed
                .entities
                .iter_mut()
                .find(|e| {
                    e.name == options.effective_belt_spec().splitter_name
                        && e.position.x == gate.position.x - 1.
                        && e.position.y == f64::from(lane.y + 1)
                })
                .unwrap();
            assert_eq!(tap.output_priority.as_deref(), Some("right"));
            tap.output_priority = Some("left".into());
            assert!(!verify(&reversed).invalid_wires.is_empty());
        }
    }
}

#[test]
fn dense_shared_products_only_meter_the_competing_pickup() {
    use metatorio_blueprint::schema::Direction;
    let (bp, _) = dense_demand("network", "vn06_tanker");
    let report = &bp.layout_report;
    let gate = report.paced_output.as_ref().unwrap();
    assert_eq!(gate.item, "storage-tank");
    assert!((gate.rate_per_sec - 0.02).abs() < 1e-8);
    let wagon = report
        .branch_layouts
        .iter()
        .find(|r| r.recipe == "fluid-wagon")
        .unwrap();
    let belt = bp
        .blueprint
        .entities
        .iter()
        .find(|e| e.entity_number == gate.gate)
        .unwrap();
    assert_eq!(belt.direction, Some(Direction::South.as_u8()));
    assert_eq!(belt.position.x.floor() as i32, wagon.x_end + 2);

    // Even a fully busy lab feed cannot exhaust the gear surplus.
    let (bp, _) = dense_demand("local", "vl17_science");
    assert!(bp.layout_report.paced_output.is_none());
    assert!(bp.layout_report.branch_clocks.is_empty());
}

#[test]
fn dense_independent_clocks_each_require_a_feedback_path() {
    let (store, ports) = data();
    let (bp, options) = dense_demand("network", "vn03_station");
    let report = &bp.layout_report;
    let primary = report.paced_output.as_ref().unwrap();
    let [extra] = report.branch_clocks.as_slice() else {
        panic!("expected two competing products to have independent gates");
    };
    assert_ne!(primary.item, extra.item);
    assert_ne!(primary.gate, extra.gate);
    for clock in [primary, extra] {
        let mut broken = bp.blueprint.clone();
        broken
            .wires
            .retain(|w| w[0] != clock.remainder && w[2] != clock.remainder);
        let check = metatorio_blueprint::verify_generated(
            &broken, &options, &bp.plan, report, store, ports,
        );
        assert!(check.invalid_wires.iter().any(|s| s.contains(&clock.item)));
    }
}

#[test]
fn dense_relief_cannot_steal_copper_from_the_last_internal_consumer() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let mut bp = generate_configured("s06_", 1., |o| options = o.clone());
    assert!(bp.layout_report.dense);
    let lane = bp
        .layout_report
        .bus_item_lanes
        .iter()
        .find(|lane| lane.item == "copper-plate" && lane.is_overflow)
        .unwrap();
    use metatorio_blueprint::schema::Direction;
    assert_eq!(Direction::from_u8(lane.direction), Some(Direction::North));
    let tap = bp
        .blueprint
        .entities
        .iter_mut()
        .find(|e| {
            e.filter.is_none()
                && e.output_priority.as_deref() == Some("right")
                && e.direction == Some(Direction::East.as_u8())
                && e.position.x.floor() as i32 == lane.x_start - 2
        })
        .unwrap();
    tap.output_priority = Some("left".into());
    let check = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!check.passed);
}

#[test]
fn recovery_does_not_prime_a_factory_length_light_oil_pipe() {
    let bp = generate_with("s06_", 1., |_| {}, true);
    let pos = |name: &str| {
        bp.plan
            .branches
            .iter()
            .position(|b| b.recipe == name)
            .unwrap()
    };
    assert_eq!(pos("heavy-oil-cracking") + 1, pos("superconductor"));
    let lane = bp
        .layout_report
        .bus_fluid_lanes
        .iter()
        .find(|l| l.fluid == "light-oil")
        .unwrap();
    assert!(lane.x_start.abs_diff(lane.x_end) <= 2);
}

#[test]
fn cracking_uses_the_right_pipe_and_rejects_a_damaged_control() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s19_", 3.5, |o| options = o.clone());
    let controls = &bp.layout_report.fluid_controls;
    let count = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "heavy-oil-cracking")
        .map(|b| b.machine_count)
        .sum::<usize>();
    assert!(count > 0);
    assert_eq!(controls.len(), count);
    let verify = |test: &metatorio_blueprint::Blueprint| {
        metatorio_blueprint::verify_generated(
            test,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        )
    };
    let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(verify(&original).passed);
    if bp.layout_report.dense {
        let mut incomplete = bp.layout_report.clone();
        incomplete.fluid_controls.pop();
        let result = metatorio_blueprint::verify_generated(
            &original,
            &options,
            &bp.plan,
            &incomplete,
            store,
            ports,
        );
        assert!(!result.invalid_wires.is_empty());
    }
    let c = &controls[0];
    assert!(c.reserve_input && c.fluid == "heavy-oil" && c.limit > 0 && c.limit < 100);
    let mut broken = original.clone();
    broken.wires.retain(|w| w[0] != c.gate && w[2] != c.gate);
    assert!(!verify(&broken).invalid_wires.is_empty());
    let mut wrong = original.clone();
    let gate = wrong
        .entities
        .iter_mut()
        .find(|e| e.entity_number == c.gate)
        .unwrap();
    gate.control_behavior.as_mut().unwrap()["circuit_condition"]["comparator"] =
        serde_json::json!("<");
    assert!(!verify(&wrong).invalid_wires.is_empty());
    let mut silent = original;
    let reader = silent
        .entities
        .iter_mut()
        .find(|e| e.entity_number == c.reader)
        .unwrap();
    reader.control_behavior = None;
    assert!(!verify(&silent).invalid_wires.is_empty());
}

#[test]
fn terminal_clock_uses_the_actual_lane_and_requires_both_feedback_wires() {
    let (store, ports) = data();
    let cfg = build_scenarios()
        .into_iter()
        .find(|s| s.slug.starts_with("s06b_"))
        .unwrap();
    let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    let bp = generate_with("s06b_", 1., |_| {}, true);
    let clock = bp.layout_report.paced_output.as_ref().unwrap();
    let recovery = bp.plan.recovery_inputs(ports);
    assert_eq!(recovery.len(), 1);
    let cost = &recovery[0];
    assert_eq!(cost.item, "scrap");
    assert_eq!(cost.planned_per_sec, bp.plan.external_items[0].1);
    assert!(cost.planned_per_sec < cost.installed_per_sec);
    // Installed recyclers handle 2.5 scrap/s each. Output pacing
    // neither grants free scrap nor changes the planned input budget.
    let machines: usize = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "scrap-recycling")
        .map(|b| b.machine_count)
        .sum();
    assert!((cost.installed_per_sec - 2.5 * machines as f64).abs() < 1e-7);
    let mut mixed = bp.plan.clone();
    mixed
        .branches
        .last_mut()
        .unwrap()
        .item_outputs
        .push((cost.item.clone(), 1.));
    assert!(mixed.recovery_inputs(ports).is_empty());
    // Four layers are allowed on the bus. Low-rate output still
    // comes off ordinary, unstacked inserters on one side.
    assert_eq!(options.belt_stack_size, 4);
    assert_eq!((clock.open_ticks, clock.cycle_ticks), (2, 60));
    assert_eq!(clock.rate_per_sec, 1.);
    let verify = |test: &metatorio_blueprint::Blueprint| {
        metatorio_blueprint::verify_generated(
            test,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        )
    };
    let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(verify(&original).passed);
    let mut damaged = original.clone();
    damaged
        .wires
        .retain(|w| w[0] != clock.increment || w[2] != clock.remainder);
    assert!(!verify(&damaged).invalid_wires.is_empty());
    let mut short = original.clone();
    short.wires.push([clock.increment, 1, clock.remainder, 1]);
    assert!(!verify(&short).invalid_wires.is_empty());
    let mut wrong = original;
    let modulus = wrong
        .entities
        .iter_mut()
        .find(|e| e.entity_number == clock.remainder)
        .unwrap();
    modulus.control_behavior.as_mut().unwrap()["arithmetic_conditions"]["second_constant"] =
        serde_json::json!(31);
    assert!(!verify(&wrong).invalid_wires.is_empty());
    // The pipe signal network must remain independent of the clock.
    let limit = bp.layout_report.fluid_controls.first().unwrap();
    assert!(!limit.reserve_input && limit.fluid == "light-oil");
    let mut crossed = bp.blueprint.clone();
    crossed.wires.push([limit.gate, 1, clock.increment, 1]);
    assert!(!verify(&crossed).invalid_wires.is_empty());
    let unrestricted = generate_with("s06b_", 1., |o| o.pace_recovery = false, true);
    assert!(unrestricted.layout_report.paced_output.is_none());
    assert_eq!(unrestricted.plan.recovery_inputs(ports), recovery);
    assert_eq!(bp.plan.target_outputs, unrestricted.plan.target_outputs);
    assert_eq!(bp.plan.external_items, unrestricted.plan.external_items);
    assert_eq!(
        bp.layout_report.bounding_box,
        unrestricted.layout_report.bounding_box
    );
    assert_eq!(
        bp.layout_report.total_machines,
        unrestricted.layout_report.total_machines
    );
    assert!(
        !unrestricted
            .blueprint
            .entities
            .iter()
            .any(|e| e.name == "arithmetic-combinator")
    );
}

#[test]
fn intermediate_buffer_controls_the_hand_so_the_belt_can_empty() {
    let bp = generate_with("s06_", 0.5, |_| {}, true);
    let layout = &bp.layout_report;
    assert!(layout.unmetered_inputs.is_empty());
    for item in ["holmium-plate", "superconductor", "supercapacitor"] {
        assert!(
            layout
                .metered_inputs
                .iter()
                .any(|m| m.item == item && m.output_arm.is_some()),
            "{item}"
        );
    }
    let meters: Vec<_> = layout
        .metered_inputs
        .iter()
        .filter(|m| m.item == "supercapacitor")
        .collect();
    let installed = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "supercapacitor")
        .map(|b| b.machine_count)
        .sum::<usize>();
    assert!(installed > 0 && meters.len() >= installed);
    let entity = |id| {
        bp.blueprint
            .entities
            .iter()
            .find(|e| e.entity_number == id)
            .unwrap()
    };
    for m in meters {
        let arm = entity(m.gate);
        assert_eq!(m.output_arm.as_ref(), Some(&arm.name));
        assert!(arm.name.ends_with("inserter") && m.readers.len() == 1);
        let reader = entity(m.readers[0]);
        assert_ne!(
            reader.control_behavior.as_ref().unwrap()["circuit_enabled"],
            true
        );
        assert_eq!(
            reader.control_behavior.as_ref().unwrap()["circuit_contents_read_mode"],
            2
        );
        assert!(bp.blueprint.wires.contains(&[m.gate, 1, m.readers[0], 1]));
    }
}

#[test]
fn parallel_processing_units_preserve_the_solved_demand() {
    let bp = generate_with("s20_", 1., |_| {}, true);
    assert_eq!(
        metatorio_blueprint::band_pressure(&bp.plan).reverse_tracks,
        0
    );
    // Filling a molten metal line can monopolize calcite for minutes.
    let calcite = bp
        .layout_report
        .bus_item_lanes
        .iter()
        .find(|l| l.item == "calcite")
        .unwrap();
    // Checkpoints mark belt spans. A fork takes two adjacent rows
    // and is not necessarily one of the checkpoint entities.
    let forks = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            e.name.ends_with("splitter")
                && e.direction == Some(4)
                && (calcite.x_start..calcite.x_end).contains(&(e.position.x.floor() as i32))
                && (e.position.y - f64::from(calcite.y) - 0.5).abs() <= 0.5
        })
        .collect::<Vec<_>>();
    assert!(!forks.is_empty() && forks.iter().all(|e| e.output_priority.is_none()));
    let units = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "processing-unit")
        .collect::<Vec<_>>();
    assert_eq!(units.iter().map(|b| b.machine_count).sum::<usize>(), 25);
    assert!((units.iter().map(|b| b.exact_machines).sum::<f64>() - 25.).abs() < 1e-7);
    assert!(
        units
            .iter()
            .all(|b| b.exact_machines <= b.machine_count as f64 + 1e-7)
    );
    assert!(
        (units
            .iter()
            .flat_map(|b| &b.item_outputs)
            .filter(|(k, _)| k == "processing-unit")
            .map(|(_, rate)| *rate)
            .sum::<f64>()
            - 8.)
            .abs()
            < 1e-7
    );
    let r = &bp.layout_report;
    let (x, y, xx, yy) = r.bounding_box;
    // Double rows were unsafe on the shared cable trunk. They are
    // valid when the whole cable segment is dedicated to these rows.
    let mut shared = false;
    for (branch, layout) in bp.plan.branches.iter().zip(&r.branch_layouts) {
        if branch.recipe != "advanced-circuit" || !layout.is_double_row {
            continue;
        }
        shared = true;
        let tracks: Vec<_> = bp
            .plan
            .bus_opt
            .item_tracks
            .iter()
            .filter(|t| {
                t.resource == "copper-cable" && (t.start_cut..t.end_cut).contains(&branch.index)
            })
            .collect();
        assert_eq!(tracks.len(), 1);
        let t = tracks[0];
        let mut demand = 0.;
        for consumer in &bp.plan.branches[t.start_cut..t.end_cut] {
            for (key, rate) in &consumer.item_inputs {
                if key == "copper-cable" {
                    assert_eq!(consumer.recipe, "advanced-circuit");
                    demand += rate;
                }
            }
        }
        assert!((t.rate_per_sec - demand).abs() < 1e-7);
    }
    if shared {
        assert_eq!(
            metatorio_blueprint::band_pressure(&bp.plan).split_transfers,
            0
        );
    }
    assert!(r.height_splits > 0);
    assert!((xx - x + 1) * (yy - y + 1) < 30_000);
}

#[test]
fn saturated_parallel_rows_do_not_round_each_tap_up_independently() {
    let bp = generate_with("s20_", 2., |_| {}, true);
    let units: Vec<_> = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "processing-unit")
        .collect();
    assert_eq!(units.iter().map(|b| b.machine_count).sum::<usize>(), 50);
    assert!((units.iter().map(|b| b.exact_machines).sum::<f64>() - 50.).abs() < 1e-7);
    assert!(
        units
            .iter()
            .all(|b| b.machine_count as f64 + 1e-7 >= b.exact_machines)
    );
    assert!(
        (units
            .iter()
            .flat_map(|b| &b.item_outputs)
            .filter(|(k, _)| k == "processing-unit")
            .map(|(_, r)| *r)
            .sum::<f64>()
            - 16.)
            .abs()
            < 1e-7
    );
    assert_eq!(
        metatorio_blueprint::band_pressure(&bp.plan).split_transfers,
        0
    );
    assert!(bp.layout_report.unmetered_inputs.is_empty());
}

#[test]
fn distributed_intermediates_stop_exactly_at_their_last_user() {
    let bp = generate_with("s20_", 1.5, |_| {}, true);
    let plan = &bp.plan;
    let pressure = metatorio_blueprint::band_pressure(plan);
    assert_eq!((pressure.reverse_tracks, pressure.split_transfers), (0, 0));
    let bus = &plan.bus_opt;
    assert_eq!(
        bus.allocation,
        metatorio_blueprint::bus_opt::Allocation::Local
    );
    for key in ["copper-cable", "electronic-circuit", "iron-plate"] {
        let cuts = &bus
            .segment_flows
            .iter()
            .find(|f| f.resource == key)
            .unwrap()
            .cut_net_flows;
        let tracks: Vec<_> = bus
            .item_tracks
            .iter()
            .filter(|t| t.resource == key)
            .collect();
        assert!(tracks.len() >= 2, "{key}");
        for t in &tracks {
            assert!(t.start_cut < t.end_cut);
            assert!(cuts[t.start_cut].abs() < 1e-7 && cuts[t.end_cut].abs() < 1e-7);
            assert!(
                cuts[t.start_cut + 1..t.end_cut]
                    .iter()
                    .all(|&r| r > 0. && r <= t.rate_per_sec + 1e-7)
            );
        }
        for (i, &rate) in cuts.iter().enumerate() {
            let live = tracks
                .iter()
                .filter(|t| t.start_cut < i && i < t.end_cut)
                .count();
            assert_eq!(live, usize::from(rate > 1e-7), "{key} at {i}");
        }
    }
    let (x, y, xx, yy) = bp.layout_report.bounding_box;
    assert!((xx - x + 1) * (yy - y + 1) < 44_200);
}

#[test]
fn bus_copies_have_separate_ports_and_meters_and_conserve_the_global_budget() {
    use std::collections::BTreeSet;
    let bp = generate_with("s24_", 1.5, |_| {}, true);
    let plan = &bp.plan;
    let layout = &bp.layout_report;
    let lines = &plan.bus_opt.lines;
    assert_eq!(lines.len(), 4);
    assert_eq!(layout.line_bounds.len(), lines.len());
    let mut due = BTreeMap::new();
    for (output, fluid, flows) in [
        (false, false, &plan.external_items),
        (false, true, &plan.external_fluids),
        (true, false, &plan.target_outputs),
    ] {
        for (name, r) in flows {
            due.insert((output, fluid, name.as_str()), *r);
        }
    }
    let mut positions = BTreeSet::new();
    let mut start = 0;
    let mut with_eggs = 0;
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(line.branches.start, start);
        start = line.branches.end;
        assert_eq!(line.targets.len(), 1);
        assert!((line.targets[0].1 - 0.375).abs() < 1e-7);
        let ports = layout.production_ports(plan, index).unwrap();
        assert!(!ports.is_empty());
        for p in ports {
            assert!(p.rate > 0. && positions.insert((p.x, p.y)));
            *due.get_mut(&(p.output, p.fluid, p.resource)).unwrap() -= p.rate;
        }
        let (left, top, right, bottom) = layout.line_bounds[index];
        let has_eggs = line
            .external_items
            .iter()
            .any(|(name, _)| name == "biter-egg");
        with_eggs += usize::from(has_eggs);
        let mut gates = 0;
        for m in &layout.metered_inputs {
            let inside = |id| {
                let e = bp
                    .blueprint
                    .entities
                    .iter()
                    .find(|e| e.entity_number == id)
                    .unwrap();
                (left..=right).contains(&(e.position.x.floor() as i32))
                    && (top..=bottom).contains(&(e.position.y.floor() as i32))
            };
            if m.item == "biter-egg" && inside(m.gate) {
                gates += 1;
                assert!(!m.readers.is_empty() && m.readers.iter().all(|&id| inside(id)));
                for reader in &m.readers {
                    if let Some(&owner) = layout.mixed_input_branches.get(reader) {
                        assert!(line.branches.contains(&owner));
                        assert_eq!(plan.branches[owner].recipe, "productivity-module-3");
                        // The eighth machine takes only half a full share.
                        // The old 34 eggs hatched at the last pickup.
                        assert!(layout.circulating_inputs.contains(reader));
                        assert_eq!(m.limit, 16);
                    }
                }
            }
        }
        assert_eq!(gates, if has_eggs { 2 } else { 0 });
    }
    assert_eq!(with_eggs, 2);
    assert_eq!(layout.circulating_inputs.len(), with_eggs);
    assert_eq!(
        layout
            .metered_inputs
            .iter()
            .filter(|m| m.item == "biter-egg"
                && m.readers
                    .iter()
                    .any(|id| layout.mixed_input_branches.contains_key(id)))
            .count(),
        2
    );
    assert_eq!(start, plan.branches.len());
    assert!(due.values().all(|v| v.abs() < 1e-7), "{due:?}");
    let (x, y, xx, yy) = layout.bounding_box;
    assert!((xx - x + 1) * (yy - y + 1) < 75_000);
}

#[test]
fn imported_eggs_have_an_entry_gate_and_a_mixed_lane_gate() {
    let bp = generate_with("s24_", 1., |_| {}, true);
    assert!(bp.layout_report.unmetered_inputs.is_empty());
    let meters = &bp.layout_report.metered_inputs;
    assert_eq!(meters.len(), 2);
    let loops = &bp.layout_report.circulating_inputs;
    assert_eq!(loops.len(), 1);
    assert!(meters.iter().any(|m| &m.readers == loops && m.limit == 16));
    let inlet = meters.iter().find(|m| &m.readers != loops).unwrap();
    let rate = bp
        .plan
        .external_items
        .iter()
        .find(|(key, _)| key == "biter-egg")
        .unwrap()
        .1;
    // Two tiles of transit plus at least 30 seconds' replenishment.
    // Only the mixed lane gets the smaller limit for recirculation.
    assert!(f64::from(inlet.limit) >= 16. + 30. * rate);
    assert!(f64::from(inlet.limit) < 450. * rate);
    assert_ne!(meters[0].gate, meters[1].gate);
    assert!(
        meters
            .iter()
            .all(|m| m.item == "biter-egg" && m.limit > 0 && m.readers.len() == 1)
    );
    assert!(bp.plan.overflow_items.iter().all(|(_, rate)| *rate > 0.));
    // At 1x the two sets of plate-consuming columns are identical. No tap
    // may take part of its supply from each of two independent sources.
    for item in ["iron-plate", "copper-plate"] {
        let taps: Vec<_> = bp
            .plan
            .branches
            .iter()
            .flat_map(|b| &b.item_inputs)
            .filter(|(key, _)| key == item)
            .map(|(_, rate)| *rate)
            .collect();
        assert!(taps.len() > 2 && taps.iter().all(|r| (r - taps[0]).abs() < 1e-8));
        let lanes: Vec<_> = bp
            .layout_report
            .bus_item_lanes
            .iter()
            .filter(|lane| lane.item == item)
            .map(|lane| lane.rate_per_sec)
            .collect();
        assert!(
            lanes.len() > 2
                && lanes.iter().all(|&r| {
                    let count = r / taps[0];
                    count >= 1. - 1e-8 && (count - count.round()).abs() < 1e-8 && r <= 60. + 1e-8
                }),
            "{item}: {lanes:?}"
        );
        assert!((taps.iter().sum::<f64>() - lanes.iter().sum::<f64>()).abs() < 1e-7);
    }
    let smaller = generate_with("s24_", 0.5, |_| {}, true);
    let mut limits: Vec<_> = smaller
        .layout_report
        .metered_inputs
        .iter()
        .filter(|m| m.item == "biter-egg")
        .map(|m| m.limit)
        .collect();
    limits.sort_unstable();
    assert_eq!(limits.len(), 2);
    assert!(limits[0] == 16 && limits[1] >= 22, "{limits:?}");
    assert!(
        limits[1] < 75,
        "an import should not sit for a quarter of its shelf life"
    );
}

#[test]
fn every_egg_return_needs_both_belt_lanes_even_after_shifting_the_merge() {
    let (store, ports) = data();
    // At 0.625x the feed turns directly before the crossing. The merge
    // and its reader have to move together, before any of the pickups.
    for scale in [1., 0.625] {
        let mut opts = LayoutOptions::default();
        let mut bp = generate_with("s24_", scale, |o| opts = o.clone(), true);
        let r = &bp.layout_report;
        assert_eq!(r.circulating_inputs.len(), 1);
        let id = r.circulating_inputs[0];
        assert!(
            r.metered_inputs
                .iter()
                .any(|m| m.item == "biter-egg" && m.readers == [id] && m.limit == 16)
        );
        let es = &mut bp.blueprint.entities;
        let merge = es.iter().find(|e| e.entity_number == id).unwrap();
        let (dx, dy) =
            metatorio_blueprint::schema::Direction::from_u8(merge.direction.unwrap_or(0))
                .unwrap()
                .delta();
        let x = merge.position.x - f64::from(dx);
        let y = merge.position.y - f64::from(dy);
        let back = es
            .iter()
            .position(|e| e.position.x == x && e.position.y == y)
            .unwrap();
        let removed = es.remove(back);
        assert_eq!(removed.name, opts.effective_belt_spec().belt_name);
        let broken =
            metatorio_blueprint::verify_generated(&bp.blueprint, &opts, &bp.plan, r, store, ports);
        assert!(!broken.passed);
        assert!(
            broken
                .item_transport_errors
                .iter()
                .any(|s| s.contains("回流带未闭合")),
            "{broken:?}"
        );
    }
}

#[test]
fn bus_busy_targets_can_use_three_independent_copies_to_avoid_cross_feeds() {
    let bp = generate_with("s24_", 1.75, |_| {}, true);
    let r = &bp.layout_report;
    let lines = &bp.plan.bus_opt.lines;
    assert_eq!(lines.len(), 6);
    assert_eq!(r.circulating_inputs.len(), 3);
    let mut totals = BTreeMap::new();
    for line in lines {
        assert_eq!(line.targets.len(), 1);
        let (name, rate) = &line.targets[0];
        assert!((*rate - 0.875 / 3.).abs() < 1e-8);
        *totals.entry(name).or_insert(0.) += *rate;
    }
    for (name, rate) in &bp.plan.target_outputs {
        assert!((totals[name] - rate).abs() < 1e-8);
    }
    let p = metatorio_blueprint::band_pressure(&bp.plan);
    assert_eq!((p.reverse_tracks, p.split_transfers), (0, 0));
    let (l, t, x, y) = r.bounding_box;
    assert!((x - l + 1) * (y - t + 1) < 85_000 && r.total_machines < 630);
}

#[test]
fn a_full_intermediate_lane_keeps_feeding_the_robot_frame_machines() {
    // The rounded processing-unit column alone can draw more green
    // circuits than the single feed has to spare. Unconditional priority
    // drains the buffer at the far end long after the warm-up.
    let bp = generate_with("s25_", 1., |_| {}, true);
    let line = bp
        .plan
        .bus_opt
        .lines
        .iter()
        .find(|line| {
            line.targets
                .iter()
                .any(|(item, _)| item == "utility-science-pack")
        })
        .unwrap();
    let column = |recipe: &str| {
        line.branches
            .clone()
            .find(|&j| bp.plan.branches[j].recipe == recipe)
            .unwrap()
    };
    let items = intermediates::watched(&bp.plan, &data().1);
    for item in [
        "electronic-circuit",
        "processing-unit",
        "flying-robot-frame",
    ] {
        assert!(items.contains(&format!("{item}@normal")));
    }
    for item in ["copper-ore", "utility-science-pack"] {
        assert!(!items.contains(&format!("{item}@normal")));
    }
    let chips = column("processing-unit");
    let frames = column("flying-robot-frame");
    assert!(chips < frames);
    let layout = &bp.layout_report;
    let col = &layout.branch_layouts[chips];
    let taps: Vec<_> = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            let x = e.position.x.floor() as i32;
            e.name.ends_with("splitter")
                && e.direction == Some(4)
                && (col.x_start..col.x_end).contains(&x)
                && layout.bus_item_lanes.iter().any(|lane| {
                    lane.item == "electronic-circuit"
                        // The reported path lists bends and endpoints, not every tile.
                        && lane.path.windows(2).any(|segment| {
                            let ((start, y), (end, next_y)) = (segment[0], segment[1]);
                            y == next_y
                                && (start..=end).contains(&x)
                                && (e.position.y - f64::from(y) - 0.5).abs() <= 0.5
                        })
                })
        })
        .collect();
    assert_eq!(taps.len(), 1, "expected one eastbound green circuit tap");
    assert!(taps[0].output_priority.is_none());
}

#[test]
fn scaling_preserves_the_input_boundary_and_all_target_proportions() {
    for config in build_scenarios() {
        let before = config.targets.clone();
        let items = config.external_items.clone();
        let fluids = config.external_fluids.clone();
        let scaled = scale_scenario(config, 1.5);
        assert_eq!(scaled.targets.len(), before.len());
        assert_eq!(items, scaled.external_items);
        assert_eq!(fluids, scaled.external_fluids);
        for (target, (name, rate)) in scaled.targets.iter().zip(before) {
            assert_eq!(*target, (name, rate * 1.5));
        }
    }
}

fn test_case() -> ScenarioMetrics {
    ScenarioMetrics {
        slug: "test".into(),
        planet: "nauvis".into(),
        production_lines: 1,
        static_verify_passed: true,
        ..Default::default()
    }
}

#[test]
fn comparison_only_scores_active_matching_cases() {
    let mut baseline = test_case();
    baseline.clean_area = 100;
    let mut current = baseline.clone();
    current.clean_area = 75;
    let mut decoy = current.clone();
    decoy.slug = "other".to_owned();
    let old = std::slice::from_ref(&baseline);
    let run = std::slice::from_ref(&current);
    assert_eq!(comparison::print(old, run), Ok((100, 75)));
    assert!(comparison::print(old, std::slice::from_ref(&decoy)).is_err());
    assert!(comparison::print(&[baseline.clone(), baseline.clone()], run).is_err());
    let mut skipped = baseline.clone();
    skipped.skipped_cold_start = true;
    assert!(comparison::print(std::slice::from_ref(&skipped), run).is_err());
    assert!(comparison::print(old, &[skipped]).is_err());
    current.clean_area = 0;
    assert!(comparison::print(old, &[current]).is_err());
}

#[test]
fn capped_sources_must_match_the_solved_boundary_and_real_tiles() {
    let key = "item:plate@rare".to_string();
    let plan = vec![(key.clone(), 6.)];
    let mut ports = Vec::new();
    let mut readings = Vec::new();
    for (x, rate) in [(0, 4.), (2, 2.)] {
        ports.push(sandbox_io::SandboxSource {
            x,
            y: 0,
            resource: key.clone(),
            temperature: None,
            rate,
        });
        readings.push(SupplySample {
            x,
            y: 0,
            resource: key.clone(),
            rate_limit: rate * 0.75,
            supplied: rate * 45.,
        });
    }
    let check = |samples: &[SupplySample]| supply_matches(&plan, &ports, samples, 0.75, 60.);
    assert!(check(&readings));
    assert!(!check(&readings[..1]));
    readings[1].supplied += 1.;
    assert!(!check(&readings));
    readings[1].supplied = 0.;
    readings[1].x = 0;
    assert!(!check(&readings));
    readings[1].x = 2;
    readings[0].resource = "item:plate".into();
    assert!(!check(&readings));
}

#[test]
fn incomplete_suites_do_not_go_green() {
    let mut cases = [test_case()];
    assert!(suite_errors(&cases, true).is_empty());
    assert!(!suite_errors(&cases, false).is_empty());
    cases[0].static_verify_passed = false;
    assert!(!suite_errors(&cases, true).is_empty());
    cases[0].skipped_cold_start = true;
    assert!(!suite_errors(&cases, true).is_empty());
    assert!(!suite_errors(&[], false).is_empty());
    assert!(suite_errors(&[cases[0].clone(), test_case()], true).is_empty());
}

#[test]
fn a_passing_mean_can_hide_a_stall_and_the_short_tail_is_not_a_full_window() {
    let mut opt = SuiteOptions {
        window_ticks: 60,
        sustain_ticks: 270,
        ..Default::default()
    };
    let key = "plate@normal";
    let mut samples =
        [(60, 25), (120, 25), (180, 31), (240, 50), (270, 51)].map(|(ticks, n)| DeliverySample {
            ticks,
            cumulative: BTreeMap::from([(key.into(), n as f64)]),
        });
    let w = sustained_windows(key, 10., &samples, 51., &opt)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            w.full_windows,
            w.windows_below_min,
            w.longest_shortfall_windows
        ),
        (4, 2, 2)
    );
    assert_eq!((w.worst_ratio, w.worst_end_tick), (0., 120));
    assert_eq!(w.first_shortfall_end_tick, Some(120));
    assert_eq!(w.last_shortfall_end_tick, Some(180));
    assert_eq!(w.periods.len(), 1);
    let p = &w.periods[0];
    assert_eq!(
        (p.delivered, p.full_windows, p.windows_below_min),
        (51., 4, 2)
    );
    assert_eq!(p.end_active_tick - p.start_active_tick, 270);
    assert!((p.delivered_rate - 51. * 60. / 270.).abs() < 1e-8);
    assert!(sustained_windows(key, 10., &samples, 52., &opt).is_err());
    assert!(sustained_windows("plate@rare", 10., &samples, 51., &opt).is_err());
    assert!(sustained_windows(key, 10., &samples[..4], 50., &opt).is_err());
    samples[2].cumulative.insert(key.into(), 13.);
    assert!(sustained_windows(key, 10., &samples, 51., &opt).is_err());
    samples[0].ticks = 30;
    opt.sustain_ticks = 30;
    assert!(
        sustained_windows(key, 10., &samples[..1], 25., &opt)
            .unwrap()
            .is_none()
    );
}

#[test]
fn status_times_are_sampled_after_release_and_can_bracket_separate_stalls() {
    let opt = SuiteOptions {
        warmup_ticks: 30,
        window_ticks: 200,
        sustain_ticks: 311,
        ..Default::default()
    };
    // Relative to release: regular samples at 210, 390, 570. Extra samples
    // at 230 and 430 for the two gates and at the partial tail at 741.
    let legacy = serde_json::json!({
        "machine": "assembler", "recipe": "part", "x": 1., "y": 2.,
        "observed": 6, "crafted": 1, "shortages": {},
        "statuses": {"working": 3, "full_output": 2, "no_ingredients": 1}
    });
    let mut m: MachineSample = serde_json::from_value(legacy).unwrap();
    assert!(m.status_ticks.is_empty()); // Archived reports still load.
    m.status_ticks = BTreeMap::from([
        ("working".into(), [210, 570]),
        ("full_output".into(), [230, 741]),
        ("no_ingredients".into(), [430, 430]),
    ]);
    assert!(m.valid_statuses(&opt));
    // No extra end-of-run sample when finish coincides with the second gate.
    let short = SuiteOptions {
        sustain_ticks: 0,
        ..opt.clone()
    };
    let mut early = m.clone();
    early.observed = 4;
    early.statuses.insert("working".into(), 2);
    early.status_ticks.insert("working".into(), [210, 390]);
    early.statuses.insert("full_output".into(), 1);
    early.status_ticks.insert("full_output".into(), [230, 230]);
    assert!(early.valid_statuses(&short));
    assert!(!early.valid_statuses(&opt));
    for invalid in [[30, 741], [220, 741], [230, 742], [430, 230], [230, 230]] {
        m.status_ticks.insert("full_output".into(), invalid);
        assert!(!m.valid_statuses(&opt));
    }
    m.status_ticks.remove("full_output");
    assert!(!m.valid_statuses(&opt));
}

#[test]
fn operating_hours_retain_both_a_long_dip_and_the_recovery() {
    const MINUTE: u32 = 3600;
    let opt = SuiteOptions {
        warmup_ticks: 18 * MINUTE,
        window_ticks: 2 * MINUTE,
        sustain_ticks: (300 - 22) * MINUTE,
        ..Default::default()
    };
    let mut n = 0;
    let samples: Vec<_> = (24..=300)
        .step_by(2)
        .map(|minute| {
            // Deliberately underdeliver for one hour. Extending the run
            // recovers the overall mean, but cannot erase this period.
            n += if (62..=120).contains(&minute) {
                212
            } else {
                240
            };
            DeliverySample {
                ticks: (minute - 22) * MINUTE,
                cumulative: BTreeMap::from([("x".into(), n as f64)]),
            }
        })
        .collect();
    let w = sustained_windows("x", 2., &samples, n as f64, &opt)
        .unwrap()
        .unwrap();
    assert!(n as f64 * 60. / f64::from(opt.sustain_ticks) > 2. * opt.min_ratio);
    assert_eq!(w.first_shortfall_end_tick, Some(40 * MINUTE));
    assert_eq!(w.last_shortfall_end_tick, Some(98 * MINUTE));
    assert_eq!(w.periods.len(), 5);
    assert_eq!(w.periods.iter().map(|p| p.delivered).sum::<f64>(), n as f64);
    for (i, p) in w.periods.iter().enumerate() {
        assert_eq!(p.start_active_tick, (i as u32 * 60).max(22) * MINUTE);
        assert_eq!(p.end_active_tick, (i as u32 + 1) * 60 * MINUTE);
        assert_eq!(p.full_windows, if i == 0 { 19 } else { 30 });
        assert_eq!(p.windows_below_min, if i == 1 { 30 } else { 0 });
        assert_eq!(
            p.delivered,
            match i {
                0 => 4560.,
                1 => 6360.,
                _ => 7200.,
            }
        );
        assert_eq!(p.ratio < opt.min_ratio, i == 1);
    }
}

#[test]
fn an_unobserved_hour_boundary_never_splits_a_delivery() {
    let opt = SuiteOptions {
        warmup_ticks: 216_000 - 150,
        window_ticks: 60,
        sustain_ticks: 90,
        ..Default::default()
    };
    let samples = [(60, 12), (90, 17)].map(|(ticks, n)| DeliverySample {
        ticks,
        cumulative: BTreeMap::from([("x".into(), n as f64)]),
    });
    let w = sustained_windows("x", 10., &samples, 17., &opt)
        .unwrap()
        .unwrap();
    assert_eq!(w.periods.len(), 2);
    assert_eq!(
        (w.first_shortfall_end_tick, w.last_shortfall_end_tick),
        (None, None)
    );
    let a = &w.periods[0];
    let b = &w.periods[1];
    assert_eq!(
        (a.start_active_tick, a.end_active_tick, a.delivered),
        (215_970, 216_030, 12.)
    );
    assert_eq!(
        (b.start_active_tick, b.end_active_tick, b.delivered),
        (216_030, 216_060, 5.)
    );
    assert_eq!((b.full_windows, b.windows_below_min), (0, 0));
    // Older reports have neither periods nor shortfall start/end ticks.
    let old:SustainedWindows=serde_json::from_str(r#"{"full_windows":1,"windows_below_min":0,"longest_shortfall_windows":0,"worst_ratio":1.2,"worst_end_tick":60}"#).unwrap();
    assert!(old.periods.is_empty());
}

#[test]
fn invalid_measurement_parameters_cannot_bypass_the_threshold() {
    let mut options = SuiteOptions {
        warmup_ticks: 10,
        window_ticks: 10,
        min_ratio: 0.95,
        ..Default::default()
    };
    assert!(options.validate().is_ok());
    for factor in [0., -1., f64::NAN, f64::INFINITY] {
        options.rate_scale = unit_scale();
        options.input_scale = Some(factor);
        assert!(options.validate().is_err());
        options.input_scale = None;
        options.rate_scale = factor;
        assert!(options.validate().is_err());
    }
    options.rate_scale = unit_scale();
    options.sustain_ticks = u32::MAX;
    assert!(options.validate().is_err());
    options.sustain_ticks = 0;
    options.window_ticks = u32::MAX;
    assert!(options.validate().is_err());
    options.window_ticks = 0;
    assert!(options.validate().is_err());
    options.window_ticks = 600;
    for threshold in [f64::NAN, f64::INFINITY, 0.0, -0.05] {
        options.min_ratio = threshold;
        assert!(options.validate().is_err());
    }
}

#[test]
fn dense_stacked_banks_meet_each_materials_minimum_from_ore_to_six_targets() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for (slug, belts, area) in [
        ("h01_", 4, 3115),
        ("h02_", 4, 8640),
        ("h03_", 11, 23016),
        ("h04_", 5, 29315),
        ("h05_", 12, 87780),
        ("h06_", 7, 71040),
        ("h07_", 27, 260678),
    ] {
        let mut options = LayoutOptions::default();
        let mut bp = generate_using(slug, 1., |o| options = o.clone(), false, Some(1));
        let r = &bp.layout_report;
        let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(r.dense && check.is_minimal(), "{slug}: {check:?}");
        assert_eq!(check.actual_belts, belts);
        let (x, y, w, h) = r.bounding_box;
        assert!(
            (w - x + 1) * (h - y + 1) < area,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert!(
            bp.verification.arm_rate_gaps.is_empty(),
            "{slug}: {:?}",
            bp.verification.arm_rate_gaps
        );
        assert!(r.total_beacons > 0);
        if slug != "h07_" {
            continue;
        }
        assert_eq!(check.items.iter().filter(|i| i.output).count(), 6);
        assert_eq!(check.input_ports, 23);
        assert_eq!(check.output_ports, 6);
        assert!(r.total_machines < 550);
        let &(x, y) = r
            .bus_item_lanes
            .iter()
            .find(|l| l.direction == Direction::South.as_u8())
            .unwrap()
            .path
            .first()
            .unwrap();
        let catalog = LogisticsCatalog::from_store(store, ports, None);
        options.include_sandbox_io = true;
        options.include_port_labels = true;
        let drains = metatorio_blueprint::sandbox_io::attach_port_helpers(
            &mut bp.blueprint,
            &mut bp.layout_report,
            &bp.plan,
            store,
            Some(&catalog),
            &options,
        );
        assert_eq!(drains.iter().filter(|d| d.target).count(), 6);
        let verify = |blueprint: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(
                blueprint,
                &options,
                &bp.plan,
                &bp.layout_report,
                store,
                ports,
            )
        };
        let check = verify(&bp.blueprint);
        assert!(check.passed, "{check:?}");
        let count = bp.blueprint.entities.len();
        bp.blueprint
            .entities
            .retain(|e| e.position.x != f64::from(x) + 0.5 || e.position.y != f64::from(y) - 0.5);
        assert_eq!(bp.blueprint.entities.len() + 1, count);
        assert!(!verify(&bp.blueprint).passed);
    }
}

#[test]
fn stacked_science_uses_one_physical_exit_and_exposes_missing_arm_capacity() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let mut bp = generate_with("h01_", 1., |o| options = o.clone(), true);
    let r = &bp.layout_report;
    let exits: Vec<_> = r
        .production_ports(&bp.plan, 0)
        .unwrap()
        .into_iter()
        .filter(|p| p.output)
        .collect();
    assert_eq!(exits.len(), 1);
    assert_eq!(exits[0].resource, "automation-science-pack");
    assert!((exits[0].rate - 240.).abs() < 1e-6);
    assert!(bp.verification.arm_rate_gaps.is_empty());
    let machines: Vec<_> = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| e.recipe.as_deref() == Some("automation-science-pack"))
        .map(|e| (e.position.x, e.position.y))
        .collect();
    assert!(!machines.is_empty());
    // Keep one stack per swing from one hand. Every producer still reaches
    // the output, but the original pickup budget cannot be recovered.
    let mut kept = std::collections::BTreeSet::new();
    let mut removed = 0;
    bp.blueprint.entities.retain_mut(|e| {
        if e.name != "stack-inserter" {
            return true;
        }
        let Some(machine) = machines
            .iter()
            .position(|&(x, y)| (e.position.x - x).abs() == 2. && (e.position.y - y).abs() <= 1.)
        else {
            return true;
        };
        if kept.insert(machine) {
            e.override_stack_size = Some(4);
            return true;
        }
        removed += 1;
        false
    });
    assert!(removed > 0);
    assert_eq!(kept.len(), machines.len());
    let report =
        metatorio_blueprint::verify_generated(&bp.blueprint, &options, &bp.plan, r, store, ports);
    assert!(report.passed, "{:?}", report);
    let gap = report
        .arm_rate_gaps
        .iter()
        .find(|g| g.recipe == "automation-science-pack" && g.output)
        .unwrap();
    assert_eq!(gap.items, ["automation-science-pack"]);
    assert!(gap.estimated_per_sec < gap.required_per_sec);
}

#[test]
fn stacked_third_feed_reaches_its_machine_across_the_output_tunnel() {
    let mut bp = generate_with("h02_", 1., |_| {}, true);
    assert!(bp.verification.arm_rate_gaps.is_empty());
    let m = bp
        .blueprint
        .entities
        .iter()
        .find(|e| e.recipe.as_deref() == Some("inserter"))
        .unwrap();
    let (x, y) = (m.position.x, m.position.y);
    let split = bp
        .blueprint
        .entities
        .iter()
        .find(|e| {
            e.name == "turbo-splitter" && (e.position.x - x).abs() == 3.5 && e.position.y == y
        })
        .unwrap();
    let dx = (split.position.x - x).signum();
    for step in [-1., 1.] {
        assert!(
            bp.blueprint
                .entities
                .iter()
                .any(|e| e.name == "turbo-underground-belt"
                    && e.position.x == x + dx * 3.
                    && e.position.y == y + step)
        );
    }
    let n = bp.blueprint.entities.len();
    bp.blueprint.entities.retain(|e| {
        !(e.name == "stack-inserter" && e.position.x == x + dx * 2. && e.position.y == y)
    });
    assert_eq!(bp.blueprint.entities.len() + 1, n);
    let (store, ports) = data();
    let cfg = throughput::scenarios().remove(1);
    let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    let damaged = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!damaged.passed);
    assert!(!damaged.item_transport_errors.is_empty());
}

#[test]
#[ignore = "full high-throughput six-product routing with the real dump"]
fn stacked_factory_verifies_the_real_feeders_on_each_panel() {
    let mut options = LayoutOptions::default();
    let mut bp = generate_with("h07_", 1., |o| options = o.clone(), true);
    assert_eq!(bp.plan.bus_opt.lines.len(), 6);
    assert_eq!(bp.layout_report.line_bounds.len(), 6);
    assert!(bp.verification.arm_rate_gaps.is_empty());
    let (store, ports) = data();
    let catalog = LogisticsCatalog::from_store(store, ports, None);
    options.include_sandbox_io = true;
    options.include_port_labels = true;
    let drains = metatorio_blueprint::sandbox_io::attach_port_helpers(
        &mut bp.blueprint,
        &mut bp.layout_report,
        &bp.plan,
        store,
        Some(&catalog),
        &options,
    );
    assert_eq!(drains.iter().filter(|d| d.target).count(), 6);
    for i in 0..6 {
        let body = bp.layout_report.production_ports(&bp.plan, i).unwrap();
        let out: Vec<_> = body.iter().filter(|p| p.output).collect();
        assert_eq!(out.len(), 1);
        assert!((out[0].rate - 240.).abs() < 1e-6);
    }
    let report = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(report.passed, "{report:?}");
}

#[test]
fn dense_stack_height_accounts_for_hand_override_and_research() {
    // Even one item per swing is fast enough for a slow science machine.
    // Its output still cannot supply a four-high belt stack in one swing.
    let mut options = LayoutOptions::default();
    let mut bp = generate_configured("d04_", 1., |o| {
        o.belt_stack_size = 4;
        o.output_inserter_name = Some("stack-inserter".into());
        o.belt_spec = Some(BeltSpec::from_tier(o.belt_tier).with_stack_size(4));
        options = o.clone();
    });
    assert!(bp.layout_report.dense);
    let (store, ports) = data();
    let verify = |blueprint: &metatorio_blueprint::Blueprint, options: &LayoutOptions| {
        metatorio_blueprint::verify_generated(
            blueprint, options, &bp.plan, &bp.layout_report, store, ports,
        )
    };
    let mut unresearched = options.clone();
    unresearched.tech_bonuses.belt_stack_size_bonus = 0;
    let result = verify(&bp.blueprint, &unresearched);
    assert!(
        !result.passed && result.item_transport_errors.iter()
            .any(|e| e.contains("exceeds researched maximum")),
        "{result:?}"
    );

    let arm = bp.blueprint.entities.iter_mut()
        .find(|e| e.name == "stack-inserter")
        .unwrap();
    arm.override_stack_size = Some(1);
    let result = verify(&bp.blueprint, &options);
    assert!(result.arm_rate_gaps.is_empty());
    assert!(
        !result.passed && result.item_transport_errors.iter()
            .any(|e| e.contains("at most 1 per stack")),
        "{result:?}"
    );
}

#[test]
#[ignore = "requires a standalone Lua interpreter on PATH"]
fn dense_trace_direct_handoff_counts_each_endpoint_at_its_own_tick() {
    use std::io::Write;
    use std::process::Stdio;

    // Exercise the actual game script with just the LuaEntity properties
    // it observes. Keep Factorio and its global event hooks out of the test.
    let script = include_str!("control.lua");
    let start = script.find("local function trace_inserters(").unwrap();
    let end = script.find("local function finalize_run(").unwrap();
    let fixture = r#"
        local a, b = {valid=true, unit_number=1}, {valid=true, unit_number=2}
        local hand = {valid_for_read=false, name="wire", quality={name="epic"}}
        local arm = {pickup_target=a, drop_target=b, held_stack=hand}
        game = {surfaces={lab={find_entities_filtered=function() return {arm} end}}}
        local run = {surface_name="lab", monitored={a,b}, diagnostics={{},{}}}
        trace_inserters(run, true, false)
        local src, dst = run.diagnostics[1].arm_flow, run.diagnostics[2].arm_flow
        assert(#run.arms==1 and src.inputs==0 and src.outputs==1)
        assert(dst.inputs==1 and dst.outputs==0)
        hand.valid_for_read, hand.count = true, 4
        trace_inserters(run, false, false)
        trace_inserters(run, false, false)
        hand.count = 2
        trace_inserters(run, false, true)
        hand.valid_for_read = false
        trace_inserters(run, false, true)
        assert(src.out_w1["wire@epic"]==4 and next(src.out_w2)==nil)
        assert(dst.in_w2["wire@epic"]==4 and next(dst.in_w1)==nil)
    "#;
    let mut lua = std::process::Command::new("lua").arg("-").stdin(Stdio::piped()).spawn().unwrap();
    let mut input = lua.stdin.take().unwrap();
    input.write_all(script[start..end].as_bytes()).unwrap();
    input.write_all(fixture.as_bytes()).unwrap();
    drop(input);
    assert!(lua.wait().unwrap().success());
}
