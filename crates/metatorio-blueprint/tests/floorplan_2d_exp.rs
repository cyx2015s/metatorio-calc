//! 2D 序列对布图 + 高度分层子块拆分端到端集成测试。
//!
//! 运行命令：
//! `cargo test --release -p metatorio-blueprint --no-default-features --features highs --test floorplan_2d_exp -- --nocapture`

#![cfg(feature = "highs")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use metatorio_blueprint::floorplan::{
    BlockSpec, FloorplanConfig, blueprint_fill_metrics, build_zone_blueprint,
    height_stratified_split, infer_inter_block_links, sequence_pair_floorplan,
};
use metatorio_blueprint::{
    BusPlan, FluidPortRegistry, LayoutOptions, band_pressure, build_clustered_factory_blueprint,
    build_factory_blueprint, extract_bus_plan, generate_main_bus_blueprint,
    verify_blueprint_with_prototypes,
};
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::cluster::{
    NodePlacement, SplitCostConfig, extract_factory_graph, fafp_ns_partition,
};
use metatorio_runtime::document::{
    AppDocument, ExternalInput, FactoryDocument, FactorySettings, FlowTarget, PlanningPreferences,
    ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, MechanicId, ProjectId, TargetId};
use metatorio_runtime::solve::{MechanicSolution, Runtime, SolveStatus, make_game_state};
use metatorio_solver::LpSolver;

// Count solved work separately from the physical rounding needed for each
// independent production line. Recipe names alone conflate equipment variants.
type WorkKey<'a> = (&'a str, &'a str, &'a str, &'a str, &'a [(String, String)]);
fn solved_work(plan: &BusPlan) -> HashMap<WorkKey<'_>, f64> {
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

fn check_material_balance(plan: &BusPlan) {
    let mut next = 0;
    let mut global = HashMap::<(bool, &str), f64>::new();
    for line in &plan.bus_opt.lines {
        assert_eq!(line.branches.start, next);
        assert!(!line.branches.is_empty());
        next = line.branches.end;
        let mut balance = HashMap::<(bool, &str), f64>::new();
        for (fluid, list, sign) in [
            (false, &line.external_items, 1.),
            (true, &line.external_fluids, 1.),
            (false, &line.targets, -1.),
        ] {
            for (key, rate) in list {
                *balance.entry((fluid, key)).or_default() += rate * sign;
                *global.entry((fluid, key)).or_default() += rate * sign;
            }
        }
        for i in line.branches.clone() {
            let b = &plan.branches[i];
            assert_eq!(b.index, i);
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
        for (key, excess) in balance {
            assert!(excess.abs() < 1e-7, "{line:?}, {key:?} residual {excess}");
        }
    }
    assert_eq!(next, plan.branches.len());
    for (fluid, list, sign) in [
        (false, &plan.external_items, 1.),
        (true, &plan.external_fluids, 1.),
        (false, &plan.target_outputs, -1.),
    ] {
        for (key, rate) in list {
            *global.entry((fluid, key)).or_default() -= rate * sign;
        }
    }
    for (key, excess) in global {
        assert!(excess.abs() < 1e-7, "{key:?} residual {excess}");
    }
}

fn load_store_and_ports() -> (PrototypeStore, FluidPortRegistry) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dump_path = manifest_dir.join("../../assets/data-raw-dump.json");
    let raw = std::fs::read(&dump_path).expect("读取 data-raw-dump.json 失败");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 JSON 失败");
    let store = PrototypeStore::load(&dump).expect("加载 PrototypeStore 失败");
    let ports = FluidPortRegistry::from_raw_dump(&dump);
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
        alternative_count: 1,
        machine_preferences: Vec::new(),
        enumerate_modules: vec![IdWithQuality::new("productivity-module-3", "normal")],
        enumerate_beacons: Vec::new(),
        preserve_existing_mechanics: false,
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
        name: name.to_string(),
        settings: FactorySettings {
            planet: Some("nauvis".to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        targets: flow_targets,
        target_expressions: Vec::new(),
        external_inputs,
        mechanics: Vec::new(),
    };

    AppDocument {
        schema_version: 1,
        projects: vec![ProjectDocument {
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
fn exp_six_science_height_stratified_2d_floorplan() {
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
    let mut rt = Runtime::from_document(doc);
    rt.install_context("real".to_string(), store.clone());
    let solve_res = rt.auto_plan(project_id, factory_id).unwrap();
    let saved_doc = rt.document_for_save(project_id).unwrap();
    let project = &saved_doc.projects[0];
    let factory = &project.factories[0];
    let game = make_game_state(&store, project);
    let options = LayoutOptions::default();

    let single = LayoutOptions {
        single_bus: true,
        ..options.clone()
    };
    let flat_bp =
        build_factory_blueprint(factory, &solve_res.status, &store, &ports, &game, &single)
            .unwrap();
    let (fw, fh, f_fill) = blueprint_fill_metrics(&flat_bp);
    let flat_area = fw * fh;
    // Compare against a fully routed throughput-only plan for the identical solve.
    let original = extract_bus_plan(
        factory,
        &solve_res.status,
        &store,
        &ports,
        &game,
        options.effective_belt_spec().items_per_sec,
    )
    .unwrap();
    let (_, original_layout) = generate_main_bus_blueprint(&original, &ports, &options).unwrap();
    let (left, top, right, bottom) = original_layout.bounding_box;
    assert!(flat_bp.verification.passed, "{:?}", flat_bp.verification);
    assert!(flat_area < (right - left + 1) * (bottom - top + 1));
    assert_eq!(
        original_layout.total_machines,
        flat_bp.layout_report.total_machines
    );
    assert_eq!(original.target_outputs, flat_bp.plan.target_outputs);
    assert!(flat_bp.plan.bus_opt.lines.is_empty());
    let render = || {
        build_factory_blueprint(factory, &solve_res.status, &store, &ports, &game, &options)
            .unwrap()
    };
    let pool = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    };
    let divided = pool(1).install(render);
    let parallel = pool(4).install(render);
    assert!(
        divided.blueprint_string == parallel.blueprint_string,
        "the worker count changed the exported blueprint"
    );
    assert_eq!(divided.plan.bus_opt.lines, parallel.plan.bus_opt.lines);
    assert_eq!(
        divided.layout_report.line_bounds,
        parallel.layout_report.line_bounds
    );
    let (dw, dh, _) = blueprint_fill_metrics(&divided);
    let divided_area = dw * dh;
    let layout = &divided.layout_report;
    assert!(divided.verification.passed, "{:?}", divided.verification);
    assert!(divided_area < flat_area);
    assert!(divided.plan.bus_opt.lines.len() > 1);
    assert_eq!(layout.line_bounds.len(), divided.plan.bus_opt.lines.len());
    assert_eq!(divided.plan.external_items, flat_bp.plan.external_items);
    assert_eq!(divided.plan.external_fluids, flat_bp.plan.external_fluids);
    assert_eq!(divided.plan.target_outputs, flat_bp.plan.target_outputs);
    assert_eq!(
        layout.total_machines,
        flat_bp.layout_report.total_machines + layout.additional_machines
    );
    assert!(layout.total_machines <= 9 * flat_bp.layout_report.total_machines / 8);
    assert!(
        band_pressure(&divided.plan).split_transfers < band_pressure(&flat_bp.plan).split_transfers
    );
    check_material_balance(&divided.plan);
    for (i, line) in divided.plan.bus_opt.lines.iter().enumerate() {
        let physical = layout.production_ports(&divided.plan, i).unwrap();
        let (left, top, right, bottom) = layout.line_bounds[i];
        for p in &physical {
            assert!((left..=right).contains(&p.x) && (top..=bottom).contains(&p.y));
            assert!(
                divided
                    .blueprint
                    .entities
                    .iter()
                    .any(|e| e.position.x.floor() == p.x as f64
                        && e.position.y.floor() == p.y as f64)
            );
        }
        for (fluid, output, flows) in [
            (false, false, &line.external_items),
            (true, false, &line.external_fluids),
            (false, true, &line.targets),
        ] {
            for (key, rate) in flows {
                let sum = physical
                    .iter()
                    .filter(|p| p.fluid == fluid && p.output == output && p.resource == key)
                    .map(|p| p.rate)
                    .sum::<f64>();
                assert!(
                    (sum - rate).abs() < 1e-7,
                    "line {i} {key} has {sum}, expected {rate}"
                );
            }
        }
    }
    assert!(
        layout
            .production_ports(&divided.plan, layout.line_bounds.len())
            .is_none()
    );
    let before = solved_work(&original);
    let after = solved_work(&divided.plan);
    assert_eq!(before.len(), after.len());
    for (key, required) in before {
        assert!((after[&key] - required).abs() < 1e-7, "{key:?} changed");
    }
    // Round-tripping the selected plan through the public, spaced renderer
    // must also keep physical line boundaries and route all products.
    let (redrawn, info) = generate_main_bus_blueprint(&divided.plan, &ports, &options).unwrap();
    assert_eq!(info.total_machines, layout.total_machines);
    assert_eq!(info.line_bounds.len(), layout.line_bounds.len());
    let checks = verify_blueprint_with_prototypes(&redrawn, &options, &ports);
    assert!(checks.passed, "{checks:?}");
    let mut broken = divided.plan.clone();
    broken.bus_opt.lines[1].branches.start -= 1;
    assert!(generate_main_bus_blueprint(&broken, &ports, &options).is_err());

    let mut stale = divided.plan.clone();
    stale.bus_opt.lines[0].external_items[0].1 += 1.;
    assert!(generate_main_bus_blueprint(&stale, &ports, &options).is_err());

    let (export, comparison) = pool(4)
        .install(|| {
            build_clustered_factory_blueprint(
        factory,
        &solve_res.status,
        &store,
        &ports,
        &game,
        &options,
    )
        })
        .unwrap();
    let (width, height, _) = blueprint_fill_metrics(&export);
    assert_eq!(comparison.baseline_area, Some(i64::from(divided_area)));
    assert!(export.verification.passed, "{:?}", export.verification);
    assert!(width * height <= divided_area);
    if comparison.used_candidate {
        assert!(comparison.candidate_verified);
        assert!(width * height < divided_area);
        assert!(
            i64::from(width * height) * i64::from(export.verification.max_pipe_extent.max(1))
                < i64::from(divided_area) * i64::from(divided.verification.max_pipe_extent.max(1))
        );
    } else {
        assert_eq!(export.blueprint_string, divided.blueprint_string);
    }
    println!(
        "[Baseline 扁平单总线] {fw}x{fh} (面积 {flat_area}) | 真实占空比: {:.1}%",
        f_fill * 100.0
    );

    let g = extract_factory_graph(
        project,
        factory,
        &solve_res.status,
        &store,
        options.effective_belt_spec().items_per_sec,
    )
    .unwrap();
    let part = fafp_ns_partition(&g, &SplitCostConfig::default(), true);
    let SolveStatus::Solved {
        cost,
        mechanics: ref all_sols,
        flows: ref all_flows,
    } = solve_res.status
    else {
        panic!("not solved");
    };
    let sol_by_id: HashMap<MechanicId, &MechanicSolution> = all_sols
        .iter()
        .filter(|s| !s.is_virtual)
        .map(|s| (s.mechanic, s))
        .collect();

    let mut l1_specs: Vec<(String, Vec<(MechanicId, f64)>)> = Vec::new();
    for z in 0..part.zone_names.len() {
        let mut mechs = Vec::new();
        for (u, pl) in part.placements.iter().enumerate() {
            let Some(mid) = g.nodes[u].mechanic_id else {
                continue;
            };
            match pl {
                NodePlacement::SingleZone(zu) if *zu == z => mechs.push((mid, 1.0)),
                NodePlacement::SplitAcrossZones { zones, .. } if zones.contains(&z) => {
                    if let Some(&(_, f)) = pl
                        .zone_shares(&part.attribution[u])
                        .iter()
                        .find(|(zo, _)| *zo == Some(z))
                    {
                        mechs.push((mid, f));
                    }
                }
                _ => {}
            }
        }
        if !mechs.is_empty() {
            l1_specs.push((part.zone_names[z].clone(), mechs));
        }
    }

    // 高度分层拆分（阈值 15 台）+ 2D 序列对布图
    let mut blocks = Vec::new();
    for (zn, ms) in &l1_specs {
        let sub_groups = height_stratified_split(
            zn, ms, factory, cost, &sol_by_id, all_flows, &store, &ports, &game, &options, 15.0,
            0.48,
        );
        for (sn, sm) in sub_groups {
            let bp = build_zone_blueprint(
                factory, cost, &sol_by_id, all_flows, &store, &ports, &game, &options, &sn, &sm,
            )
            .unwrap();
            assert!(bp.verification.passed, "子块 {sn} 校验失败");
            blocks.push(BlockSpec::from_generated(sn, &bp));
        }
    }

    let links = infer_inter_block_links(&blocks);
    let t0 = Instant::now();
    let fp = sequence_pair_floorplan(&blocks, &links, &FloorplanConfig::default());
    let sa_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let area_diff = (fp.area as f64 / flat_area as f64 - 1.0) * 100.0;
    println!(
        "[高度分层 + 2D 序列对] {} 块 | {}x{} (面积 {}, {:+.1}%) | 走廊估算: {} | SA: {:.1} ms",
        blocks.len(),
        fp.width,
        fp.height,
        fp.area,
        area_diff,
        fp.estimated_corridor_wire,
        sa_ms
    );
    assert!(
        fp.area < flat_area,
        "高度分层 + 2D 序列对布图面积应显著小于扁平单总线"
    );
}
