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
    FluidPortRegistry, LayoutOptions, build_clustered_factory_blueprint, build_factory_blueprint,
    extract_bus_plan, generate_main_bus_blueprint,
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
    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some("normal".to_string());
    settings.major_quality = "normal".to_string();
    settings.solver = LpSolver::Highs;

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

    let flat_bp =
        build_factory_blueprint(factory, &solve_res.status, &store, &ports, &game, &options)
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
    assert!(flat_bp.verification.passed);
    assert!(flat_area < (right - left + 1) * (bottom - top + 1));
    assert_eq!(
        original_layout.total_machines,
        flat_bp.layout_report.total_machines
    );
    assert_eq!(original.target_outputs, flat_bp.plan.target_outputs);
    let (export, comparison) = build_clustered_factory_blueprint(
        factory,
        &solve_res.status,
        &store,
        &ports,
        &game,
        &options,
    )
    .unwrap();
    let (width, height, _) = blueprint_fill_metrics(&export);
    assert_eq!(comparison.baseline_area, Some(i64::from(flat_area)));
    assert!(export.verification.passed);
    assert!(width * height <= flat_area);
    if comparison.used_candidate {
        assert!(comparison.candidate_verified);
        assert!(width * height < flat_area);
        assert!(
            i64::from(width * height) * i64::from(export.verification.max_pipe_extent.max(1))
                < i64::from(flat_area) * i64::from(flat_bp.verification.max_pipe_extent.max(1))
        );
    } else {
        assert_eq!(export.blueprint_string, flat_bp.blueprint_string);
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
