mod contracts;
#[cfg(feature = "highs")]
mod settlement;

use crate::extract::{BranchSpec, FactoryPlan};
use crate::fluid_ports::FluidPortRegistry;
use crate::layout::{GridBuilder, LayoutOptions};
use crate::schema::Direction;
use std::path::PathBuf;

// Older unit fixtures prescribe a status directly to exercise geometry
// independently of a solver. Hosts always use a complete SolveResult.
pub(crate) fn build_factory_blueprint(
    factory: &metatorio_runtime::FactoryFrame,
    status: &metatorio_runtime::SolveStatus,
    store: &metatorio_data::store::PrototypeStore,
    ports: &FluidPortRegistry,
    game: &metatorio_core::GameState,
    options: &LayoutOptions,
) -> Result<crate::GeneratedBlueprint, String> {
    crate::ProductionDemand::extract(factory, status, store, ports, game)
        .map_err(|e| e.to_string())?
        .build(options)
}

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

pub(crate) fn many_plan(count: usize, machines: usize) -> FactoryPlan {
    let items: Vec<_> = (0..count).map(|i| (format!("in-{i:02}"), 0.1)).collect();
    FactoryPlan {
        name: "five-input-test".to_string(),
        external_items: items.clone(),
        external_fluids: vec![],
        target_outputs: vec![("out".into(), 1.0)],
        branches: vec![BranchSpec {
            activity: None,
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
            furnace_modes: vec![],
            machine_modules: vec![],
            beacon: None,
            item_inputs: items,
            item_outputs: vec![("out".into(), 1.0)],
            catalyst_items: vec![],
            fluid_inputs: vec![],
            fluid_outputs: vec![],
        }],
        ..Default::default()
    }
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
    let med = catalog
        .pole_by_name("medium-electric-pole")
        .expect("medium pole");
    assert!((med.wire_reach - 9.0).abs() < 1e-6);
    assert!((med.supply_radius - 3.5).abs() < 1e-6);
    let sub = catalog.pole_by_name("substation").expect("substation");
    assert!((sub.wire_reach - 18.0).abs() < 1e-6);
    assert!(sub.supply_radius > med.supply_radius);

    // Stacked output (stack_size = 4) must automatically select stack-inserter!
    let (opts, warns) = crate::layout::LayoutOptions::from_catalog(&catalog, None, 4, None);
    assert!(warns.is_empty(), "unexpected warnings: {warns:?}");
    assert_eq!(opts.belt_stack_size, 4);
    assert_eq!(opts.output_inserter_name.as_deref(), Some("stack-inserter"));
    assert!((opts.effective_belt_spec().items_per_sec - 240.0).abs() < 1e-6);

    // Direct-drop and mirroring detected purely from CraftingMachineComponent!
    assert!(crate::catalog::is_direct_drop_machine(&store, "recycler"));
    assert!(!crate::catalog::is_direct_drop_machine(
        &store,
        "assembling-machine-3"
    ));
    assert!(crate::catalog::can_mirror_machine(&store, "oil-refinery"));
    assert!(crate::catalog::can_mirror_machine(
        &store,
        "electromagnetic-plant"
    ));

    // Mirrored fluid port calculation flips East <-> West on electromagnetic-plant!
    let in_ports = ports.input_ports("electromagnetic-plant");
    let p0 = in_ports[0];
    let ((tx_norm, _), dir_norm) = crate::fluid_ports::external_pipe_tile_mirrored(
        10,
        10,
        4,
        4,
        crate::schema::Direction::North,
        false,
        p0,
    );
    let ((tx_mir, _), dir_mir) = crate::fluid_ports::external_pipe_tile_mirrored(
        10,
        10,
        4,
        4,
        crate::schema::Direction::North,
        true,
        p0,
    );
    assert_ne!(tx_norm, tx_mir);
    assert_eq!(dir_norm.opposite(), dir_mir);
}

fn load_test_dump_store_and_ports() -> (metatorio_data::store::PrototypeStore, FluidPortRegistry) {
    let dump_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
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
        grid.place_underground_spec(&spec, x, 0, Direction::East, kind)
            .unwrap();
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
    grid2
        .place_rect("medium-electric-pole", 175, 1, 1, 1, None, |_| {})
        .unwrap();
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
fn test_mirrorable_fluid_machine_ports() {
    let (store, ports) = load_test_dump_store_and_ports();

    assert!(crate::catalog::can_mirror_machine(
        &store,
        "electromagnetic-plant"
    ));
    assert!(crate::catalog::can_mirror_machine(&store, "foundry"));
    assert!(crate::catalog::can_mirror_machine(&store, "oil-refinery"));

    // Verify mirrored port flips horizontally around machine center while keeping Y identical.
    let em_ports = ports.ports_for("electromagnetic-plant");
    assert!(!em_ports.is_empty());
    let p0 = &em_ports[0];
    let (normal, _) = crate::fluid_ports::external_pipe_tile(10, 20, 4, 4, Direction::North, p0);
    let (mirrored, _) =
        crate::fluid_ports::external_pipe_tile_mirrored(10, 20, 4, 4, Direction::North, true, p0);
    assert_eq!(
        normal.1, mirrored.1,
        "horizontal mirror must preserve Y coordinate"
    );
}

#[test]
fn test_cold_start_scc_detection_gleba_and_kovarex() {
    use std::collections::BTreeMap;
    let mk = |idx: usize, recipe: &str, ins: Vec<(&str, f64)>, outs: Vec<(&str, f64)>| BranchSpec {
        activity: None,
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
        furnace_modes: vec![],
        item_inputs: ins.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        item_outputs: outs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        fluid_inputs: Vec::new(),
        fluid_outputs: Vec::new(),
    };
    let branches = vec![
        // Gleba bioflux <-> nutrients mutual cycle
        mk(
            0,
            "bioflux",
            vec![("yumako-mash", 2.0), ("jelly", 2.0), ("nutrients", 0.2)],
            vec![("bioflux", 1.5)],
        ),
        mk(
            1,
            "nutrients-from-bioflux",
            vec![("bioflux", 0.5), ("nutrients", 0.1)],
            vec![("nutrients", 8.0)],
        ),
        // Pentapod egg self-loop
        mk(
            2,
            "pentapod-egg",
            vec![("pentapod-egg", 0.5), ("nutrients", 1.0)],
            vec![("pentapod-egg", 1.0)],
        ),
        // Downstream consumer (not in any cycle)
        mk(
            3,
            "agricultural-science-pack",
            vec![("bioflux", 1.0), ("pentapod-egg", 0.5)],
            vec![("agricultural-science-pack", 1.0)],
        ),
    ];
    let ext_items = BTreeMap::from([("yumako-mash".to_string(), 2.0), ("jelly".to_string(), 2.0)]);
    let ext_fluids = BTreeMap::new();
    let loops = crate::extract::detect_cold_start_loops(&branches, &ext_items, &ext_fluids);
    assert_eq!(
        loops.len(),
        2,
        "expected bioflux<->nutrients and pentapod-egg loops, got: {loops:?}"
    );
    assert!(
        loops
            .iter()
            .any(|l| l.recipes == vec!["bioflux", "nutrients-from-bioflux"])
    );
    assert!(
        loops
            .iter()
            .any(|l| l.recipes == vec!["pentapod-egg"] && l.suggested_seed == "pentapod-egg")
    );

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
    let mut plan = FactoryPlan {
        branches: supplied.clone(),
        ..Default::default()
    };
    // An outside source can start the process. Its products still
    // need a physical route back to each consumer during production.
    plan.branches[3].fluid_outputs.push(("coolant".into(), 1.));
    plan.branches[0].fluid_inputs.push(("coolant".into(), 1.));
    assert_eq!(plan.item_cycles(), [vec![0, 1], vec![2], vec![5]]);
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
fn stress_matrix_belts_stacks_and_sandbox_io() {
    use metatorio_core::{GameState, IdWithQuality, LocalActivity, RecipeMechanic};
    use metatorio_runtime::{
        document::MechanicEntry,
        solve::{FactoryFrame, MechanicSolution, SolveStatus},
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
        entry.mechanic = LocalActivity::recipe(RecipeMechanic {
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
                cost: 0.0,
                fuel_draws: None,
            })
            .collect(),
    };
    let blue_doc = FactoryFrame {
        mechanics: entries.into(),
        ..Default::default()
    };

    for (belt, stack) in [
        ("transport-belt", 1),
        ("fast-transport-belt", 1),
        ("turbo-transport-belt", 4),
    ] {
        let (mut opts, _) = LayoutOptions::from_catalog(&catalog, Some(belt), stack, None);
        opts.include_sandbox_io = true;
        opts.include_port_labels = true;
        let out = crate::build_factory_blueprint(
            &blue_doc,
            &status,
            &store,
            &ports,
            &GameState::default(),
            &opts,
        )
        .unwrap_or_else(|e| panic!("blue_doc failed for {belt} x{stack}: {e}"));
        assert!(
            out.verification.passed,
            "{belt} x{stack}: {:?}",
            out.verification
        );
        let budget = crate::boundary::measure(&out.plan, &out.layout_report, &opts);
        assert!(budget.is_minimal(), "{belt} x{stack}: {budget:?}");
        for item in ["copper-cable", "electronic-circuit"] {
            assert_eq!(
                out.layout_report
                    .item_ports
                    .iter()
                    .filter(|p| p.output && p.resource == item)
                    .count(),
                1,
                "{belt} {item}"
            );
        }
        assert!(out.production.entities < out.blueprint.entities.len());
        assert_eq!(
            out.production_entities(&opts).count(),
            out.production.entities
        );
        for (_, (x, y, w, h)) in out.production_entities(&opts) {
            let (x0, y0, x1, y1) = out.production.bounds;
            assert!(x >= x0 && y >= y0 && x + w <= x1 + 1 && y + h <= y1 + 1);
        }
        if stack == 4 {
            let mut damaged = out.blueprint;
            damaged
                .entities
                .retain(|entity| entity.name != "infinity-chest");
            let errors = crate::topology::verify_item_transport(
                &damaged,
                &out.plan,
                &out.layout_report,
                &ports,
                &opts,
            );
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("sandbox feed for"))
            );
        }
    }
}

#[test]
fn minimal_single_mechanic_suite() {
    use metatorio_core::{GameState, IdWithQuality, LocalActivity, RecipeMechanic};
    use metatorio_runtime::{
        document::MechanicEntry,
        solve::{FactoryFrame, MechanicSolution, SolveStatus},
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
        entry.mechanic = LocalActivity::recipe(RecipeMechanic {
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
                cost: 0.0,
                fuel_draws: None,
            }],
        };
        let doc = FactoryFrame {
            mechanics: vec![entry].into(),
            ..Default::default()
        };
        let (mut opts, _) = LayoutOptions::from_catalog(&catalog, Some(c.belt), c.stack, None);

        opts.include_sandbox_io = c.sandbox_io;
        opts.include_port_labels = true;

        let out = crate::build_factory_blueprint(
            &doc,
            &status,
            &store,
            &ports,
            &GameState::default(),
            &opts,
        )
        .unwrap_or_else(|e| panic!("[{}] build failed: {e}", c.label));
        let (x0, y0, x1, y1) = out.layout_report.bounding_box;
        let w = x1 - x0 + 1;
        let h = y1 - y0 + 1;
        let b0 = &out.layout_report.branch_layouts[0];
        let bw = b0.x_end - b0.x_start;
        assert!(
            out.verification.passed,
            "[{}] verification failed: {:?}",
            c.label, out.verification
        );
        assert!(
            bw <= c.max_width,
            "[{}] branch width {} exceeded compact budget {} (bbox {}x{})",
            c.label,
            bw,
            c.max_width,
            w,
            h
        );
    }
}

#[test]
fn quality_changing_outputs_need_storage_before_full_hand_sorting() {
    use crate::layout::sorting::Sorter;
    let (store, ports) = load_test_dump_store_and_ports();
    let tech = crate::LogisticsCatalog::from_store(&store, &ports, None).tech_bonuses;
    let options = LayoutOptions {
        belt_stack_size: 4,
        tech_bonuses: tech,
        output_inserter_name: Some("stack-inserter".into()),
        ..Default::default()
    };
    let mut b: crate::extract::BranchSpec = serde_json::from_value(serde_json::json!({
        "index":0,"recipe":"iron-gear-wheel-recycling","recipe_quality":"normal",
        "machine":"recycler","machine_quality":"normal","machine_count":1,
        "exact_machines":0.5,"footprint":[4,2],"is_direct_drop":true,
        "machine_modules":[],"item_inputs":[["iron-gear-wheel",2.0]],
        "item_outputs":[["iron-plate",1.0]],"fluid_inputs":[],"fluid_outputs":[]
    }))
    .unwrap();
    let d = Sorter::new(&b, &ports, &options).unwrap();
    assert!(d.buffer.is_none());
    assert_eq!(d.hand, 16);
    b.machine_modules
        .push(("quality-module-3".into(), "normal".into()));
    assert!(Sorter::new(&b, &ports, &options).unwrap().buffer.is_some());
    assert!(Sorter::hopper(&b, &ports, &options).is_none());
    b.item_outputs.push(("iron-plate@uncommon".into(), 0.1));
    let mut fixed = b.clone();
    fixed.machine_modules.clear();
    assert!(Sorter::hopper(&fixed, &ports, &options).is_none());
    let d = Sorter::new(&b, &ports, &options).unwrap();
    assert_ne!(d.owners["iron-plate"], d.owners["iron-plate@uncommon"]);
    for (key, q) in [
        ("iron-plate", "normal"),
        ("iron-plate@uncommon", "uncommon"),
    ] {
        let data = d.selector(d.owners[key]);
        let filters = data["sections"]["sections"][0]["filters"]
            .as_array()
            .unwrap();
        assert_eq!(filters.iter().filter(|v| v["count"] == -15).count(), 1);
        assert!(
            filters
                .iter()
                .any(|v| v["quality"] == q && v["count"] == -15)
        );
    }
    // One controlled hand can pick both signals only when their sum
    // fits its actual stroke rate and the side of the receiving belt.
    let mut shared = Sorter::new(&b, &ports, &options).unwrap();
    assert!(!shared.resize(&b, &ports, &options, 0, 0.85));
    assert!(shared.resize(&b, &ports, &options, 1, 0.85));
    assert_eq!(shared.loads.len(), 1);
    assert!(shared.owners.values().all(|&hand| hand == 0));
    let selector = shared.selector(0);
    let signals = selector["sections"]["sections"][0]["filters"]
        .as_array()
        .unwrap();
    assert_eq!(signals.len(), 2);
    assert!(signals.iter().all(|signal| signal["count"] == -15));
    assert_ne!(signals[0]["quality"], signals[1]["quality"]);
    let mut busy = b.clone();
    busy.item_outputs[0].1 = options.effective_belt_spec().items_per_sec;
    let mut separate = Sorter::new(&busy, &ports, &options).unwrap();
    let before = separate.loads.clone();
    assert!(!separate.resize(&busy, &ports, &options, 1, 0.85));
    assert_eq!(separate.loads, before);
    assert_ne!(
        separate.owners["iron-plate"],
        separate.owners["iron-plate@uncommon"]
    );
    b.item_outputs = (0..25)
        .map(|i| (format!("iron-plate@grade-{i}"), 0.1))
        .collect();
    assert!(Sorter::new(&b, &ports, &options).is_none());
}
