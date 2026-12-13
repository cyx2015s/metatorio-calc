//! Generate the eight progressive main-bus benchmark factories.
//!
//! `demo_blueprints OUTPUT --compare BASELINE` also decodes the baseline
//! blueprint strings and checks transport equivalence, width and footprint.

use std::path::PathBuf;

use metatorio_blueprint::{BeltSpec, BeltTier, FluidPortRegistry, LayoutOptions, build_factory_blueprint};
use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{DualVar, IdWithQuality, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::{
    AppDocument, AutoBeaconPlan, ExternalInput, FactoryDocument, FactorySettings, FlowTarget,
    PlanningPreferences, ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_runtime::solve::Runtime;
use metatorio_solver::LpSolver;

struct StageConfig {
    slug: &'static str,
    name: &'static str,
    targets: Vec<(&'static str, f64)>,
    external_items: Vec<&'static str>,
    external_fluids: Vec<(&'static str, [i32; 2])>,
    modules: Vec<&'static str>,
    beacons: Vec<AutoBeaconPlan>,
    belt_tier: BeltTier,
    stack_size: u32,
    planet: &'static str,
    external_entities: Vec<&'static str>,
}

fn load_store_and_ports() -> (PrototypeStore, FluidPortRegistry) {
    let dump_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/data-raw-dump.json");
    let raw = std::fs::read(dump_path).expect("failed to read assets/data-raw-dump.json");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("failed to parse dump JSON");
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = PrototypeStore::load(&dump).expect("failed to load PrototypeStore");
    (store, ports)
}

fn build_doc(cfg: &StageConfig) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);

    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some("normal".to_string());
    settings.major_quality = "normal".to_string();
    settings.solver = LpSolver::Highs;

    let planning = PlanningPreferences {
        alternative_count: 1,
        machine_preferences: if cfg.planet == "fulgora" || cfg.planet == "gleba" { Vec::new() } else { vec![
            IdWithQuality::new("assembling-machine-3", "normal"),
            IdWithQuality::new("electric-furnace", "normal"),
            IdWithQuality::new("chemical-plant", "normal"),
            IdWithQuality::new("oil-refinery", "normal"),
            IdWithQuality::new("foundry", "normal"),
            IdWithQuality::new("electromagnetic-plant", "normal"),
        ] },
        enumerate_modules: cfg
            .modules
            .iter()
            .map(|m| IdWithQuality::new(*m, "normal"))
            .collect(),
        enumerate_beacons: cfg.beacons.clone(),
        preserve_existing_mechanics: false,
    };

    let targets: Vec<FlowTarget> = cfg
        .targets
        .iter()
        .enumerate()
        .map(|(i, (item, amount))| FlowTarget {
            id: TargetId((i + 1) as u64),
            flow: DualVar::Item(IdWithQuality::new(*item, "normal")),
            amount: *amount,
        })
        .collect();

    let mut external_inputs = Vec::new();
    let mut ext_id = 1u64;
    external_inputs.push(ExternalInput {
        id: ExternalInputId(ext_id),
        flow: DualVar::Electricity,
        penalty: 0.0,
    });
    ext_id += 1;

    for item in &cfg.external_items {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Item(IdWithQuality::new(*item, "normal")),
            penalty: 1.0,
        });
        ext_id += 1;
    }
    for ent in &cfg.external_entities {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Entity(IdWithQuality::new(*ent, "normal")),
            penalty: 1.0,
        });
        ext_id += 1;
    }
    for (fluid, temp) in &cfg.external_fluids {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Fluid {
                name: (*fluid).to_string(),
                temperature: *temp,
            },
            penalty: 1.0,
        });
        ext_id += 1;
    }

    let factory = FactoryDocument {
        id: factory_id,
        name: cfg.name.to_string(),
        settings: FactorySettings {
            planet: Some(cfg.planet.to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        targets,
        target_expressions: Vec::new(),
        external_inputs,
        mechanics: Vec::new(),
    };

    AppDocument {
        projects: vec![ProjectDocument {
            id: project_id,
            name: cfg.name.to_string(),
            settings,
            planning,
            context_id: Some("demo".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
        ..AppDocument::default()
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let out_dir = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("metatorio-blueprints"));
    let mut baseline = None;
    let mut keep_bus_straight = false;
    let mut sandbox_io = false;
    while let Some(flag) = args.next() {
        if flag == "--straight" {
            keep_bus_straight = true;
        } else if flag == "--sandbox-io" {
            sandbox_io = true;
        } else if flag == "--compare" {
            baseline = Some(PathBuf::from(
                args.next().expect("missing baseline directory"),
            ));
        } else {
            panic!("usage: demo_blueprints OUTPUT [--straight] [--compare BASELINE]");
        }
    }
    std::fs::create_dir_all(&out_dir).expect("failed to create output directory");
    if let Some(base) = &baseline {
        assert_ne!(
            base.canonicalize().unwrap(),
            out_dir.canonicalize().unwrap(),
            "output would overwrite baseline"
        );
    }

    println!("Loading Factorio 2.1 PrototypeStore + exact fluid_boxes registry...");
    let (store, fluid_ports) = load_store_and_ports();
    let catalog = metatorio_blueprint::LogisticsCatalog::from_store(&store, &fluid_ports, None);
    // Per-stage GameState is built via `metatorio_runtime::solve::make_game_state`
    // so blueprint extraction uses the exact same technologies & productivity bonuses as the solver.

    let stages = vec![
        StageConfig {
            slug: "stage1_red_science",
            name: "Stage 1 - Red Science (1/s)",
            targets: vec![("automation-science-pack", 1.0)],
            external_items: vec!["iron-plate", "copper-plate"],
            external_fluids: vec![],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Yellow,
            stack_size: 1,
            planet: "nauvis",
            external_entities: vec![],
        },
        StageConfig {
            slug: "stage2_red_green_science",
            name: "Stage 2 - Red + Green Science (1/s)",
            targets: vec![
                ("automation-science-pack", 1.0),
                ("logistic-science-pack", 1.0),
            ],
            external_items: vec!["iron-plate", "copper-plate"],
            external_fluids: vec![],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Red,
            stack_size: 1,
            planet: "nauvis",
            external_entities: vec![],
        },
        StageConfig {
            slug: "stage3_blue_science_fluids",
            name: "Stage 3 - Blue Science + Fluids + Terrain Auto-Convert (1/s)",
            targets: vec![("chemical-science-pack", 1.0)],
            external_items: vec!["iron-plate", "copper-plate", "steel-plate", "coal"],
            external_fluids: vec![("petroleum-gas", [25, 25])],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Red,
            stack_size: 1,
            planet: "nauvis",
            external_entities: vec![],
        },
        StageConfig {
            slug: "stage4_blue_circuits_beaconed",
            name: "Stage 4 - Processing Units (3/s) Split Sub-Branches + Beacons",
            targets: vec![("processing-unit", 3.0)],
            external_items: vec!["iron-plate", "copper-plate", "plastic-bar"],
            external_fluids: vec![("sulfuric-acid", [25, 25])],
            modules: vec!["productivity-module-3", "speed-module-3"],
            beacons: vec![AutoBeaconPlan {
                strategy: metatorio_runtime::document::BeaconLayoutStrategy::DualColumnSandwich,
                module_config: ModuleConfig {
                    modules: Vec::new(),
                    beacons: vec![BeaconConfig {
                        beacon: IdWithQuality::new("beacon", "normal"),
                        count: 2,
                        share: 2.0,
                        modules: vec![(IdWithQuality::new("speed-module-3", "normal"), 2)],
                    }],
                },
            }],
            belt_tier: BeltTier::Blue,
            stack_size: 1,
            planet: "nauvis",
            external_entities: vec![],
        },
        StageConfig {
            slug: "stage5_oil_refinery_rocket_fuel",
            name: "Stage 5 - Oil Refinery + Cracking + Rocket Fuel (2/s)",
            targets: vec![("rocket-fuel", 2.0), ("sulfur", 2.0)],
            external_items: vec![],
            // Deliberately let water come from offshore-pump (TileExtract) -> auto-converted!
            external_fluids: vec![("crude-oil", [25, 25])],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Red,
            stack_size: 1,
            planet: "nauvis",
            external_entities: vec![],
        },
        StageConfig {
            slug: "stage6_fulgora_em_science",
            name: "Stage 6 - Fulgora EM Science (1/s) Recycler + Foundry + EM-Plant + Overflows",
            targets: vec![("electromagnetic-science-pack", 1.0)],
            external_items: vec![],
            external_fluids: vec![],
            external_entities: vec!["scrap"],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Turbo,
            stack_size: 1,
            planet: "fulgora",
        },
        StageConfig {
            slug: "stage6b_fulgora_stacked_turbo",
            name: "Stage 6b - Fulgora EM Science (1/s) Stacked Turbo (240/s, gap=10)",
            targets: vec![("electromagnetic-science-pack", 1.0)],
            external_items: vec![],
            external_fluids: vec![],
            external_entities: vec!["scrap"],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Turbo,
            stack_size: 4,
            planet: "fulgora",
        },
        StageConfig {
            slug: "stage7_gleba_ag_science",
            name: "Stage 7 - Gleba Ag Science (1/s) + Spoilage Buffer + Seed Return",
            targets: vec![("agricultural-science-pack", 1.0), ("spoilage", 2.0)],
            external_items: vec![],
            external_fluids: vec![],
            external_entities: vec![],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Red,
            stack_size: 1,
            planet: "gleba",
        },
        StageConfig {
            slug: "stage8_vulcanus_metallurgic",
            name: "Stage 8 - Vulcanus Metallurgic Science (1/s)",
            targets: vec![("metallurgic-science-pack", 1.0)],
            external_items: vec!["tungsten-ore", "calcite", "coal"],
            external_fluids: vec![("lava", [1500, 1500]), ("sulfuric-acid", [25, 25])],
            external_entities: vec![],
            modules: vec![],
            beacons: vec![],
            belt_tier: BeltTier::Turbo,
            stack_size: 1,
            planet: "vulcanus",
        },
    ];

    for stage in &stages {
        println!("\n============================================================");
        println!("Running {}: {}", stage.slug, stage.name);
        let doc = build_doc(stage);
        let mut rt = Runtime::from_document(doc);
        rt.install_context("demo".to_string(), store.clone());
        let solve_res = rt
            .auto_plan(ProjectId(1), FactoryId(2))
            .expect("auto_plan failed");

        let project = &rt.state.document.projects[0];
        let factory = &project.factories[0];
        let mut game = metatorio_runtime::solve::make_game_state(&store, project);
        metatorio_runtime::solve::apply_environment_to_game_state(
            &store, &mut game, factory.settings.planet.as_deref(),
            factory.settings.surface.as_deref(),
        );
        let options = LayoutOptions {
            keep_bus_straight,
            belt_tier: stage.belt_tier,
            belt_spec: Some(BeltSpec::from_tier(stage.belt_tier).with_stack_size(stage.stack_size)),
            belt_stack_size: stage.stack_size,
            tech_bonuses: catalog.tech_bonuses,
            output_inserter_name: (stage.stack_size > 1).then(|| "stack-inserter".to_string()),
            include_port_labels: sandbox_io,
            include_sandbox_io: sandbox_io,
            ..LayoutOptions::default()
        };

        let generated = build_factory_blueprint(
            factory,
            &solve_res.status,
            &store,
            &fluid_ports,
            &game,
            &options,
        )
        .expect("blueprint generation failed");

        let bo = &generated.plan.bus_opt;
        println!(
            "  Cut-width opt: {:.2} -> {:.2} | Item tracks: {} -> {} packed rows (westbound={}) | Fluid tracks: {} -> {} packed rows",
            bo.initial_cost,
            bo.optimized_cost,
            bo.total_item_tracks,
            bo.packed_item_rows,
            bo.westbound_item_tracks,
            bo.total_fluid_tracks,
            bo.packed_fluid_rows,
        );
        println!(
            "  Branches: {}, Machines: {}, Beacons: {}, Entities: {}, Poles: {}, Wires: {}",
            generated.plan.branches.len(),
            generated.layout_report.total_machines,
            generated.layout_report.total_beacons,
            generated.layout_report.total_entities,
            generated.layout_report.total_poles,
            generated.layout_report.total_wires,
        );
        if !generated.plan.overflow_items.is_empty() || !generated.plan.overflow_fluids.is_empty() {
            println!(
                "  Overflow export stubs: {} items, {} fluids",
                generated.plan.overflow_items.len(),
                generated.plan.overflow_fluids.len()
            );
        }
        for conv in &generated.plan.converted_terrain_mechanics {
            println!(
                "    [Terrain<->Bus] kind={}, amount={:.2}, in_to_bus={:?}, out_from_bus={:?}",
                conv.kind, conv.amount, conv.converted_outputs, conv.converted_inputs
            );
        }
        for b in &generated.plan.branches {
            println!(
                "    Branch {}: recipe={} ({}x {} {}x{}, exact={:.2}, mod={}, bcn={})",
                b.index,
                b.recipe,
                b.machine_count,
                b.machine,
                b.footprint.0,
                b.footprint.1,
                b.exact_machines,
                b.machine_modules.len(),
                b.beacon.as_ref().map(|bc| bc.count_per_machine).unwrap_or(0)
            );
        }
        println!(
            "  Verification PASSED: {} (collisions={}, unpowered={}, grid_components={}, bad_wires={}, bad_inserters={}, bad_undergrounds={}, uncovered_beacons={}, max_pipe_extent={}, roundtrip={})",
            generated.verification.passed,
            generated.verification.tile_collisions.len(),
            generated.verification.unpowered_entities.len(),
            generated.verification.power_grid_components,
            generated.verification.invalid_wires.len(),
            generated.verification.invalid_inserters.len(),
            generated.verification.unpaired_undergrounds.len(),
            generated.verification.uncovered_beacons.len(),
            generated.verification.max_pipe_extent,
            generated.verification.roundtrip_ok,
        );
        if !generated.verification.passed {
            println!("  Verification details: {:#?}", generated.verification);
        }

        let comparison = baseline.as_ref().map(|base| {
            use metatorio_blueprint::topology::{blueprint_bounds, compare_topology};
            let reference =
                std::fs::read_to_string(base.join(format!("{}.bp.txt", stage.slug))).unwrap();
            let before = metatorio_blueprint::decode_blueprint_string(&reference).unwrap();
            let after =
                metatorio_blueprint::decode_blueprint_string(&generated.blueprint_string).unwrap();
            let topology =
                compare_topology(&before, &after, &generated.plan, &fluid_ports, &options)
                    .unwrap_or_else(|e| panic!("{}: {e}", stage.slug));
            let bounds = |bp| blueprint_bounds(bp, &generated.plan, &options).unwrap();
            let (x0, y0, x1, y1) = bounds(&before);
            let (a, b, c, d) = bounds(&after);
            let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
            let (nw, nh) = (c - a + 1, d - b + 1);
            println!(
                "  Verified footprint {w}x{h} -> {nw}x{nh}, {} belt and {} pipe connections",
                topology.belt_connections, topology.pipe_connections
            );
            assert!(
                generated.verification.passed
                    && (if keep_bus_straight {
                        nw <= w
                    } else {
                        nw * 2 <= w
                    })
                    && i64::from(nw) * i64::from(nh) <= i64::from(w) * i64::from(h),
                "{}: physical verification or footprint target failed",
                stage.slug
            );
            serde_json::json!({"baseline_size":[w,h],"new_size":[nw,nh],"topology":topology})
        });

        let bp_txt_path = out_dir.join(format!("{}.bp.txt", stage.slug));
        let bp_json_path = out_dir.join(format!("{}.json", stage.slug));
        let report_path = out_dir.join(format!("{}.report.json", stage.slug));
        std::fs::write(&bp_txt_path, &generated.blueprint_string).unwrap();
        let wrapper = metatorio_blueprint::schema::BlueprintWrapper {
            blueprint: generated.blueprint.clone(),
        };
        std::fs::write(&bp_json_path, serde_json::to_string_pretty(&wrapper).unwrap()).unwrap();
        let report_bundle = serde_json::json!({
            "plan": generated.plan,
            "layout": generated.layout_report,
            "baseline_comparison": comparison,
            "verification": generated.verification,
        });
        std::fs::write(
            &report_path,
            serde_json::to_string_pretty(&report_bundle).unwrap(),
        )
        .unwrap();
    }
    println!("\nAll {} stages written to {}", stages.len(), out_dir.display());
}
