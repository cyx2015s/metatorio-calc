//! 使用仓库内置的 Space Age 数据验证列生成。常规工厂和电磁科技包保留全量枚举成本对照。
//! 六地量子处理器只测列生成，按需运行并检查回写后各品质目标的实际供给。
//!
//! `cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench universe_column_generation_timings -- --exact --ignored --nocapture`

#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

#[path = "column_gen_bench/budgets.rs"]
mod budgets;
#[path = "column_gen_bench/enumerated.rs"]
mod enumerated;
#[path = "column_gen_bench/implicit_budget.rs"]
mod implicit_budget;
#[path = "column_gen_bench/moss.rs"]
mod moss;
#[path = "column_gen_bench/partial_slots.rs"]
mod partial_slots;
#[path = "column_gen_bench/preserved_universe.rs"]
mod preserved_universe;
#[path = "column_gen_bench/scripted_beacons.rs"]
mod scripted_beacons;
#[path = "column_gen_bench/semantic_regressions.rs"]
mod semantic_regressions;
#[path = "column_gen_bench/space_age_budget.rs"]
mod space_age_budget;
#[path = "column_gen_bench/universe_hard_budget.rs"]
mod universe_hard_budget;

use std::time::Instant;

use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{DualVar, IdWithQuality, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::{
    AppDocument, AutoBeaconPlan, ExternalInput, FactoryDocument, FactorySettings, FlowTarget,
    PlanningPreferences, ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_runtime::solve::{Runtime, SolveStatus};
use metatorio_solver::LpSolver;

use metatorio_runtime::{analysis::AnalysisScope, state::read::ReadScope};

fn bench_factory(rt: &Runtime) -> ReadScope<'_> {
    rt.state()
        .read_scope(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
        .unwrap()
}

// Avoid competing for memory and CPU during large comparisons.
static BENCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn column_generation_session(run: impl FnOnce()) {
    let _guard = BENCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    run();
}

fn load_real_store() -> PrototypeStore {
    let dump_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump.json"
    );
    let raw = std::fs::read(dump_path).expect("读取 assets/data-raw-dump.json 失败");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump JSON 失败");
    PrototypeStore::load(&dump).expect("加载 PrototypeStore 失败")
}

fn make_nauvis_project(
    item_id: &str,
    target_quality: &str,
    quality_limit: &str,
    amount: f64,
    beacons: Vec<AutoBeaconPlan>,
) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);
    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some(quality_limit.to_string());
    settings.major_quality = quality_limit.to_string();
    settings.solver = LpSolver::Highs;

    let planning = PlanningPreferences {
        alternative_count: Some(2),
        machine_preferences: Vec::new(),
        enumerate_modules: vec![
            IdWithQuality::new("productivity-module-3", quality_limit),
            IdWithQuality::new("quality-module-3", quality_limit),
            IdWithQuality::new("speed-module-3", quality_limit),
            IdWithQuality::new("efficiency-module-3", quality_limit),
        ],
        enumerate_beacons: beacons,
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
    };

    let factory = FactoryDocument {
        id: factory_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: format!("{item_id}-{target_quality}"),
        settings: FactorySettings {
            planet: Some("nauvis".to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        budgets: Vec::new(),
        targets: vec![FlowTarget {
            id: TargetId(1),
            flow: DualVar::Item(IdWithQuality::new(item_id, target_quality)),
            amount,
        }],
        target_expressions: Vec::new(),
        external_inputs: vec![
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
        ],
        mechanics: Default::default(),
    };

    AppDocument {
        origin: Default::default(),
        projects: vec![ProjectDocument {
            row_annotations: Default::default(),
            inspection_settings: Default::default(),
            id: project_id,
            name: "bench".to_string(),
            settings,
            planning,
            context_id: Some("bench".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
    }
}

fn run_one(label: &str, store: &PrototypeStore, doc: &AppDocument) {
    let project_id = doc.projects[0].id;
    let factory_id = doc.projects[0].factories[0].id;
    let ctx_id = doc.projects[0]
        .context_id
        .clone()
        .unwrap_or_else(|| "bench".to_string());

    let mut rt_full = Runtime::from_document(doc.clone()).unwrap();
    PlanMode::Physical.install(&mut rt_full);
    rt_full
        .install_context(ctx_id.clone(), store.clone())
        .unwrap();
    let t0 = Instant::now();
    let full_res = rt_full.auto_plan(project_id, factory_id);
    let full_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut rt_cg = Runtime::from_document(doc.clone()).unwrap();
    PlanMode::Optimized.install(&mut rt_cg);
    rt_cg.install_context(ctx_id, store.clone()).unwrap();
    let t1 = Instant::now();
    let cg_res = rt_cg.auto_plan(project_id, factory_id);
    let cg_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let (full_cost, full_cands, full_used) = match &full_res {
        Ok(r) => match &r.status {
            SolveStatus::Solved { cost, .. } => (
                Some(*cost),
                r.report.plan.as_ref().unwrap().model.columns.total,
                r.report.plan.as_ref().unwrap().candidates_used,
            ),
            SolveStatus::NotSolved { description, .. } => {
                eprintln!("[{label}] FULL NotSolved: {description}");
                (
                    None,
                    r.report
                        .plan
                        .as_ref()
                        .map_or(0, |plan| plan.model.columns.total),
                    0,
                )
            }
        },
        Err(e) => {
            eprintln!("[{label}] FULL Err: {e}");
            (None, 0, 0)
        }
    };

    let (cg_cost, cg_cols, cg_used) = match &cg_res {
        Ok(r) => match &r.status {
            SolveStatus::Solved { cost, .. } => (
                Some(*cost),
                r.report.plan.as_ref().unwrap().model.columns.total,
                r.report.plan.as_ref().unwrap().candidates_used,
            ),
            SolveStatus::NotSolved { description, .. } => {
                eprintln!("[{label}] CG NotSolved: {description}");
                (
                    None,
                    r.report
                        .plan
                        .as_ref()
                        .map_or(0, |plan| plan.model.columns.total),
                    0,
                )
            }
        },
        Err(e) => {
            eprintln!("[{label}] CG Err: {e}");
            (None, 0, 0)
        }
    };

    let speedup = if cg_ms > 0.0 { full_ms / cg_ms } else { 0.0 };
    let rel_diff = match (full_cost, cg_cost) {
        (Some(fc), Some(cc)) => Some((cc - fc).abs() / fc.abs().max(1.0)),
        _ => None,
    };

    println!(
        "| {label:<28} | Full: {full_cands:>6} cols, {full_ms:>8.1} ms, cost={:<10} (used={full_used:>2}) | CG: {cg_cols:>5} cols, {cg_ms:>7.1} ms, cost={:<10} (used={cg_used:>2}) | speedup={speedup:>5.2}x | rel_diff={:<9} |",
        full_cost
            .map(|c| format!("{c:.4}"))
            .unwrap_or_else(|| "N/A".into()),
        cg_cost
            .map(|c| format!("{c:.4}"))
            .unwrap_or_else(|| "N/A".into()),
        rel_diff
            .map(|d| format!("{d:.2e}"))
            .unwrap_or_else(|| "N/A".into()),
    );

    assert!(full_cost.is_some(), "[{label}] full enumeration must solve");
    assert!(cg_cost.is_some(), "[{label}] column generation must solve");
    if let (Some(fc), Some(cc)) = (full_cost, cg_cost) {
        let diff = (cc - fc).abs() / fc.abs().max(1.0);
        assert!(
            diff < 1e-4,
            "[{label}] 列生成与全量枚举最优成本偏差过大: full={fc}, cg={cc}, rel_diff={diff}"
        );
    }
}

#[test]
fn benchmark_quality_tiers_real_dump() {
    column_generation_session(|| {
        let store = load_real_store();

        let beacon_speed_8 = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new("beacon", "legendary"),
                    count: 8,
                    share: 2.0,
                    modules: vec![(IdWithQuality::new("speed-module-3", "legendary"), 2)],
                }],
            },
        };

        println!(
            "\n=== Real Factorio Space Age Dump Benchmark (Full Enumeration vs Column Generation) ==="
        );

        // 1. 同一目标（processing-unit 1.0/s）在不同品质需求下的对比
        for quality in ["normal", "uncommon", "rare", "epic", "legendary"] {
            let doc = make_nauvis_project("processing-unit", quality, quality, 1.0, Vec::new());
            run_one(&format!("proc-unit ({quality})"), &store, &doc);
        }

        let mut penalized = make_nauvis_project("processing-unit", "rare", "rare", 1.0, Vec::new());
        penalized.projects[0]
            .settings
            .orbital_transport_costs
            .item_flow_penalty_per_sec = 0.005;
        run_one("proc-unit (rare, penalty)", &store, &penalized);

        // 2. 传说品质 + 插件塔方案（组合数翻倍）
        let doc_beacon = make_nauvis_project(
            "processing-unit",
            "legendary",
            "legendary",
            1.0,
            vec![beacon_speed_8],
        );
        run_one("proc-unit (legendary+beacon)", &store, &doc_beacon);

        // 3. 仓库自带的传说虫卵回归工程（使用 HiGHS 后端）
        let mut biter_doc: AppDocument =
            serde_json::from_str(include_str!("data/legendary-biter-egg.json"))
                .expect("解析 legendary-biter-egg.json 失败");
        biter_doc.projects[0].settings.solver = LpSolver::Highs;
        run_one("legendary-biter-egg fixture", &store, &biter_doc);
    });
}

fn make_universe_project(
    item_id: &str,
    target_location: metatorio_core::Location,
    target_quality: &str,
    quality_limit: &str,
    amount: f64,
    beacons: Vec<AutoBeaconPlan>,
) -> AppDocument {
    use metatorio_core::{LocatedDualVar, Location};
    use metatorio_runtime::document::{LocatedTarget, UniverseDocument};
    use metatorio_runtime::id::UniverseId;

    let project_id = ProjectId(1);
    let universe_id = UniverseId(10);

    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some(quality_limit.to_string());
    settings.major_quality = quality_limit.to_string();
    settings.solver = LpSolver::Highs;

    let planning = PlanningPreferences {
        alternative_count: Some(1),
        machine_preferences: Vec::new(),
        enumerate_modules: vec![
            IdWithQuality::new("productivity-module-3", quality_limit),
            IdWithQuality::new("quality-module-3", quality_limit),
            IdWithQuality::new("speed-module-3", quality_limit),
        ],
        enumerate_beacons: beacons,
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
    };

    // 宇宙工厂：行星天然矿藏与太空星块由隐式来源自动提供，这里只给各星球少量电网/外部基准
    let mut external_inputs = Vec::new();
    let mut next_ext = 1u64;
    for loc in [
        Location::planet("nauvis"),
        Location::planet("vulcanus"),
        Location::planet("fulgora"),
        Location::planet("gleba"),
        Location::planet("aquilo"),
        Location::Space,
    ] {
        external_inputs.push(metatorio_runtime::document::LocatedExternalInput {
            id: ExternalInputId(next_ext),
            flow: LocatedDualVar::new(loc, DualVar::Electricity),
            penalty: 1e-6,
        });
        next_ext += 1;
    }

    let universe = UniverseDocument {
        id: universe_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: format!("universe-{item_id}-{target_quality}"),
        external_inputs,
        mechanics: Default::default(),
        targets: vec![LocatedTarget {
            id: TargetId(1),
            flow: LocatedDualVar::new(
                target_location,
                DualVar::Item(IdWithQuality::new(item_id, target_quality)),
            ),
            amount,
        }],
        target_expressions: Vec::new(),
        strict_source: true,
        strict_sink: false,
        budgets: Vec::new(),
    };

    AppDocument {
        origin: Default::default(),
        projects: vec![ProjectDocument {
            row_annotations: Default::default(),
            inspection_settings: Default::default(),
            id: project_id,
            name: "universe-bench".to_string(),
            settings,
            planning,
            context_id: Some("bench".to_string()),
            factories: Vec::new(),
            universes: vec![universe],
        }],
    }
}

fn measure_universe(
    label: &str,
    store: &PrototypeStore,
    doc: &AppDocument,
    mode: PlanMode,
) -> (f64, f64) {
    let project = &doc.projects[0];
    let universe = &project.universes[0];
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    mode.install(&mut rt);
    rt.install_context(project.context_id.clone().unwrap(), store.clone())
        .unwrap();
    let start = Instant::now();
    let result = rt
        .auto_plan_universe(project.id, universe.id)
        .unwrap_or_else(|e| panic!("[{label}] planning failed: {e:?}"));
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    let metatorio_runtime::universe::UniverseSolveStatus::Solved { cost, flows, .. } =
        result.status
    else {
        panic!("[{label}] writeback failed: {:?}", result.status);
    };
    assert!(cost.is_finite(), "[{label}] invalid cost: {cost}");
    for target in &universe.targets {
        let actual = flows
            .iter()
            .find(|f| f.flow == target.flow)
            .map_or(0.0, |f| f.amount);
        assert!(
            actual.is_finite() && actual + 1e-7 >= target.amount,
            "[{label}] {:?}: got {actual}, expected at least {}",
            target.flow,
            target.amount
        );
    }
    eprintln!(
        "[{label}] {ms:.1} ms, columns={}, used={}, cost={cost:.6}",
        result.report.plan.as_ref().unwrap().candidates,
        result.report.plan.as_ref().unwrap().candidates_used
    );
    (cost, ms)
}

#[test]
fn benchmark_universe_em_science_real_dump() {
    use metatorio_core::Location;
    column_generation_session(|| {
        let store = load_real_store();
        println!("\n=== Real Space Age UNIVERSE Factory Benchmark: EM Science (6 Locations) ===");
        for quality in ["normal", "rare", "legendary"] {
            let doc = make_universe_project(
                "electromagnetic-science-pack",
                Location::planet("nauvis"),
                quality,
                quality,
                1.0,
                Vec::new(),
            );
            let label = format!("em-science@nauvis ({quality})");
            let (cg, cg_ms) =
                measure_universe(&format!("{label} CG"), &store, &doc, PlanMode::Optimized);
            let (full, full_ms) =
                measure_universe(&format!("{label} Full"), &store, &doc, PlanMode::Physical);
            let diff = (cg - full).abs() / full.abs().max(1.0);
            eprintln!(
                "[{label}] speedup={:.2}x rel_diff={diff:.2e}",
                full_ms / cg_ms
            );
            assert!(
                diff < 1e-4,
                "[{label}] full={full}, cg={cg}, rel_diff={diff}"
            );
        }
    });
}

#[test]
#[ignore = "release timings for six-location column generation"]
fn universe_column_generation_timings() {
    use metatorio_core::Location;
    column_generation_session(|| {
        let store = load_real_store();
        for quality in ["normal", "rare", "legendary"] {
            let doc = make_universe_project(
                "quantum-processor",
                Location::planet("nauvis"),
                quality,
                quality,
                0.5,
                Vec::new(),
            );
            measure_universe(
                &format!("quantum-proc@nauvis ({quality}) CG"),
                &store,
                &doc,
                PlanMode::Optimized,
            );
        }
    });
}

#[test]
#[ignore = "release pricing timings with real Space Age data"]
fn pricing_timings() {
    column_generation_session(|| {
        let store = load_real_store();
        for penalty in [0.0, 0.005] {
            let mut doc = make_nauvis_project("processing-unit", "rare", "rare", 1.0, Vec::new());
            doc.projects[0]
                .settings
                .orbital_transport_costs
                .item_flow_penalty_per_sec = penalty;
            let project = &doc.projects[0];
            for _ in 0..5 {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                rt.install_context(
                    project.context_id.clone().unwrap_or_else(|| "bench".into()),
                    store.clone(),
                )
                .unwrap();
                let start = Instant::now();
                let result = rt.auto_plan(project.id, project.factories[0].id).unwrap();
                let SolveStatus::Solved { cost, .. } = result.status else {
                    panic!("planning failed")
                };
                eprintln!(
                    "penalty={penalty} elapsed={:?} cost={cost}",
                    start.elapsed()
                );
            }
        }
    });
}

/// Run on an external project without checking its data into the repository.
/// Set METATORIO_STRESS_DOC and METATORIO_STRESS_DUMP to absolute paths.
#[test]
#[ignore = "requires an external universe and its game dump"]
fn stress_universe_file() {
    column_generation_session(|| {
        let read = |name| std::fs::read(std::env::var_os(name).expect(name)).unwrap();
        let mut doc: AppDocument = serde_json::from_slice(&read("METATORIO_STRESS_DOC")).unwrap();
        let [project] = doc.projects.as_mut_slice() else {
            panic!("expected one project")
        };
        let [universe] = project.universes.as_slice() else {
            panic!("expected one universe")
        };
        let id = project.id;
        let uid = universe.id;
        let mut expected = std::collections::HashMap::new();
        for target in &universe.targets {
            if matches!(target.flow.flow, DualVar::VirtualScience(_))
                && !universe
                    .external_inputs
                    .iter()
                    .any(|source| source.flow == target.flow)
            {
                *expected.entry(target.flow.clone()).or_insert(0.0) += target.amount;
            }
        }
        let context = project.context_id.clone().expect("missing context");
        eprintln!(
            "targets={} expressions={} inputs={} backend={:?} -> HiGHS",
            universe.targets.len(),
            universe.target_expressions.len(),
            universe.external_inputs.len(),
            project.settings.solver
        );
        project.settings.solver = LpSolver::Highs;
        let mut rt = Runtime::from_document(doc).unwrap();
        let dump = read("METATORIO_STRESS_DUMP");
        rt.install_context(
            context,
            PrototypeStore::load(&serde_json::from_slice(&dump).unwrap()).unwrap(),
        )
        .unwrap();
        let target = metatorio_runtime::analysis::AnalysisScope::Universe(uid);
        let effective = *rt
            .state()
            .read_scope(id, target)
            .unwrap()
            .setting::<metatorio_runtime::settings::fields::Solver>()
            .unwrap();
        if effective != LpSolver::Highs {
            // This benchmark explicitly selects HiGHS on its private copy,
            // including a pre-existing universe-local backend.
            rt.dispatch(metatorio_runtime::AppMessage::Settings {
                project: id,
                target: Some(target),
                action: metatorio_runtime::SettingAction::replace::<
                    metatorio_runtime::settings::fields::Solver,
                >(LpSolver::Highs),
            })
            .unwrap();
        }
        let start = Instant::now();
        let result = rt.auto_plan_universe(id, uid).unwrap();
        assert_eq!(result.report.solver, LpSolver::Highs);
        let elapsed = start.elapsed();
        let metatorio_runtime::universe::UniverseSolveStatus::Solved { cost, flows, .. } =
            result.status
        else {
            panic!("writeback failed: {:?}", result.status)
        };
        assert!(cost.is_finite());
        eprintln!(
            "elapsed={elapsed:?} cost={cost} columns={} used={}",
            result.report.plan.as_ref().unwrap().candidates,
            result.report.plan.as_ref().unwrap().candidates_used
        );
        for (target, amount) in expected {
            let actual = flows
                .iter()
                .find(|f| f.flow == target)
                .map_or(0.0, |f| f.amount);
            eprintln!("{target:?} expected={amount} actual={actual}");
            assert!((actual - amount).abs() <= 1e-7 * amount.abs().max(1.0));
        }
        // Only export a validated plan, and never replace an existing file.
        if let Some(path) = std::env::var_os("METATORIO_STRESS_OUTPUT") {
            let doc = rt.document_for_save(id).unwrap();
            let file = std::fs::File::create_new(path).unwrap();
            serde_json::to_writer_pretty(file, &doc).unwrap();
        }
    });
}
