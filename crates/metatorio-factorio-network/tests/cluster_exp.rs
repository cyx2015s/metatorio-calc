//! 真实生产场景下的工厂流图聚类与节点分裂实测。
//!
//! 运行命令：
//! `cargo test --release -p metatorio-factorio-network --no-default-features --features highs --test cluster_exp -- --nocapture`

#![cfg(feature = "highs")]

use std::collections::BTreeMap;
use std::time::Instant;

use metatorio_core::{Accessible, DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_network::extract_factory_graph;
use metatorio_network::{
    NodePlacement, Role, SplitCostConfig, fafp_ns_partition, louvain_baseline,
};
use metatorio_runtime::document::{
    AppDocument, ExternalInput, FactoryDocument, FactorySettings, FlowTarget, PlanningPreferences,
    ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_runtime::solve::{Runtime, SolveStatus};
use metatorio_solver::LpSolver;

fn load_real_store() -> PrototypeStore {
    let dump_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump.json"
    );
    let raw = std::fs::read(dump_path).expect("读取 assets/data-raw-dump.json 失败");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump JSON 失败");
    PrototypeStore::load(&dump).expect("加载 PrototypeStore 失败")
}

fn build_nauvis_doc(
    name: &str,
    targets: Vec<(DualVar, f64)>,
    all_accessible: bool,
    milestones: Vec<&str>,
) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);
    let mut settings = ProjectSettings::default();
    settings.all_accessible = all_accessible;
    settings.quality_limit = Some("normal".to_string());
    settings.major_quality = "normal".to_string();
    settings.solver = LpSolver::Highs;
    if !all_accessible {
        settings.milestones = milestones
            .into_iter()
            .map(|m| metatorio_runtime::document::Milestone {
                node: Accessible::Planet(m.to_string()),
                unlocked: false,
            })
            .collect();
    }

    let planning = PlanningPreferences {
        alternative_count: Some(1),
        machine_preferences: Vec::new(),
        enumerate_modules: vec![IdWithQuality::new("productivity-module-3", "normal")],
        enumerate_beacons: Vec::new(),
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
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

    let factory = FactoryDocument {
        id: factory_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: name.to_string(),
        settings: FactorySettings {
            planet: Some("nauvis".to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        budgets: Vec::new(),
        targets: flow_targets,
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
            name: "cluster-exp".to_string(),
            settings,
            planning,
            context_id: Some("real".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
    }
}

fn build_fulgora_doc(name: &str, amount: f64) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);
    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some("normal".to_string());
    settings.major_quality = "normal".to_string();
    settings.solver = LpSolver::Highs;

    let planning = PlanningPreferences {
        alternative_count: Some(1),
        machine_preferences: Vec::new(),
        enumerate_modules: vec![IdWithQuality::new("productivity-module-3", "normal")],
        enumerate_beacons: Vec::new(),
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
    };

    let factory = FactoryDocument {
        id: factory_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: name.to_string(),
        settings: FactorySettings {
            planet: Some("fulgora".to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        budgets: Vec::new(),
        targets: vec![FlowTarget {
            id: TargetId(1),
            flow: DualVar::Item(IdWithQuality::new("electromagnetic-science-pack", "normal")),
            amount,
        }],
        target_expressions: Vec::new(),
        external_inputs: vec![
            ExternalInput {
                id: ExternalInputId(1),
                flow: DualVar::Entity(IdWithQuality::new("scrap", "normal")),
                penalty: 1.0,
            },
            ExternalInput {
                id: ExternalInputId(2),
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
            name: "cluster-fulgora".to_string(),
            settings,
            planning,
            context_id: Some("real".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
    }
}

fn run_scenario(store: &PrototypeStore, doc: AppDocument) {
    let project_id = doc.projects[0].id;
    let factory_id = doc.projects[0].factories[0].id;
    let name = doc.projects[0].factories[0].name.clone();

    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("real".to_string(), store.clone())
        .unwrap();

    let t0 = Instant::now();
    let res = rt
        .auto_plan(project_id, factory_id)
        .expect("auto_plan 调用失败");
    let plan_ms = t0.elapsed().as_secs_f64() * 1000.0;

    assert!(
        matches!(res.status, SolveStatus::Solved { .. }),
        "[{name}] 自动规划未求解成功: {:?}",
        res.status
    );

    let snapshot = rt
        .factory_task(project_id, factory_id)
        .unwrap()
        .resolve()
        .unwrap();
    let game = snapshot.game_state();
    let solved = snapshot.delivery(&res, &game).expect("求解回执校验失败");
    let g = extract_factory_graph(&solved, 45.0).expect("流图抽取失败");
    let internal_count = g.nodes.iter().filter(|n| n.role == Role::Activity).count();

    println!("\n======================================================================");
    println!(
        "【真实场景】{name} | 自动规划耗时 {plan_ms:.1} ms | 有效内部机制: {internal_count} | 总节点: {} | 流边: {}",
        g.nodes.len(),
        g.edges.len()
    );

    // 1. Louvain baseline
    let lv = louvain_baseline(&g, 1.0).unwrap();
    let mut lv_groups: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (u, &c) in lv.iter().enumerate() {
        if g.nodes[u].role == Role::Activity {
            lv_groups
                .entry(c)
                .or_default()
                .push(g.nodes[u].data.name.clone());
        }
    }
    println!("  [Louvain 无分裂] 社区数: {}", lv_groups.len());
    for (c, members) in &lv_groups {
        println!("    - 社区 {}: {}", c + 1, members.join(", "));
    }

    // 2. Hard partition (no split) vs FAFP-NS (with split)
    let cfg = SplitCostConfig::default();
    let t_hard = Instant::now();
    let hard = fafp_ns_partition(&g, &cfg, false).unwrap();
    let _hard_us = t_hard.elapsed().as_micros();

    let t_split = Instant::now();
    let split = fafp_ns_partition(&g, &cfg, true).unwrap();
    let split_us = t_split.elapsed().as_micros();
    for (placement, attribution) in split.placements.iter().zip(&split.attribution) {
        let shares = placement.zone_shares(attribution);
        let total = shares.iter().map(|(_, share)| share).sum::<f64>();
        assert!((total - 1.0).abs() < 1e-9);
        assert!(shares.iter().all(|(zone, share)| {
            zone.is_none_or(|z| z < split.zone_seeds.len()) && *share >= 0.0
        }));
    }

    println!(
        "  [硬划分 (禁止分裂)] 分区数: {} | 跨区蓝带流: {:.2} | 跨区接口: {} | 闭环SCC: {}",
        hard.zone_seeds.len(),
        hard.inter_zone_transport,
        hard.inter_zone_distinct_links,
        hard.cyclic_scc_count
    );
    let reduction = if hard.inter_zone_transport > 1e-6 {
        (1.0 - split.inter_zone_transport / hard.inter_zone_transport) * 100.0
    } else {
        0.0
    };
    println!(
        "  [FAFP-NS (允许分裂)] 分区数: {} | 跨区蓝带流: {:.2} (降幅 {:.1}%) | 跨区接口: {} | 分裂节点: {} | 取整多耗: {:.0} 台 | 聚类耗时: {} us",
        split.zone_seeds.len(),
        split.inter_zone_transport,
        reduction,
        split.inter_zone_distinct_links,
        split.split_node_count,
        split.extra_rounded_units,
        split_us
    );

    for (z, &seed) in split.zone_seeds.iter().enumerate() {
        let zn = &g.nodes[seed].data.name;
        let mut excl = Vec::new();
        let mut cloned = Vec::new();
        for (u, pl) in split.placements.iter().enumerate() {
            match pl {
                NodePlacement::SingleZone(zu) if *zu == z => {
                    excl.push(format!("{}({:.1})", g.nodes[u].data.name, g.nodes[u].units));
                }
                NodePlacement::SplitAcrossZones { primary, zones } if zones.contains(&z) => {
                    let shares = pl.zone_shares(&split.attribution[u]);
                    let frac = shares
                        .iter()
                        .find(|(zo, _)| *zo == Some(z))
                        .map(|(_, f)| *f)
                        .unwrap_or(0.0);
                    let total_active = split.attribution[u].len();
                    let tag = if *primary == z && zones.len() < total_active {
                        format!(
                            "*{}[主+兜底]({:.0}%,{:.1})",
                            g.nodes[u].data.name,
                            frac * 100.0,
                            g.nodes[u].units * frac
                        )
                    } else {
                        format!(
                            "*{}({:.0}%,{:.1})",
                            g.nodes[u].data.name,
                            frac * 100.0,
                            g.nodes[u].units * frac
                        )
                    };
                    cloned.push(tag);
                }
                _ => {}
            }
        }
        println!("    [分区 {} - {}]", z + 1, zn);
        println!("      专属: {}", excl.join(", "));
        if !cloned.is_empty() {
            println!("      分裂: {}", cloned.join(", "));
        }
    }

    let shared: Vec<String> = split
        .placements
        .iter()
        .enumerate()
        .filter(|(_, pl)| matches!(pl, NodePlacement::SharedUtility))
        .map(|(u, _)| format!("{}({:.1})", g.nodes[u].data.name, g.nodes[u].units))
        .collect();
    if !shared.is_empty() {
        println!("    [公共上游区]: {}", shared.join(", "));
    }
}

#[test]
fn real_factory_clustering_experiments() {
    let store = load_real_store();

    // 场景 1：Nauvis 经典原版科技火箭发射场（1 火箭/分钟 = 50/60 火箭部件/s 或 100/60）
    // 使用原版科技里程碑（rocket-silo），避免 Foundry 跨星科技混淆经典铜矿冶炼场景
    run_scenario(
        &store,
        build_nauvis_doc(
            "Nauvis 经典火箭发射场 (100 rocket-part/min, 原版科技)",
            vec![(DualVar::RocketWeightCapacity, 1_000_000.0 / 60.0)],
            true,
            vec![],
        ),
    );

    // 场景 2：Nauvis 6 瓶科研包联合工厂（红/绿/灰/蓝/紫/黄各 5/s，多目标大规模共享网络）
    run_scenario(
        &store,
        build_nauvis_doc(
            "Nauvis 六瓶科研包联合工厂 (各 5/s, 原版科技)",
            vec![
                (
                    DualVar::Item(IdWithQuality::new("automation-science-pack", "normal")),
                    5.0,
                ),
                (
                    DualVar::Item(IdWithQuality::new("logistic-science-pack", "normal")),
                    5.0,
                ),
                (
                    DualVar::Item(IdWithQuality::new("military-science-pack", "normal")),
                    5.0,
                ),
                (
                    DualVar::Item(IdWithQuality::new("chemical-science-pack", "normal")),
                    5.0,
                ),
                (
                    DualVar::Item(IdWithQuality::new("production-science-pack", "normal")),
                    5.0,
                ),
                (
                    DualVar::Item(IdWithQuality::new("utility-science-pack", "normal")),
                    5.0,
                ),
            ],
            true,
            vec![],
        ),
    );

    // 场景 3：Space Age Fulgora 电磁科研包（2/s，废料回收多产物强耦合场景）
    run_scenario(
        &store,
        build_fulgora_doc("Fulgora 电磁科研包 (2/s, 太空时代废料回收)", 2.0),
    );
}
