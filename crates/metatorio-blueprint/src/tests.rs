mod contracts;

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::bus_fabric::{BeltSpec, BusFabric};
use crate::bus_opt::{BusOptimizationReport, BusTrack};
use crate::extract::{BranchBeaconSpec, BranchSpec, BusPlan};
use crate::fluid_ports::FluidPortRegistry;
use crate::layout::{
    BeltTier, GridBuilder, LayoutError, LayoutOptions, generate_main_bus_blueprint,
};
use crate::schema::Direction;

fn load_registry() -> FluidPortRegistry {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dump_path = manifest_dir.join("../../assets/data-raw-dump.json");
    let text = std::fs::read_to_string(&dump_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", dump_path.display()));
    let v: serde_json::Value = serde_json::from_str(&text).expect("invalid json");
    FluidPortRegistry::from_raw_dump(&v)
}

#[test]
fn test_basic_oil_processing_fluidbox_index() {
    let reg = load_registry();
    let crude = reg
        .input_port_for_recipe("oil-refinery", "basic-oil-processing", "crude-oil", 0)
        .expect("crude-oil port missing");
    let petro = reg
        .output_port_for_recipe("oil-refinery", "basic-oil-processing", "petroleum-gas", 0)
        .expect("petroleum-gas port missing");

    // In Factorio 2.0/2.1, oil-refinery inputs are [-1, 2] (index 1) and [+1, 2] (index 2).
    // `basic-oil-processing` explicitly specifies `fluidbox_index = 2` for crude-oil -> [+1, 2].
    assert!(
        (crude.position.0 - 1.0).abs() < 1e-6,
        "crude-oil must bind to +1, got {:?}",
        crude.position
    );
    assert!((crude.position.1 - 2.0).abs() < 1e-6);

    // oil-refinery outputs are [-2, -2] (index 1), [0, -2] (index 2), [+2, -2] (index 3).
    // `basic-oil-processing` explicitly specifies `fluidbox_index = 3` for petroleum-gas -> [+2, -2].
    assert!(
        (petro.position.0 - 2.0).abs() < 1e-6,
        "petroleum-gas must bind to +2, got {:?}",
        petro.position
    );
    assert!((petro.position.1 + 2.0).abs() < 1e-6);
}

pub(crate) fn many_plan(count: usize, machines: usize) -> BusPlan {
    let items: Vec<_> = (0..count).map(|i| (format!("in-{i:02}"), 0.1)).collect();
    let mut plan = BusPlan {
        name: "five-input-test".to_string(),
        bus_items: vec![],
        fluid_temperatures: Default::default(),
        bus_fluids: vec![],
        external_items: items.clone(),
        external_fluids: vec![],
        target_outputs: vec![("out".into(), 1.0)],
        overflow_items: vec![],
        overflow_fluids: vec![],
        terrain_demand_items: vec![],
        terrain_demand_fluids: vec![],
        branches: vec![BranchSpec {
            index: 0,
            recipe: "five-input-recipe".to_string(),
            recipe_quality: "normal".to_string(),
            machine: "assembling-machine-3".to_string(),
            machine_quality: "normal".to_string(),
            footprint: (3, 3),
            machine_count: machines,
            exact_machines: machines as f64,
            is_direct_drop: false,
            can_mirror: false,
            is_spoil_buffer: false,
            machine_modules: vec![],
            beacon: None,
            item_inputs: items,
            item_outputs: vec![("out".into(), 1.0)],
            catalyst_items: vec![],
            fluid_inputs: vec![],
            fluid_outputs: vec![],
        }],
        cold_start_loops: Vec::new(),
        bus_opt: BusOptimizationReport::default(),
        converted_terrain_mechanics: vec![],
    };

    let empty = Default::default();
    plan.bus_opt = crate::bus_opt::build_optimized_bus_tracks(
        &plan.branches,
        &plan.external_items.iter().cloned().collect(),
        &plan.target_outputs.iter().cloned().collect(),
        &empty,
        &empty,
        &empty,
        &empty,
        30.0,
        0.0,
        0.0,
    );
    plan
}

#[test]
fn ten_inputs_share_five_belts_in_a_close_packed_row() {
    let reg = load_registry();
    let opt = LayoutOptions::default();
    for n in [1, 2, 5] {
        let plan = many_plan(10, n);
        let (bp, layout) = generate_main_bus_blueprint(&plan, &reg, &opt).unwrap();
        let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg), None);
        assert!(check.passed, "{check:?}");
        assert_eq!(layout.mixed_belt_inputs.len(), 5);
        crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);
        let mut rows: Vec<_> = bp
            .entities
            .iter()
            .filter(|e| e.recipe.is_some())
            .map(|e| e.position.y as i32)
            .collect();
        rows.sort();
        assert_eq!(rows.len(), n);
        assert!(rows.windows(2).all(|w| w[1] - w[0] == 3));
    }
}

#[test]
fn finite_fans_accept_modded_short_arms_and_extra_inputs() {
    let reg = FluidPortRegistry::from_raw_dump(&serde_json::json!({"inserter":{"mod-loader-arm":{
        "pickup_position":[0,-1],"insert_position":[0,1.2],"rotation_speed":0.04,"energy_source":{"type":"electric"}
    }}}));
    let opt = LayoutOptions::default();
    for count in [3, 5, 10, 13, 16] {
        let plan = many_plan(count, 1);
        let (bp, layout) = generate_main_bus_blueprint(&plan, &reg, &opt).unwrap();
        let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg), None);
        assert!(check.passed, "{count}: {check:?}");
        assert_eq!(layout.total_machines, 1);
        assert!(bp.entities.iter().any(|e| e.name == "mod-loader-arm"));
        crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);
    }
    assert!(matches!(
        generate_main_bus_blueprint(&many_plan(17, 1), &reg, &opt),
        Err(LayoutError::UnsupportedInputCount {
            max_supported: 16,
            ..
        })
    ));
}

#[test]
fn row_arms_follow_mod_reach_and_project_accessibility() {
    let fixture = serde_json::json!({"inserter":{
        "near":{"pickup_position":[0,-1],"insert_position":[0,1.2],"rotation_speed":0.05,"energy_source":{"type":"electric"}},
        "extended":{"pickup_position":[0,-3],"insert_position":[0,3.2],"rotation_speed":0.02,"energy_source":{"type":"electric"}}
    }});
    let reg = FluidPortRegistry::from_raw_dump(&fixture);
    let opt = LayoutOptions::default();
    let plan = many_plan(10, 3);
    let (bp, layout) = generate_main_bus_blueprint(&plan, &reg, &opt).unwrap();
    crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);
    assert!(bp.entities.iter().any(|e| e.name == "extended"));
    let raw = serde_json::from_slice(
        &std::fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let mut reg = FluidPortRegistry::from_raw_dump(&raw);
    let store = metatorio_data::store::PrototypeStore::load(&raw).unwrap();
    use metatorio_core::accessibility::{AccessibilityOptions, compute_accessibility};
    let available = compute_accessibility(
        &store,
        &AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    reg.retain_available_inserters(&store, &available);
    assert_eq!(
        reg.arm(2, "long-handed-inserter"),
        Some("long-handed-inserter")
    );
    reg.retain_available_inserters(&store, &Default::default());
    assert!(reg.arm(1, "inserter").is_none());
}

#[test]
fn many_input_variants_keep_ports_and_physical_capacity() {
    let reg = load_registry();
    let opt = LayoutOptions::default();
    let mut plan = many_plan(10, 1);
    let b = &mut plan.branches[0];
    b.recipe = "processing-unit".into();
    b.fluid_inputs = vec![("sulfuric-acid".into(), 1.0)];
    b.item_outputs.push(("byproduct".into(), 0.1));
    plan.external_fluids = b.fluid_inputs.clone();
    plan.target_outputs = b.item_outputs.clone();
    let empty = Default::default();
    plan.bus_opt = crate::bus_opt::build_optimized_bus_tracks(
        &plan.branches,
        &plan.external_items.iter().cloned().collect(),
        &plan.target_outputs.iter().cloned().collect(),
        &empty,
        &plan.external_fluids.iter().cloned().collect(),
        &empty,
        &empty,
        30.0,
        0.0,
        0.0,
    );
    let (bp, layout) = generate_main_bus_blueprint(&plan, &reg, &opt).unwrap();
    let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg), None);
    assert!(check.passed, "{check:?}");
    crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);

    let mut b = many_plan(10, 2).branches.remove(0);
    b.item_inputs[2].1 = 30.0;
    let rows = crate::extract::split_high_throughput_branches(vec![b], &[], &reg, 30.0, &opt);
    let limit = reg.arm_rate("long-handed-inserter", opt.tech_bonuses);
    assert!(rows.iter().all(|b| b.item_inputs[2].1 <= 15.0
        && (b.item_inputs[2].1 + b.item_inputs[3].1) / b.machine_count as f64 <= limit + 1e-9));
    assert_eq!(rows.iter().map(|b| b.exact_machines).sum::<f64>(), 2.0);
}

#[test]
fn single_machine_fan_keeps_beacon_coverage() {
    use metatorio_runtime::{beacon_strategy::BeaconRow, document::BeaconLayoutStrategy};
    let reg = load_registry();
    let opt = LayoutOptions::default();
    let mut plan = many_plan(10, 1);
    let geometry = BeaconRow::new(3, 3, (3, 3), 3, false)
        .automatic(BeaconLayoutStrategy::SparseBeaconsDenseMachines)
        .unwrap();
    plan.branches[0].beacon = Some(BranchBeaconSpec {
        beacon: "beacon".into(),
        quality: "normal".into(),
        count_per_machine: geometry.count,
        share: geometry.share,
        modules_per_beacon: vec![("speed-module".into(), "normal".into())],
        geometry: Some(geometry),
    });
    let (bp, layout) = generate_main_bus_blueprint(&plan, &reg, &opt).unwrap();
    assert!(crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg), None).passed);
    crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);
}

#[test]
fn test_half_belt_split_logic_for_beaconed_two_inputs() {
    // One fast machine needs three parallel feeds for a 53.29/s ingredient on half a blue belt.
    let b = BranchSpec {
        index: 0,
        recipe: "electronic-circuit".to_string(),
        recipe_quality: "normal".to_string(),
        machine: "electromagnetic-plant".to_string(),
        machine_quality: "normal".to_string(),
        footprint: (4, 4),
        machine_count: 1,
        exact_machines: 0.9,
        is_direct_drop: false,
        can_mirror: false,
        is_spoil_buffer: false,
        machine_modules: vec![],
        beacon: Some(BranchBeaconSpec {
            geometry: None,
            beacon: "beacon".to_string(),
            quality: "normal".to_string(),
            count_per_machine: 2,
            share: 2.0,
            modules_per_beacon: vec![("speed-module-3".to_string(), "normal".to_string())],
        }),
        item_inputs: vec![("copper-cable".into(), 53.29), ("iron-plate".into(), 15.0)],
        item_outputs: vec![("electronic-circuit".into(), 15.0)],
        catalyst_items: vec![],
        fluid_inputs: vec![],
        fluid_outputs: vec![],
    };
    let (store, ports) = load_test_dump_store_and_ports();
    let options = LayoutOptions {
        belt_tier: BeltTier::Blue,
        tech_bonuses: crate::LogisticsCatalog::from_store(&store, &ports, None).tech_bonuses,
        ..LayoutOptions::default()
    };
    // Without capacity research, the filtered iron arm leaves only three
    // slots for cable. The same three lanes then require extra machines.
    let limited = LayoutOptions {
        tech_bonuses: Default::default(),
        ..options.clone()
    };
    let weak = crate::extract::split_high_throughput_branches(
        vec![b.clone()],
        &[],
        &ports,
        45.0,
        &limited,
    );
    assert_eq!(weak.len(), 3);
    let cable = 3. * ports.arm_rate("bulk-inserter", limited.tech_bonuses);
    assert!(weak.iter().all(
        |r| r.machine_count > 1 && r.item_inputs[0].1 <= r.machine_count as f64 * cable + 1e-9
    ));
    assert!((weak.iter().map(|r| r.exact_machines).sum::<f64>() - 0.9).abs() < 1e-9);
    assert!((weak.iter().map(|r| r.item_inputs[0].1).sum::<f64>() - 53.29).abs() < 1e-9);
    let branches =
        crate::extract::split_high_throughput_branches(vec![b], &[], &ports, 45.0, &options);
    assert_eq!(branches.len(), 3);
    assert!(
        branches
            .iter()
            .all(|b| b.machine_count == 1 && b.item_inputs[0].1 <= 22.5)
    );
    assert!((branches.iter().map(|b| b.exact_machines).sum::<f64>() - 0.9).abs() < 1e-9);
    assert!((branches.iter().map(|b| b.item_inputs[0].1).sum::<f64>() - 53.29).abs() < 1e-9);
}

#[test]
fn test_long_fluid_bus_westbound_pump_direction() {
    let f_track = BusTrack {
        track_id: 0,
        resource: "water".to_string(),
        is_fluid: true,
        direction: Direction::East.as_u8(),
        rate_per_sec: 100.0,
        physical_row: 0,
        start_cut: 0,
        end_cut: 5,
        is_overflow: false,
    };
    let fluid_tracks = vec![f_track.clone()];
    let spec = BeltSpec::from_tier(BeltTier::Turbo);
    let mut bus = BusFabric::new(spec, &[], &fluid_tracks, 0, 1);
    let mut grid = GridBuilder::new();

    // Opposite demands on either side of the producer require opposing pumps.
    bus.tap_fluid(&mut grid, &f_track, 10, -100.0).unwrap();
    bus.tap_fluid(&mut grid, &f_track, 280, 45.0).unwrap();

    bus.tap_fluid(&mut grid, &f_track, 650, 35.0).unwrap();
    bus.tap_fluid(&mut grid, &f_track, 668, -55.0).unwrap();
    let empty = BTreeSet::new();
    bus.finalize(
        &mut grid,
        &[],
        &fluid_tracks,
        5,
        670,
        674,
        &empty,
        &[("water".into(), 75.0)],
        "medium-electric-pole",
    )
    .unwrap();

    let pumps: Vec<_> = grid.entities.iter().filter(|e| e.name == "pump").collect();
    assert_eq!(pumps.len(), 3);
    assert_eq!(pumps[0].direction, Some(Direction::West.as_u8()));
    assert!(
        pumps[1..]
            .iter()
            .all(|p| p.direction == Some(Direction::East.as_u8()))
    );
}

#[test]
fn staggered_rows_match_enumerated_effect_at_every_machine() {
    use metatorio_core::{
        BeaconConfig, GameState, IdWithQuality, Mechanic, ModuleConfig, RecipeMechanic,
    };
    use metatorio_data::{
        RecipeComponent,
        store::{PrototypeGroup, PrototypeStore},
    };
    use metatorio_runtime::{
        beacon_strategy::resolve_auto_beacon_plan,
        document::{AutoBeaconPlan, BeaconLayoutStrategy, FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = PrototypeStore::load(&dump).unwrap();
    let machine = IdWithQuality::new("assembling-machine-3", "normal");
    let recipe = IdWithQuality::new("automation-science-pack", "normal");
    let recipe_proto = store
        .get(PrototypeGroup::Recipe, &recipe.id)
        .unwrap()
        .component::<RecipeComponent>();
    let options = LayoutOptions {
        belt_tier: BeltTier::Turbo,
        ..Default::default()
    };
    for (strategy, expected) in [
        (BeaconLayoutStrategy::DualColumnSandwich, 8),
        (BeaconLayoutStrategy::SparseBeaconsDenseMachines, 1),
    ] {
        let plan = AutoBeaconPlan {
            strategy,
            module_config: ModuleConfig {
                modules: vec![],
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new("beacon", "normal"),
                    modules: vec![(IdWithQuality::new("speed-module", "normal"), 1)],
                    ..Default::default()
                }],
            },
        };
        let configs = resolve_auto_beacon_plan(&store, &plan, &machine.id, recipe_proto).unwrap();
        assert_eq!(configs[0].count, expected);
        assert_eq!(configs[0].share, 4.0);
        let entry = MechanicEntry {
            mechanic: Mechanic::Recipe(RecipeMechanic {
                machine: machine.clone(),
                recipe: recipe.clone(),
                module_config: ModuleConfig {
                    modules: vec![],
                    beacons: configs,
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        for n in [1, 5, 8] {
            let status = SolveStatus::Solved {
                cost: 0.0,
                flows: vec![],
                mechanics: vec![MechanicSolution {
                    mechanic: entry.id,
                    amount: n as f64,
                    rate: n as f64,
                    cost: 0.0,
                    scale: 1.0,
                    is_virtual: false,
                }],
            };
            let factory = FactoryDocument {
                mechanics: vec![entry.clone()],
                ..Default::default()
            };
            let result = crate::build_factory_blueprint(
                &factory,
                &status,
                &store,
                &ports,
                &GameState::default(),
                &options,
            )
            .unwrap();
            assert!(result.verification.passed, "{:?}", result.verification);
            let mut damaged = result.blueprint.clone();
            let tower_index = damaged
                .entities
                .iter()
                .position(|e| e.name == "beacon")
                .unwrap();
            damaged.entities.remove(tower_index);
            let check = crate::verify::verify_layout(
                &damaged,
                &options,
                Some((&result.plan, &result.layout_report)),
                Some(&ports),
                None,
            );
            assert!(!check.passed && !check.beacon_count_mismatches.is_empty());
            let entities = &result.blueprint.entities;
            let towers: Vec<_> = entities.iter().filter(|e| e.name == "beacon").collect();
            let machines: Vec<_> = entities.iter().filter(|e| e.name == machine.id).collect();
            assert_eq!(machines.len(), n);
            for m in machines {
                // Independent 3x3 footprints + 3 tiles of vanilla supply reach.
                let hits = towers
                    .iter()
                    .filter(|t| {
                        (t.position.x - m.position.x).abs() < 6.0
                            && (t.position.y - m.position.y).abs() < 6.0
                    })
                    .count();
                assert_eq!(hits, expected, "{strategy:?}, {n} machines");
            }
            for tower in towers {
                assert_eq!(tower.items.len(), 1);
                assert_eq!(tower.items[0].items.in_inventory.len(), 1);
            }
        }
    }
}

#[test]
fn kovarex_routes_gross_ingredients_and_returns_both_isotopes() {
    use metatorio_core::{GameState, IdWithQuality, Mechanic, RecipeMechanic};
    use metatorio_data::store::PrototypeStore;
    use metatorio_runtime::{
        document::{FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let store = PrototypeStore::load(&dump).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let entry = MechanicEntry {
        mechanic: Mechanic::Recipe(RecipeMechanic {
            machine: IdWithQuality::new("centrifuge", "normal"),
            recipe: IdWithQuality::new("kovarex-enrichment-process", "normal"),
            ..Default::default()
        }),
        ..Default::default()
    };
    for n in [1, 5] {
        let status = SolveStatus::Solved {
            cost: 0.0,
            flows: vec![],
            mechanics: vec![MechanicSolution {
                mechanic: entry.id,
                amount: n as f64,
                rate: n as f64,
                cost: 0.0,
                scale: 1.0,
                is_virtual: false,
            }],
        };
        let factory = FactoryDocument {
            mechanics: vec![entry.clone()],
            ..Default::default()
        };
        let options = LayoutOptions {
            double_row_threshold: 4,
            ..Default::default()
        };
        let bp = crate::build_factory_blueprint(
            &factory,
            &status,
            &store,
            &ports,
            &GameState::default(),
            &options,
        )
        .unwrap();
        assert!(bp.verification.passed, "{:?}", bp.verification);
        assert_eq!(bp.layout_report.branch_layouts[0].is_double_row, n >= 4);
        let branch = &bp.plan.branches[0];
        for (item, used, made) in [("uranium-235", 40.0, 41.0), ("uranium-238", 5.0, 2.0)] {
            let input = branch
                .item_inputs
                .iter()
                .find(|(k, _)| k == item)
                .unwrap()
                .1;
            let output = branch
                .item_outputs
                .iter()
                .find(|(k, _)| k == item)
                .unwrap()
                .1;
            assert!((input / output - used / made).abs() < 1e-9);
            assert!(
                bp.layout_report.branch_layouts[0].used_free_routing,
                "kovarex branch (n={n}) must use unified free routing"
            );
        }
        // Unified free router fuses Kovarex output filtering + priority self-loop recycling:
        // verify filtered output splitter AND priority catalyst self-loop splitters exist!
        let has_isotope_filter = bp.blueprint.entities.iter().any(|e| {
            e.name.ends_with("splitter")
                && e.filter
                    .as_ref()
                    .is_some_and(|f| f.name == "uranium-235" || f.name == "uranium-238")
        });
        assert!(
            has_isotope_filter,
            "kovarex (n={n}) must include a filtered splitter separating uranium-235 / uranium-238"
        );
        let priority_recyclers = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| {
                e.name.ends_with("splitter")
                    && e.input_priority.as_deref() == Some("left")
                    && e.output_priority.as_deref() == Some("left")
            })
            .count();
        assert!(
            priority_recyclers >= 2,
            "kovarex (n={n}) must include priority self-loop splitters for both isotopes, found {priority_recyclers}"
        );
    }
}

#[test]
fn compaction_shrinks_two_branch_bus_and_rejects_transport_mutations() {
    use crate::schema::{Blueprint, Direction::*};
    use crate::topology::{blueprint_bounds, compare_topology};
    use metatorio_core::{GameState, IdWithQuality, Mechanic, RecipeMechanic};
    use metatorio_runtime::{
        document::{FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = metatorio_data::store::PrototypeStore::load(&dump).unwrap();
    let entries: Vec<_> = ["iron-gear-wheel", "automation-science-pack"]
        .into_iter()
        .enumerate()
        .map(|(i, recipe)| {
            let mut entry = MechanicEntry::default();
            entry.id.0 = i as u64 + 1;
            entry.mechanic = Mechanic::Recipe(RecipeMechanic {
                machine: IdWithQuality::new("assembling-machine-3", "normal"),
                recipe: IdWithQuality::new(recipe, "normal"),
                ..Default::default()
            });
            entry
        })
        .collect();
    let status = SolveStatus::Solved {
        cost: 0.0,
        flows: vec![],
        mechanics: entries
            .iter()
            .zip([0.4, 4.0])
            .map(|(e, n)| MechanicSolution {
                mechanic: e.id,
                amount: n,
                rate: n,
                cost: 0.0,
                scale: 1.0,
                is_virtual: false,
            })
            .collect(),
    };
    let factory = FactoryDocument {
        mechanics: entries,
        ..Default::default()
    };
    let opt = LayoutOptions::default();
    let output = crate::build_factory_blueprint(
        &factory,
        &status,
        &store,
        &ports,
        &GameState::default(),
        &opt,
    )
    .unwrap();
    let (reference, _) = crate::layout::reference_layout(&output.plan, &ports, &opt).unwrap();
    let (compact, _) = generate_main_bus_blueprint(&output.plan, &ports, &opt).unwrap();
    let same = |a: &Blueprint, b: &Blueprint| compare_topology(a, b, &output.plan, &ports, &opt);
    let width = |b| {
        let (l, _, r, _) = blueprint_bounds(b, &output.plan, &opt).unwrap();
        r - l + 1
    };
    assert!(width(&compact) < width(&reference));
    assert!(output.verification.passed, "{:?}", output.verification);
    assert!(same(&reference, &compact).is_ok());
    let mut wrong = compact;
    let splitter = wrong
        .entities
        .iter_mut()
        .find(|e| e.name.ends_with("splitter"))
        .unwrap();
    splitter.direction = Some((splitter.direction.unwrap_or(0) + 8) % 16);
    assert!(same(&reference, &wrong).is_err());

    let spec = opt.effective_belt_spec();
    let mut belt_grid = GridBuilder::new();
    belt_grid.place_belt_spec(&spec, 0, 0, East).unwrap();
    belt_grid
        .place_underground_spec(&spec, 1, 0, East, "input")
        .unwrap();
    belt_grid
        .place_underground_spec(&spec, 5, 0, East, "output")
        .unwrap();
    belt_grid.place_belt_spec(&spec, 6, 0, East).unwrap();
    belt_grid.place_belt_spec(&spec, 6, 1, North).unwrap();
    let mut conveyor = Blueprint::new("belts", None, vec![]);
    conveyor.entities = belt_grid.entities;
    assert_eq!(same(&conveyor, &conveyor).unwrap().belt_connections, 4);
    let mut wrong_side = conveyor.clone();
    wrong_side.entities[4].position.y -= 2.0;
    wrong_side.entities[4].direction = Some(South.as_u8());
    assert!(same(&conveyor, &wrong_side).is_err());
    let mut wrong_tunnel = conveyor.clone();
    wrong_tunnel.entities[2].position.y += 1.0;
    assert!(same(&conveyor, &wrong_tunnel).is_err());

    // Keep machine counts and pipe counts identical while breaking physical connectivity.
    let mut grid = GridBuilder::new();
    grid.place_pipe(0, 0).unwrap();
    grid.place_pump(1, 0, East).unwrap();
    grid.place_pipe(3, 0).unwrap();
    grid.place_pipe_to_ground(4, 0, West).unwrap();
    grid.place_pipe_to_ground(14, 0, East).unwrap();
    grid.place_pipe(15, 0).unwrap();
    let mut fluid = Blueprint::new("pipes", None, vec![]);
    fluid.entities = grid.entities;
    assert_eq!(same(&fluid, &fluid).unwrap().pipe_connections, 5);
    let mut wrong = fluid.clone();
    wrong.entities[1].direction = Some(West.as_u8());
    assert!(same(&fluid, &wrong).is_err());
    let mut too_far = fluid.clone();
    for e in &mut too_far.entities[4..] {
        e.position.x += 1.0;
    }
    assert!(same(&fluid, &too_far).is_err());
    let mut disconnected = fluid.clone();
    disconnected.entities[5].position.y += 1.0;
    assert!(same(&fluid, &disconnected).is_err());
}

#[test]
fn test_logistics_catalog_from_prototype_store() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dump_path = manifest_dir.join("../../assets/data-raw-dump.json");
    let text = std::fs::read_to_string(&dump_path).expect("read data-raw-dump.json");
    let raw: serde_json::Value = serde_json::from_str(&text).expect("parse json");
    let store = metatorio_data::store::PrototypeStore::load(&raw).expect("load store");
    let ports = crate::fluid_ports::FluidPortRegistry::from_raw_dump(&raw);

    let catalog = crate::catalog::LogisticsCatalog::from_store(&store, &ports, None);
    // Highest belt must be turbo-transport-belt (60/s, gap 10) purely from PrototypeStore!
    let best = catalog.best_belt().expect("at least one belt family");
    assert_eq!(best.belt_name, "turbo-transport-belt");
    assert!((best.base_items_per_sec - 60.0).abs() < 1e-6);
    assert_eq!(best.max_underground_gap, 10);
    assert_eq!(catalog.belts.len(), 4);

    // Electric poles resolved from ElectricPoleComponent!
    let med = catalog.pole_by_name("medium-electric-pole").expect("medium pole");
    assert!((med.wire_reach - 9.0).abs() < 1e-6);
    assert!((med.supply_radius - 3.5).abs() < 1e-6);
    let sub = catalog.pole_by_name("substation").expect("substation");
    assert!((sub.wire_reach - 18.0).abs() < 1e-6);
    assert!((sub.supply_radius - 9.0).abs() < 1e-6);
    assert!(sub.branch_supply_step() > med.branch_supply_step());

    // Stacked output (stack_size = 4) must automatically select stack-inserter!
    let (opts, warns) = crate::layout::LayoutOptions::from_catalog(&catalog, None, 4, None);
    assert!(warns.is_empty(), "unexpected warnings: {warns:?}");
    assert_eq!(opts.belt_stack_size, 4);
    assert_eq!(opts.output_inserter_name.as_deref(), Some("stack-inserter"));
    assert!((opts.effective_belt_spec().items_per_sec - 240.0).abs() < 1e-6);

    // Direct-drop and mirroring detected purely from CraftingMachineComponent!
    assert!(crate::catalog::is_direct_drop_machine(&store, "recycler"));
    assert!(!crate::catalog::is_direct_drop_machine(&store, "assembling-machine-3"));
    assert!(crate::catalog::can_mirror_machine(&store, "oil-refinery"));
    assert!(crate::catalog::can_mirror_machine(&store, "electromagnetic-plant"));

    // Mirrored fluid port calculation flips East <-> West on electromagnetic-plant!
    let in_ports = ports.input_ports("electromagnetic-plant");
    let p0 = in_ports[0];
    let ((tx_norm, _), dir_norm) =
        crate::fluid_ports::external_pipe_tile_mirrored(10, 10, 4, 4, crate::schema::Direction::North, false, p0);
    let ((tx_mir, _), dir_mir) =
        crate::fluid_ports::external_pipe_tile_mirrored(10, 10, 4, 4, crate::schema::Direction::North, true, p0);
    assert_ne!(tx_norm, tx_mir);
    assert_eq!(dir_norm.opposite(), dir_mir);
}

fn load_test_dump_store_and_ports() -> (metatorio_data::store::PrototypeStore, FluidPortRegistry) {
    let dump_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/data-raw-dump.json");
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&dump_path).expect("read dump"))
            .expect("parse dump");
    let store = metatorio_data::store::PrototypeStore::load(&raw).expect("load PrototypeStore");
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    (store, ports)
}

fn grid_to_bp(label: &str, grid: GridBuilder) -> crate::Blueprint {
    crate::Blueprint {
        item: "blueprint".to_string(),
        label: Some(label.to_string()),
        description: None,
        icons: Vec::new(),
        entities: grid.entities,
        wires: Vec::new(),
        version: crate::FACTORIO_2_1_VERSION,
    }
}

#[test]
fn underground_pairing_reports_shadowed_inputs_and_orphaned_outputs() {
    let options = LayoutOptions::default();
    let spec = options.effective_belt_spec();
    let mut grid = GridBuilder::new();
    for (x, kind) in [(0, "input"), (2, "input"), (4, "output"), (12, "output")] {
        grid.place_underground_spec(&spec, x, 0, Direction::East, kind).unwrap();
    }
    let bp = grid_to_bp("underground-pairing", grid);
    let check = crate::verify_blueprint(&bp, &options);
    assert_eq!(check.unpaired_undergrounds.len(), 2, "{check:?}");
    assert!(check.unpaired_undergrounds[0].contains("input at (0,0)"));
    assert!(check.unpaired_undergrounds[1].contains("output at (12,0)"));
    assert!(!check.passed);
}

#[test]
fn test_verify_pipeline_extent_hard_gate() {
    let (_store, ports) = load_test_dump_store_and_ports();
    assert_eq!(ports.pipeline_extent(), 320);

    // 1. Unpumped 350-tile pipe run MUST fail the Factorio 2.1 pipeline_extent hard gate!
    let mut grid = GridBuilder::new();
    for x in 0..350 {
        grid.place_pipe(x, 0).unwrap();
    }
    let bp_bad = grid_to_bp("pipe-350-unpumped", grid);
    let opt = LayoutOptions::default();
    let rep_bad = crate::verify_blueprint_with_prototypes(&bp_bad, &opt, &ports);
    assert!(
        !rep_bad.passed && rep_bad.pipeline_extent_exceeded.is_some(),
        "350-tile unpumped pipe must fail hard gate, got max_pipe_extent={}",
        rep_bad.max_pipe_extent
    );
    assert!(rep_bad.max_pipe_extent >= 349);

    // 2. Splitting the 350-tile run with a powered pump at x=175 MUST pass!
    let mut grid2 = GridBuilder::new();
    for x in 0..175 {
        grid2.place_pipe(x, 0).unwrap();
    }
    grid2.place_pump(175, 0, Direction::East).unwrap();
    grid2.place_pole_if_free("medium-electric-pole", 175, 1).unwrap();
    for x in 177..350 {
        grid2.place_pipe(x, 0).unwrap();
    }
    let bp_ok = grid_to_bp("pipe-350-pumped", grid2);
    let rep_ok = crate::verify_blueprint_with_prototypes(&bp_ok, &opt, &ports);
    assert!(
        rep_ok.passed && rep_ok.pipeline_extent_exceeded.is_none(),
        "pumped 350-tile pipe must pass, got err={:?}, unpowered={:?}",
        rep_ok.pipeline_extent_exceeded,
        rep_ok.unpowered_entities
    );
    assert!(rep_ok.max_pipe_extent <= 180);
}

#[test]
fn test_substation_2x2_layout_and_verify() {
    let (store, ports) = load_test_dump_store_and_ports();
    let catalog = crate::LogisticsCatalog::from_store(&store, &ports, None);

    let sub = catalog
        .poles
        .iter()
        .find(|p| p.name == "substation")
        .expect("substation in catalog");
    assert_eq!(sub.footprint, (2, 2));
    assert!(sub.supply_radius >= 9.0);
    assert!(sub.wire_reach >= 18.0);
    assert!(sub.branch_supply_step() >= 14);
    assert!(sub.bus_wire_step() >= 14);

    // Verify PrototypeStore footprint & electric check on a substation-powered assembly line.
    let (opt, _warnings) = LayoutOptions::from_catalog(&catalog, None, 1, Some("substation"));
    assert_eq!(opt.pole_name, "substation");
    assert!(opt.pole_supply_radius >= 9);
    assert!(opt.pole_wire_reach >= 18.0);

    let bp = crate::Blueprint {
        item: "blueprint".to_string(),
        label: Some("substation-test".to_string()),
        description: None,
        icons: Vec::new(),
        entities: vec![
            crate::schema::BlueprintEntity {
                entity_number: 1,
                name: "assembling-machine-3".to_string(),
                position: crate::schema::Position { x: 1.5, y: 1.5 },
                direction: None,
                mirror: None,
                quality: None,
                recipe: Some("iron-gear-wheel".to_string()),
                recipe_quality: None,
                io_type: None,
                input_priority: None,
                output_priority: None,
                filter: None,
                use_filters: None,
                override_stack_size: None,
                filters: Vec::new(),
                items: Vec::new(),
                infinity_settings: None,
                control_behavior: None,
            },
            crate::schema::BlueprintEntity {
                entity_number: 2,
                name: "substation".to_string(),
                position: crate::schema::Position { x: 5.0, y: 1.0 },
                direction: None,
                mirror: None,
                quality: None,
                recipe: None,
                recipe_quality: None,
                io_type: None,
                input_priority: None,
                output_priority: None,
                filter: None,
                use_filters: None,
                override_stack_size: None,
                filters: Vec::new(),
                items: Vec::new(),
                infinity_settings: None,
                control_behavior: None,
            },
        ],
        wires: Vec::new(),
        version: crate::FACTORIO_2_1_VERSION,
    };
    let rep = crate::verify::verify_layout(&bp, &opt, None, Some(&ports), Some(&store));
    assert!(
        rep.passed,
        "substation 2x2 verification failed: collisions={:?}, unpowered={:?}",
        rep.tile_collisions, rep.unpowered_entities
    );
}

#[test]
fn test_mirrorable_fluid_machine_ports() {
    let (store, ports) = load_test_dump_store_and_ports();

    assert!(crate::catalog::can_mirror_machine(&store, "electromagnetic-plant"));
    assert!(crate::catalog::can_mirror_machine(&store, "foundry"));
    assert!(crate::catalog::can_mirror_machine(&store, "oil-refinery"));

    // Verify mirrored port flips horizontally around machine center while keeping Y identical.
    let em_ports = ports.ports_for("electromagnetic-plant");
    assert!(!em_ports.is_empty());
    let p0 = &em_ports[0];
    let (normal, _) = crate::fluid_ports::external_pipe_tile(10, 20, 4, 4, Direction::North, p0);
    let (mirrored, _) = crate::fluid_ports::external_pipe_tile_mirrored(10, 20, 4, 4, Direction::North, true, p0);
    assert_eq!(normal.1, mirrored.1, "horizontal mirror must preserve Y coordinate");
}

#[test]
fn test_cold_start_scc_detection_gleba_and_kovarex() {
    use std::collections::BTreeMap;
    let mk = |idx: usize, recipe: &str, ins: Vec<(&str, f64)>, outs: Vec<(&str, f64)>| BranchSpec {
        index: idx,
        recipe: recipe.to_string(),
        recipe_quality: "normal".to_string(),
        machine: "biochamber".to_string(),
        machine_quality: "normal".to_string(),
        footprint: (3, 3),
        is_direct_drop: false,
        machine_count: 1,
        exact_machines: 1.0,
        can_mirror: true,
        machine_modules: Vec::new(),
        catalyst_items: Vec::new(),
        beacon: None,
        is_spoil_buffer: false,
        item_inputs: ins.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        item_outputs: outs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
    };
    let branches = vec![
        // Gleba bioflux <-> nutrients mutual cycle
        mk(0, "bioflux", vec![("yumako-mash", 2.0), ("jelly", 2.0), ("nutrients", 0.2)], vec![("bioflux", 1.5)]),
        mk(1, "nutrients-from-bioflux", vec![("bioflux", 0.5), ("nutrients", 0.1)], vec![("nutrients", 8.0)]),
        // Pentapod egg self-loop
        mk(2, "pentapod-egg", vec![("pentapod-egg", 0.5), ("nutrients", 1.0)], vec![("pentapod-egg", 1.0)]),
        // Downstream consumer (not in any cycle)
        mk(3, "agricultural-science-pack", vec![("bioflux", 1.0), ("pentapod-egg", 0.5)], vec![("agricultural-science-pack", 1.0)]),
    ];
    let ext_items = BTreeMap::from([("yumako-mash".to_string(), 2.0), ("jelly".to_string(), 2.0)]);
    let ext_fluids = BTreeMap::new();
    let loops = crate::extract::detect_cold_start_loops(&branches, &ext_items, &ext_fluids);
    assert_eq!(loops.len(), 2, "expected bioflux<->nutrients and pentapod-egg loops, got: {loops:?}");
    assert!(loops.iter().any(|l| l.recipes == vec!["bioflux", "nutrients-from-bioflux"]));
    assert!(loops.iter().any(|l| l.recipes == vec!["pentapod-egg"] && l.suggested_seed == "pentapod-egg"));

    let mut supplied = branches.clone();
    supplied.push(mk(
        4,
        "starter",
        vec![("yumako-mash", 1.)],
        vec![("nutrients", 1.)],
    ));
    let remaining = crate::extract::detect_cold_start_loops(&supplied, &ext_items, &ext_fluids);
    assert_eq!(
        remaining.len(),
        1,
        "independent sources can start a closed cycle"
    );
    assert_eq!(remaining[0].suggested_seed, "pentapod-egg");

    let mut rare = mk(
        5,
        "pentapod-egg",
        vec![("pentapod-egg@rare", 1.)],
        vec![("pentapod-egg@rare", 2.)],
    );
    rare.recipe_quality = "rare".into();
    supplied.push(rare);
    let separate = crate::extract::detect_cold_start_loops(&supplied, &ext_items, &ext_fluids);
    assert_eq!(
        separate.len(),
        2,
        "quality variants must be primed separately"
    );
    assert_eq!(separate[1].suggested_seed, "pentapod-egg@rare");
    supplied.push(mk(
        6,
        "no-free-lunch",
        vec![("pentapod-egg@rare", 0.1)],
        vec![("pentapod-egg", 1.)],
    ));
    assert_eq!(
        crate::extract::detect_cold_start_loops(&supplied, &ext_items, &ext_fluids).len(),
        2
    );
}

#[test]
fn test_shared_beacon_column_between_adjacent_branches() {
    let (store, ports) = load_test_dump_store_and_ports();
    let geo = metatorio_runtime::beacon_strategy::BeaconRow::new(3, 3, (3, 3), 3, true)
        .for_config(8, 1.0)
        .expect("8-beacon dual-sided geometry");
    let mk_bc = || crate::extract::BranchBeaconSpec {
        beacon: "beacon".to_string(),
        quality: "normal".to_string(),
        count_per_machine: 8,
        geometry: Some(geo),
        share: 1.0,
        modules_per_beacon: vec![("speed-module-3".to_string(), "normal".to_string()); 2],
    };
    let branches = vec![
        BranchSpec {
            index: 0,
            recipe: "iron-gear-wheel".to_string(),
            recipe_quality: "normal".to_string(),
            machine: "assembling-machine-3".to_string(),
            machine_quality: "normal".to_string(),
            footprint: (3, 3),
            is_direct_drop: false,
            can_mirror: false,
            machine_count: 1,
            exact_machines: 1.0,
            machine_modules: Vec::new(),
            beacon: Some(mk_bc()),
            is_spoil_buffer: false,
            item_inputs: vec![("iron-plate".to_string(), 10.0)],
            item_outputs: vec![("iron-gear-wheel".to_string(), 5.0)],
            catalyst_items: Vec::new(),
            fluid_inputs: Vec::new(),
            fluid_outputs: Vec::new(),
        },
        BranchSpec {
            index: 1,
            recipe: "copper-cable".to_string(),
            recipe_quality: "normal".to_string(),
            machine: "assembling-machine-3".to_string(),
            machine_quality: "normal".to_string(),
            footprint: (3, 3),
            is_direct_drop: false,
            can_mirror: false,
            machine_count: 1,
            exact_machines: 1.0,
            machine_modules: Vec::new(),
            beacon: Some(mk_bc()),
            is_spoil_buffer: false,
            item_inputs: vec![("copper-plate".to_string(), 5.0)],
            item_outputs: vec![("copper-cable".to_string(), 10.0)],
            catalyst_items: Vec::new(),
            fluid_inputs: Vec::new(),
            fluid_outputs: Vec::new(),
        },
    ];
    let ext_items = std::collections::BTreeMap::from([
        ("iron-plate".to_string(), 10.0),
        ("copper-plate".to_string(), 5.0),
    ]);
    let tgt_items = std::collections::BTreeMap::from([
        ("iron-gear-wheel".to_string(), 5.0),
        ("copper-cable".to_string(), 10.0),
    ]);
    let empty = std::collections::BTreeMap::new();
    let bus_opt = crate::bus_opt::build_optimized_bus_tracks(
        &branches, &ext_items, &tgt_items, &empty, &empty, &empty, &empty, 45.0, 0.0, 0.0,
    );
    let plan = BusPlan {
        name: "shared-beacon-test".to_string(),
        branches,
        bus_items: vec![
            ("iron-plate".to_string(), 10.0),
            ("copper-plate".to_string(), 5.0),
            ("iron-gear-wheel".to_string(), 5.0),
            ("copper-cable".to_string(), 10.0),
        ],
        fluid_temperatures: Default::default(),
        bus_fluids: Vec::new(),
        external_items: ext_items.into_iter().collect(),
        external_fluids: Vec::new(),
        target_outputs: tgt_items.into_iter().collect(),
        overflow_items: Vec::new(),
        overflow_fluids: Vec::new(),
        terrain_demand_items: Vec::new(),
        terrain_demand_fluids: Vec::new(),
        converted_terrain_mechanics: Vec::new(),
        bus_opt,
        cold_start_loops: Vec::new(),
    };
    let mut opt = LayoutOptions::default();
    opt.keep_bus_straight = true;
    let (bp, report) = generate_main_bus_blueprint(&plan, &ports, &opt).expect("generate shared beacon bp");
    // 2 branches x 8 beacons would be 16 without sharing; with shared center column it is 12!
    let placed_beacons = bp.entities.iter().filter(|e| e.name == "beacon").count();
    assert_eq!(placed_beacons, 12, "adjacent dual-sided beacon branches should share center column (12 instead of 16)");
    let ver = crate::verify::verify_layout(&bp, &opt, Some((&plan, &report)), Some(&ports), Some(&store));
    assert!(
        ver.passed,
        "shared beacon blueprint failed verification: collisions={:?}, unpowered={:?}, mismatches={:?}, uncovered={:?}",
        ver.tile_collisions, ver.unpowered_entities, ver.beacon_count_mismatches, ver.uncovered_beacons
    );
}

#[test]
fn test_double_row_mirrored_ew_fluid_and_flush_pipe() {
    let (store, ports) = load_test_dump_store_and_ports();
    // 4x electromagnetic-plant with 1 West fluid input & 0 solid inputs -> double-row mirrored + flush side pipes!
    let branches = vec![BranchSpec {
        index: 0,
        recipe: "superconductor".to_string(),
        recipe_quality: "normal".to_string(),
        machine: "electromagnetic-plant".to_string(),
        machine_quality: "normal".to_string(),
        footprint: (4, 4),
        is_direct_drop: false,
        can_mirror: crate::catalog::can_mirror_machine(&store, "electromagnetic-plant"),
        machine_count: 4,
        exact_machines: 4.0,
        machine_modules: Vec::new(),
        beacon: None,
        is_spoil_buffer: false,
        item_inputs: Vec::new(),
        item_outputs: vec![("superconductor".to_string(), 4.0)],
        catalyst_items: Vec::new(),
        fluid_inputs: vec![("light-oil".to_string(), 20.0)],
        fluid_outputs: Vec::new(),
    }];
    let ext_fluids = std::collections::BTreeMap::from([("light-oil".to_string(), 20.0)]);
    let tgt_items = std::collections::BTreeMap::from([("superconductor".to_string(), 4.0)]);
    let empty = std::collections::BTreeMap::new();
    let bus_opt = crate::bus_opt::build_optimized_bus_tracks(
        &branches, &empty, &tgt_items, &empty, &ext_fluids, &empty, &empty, 45.0, 0.0, 0.0,
    );
    let plan = BusPlan {
        name: "mirrored-ew-fluid-test".to_string(),
        branches,
        bus_items: vec![("superconductor".to_string(), 4.0)],
        fluid_temperatures: Default::default(),
        bus_fluids: vec![("light-oil".to_string(), 20.0)],
        external_items: Vec::new(),
        external_fluids: ext_fluids.into_iter().collect(),
        target_outputs: tgt_items.into_iter().collect(),
        overflow_items: Vec::new(),
        overflow_fluids: Vec::new(),
        terrain_demand_items: Vec::new(),
        terrain_demand_fluids: Vec::new(),
        converted_terrain_mechanics: Vec::new(),
        bus_opt,
        cold_start_loops: Vec::new(),
    };
    let mut opt = LayoutOptions::default();
    opt.keep_bus_straight = true;
    opt.double_row_threshold = 4;
    let (bp, report) = generate_main_bus_blueprint(&plan, &ports, &opt).expect("generate mirrored fluid bp");
    let mirrored_cnt = bp
        .entities
        .iter()
        .filter(|e| e.name == "electromagnetic-plant" && e.mirror == Some(true))
        .count();
    assert_eq!(mirrored_cnt, 2, "right column of 4-machine double-row EM-plant must have mirror=true");
    let ver = crate::verify::verify_layout(&bp, &opt, Some((&plan, &report)), Some(&ports), Some(&store));
    assert!(
        ver.passed,
        "mirrored double-row fluid bp failed verification: collisions={:?}, unpowered={:?}",
        ver.tile_collisions, ver.unpowered_entities
    );
}

#[test]
fn test_pathfinder_free_splitter_merge_and_filter() {
    let spec = LayoutOptions::default().effective_belt_spec();
    let mut grid = GridBuilder::new();
    let reserved = std::collections::HashSet::new();

    // 1. Place a free 1-in-2-out filtered splitter inside the channel
    let (fx, fy) = crate::pathfinder::find_free_splitter_spot(
        &grid,
        Direction::North,
        5,
        4,
        1,
        12,
        2,
        8,
        &reserved,
        &[],
    )
    .expect("find free filter splitter spot");
    let fsp = crate::pathfinder::ChannelSplitter {
        x: fx,
        y: fy,
        dir: Direction::North,
        input_priority: None,
        output_priority: Some("left".into()),
        filter: Some(crate::schema::SignalId {
            signal_type: Some("item".into()),
            name: "holmium-ore".into(),
            quality: None,
        }),
    };
    crate::pathfinder::emit_channel_splitters(&mut grid, &spec, std::slice::from_ref(&fsp)).unwrap();

    // 2. Route source -> filter splitter input, and both filtered/unfiltered outputs -> top terminals!
    let in_pins = fsp.input_pins();
    let out_pins = fsp.output_pins();
    let nets = vec![
        crate::pathfinder::ChannelNet {
            start: (3, 9),
            start_dir: Direction::North,
            end: in_pins[0],
            end_dir: Direction::North,
        },
        crate::pathfinder::ChannelNet {
            start: out_pins[0],
            start_dir: Direction::North,
            end: (2, 0),
            end_dir: Direction::North,
        },
        crate::pathfinder::ChannelNet {
            start: out_pins[1],
            start_dir: Direction::North,
            end: (9, 0),
            end_dir: Direction::North,
        },
    ];
    let routed = crate::pathfinder::route_channel_nets(&grid, &spec, &nets, &[], 0, 14, 0, 9)
        .expect("PathFinder must converge around free filter splitter");
    crate::pathfinder::emit_routed_nets(&mut grid, &spec, &routed).unwrap();

    let bp = grid_to_bp("free-filter-splitter-test", grid);
    let sp_ent = bp.entities.iter().find(|e| e.name == spec.splitter_name).expect("splitter emitted");
    assert_eq!(sp_ent.filter.as_ref().map(|f| f.name.as_str()), Some("holmium-ore"));
    let ver = crate::verify_blueprint(&bp, &LayoutOptions::default());
    assert!(ver.tile_collisions.is_empty(), "zero collisions expected: {:?}", ver.tile_collisions);
}

#[test]
fn test_partition_bus_router_free_deformation_and_compaction() {
    let spec = LayoutOptions::default().effective_belt_spec();
    let mut grid = GridBuilder::new();
    // 3 active tracks inside partition x=0..=16:
    // - Track 0 (y=0): West -> East pass-through WITH branch tap at x=6 (needs free T-splitter!)
    // - Track 1 (y=1): West -> branch termination at x=9 (0 splitters! free 90-degree bend!)
    // - Track 2 (y=2): branch launch at x=12 -> East (0 splitters! free 90-degree launch!)
    let tracks = vec![
        crate::pathfinder::PartitionBusTrackSpec {
            y_row: 0,
            dir: Direction::East,
            has_west_anchor: true,
            has_east_anchor: true,
            branch_x: 6,
            is_branch_input: true,
            is_overflow: false,
        },
        crate::pathfinder::PartitionBusTrackSpec {
            y_row: 1,
            dir: Direction::East,
            has_west_anchor: true,
            has_east_anchor: false,
            branch_x: 9,
            is_branch_input: true,
            is_overflow: false,
        },
        crate::pathfinder::PartitionBusTrackSpec {
            y_row: 2,
            dir: Direction::East,
            has_west_anchor: false,
            has_east_anchor: true,
            branch_x: 12,
            is_branch_input: false,
            is_overflow: false,
        },
    ];
    let sol = crate::pathfinder::route_partition_bus_compact(&grid, &spec, &tracks, &[], &[], 0, 16, 0, 4, 10)
        .expect("PartitionBusRouter must converge to minimum height");
    // Only Track 0 needed a T-splitter; Tracks 1 & 2 routed with 0 splitters!
    assert_eq!(sol.splitters.len(), 1, "only pass-through T-junction needs a splitter");
    assert!(sol.best_y_bottom <= 6, "expected tight vertical compaction, got y_bot={}", sol.best_y_bottom);

    crate::pathfinder::emit_channel_splitters(&mut grid, &spec, &sol.splitters).unwrap();
    crate::pathfinder::emit_routed_nets(&mut grid, &spec, &sol.nets).unwrap();
    let bp = grid_to_bp("partition-bus-compact-test", grid);
    let ver = crate::verify_blueprint(&bp, &LayoutOptions::default());
    assert!(ver.tile_collisions.is_empty(), "zero collisions expected: {:?}", ver.tile_collisions);
}

#[test]
fn test_from_catalog_yellow_belt_uses_zero_red_belts() {
    use metatorio_core::{GameState, IdWithQuality, Mechanic, RecipeMechanic};
    use metatorio_runtime::{
        document::{FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = metatorio_data::store::PrototypeStore::load(&dump).unwrap();
    let catalog = crate::catalog::LogisticsCatalog::from_store(&store, &ports, None);
    let (opts, _warnings) = LayoutOptions::from_catalog(&catalog, Some("transport-belt"), 1, None);
    assert_eq!(opts.belt_tier, BeltTier::Yellow);
    assert_eq!(opts.effective_belt_spec().belt_name, "transport-belt");

    let entries: Vec<_> = ["iron-gear-wheel", "automation-science-pack"]
        .into_iter()
        .enumerate()
        .map(|(i, recipe)| {
            let mut entry = MechanicEntry::default();
            entry.id.0 = i as u64 + 1;
            entry.mechanic = Mechanic::Recipe(RecipeMechanic {
                machine: IdWithQuality::new("assembling-machine-1", "normal"),
                recipe: IdWithQuality::new(recipe, "normal"),
                ..Default::default()
            });
            entry
        })
        .collect();
    let status = SolveStatus::Solved {
        cost: 0.0,
        flows: vec![],
        mechanics: entries
            .iter()
            .zip([0.4, 4.0])
            .map(|(e, n)| MechanicSolution {
                mechanic: e.id,
                amount: n,
                rate: n,
                cost: 0.0,
                scale: 1.0,
                is_virtual: false,
            })
            .collect(),
    };
    let factory = FactoryDocument {
        mechanics: entries,
        ..Default::default()
    };
    let out = crate::build_factory_blueprint(
        &factory,
        &status,
        &store,
        &ports,
        &GameState::default(),
        &opts,
    )
    .expect("yellow-belt blueprint build failed");
    assert!(
        out.verification.passed,
        "yellow-belt verification failed: {:?}",
        out.verification
    );
    let wrong_belts: Vec<_> = out
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            e.name.starts_with("fast-")
                && (e.name.ends_with("belt") || e.name.ends_with("splitter"))
        })
        .map(|e| e.name.as_str())
        .collect();
    assert!(
        wrong_belts.is_empty(),
        "Expected 0 red belts when yellow belt requested via from_catalog, found: {:?}",
        wrong_belts
    );
}

fn rebuild_test_tracks(plan: &mut BusPlan) {
    let empty = Default::default();
    plan.bus_opt = crate::bus_opt::build_optimized_bus_tracks(
        &plan.branches,
        &plan.external_items.iter().cloned().collect(),
        &plan.target_outputs.iter().cloned().collect(),
        &empty,
        &plan.external_fluids.iter().cloned().collect(),
        &empty,
        &empty,
        30.0,
        0.0,
        0.0,
    );
}

#[test]
fn double_row_filters_keep_all_products_connected() {
    let registry = load_registry();
    for (inputs, outputs, keep_bus_straight) in
        [(1, 2, false), (2, 6, false), (2, 6, true), (1, 7, true)]
    {
        let mut plan = many_plan(inputs, 6);
        plan.target_outputs = (0..outputs).map(|i| (format!("out-{i}"), 1.0)).collect();
        plan.branches[0].item_outputs = plan.target_outputs.clone();
        rebuild_test_tracks(&mut plan);
        let options = LayoutOptions {
            keep_bus_straight,
            ..Default::default()
        };
        let (bp, report) = generate_main_bus_blueprint(&plan, &registry, &options)
            .unwrap_or_else(|error| panic!("{inputs} inputs, {outputs} outputs, straight={keep_bus_straight}: {error}"));
        assert!(report.branch_layouts[0].is_double_row);
        let check = crate::verify::verify_layout(
            &bp,
            &options,
            Some((&plan, &report)),
            Some(&registry),
            None,
        );
        assert!(
            check.passed,
            "{inputs} inputs, {outputs} outputs: {check:?}"
        );
    }
}

#[test]
fn topology_detects_wrong_filter_and_disconnected_product() {
    let registry = load_registry();
    let mut plan = many_plan(2, 6);
    plan.target_outputs.push(("byproduct".into(), 1.0));
    plan.branches[0].item_outputs = plan.target_outputs.clone();
    rebuild_test_tracks(&mut plan);
    let options = LayoutOptions {
        keep_bus_straight: true,
        ..Default::default()
    };
    let (reference, report) = generate_main_bus_blueprint(&plan, &registry, &options).unwrap();
    let verify = |bp: &crate::Blueprint| {
        crate::topology::verify_item_transport(bp, &plan, &report, &registry, &options)
    };
    assert!(verify(&reference).is_empty());

    let mut crossed = reference.clone();
    let filter = crossed
        .entities
        .iter_mut()
        .find_map(|entity| entity.filter.as_mut())
        .unwrap();
    filter.name = if filter.name == "out" {
        "byproduct".into()
    } else {
        "out".into()
    };
    assert!(
        verify(&crossed)
            .iter()
            .any(|error| error.contains("can enter")),
        "{:?}",
        verify(&crossed)
    );

    let mut severed = reference;
    let splitter_id = severed
        .entities
        .iter()
        .find(|entity| entity.filter.is_some())
        .unwrap()
        .entity_number;
    severed.entities.retain(|entity| entity.entity_number != splitter_id);
    assert!(
        verify(&severed)
            .iter()
            .any(|error| error.contains("cannot reach")),
        "{:?}",
        verify(&severed)
    );
}

#[test]
fn free_partition_keeps_the_fluid_adapter_connected() {
    let registry = load_registry();
    let mut plan = many_plan(1, 1);
    for (i, rate) in [(0, 5.0), (1, 17.5), (2, 17.5)] {
        if i > 0 {
            plan.branches.push(plan.branches[0].clone());
        }
        let branch = &mut plan.branches[i];
        branch.index = i;
        branch.item_inputs[0].1 = rate;
        branch.item_outputs = vec![(format!("out-{i}"), 1.0)];
    }
    let first = &mut plan.branches[0];
    first.recipe = "plastic-bar".into();
    first.machine = "chemical-plant".into();
    first.fluid_inputs = vec![("petroleum-gas".into(), 2.0)];
    plan.external_items[0].1 = 40.0;
    plan.external_fluids = first.fluid_inputs.clone();
    plan.target_outputs = plan
        .branches
        .iter()
        .flat_map(|branch| branch.item_outputs.clone())
        .collect();
    rebuild_test_tracks(&mut plan);
    let options = LayoutOptions::default();
    let (bp, report) = generate_main_bus_blueprint(&plan, &registry, &options).unwrap();
    assert!(report.routing_fallback.is_none());
    crate::topology::assert_fluid_supply(
        &bp,
        &plan,
        &report,
        &registry,
        &options,
        "chemical-plant",
    );
}

#[test]
fn ordinary_westbound_taps_leave_capacity_for_later_consumers() {
    let spec = BeltSpec::from_tier(BeltTier::Red);
    for overflow in [false, true] {
        let tracks = [BusTrack {
            track_id: 0,
            resource: "electronic-circuit".into(),
            is_fluid: false,
            direction: Direction::West.as_u8(),
            rate_per_sec: 10.0,
            physical_row: 0,
            start_cut: 0,
            end_cut: 2,
            is_overflow: overflow,
        }];
        let mut bus = BusFabric::new(spec.clone(), &tracks, &[], 1, 0);
        let mut grid = GridBuilder::new();
        bus.tap_item(&mut grid, &tracks[0], 6, false).unwrap();
        let splitter = grid.entity_at(7, bus.item_row_y(0)).unwrap();
        assert_eq!(splitter.name, spec.splitter_name);
        assert_eq!(splitter.output_priority.as_deref(), overflow.then_some("left"));
    }
}

#[test]
fn bus_passes_under_the_turn_belt_of_a_neighboring_feed() {
    let spec = BeltSpec::from_tier(BeltTier::Red);
    let tracks = ["concrete", "copper-cable"].map(|resource| BusTrack {
        track_id: usize::from(resource == "copper-cable"),
        resource: resource.into(),
        is_fluid: false,
        direction: Direction::East.as_u8(),
        rate_per_sec: 1.0,
        physical_row: usize::from(resource == "copper-cable"),
        start_cut: 0,
        end_cut: 1,
        is_overflow: false,
    });
    let mut bus = BusFabric::new(spec, &tracks, &[], 2, 0);
    let mut grid = GridBuilder::new();
    bus.feed_item(&mut grid, &tracks[0], 6).unwrap();
    let exports = tracks.iter().map(|track| track.resource.clone()).collect();
    let (lanes, _) = bus.finalize(&mut grid, &tracks, &[], 1, 15, 15, &exports, &[], "medium-electric-pole").unwrap();
    let y = bus.item_row_y(1);
    assert_eq!(grid.entity_at(5, y).unwrap().io_type.as_deref(), Some("input"));
    assert_eq!(grid.entity_at(9, y).unwrap().io_type.as_deref(), Some("output"));
    let feed = grid.entity_at(6, y).unwrap().entity_number;
    assert!(lanes[1].belt_checkpoints.iter().all(|&(id, _)| id != feed));
}

#[test]
fn bus_jumps_past_both_crossings_when_one_landing_tile_separates_them() {
    let track = BusTrack {
        track_id: 0,
        resource: "ore".into(),
        is_fluid: false,
        direction: Direction::East.as_u8(),
        rate_per_sec: 1.0,
        physical_row: 0,
        start_cut: 0,
        end_cut: 1,
        is_overflow: false,
    };
    let spec = BeltSpec::from_tier(BeltTier::Red);
    let tracks = [track];
    let mut bus = BusFabric::new(spec.clone(), &tracks, &[], 1, 0);
    let mut grid = GridBuilder::new();
    let y = bus.item_row_y(0);
    for x in [4, 6] {
        grid.place_belt_spec(&spec, x, y, Direction::North).unwrap();
        bus.mark_foreign_if_item_row(y, x);
    }
    let exports = BTreeSet::from(["ore".into()]);
    bus.finalize(
        &mut grid,
        &tracks,
        &[],
        1,
        12,
        16,
        &exports,
        &[],
        "medium-electric-pole",
    )
    .unwrap();
    assert_eq!(
        grid.entity_at(3, y).unwrap().io_type.as_deref(),
        Some("input")
    );
    assert!(grid.is_free(5, y));
    assert_eq!(
        grid.entity_at(7, y).unwrap().io_type.as_deref(),
        Some("output")
    );
}

#[test]
fn stress_matrix_belts_stacks_and_sandbox_io() {
    use metatorio_core::{GameState, IdWithQuality, Mechanic, RecipeMechanic};
    use metatorio_runtime::{
        document::{FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = metatorio_data::store::PrototypeStore::load(&dump).unwrap();
    let catalog = crate::catalog::LogisticsCatalog::from_store(&store, &ports, None);

    // Blue circuits with high-throughput copper-cable on Yellow/Red/Turbo belts, stack 1 & 4
    let entries: Vec<_> = [
        ("copper-cable", "electromagnetic-plant"),
        ("electronic-circuit", "electromagnetic-plant"),
        ("advanced-circuit", "electromagnetic-plant"),
        ("processing-unit", "electromagnetic-plant"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (recipe, machine))| {
        let mut entry = MechanicEntry::default();
        entry.id.0 = i as u64 + 1;
        entry.mechanic = Mechanic::Recipe(RecipeMechanic {
            machine: IdWithQuality::new(machine, "normal"),
            recipe: IdWithQuality::new(recipe, "normal"),
            ..Default::default()
        });
        entry
    })
    .collect();
    let status = SolveStatus::Solved {
        cost: 0.0,
        flows: vec![],
        mechanics: entries
            .iter()
            .zip([2.5, 1.5, 1.0, 1.0])
            .map(|(e, n)| MechanicSolution {
                mechanic: e.id,
                amount: n,
                rate: n,
                cost: 0.0,
                scale: 1.0,
                is_virtual: false,
            })
            .collect(),
    };
    let blue_doc = FactoryDocument {
        mechanics: entries,
        ..Default::default()
    };

    for (belt, stack, straight) in [
        ("transport-belt", 1, false),
        ("fast-transport-belt", 1, false),
        ("fast-transport-belt", 1, true),
        ("turbo-transport-belt", 4, false),
        ("turbo-transport-belt", 4, true),
    ] {
        let (mut opts, _) = LayoutOptions::from_catalog(&catalog, Some(belt), stack, None);
        opts.keep_bus_straight = straight;
        opts.include_sandbox_io = true;
        opts.include_port_labels = true;
        let out = crate::build_factory_blueprint(&blue_doc, &status, &store, &ports, &GameState::default(), &opts)
            .unwrap_or_else(|e| panic!("blue_doc failed for {belt} x{stack} straight={straight}: {e}"));
        assert!(out.verification.passed, "{belt} x{stack} straight={straight}: {:?}", out.verification);
        if stack == 4 && !straight {
            let mut damaged = out.blueprint;
            damaged.entities.retain(|entity| entity.name != "infinity-chest");
            let errors = crate::topology::verify_item_transport(
                &damaged, &out.plan, &out.layout_report, &ports, &opts,
            );
            assert!(errors.iter().any(|error| error.contains("sandbox feed for")));
        }
    }
}

/// Minimal 1-mechanic test suite ("极简测试"):
/// Each case builds a factory with strictly ONE mechanic row so we can verify
/// that free belt routing passes full verification, avoids `routing_fallback`,
/// and produces compact layouts before testing full multi-branch factories.
#[test]
fn minimal_single_mechanic_suite() {
    use metatorio_core::{GameState, IdWithQuality, Mechanic, RecipeMechanic};
    use metatorio_runtime::{
        document::{FactoryDocument, MechanicEntry},
        solve::{MechanicSolution, SolveStatus},
    };
    let (store, ports) = load_test_dump_store_and_ports();
    let catalog = crate::catalog::LogisticsCatalog::from_store(&store, &ports, None);

    struct Case {
        label: &'static str,
        recipe: &'static str,
        machine: &'static str,
        amount: f64,
        belt: &'static str,
        stack: u32,
        sandbox_io: bool,
        max_width: i32,
    }

    let cases = [
        Case {
            label: "1m_simple_gear",
            recipe: "iron-gear-wheel",
            machine: "assembling-machine-3",
            amount: 1.0,
            belt: "fast-transport-belt",
            stack: 1,
            sandbox_io: true,
            max_width: 30,
        },
        Case {
            label: "1m_double_row_green_circuit",
            recipe: "electronic-circuit",
            machine: "assembling-machine-3",
            amount: 4.0,
            belt: "fast-transport-belt",
            stack: 1,
            sandbox_io: true,
            max_width: 35,
        },
        Case {
            label: "1m_fluid_plastic_bar",
            recipe: "plastic-bar",
            machine: "chemical-plant",
            amount: 2.0,
            belt: "fast-transport-belt",
            stack: 1,
            sandbox_io: true,
            max_width: 35,
        },
        Case {
            label: "1m_4in_fluid_supercapacitor",
            recipe: "supercapacitor",
            machine: "electromagnetic-plant",
            amount: 4.0,
            belt: "turbo-transport-belt",
            stack: 1,
            sandbox_io: true,
            max_width: 45,
        },
        Case {
            label: "1m_12out_scrap_recycling_turbo",
            recipe: "scrap-recycling",
            machine: "recycler",
            amount: 12.0,
            belt: "turbo-transport-belt",
            stack: 1,
            sandbox_io: true,
            max_width: 55,
        },
        Case {
            label: "1m_12out_scrap_recycling_stacked4",
            recipe: "scrap-recycling",
            machine: "recycler",
            amount: 12.0,
            belt: "turbo-transport-belt",
            stack: 4,
            sandbox_io: true,
            max_width: 55,
        },
    ];

    for c in cases {
        let mut entry = MechanicEntry::default();
        entry.id.0 = 1;
        entry.mechanic = Mechanic::Recipe(RecipeMechanic {
            machine: IdWithQuality::new(c.machine, "normal"),
            recipe: IdWithQuality::new(c.recipe, "normal"),
            ..Default::default()
        });
        let status = SolveStatus::Solved {
            cost: 0.0,
            flows: vec![],
            mechanics: vec![MechanicSolution {
                mechanic: entry.id,
                amount: c.amount,
                rate: c.amount,
                cost: 0.0,
                scale: 1.0,
                is_virtual: false,
            }],
        };
        let doc = FactoryDocument {
            mechanics: vec![entry],
            ..Default::default()
        };
        let (mut opts, _) = LayoutOptions::from_catalog(&catalog, Some(c.belt), c.stack, None);
        opts.keep_bus_straight = true;
        opts.include_sandbox_io = c.sandbox_io;
        opts.include_port_labels = true;

        let out = crate::build_factory_blueprint(&doc, &status, &store, &ports, &GameState::default(), &opts)
            .unwrap_or_else(|e| panic!("[{}] build failed: {e}", c.label));
        let (x0, y0, x1, y1) = out.layout_report.bounding_box;
        let w = x1 - x0 + 1;
        let h = y1 - y0 + 1;
        let splitters = out.blueprint.entities.iter().filter(|e| e.name.ends_with("splitter")).count();
        let ugs = out.blueprint.entities.iter().filter(|e| e.name.ends_with("underground-belt")).count();
        let b0 = &out.layout_report.branch_layouts[0];
        let bw = b0.x_end - b0.x_start;
        eprintln!(
            "[MINIMAL {:34}] {:3}x{:<3} | bw={:2} | free={:<5} | ents={:4} | sp={:2} | ug={:3} | fb={:?} | passed={}",
            c.label, w, h, bw, b0.used_free_routing, out.blueprint.entities.len(), splitters, ugs,
            out.layout_report.routing_fallback, out.verification.passed
        );
        assert!(out.verification.passed, "[{}] verification failed: {:?}", c.label, out.verification);
        assert!(b0.used_free_routing, "[{}] expected free belt routing to succeed", c.label);
        assert!(
            out.layout_report.routing_fallback.is_none(),
            "[{}] unexpected routing_fallback: {:?}",
            c.label,
            out.layout_report.routing_fallback
        );
        assert!(
            bw <= c.max_width,
            "[{}] branch width {} exceeded compact budget {} (bbox {}x{})",
            c.label, bw, c.max_width, w, h
        );
    }
}

#[test]
fn mixed_branch_belt_reserves_each_side_for_its_ingredient() {
    let ports = load_registry();
    let options = LayoutOptions::default();
    let plan = many_plan(3, 5);
    let (bp, mut report) = crate::layout::generate_rows(
        &plan,
        &ports,
        &options,
        crate::layout::RowPacking::AdjacentWithMixedBelts,
    )
    .unwrap();
    let errors = crate::topology::verify_item_transport(&bp, &plan, &report, &ports, &options);
    assert!(errors.is_empty(), "{errors:?}");
    let pair = report.mixed_belt_inputs.values_mut().next().unwrap();
    assert_eq!(pair.left, "in-00");
    assert_eq!(pair.right, "in-01");
    std::mem::swap(&mut pair.left, &mut pair.right);
    let errors = crate::topology::verify_item_transport(&bp, &plan, &report, &ports, &options);
    assert!(
        errors.iter().any(|s| s.contains("lane reserved for")),
        "{errors:?}"
    );

    use crate::belt_lanes::{BeltLanes, LaneFlow};
    let demand = BeltLanes {
        left: LaneFlow {
            item: "iron",
            rate: 16.0,
        },
        right: LaneFlow {
            item: "copper",
            rate: 1.0,
        },
    };
    assert!(!demand.fits(30.0));
    assert!(demand.fits(60.0));
}
