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

fn many_plan(count: usize, machines: usize) -> BusPlan {
    let items: Vec<_> = (0..count).map(|i| (format!("in-{i:02}"), 0.1)).collect();
    let mut plan = BusPlan {
        name: "five-input-test".to_string(),
        bus_items: vec![],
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
            is_spoil_buffer: false,
            machine_modules: vec![],
            beacon: None,
            item_inputs: items,
            item_outputs: vec![("out".into(), 1.0)],
            catalyst_items: vec![],
            fluid_inputs: vec![],
            fluid_outputs: vec![],
        }],
        bus_opt: BusOptimizationReport {
            initial_cost: 0.0,
            optimized_cost: 0.0,
            total_item_tracks: 0,
            packed_item_rows: 0,
            westbound_item_tracks: 0,
            total_fluid_tracks: 0,
            packed_fluid_rows: 0,
            item_tracks: vec![],
            fluid_tracks: vec![],
            segment_flows: vec![],
        },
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
        let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg));
        assert!(check.passed, "{check:?}");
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
        let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg));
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
    let check = crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg));
    assert!(check.passed, "{check:?}");
    crate::topology::assert_paired_feeds(&bp, &layout, &plan, &reg, &opt);

    let mut b = many_plan(10, 2).branches.remove(0);
    b.item_inputs[2].1 = 30.0;
    let rows = crate::extract::split_high_throughput_branches(vec![b], &reg, 30.0, &opt);
    let limit = reg.arm_rate("long-handed-inserter");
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
    assert!(crate::verify::verify_layout(&bp, &opt, Some((&plan, &layout)), Some(&reg)).passed);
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
    let branches = crate::extract::split_high_throughput_branches(
        vec![b],
        &load_registry(),
        45.0,
        &LayoutOptions::default(),
    );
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
            let lane = bp
                .layout_report
                .bus_item_lanes
                .iter()
                .find(|l| l.item == item && l.direction == Direction::West.as_u8())
                .unwrap();
            let splitters: Vec<_> = bp
                .blueprint
                .entities
                .iter()
                .filter(|e| {
                    e.name.ends_with("splitter")
                        && e.position.y == (lane.y + 1) as f64
                        && e.direction == Some(Direction::West.as_u8())
                })
                .collect();
            let tap = splitters
                .iter()
                .find(|e| e.output_priority.as_deref() == Some("left"))
                .unwrap();
            let feed = splitters
                .iter()
                .find(|e| e.output_priority.as_deref() == Some("right"))
                .unwrap();
            assert!(
                tap.position.x < feed.position.x,
                "{item} return belt must lead back to its input"
            );
        }
    }
}

#[test]
fn compaction_halves_two_branch_bus_and_rejects_transport_mutations() {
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
    let same = |a: &Blueprint, b: &Blueprint| compare_topology(a, b, &output.plan, &ports, &opt);
    let width = |b| {
        let (l, _, r, _) = blueprint_bounds(b, &output.plan, &opt).unwrap();
        r - l + 1
    };
    assert!(width(&output.blueprint) * 2 <= width(&reference));
    assert!(same(&reference, &output.blueprint).is_ok());
    let mut wrong = output.blueprint.clone();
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
