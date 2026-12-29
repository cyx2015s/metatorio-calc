//! 实验性功能：基于有向流图与部分子集节点分裂的工厂自动分区（FAFP-NS）。
//!
//! 从同一份求解快照、环境和完整结果（含真实激活的转换）提取物理物料流图，
//! 对比无向 Louvain 社区发现、流归因硬划分与支持部分子集分裂的 FAFP-NS 算法。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use metatorio_core::{
    DualVar, IdWithQuality, NORMAL_QUALITY,
    mechanic::{MechanicComponents, MechanicKind},
};

use metatorio_runtime::{
    MechanicId,
    factorio::network::{
        self, FactoryClusterMember, FactoryClusterReport, FactoryClusterZone, Network, NetworkInput,
    },
};

mod materials;
pub use materials::extract_factory_graph;

pub fn install(app: &mut ecs_app::App) {
    network::install_service(app);
    install_providers(app);
}

pub fn install_providers(app: &mut ecs_app::App) {
    use metatorio_games::Provider;
    use std::sync::Arc;
    app.provide::<Provider>(
        Provider::new::<Network>(
            "fafp-ns",
            "允许拆分",
            "从显式目标向上游归因，比较分区复制与跨区运输成本。物品按品质区分，流体按名称汇总，带当量按 45/s 折算。",
            Arc::new(|input| partition(input,&SplitCostConfig::default(), true)),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<Network>(
        "attribution",
        "整行归区",
        "从显式目标向上游归因，同一机制只放在一个区或公共设施中。物品按品质区分，流体按名称汇总，带当量按 45/s 折算。",
        Arc::new(|input| partition(input,&SplitCostConfig::default(), false)),
    ));
}

/// The standard Factorio graph and cost model. Independent algorithms
/// can construct a report directly without dense FAFP attributions.
pub fn partition(
    input: NetworkInput<'_>,
    config: &SplitCostConfig,
    allow_splitting: bool,
) -> Result<FactoryClusterReport, String> {
    let graph = extract_factory_graph(input.snapshot, input.solution, input.game, 45.0)?;
    let partition = fafp_ns_partition(&graph, config, allow_splitting);
    let mut zones: Vec<_> = partition
        .zone_names
        .into_iter()
        .map(|name| FactoryClusterZone {
            name,
            members: Vec::new(),
        })
        .collect();
    let mut unassigned = Vec::new();
    for node in graph.nodes {
        let Some(mechanic) = node.mechanic_id else {
            continue;
        };
        for (zone, share) in
            partition.placements[node.id].zone_shares(&partition.attribution[node.id])
        {
            let member = FactoryClusterMember {
                mechanic,
                name: node.name.clone(),
                machines: node.machines * share,
                share,
            };
            if let Some(zone) = zone {
                zones[zone].members.push(member);
            } else {
                unassigned.push(member);
            }
        }
    }
    zones.retain(|zone| !zone.members.is_empty());
    Ok(FactoryClusterReport {
        zones,
        unassigned,
        inter_zone_links: partition.inter_zone_distinct_links,
        inter_zone_transport: partition.inter_zone_belt_flow,
        split_mechanics: partition.split_node_count,
        extra_rounded_machines: partition.extra_rounded_machines,
        cyclic_groups: partition.cyclic_scc_count,
    })
}

/// 物料流类别：固体按传送带带宽折算，流体按管道当量折算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FlowKind {
    Item,
    Fluid,
}

type Material = (String, FlowKind);

/// 工厂流图中的节点（对应求解后非零的物理机制，或边界外部输入/生产目标）。
#[derive(Debug, Clone)]
pub struct MechanicNode {
    pub id: usize,
    pub mechanic_id: Option<MechanicId>,
    pub name: String,
    pub machine: String,
    pub machines: f64,
    pub is_external_source: bool,
    pub is_target_sink: bool,
    pub distinct_outputs: usize,
    pub setup_complexity: f64,
}

/// 有向物理物料流边。
#[derive(Debug, Clone)]
pub struct FlowEdge {
    pub from: usize,
    pub to: usize,
    pub item: String,
    pub kind: FlowKind,
    pub rate: f64,
    pub logistics_weight: f64,
}

/// 从 `metatorio-runtime` 求解结果抽取的物理生产流图。
#[derive(Debug, Clone)]
pub struct FactoryGraph {
    pub name: String,
    pub nodes: Vec<MechanicNode>,
    pub edges: Vec<FlowEdge>,
}

impl FactoryGraph {
    pub fn tarjan_sccs(&self) -> Vec<Vec<usize>> {
        let n = self.nodes.len();
        let mut adj = vec![Vec::new(); n];
        for e in &self.edges {
            if !self.nodes[e.from].is_external_source
                && !self.nodes[e.to].is_external_source
                && !self.nodes[e.from].is_target_sink
                && !self.nodes[e.to].is_target_sink
            {
                adj[e.from].push(e.to);
            }
        }

        struct State<'a> {
            adj: &'a [Vec<usize>],
            index: usize,
            indices: Vec<Option<usize>>,
            lowlink: Vec<usize>,
            on_stack: Vec<bool>,
            stack: Vec<usize>,
            sccs: Vec<Vec<usize>>,
        }

        fn strongconnect(v: usize, st: &mut State<'_>) {
            st.indices[v] = Some(st.index);
            st.lowlink[v] = st.index;
            st.index += 1;
            st.stack.push(v);
            st.on_stack[v] = true;

            for &w in &st.adj[v] {
                if st.indices[w].is_none() {
                    strongconnect(w, st);
                    st.lowlink[v] = st.lowlink[v].min(st.lowlink[w]);
                } else if st.on_stack[w] {
                    st.lowlink[v] = st.lowlink[v].min(st.indices[w].unwrap());
                }
            }

            if st.lowlink[v] == st.indices[v].unwrap() {
                let mut scc = Vec::new();
                while let Some(w) = st.stack.pop() {
                    st.on_stack[w] = false;
                    scc.push(w);
                    if w == v {
                        break;
                    }
                }
                st.sccs.push(scc);
            }
        }

        let mut st = State {
            adj: &adj,
            index: 0,
            indices: vec![None; n],
            lowlink: vec![0; n],
            on_stack: vec![false; n],
            stack: Vec::new(),
            sccs: Vec::new(),
        };
        for v in 0..n {
            if !self.nodes[v].is_external_source
                && !self.nodes[v].is_target_sink
                && st.indices[v].is_none()
            {
                strongconnect(v, &mut st);
            }
        }
        st.sccs
    }

    pub fn topo_order(&self) -> Vec<usize> {
        let n = self.nodes.len();
        let mut in_deg = vec![0usize; n];
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for e in &self.edges {
            adj[e.from].push(e.to);
            in_deg[e.to] += 1;
        }
        let mut q: VecDeque<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
        let mut order = Vec::with_capacity(n);
        while let Some(u) = q.pop_front() {
            order.push(u);
            for &v in &adj[u] {
                in_deg[v] -= 1;
                if in_deg[v] == 0 {
                    q.push_back(v);
                }
            }
        }
        order.extend((0..n).filter(|&i| in_deg[i] > 0));
        order
    }
}

fn qualified_name(item: &IdWithQuality) -> String {
    if item.quality == NORMAL_QUALITY {
        item.id.clone()
    } else {
        format!("{}@{}", item.id, item.quality)
    }
}

fn format_dual_key(dual: &DualVar) -> Option<Material> {
    match dual {
        DualVar::Item(item) => Some((qualified_name(item), FlowKind::Item)),
        DualVar::Fluid { name, .. } => Some((name.clone(), FlowKind::Fluid)),
        _ => None,
    }
}

fn mechanic_display(
    row: MechanicComponents<'_>,
    ctx: &metatorio_core::Context,
) -> (String, String, bool, f64) {
    if let Some(machine) = row.machine {
        if let Some(recipe) = row.recipe {
            let complexity = match machine.id.as_str() {
                "oil-refinery" => 2.2,
                "chemical-plant" | "cryogenic-plant" => 1.25,
                "foundry" | "electromagnetic-plant" => 1.35,
                "recycler" => 1.4,
                "electric-furnace" | "steel-furnace" | "stone-furnace" => 0.85,
                _ => 1.0,
            };
            return (
                qualified_name(recipe),
                machine.id.clone(),
                false,
                complexity,
            );
        }
        if let Some(process) = row.process {
            // Terrain can constrain ordinary processing too. Only an
            // explicitly measured intake is a natural source for routing.
            let Ok(mode) = process.get(ctx.prototype) else {
                return (process.to_string(), machine.id.clone(), false, 1.);
            };
            let mut name = mode.caption();
            if let Some(tile) = mode.required_tile() {
                name.push_str(" · ");
                name.push_str(tile);
            }
            let source = mode.intake_rate().is_some();
            return (
                name,
                machine.id.clone(),
                source,
                if source { 0. } else { 1. },
            );
        }
        if let Some(resource) = row.resource {
            return (format!("mine:{resource}"), machine.id.clone(), true, 0.);
        }
        return (machine.id.clone(), machine.id.clone(), false, 1.);
    }
    if let Some(tile) = row.tile {
        return (format!("dispose:{tile}"), "disposal".into(), true, 0.);
    }
    // A shared item or fluid slot does not distinguish what the activity does.
    match (row.kind, row.item, row.fluid) {
        (MechanicKind::Plant, Some(seed), _) => (
            format!("plant:{}", seed.id),
            "agricultural-tower".to_string(),
            true,
            0.,
        ),
        (MechanicKind::Spoil, Some(item), _) => (
            format!("spoil:{}", item.id),
            "spoil".to_string(),
            false,
            0.6,
        ),
        (MechanicKind::ItemLaunch, Some(item), _) => (
            format!("launch:{}", item.id),
            "rocket-silo".to_string(),
            false,
            1.5,
        ),
        (MechanicKind::ItemFuel, Some(item), _) => {
            (format!("fuel:{}", item.id), "conversion".into(), true, 0.)
        }
        (MechanicKind::FluidFuel, _, Some(fluid)) => {
            (format!("fuel:{fluid}"), "conversion".into(), true, 0.)
        }
        (MechanicKind::FluidHeat, _, Some(fluid)) => {
            (format!("heat:{fluid}"), "conversion".into(), true, 0.)
        }
        (kind, Some(item), _) => (
            format!("{kind:?}:{}", qualified_name(item)),
            "other".into(),
            true,
            0.,
        ),
        (kind, _, _) => (format!("{kind:?}"), "other".into(), true, 0.),
    }
}

/// Baseline A: 标准无向加权 Louvain（仅对内部节点聚类，不允许分裂）
pub fn louvain_baseline(g: &FactoryGraph, resolution: f64) -> Vec<usize> {
    let n = g.nodes.len();
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut k = vec![0.0f64; n];
    let mut two_m = 0.0f64;

    for e in &g.edges {
        if g.nodes[e.from].is_external_source || g.nodes[e.to].is_target_sink {
            continue;
        }
        let w = e.logistics_weight;
        adj[e.from].push((e.to, w));
        adj[e.to].push((e.from, w));
        k[e.from] += w;
        k[e.to] += w;
        two_m += 2.0 * w;
    }

    let mut comm: Vec<usize> = (0..n).collect();
    if two_m <= 0.0 {
        return comm;
    }
    let mut sigma_tot = k.clone();

    for _ in 0..50 {
        let mut moved = false;
        for u in 0..n {
            if g.nodes[u].is_external_source || g.nodes[u].is_target_sink {
                continue;
            }
            let c_old = comm[u];
            let k_u = k[u];
            sigma_tot[c_old] -= k_u;

            let mut neigh_w: BTreeMap<usize, f64> = BTreeMap::new();
            for &(v, w) in &adj[u] {
                *neigh_w.entry(comm[v]).or_insert(0.0) += w;
            }
            let w_old = *neigh_w.get(&c_old).unwrap_or(&0.0);

            let mut best_c = c_old;
            let mut best_gain = 0.0;
            for (&c_new, &w_new) in &neigh_w {
                let gain = (w_new - w_old) / two_m
                    - resolution * (k_u / two_m) * ((sigma_tot[c_new] - sigma_tot[c_old]) / two_m);
                if gain > best_gain + 1e-12 {
                    best_gain = gain;
                    best_c = c_new;
                }
            }
            comm[u] = best_c;
            sigma_tot[best_c] += k_u;
            if best_c != c_old {
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }

    let mut remap = BTreeMap::new();
    let mut next_id = 0;
    for u in 0..n {
        if g.nodes[u].is_external_source || g.nodes[u].is_target_sink {
            continue;
        }
        let c = comm[u];
        let id = *remap.entry(c).or_insert_with(|| {
            let v = next_id;
            next_id += 1;
            v
        });
        comm[u] = id;
    }
    comm
}

/// 节点在分区方案中的归属状态（支持部分子集分裂！）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodePlacement {
    Boundary,
    SingleZone(usize),
    SharedUtility,
    /// 部分子集分裂：`zones` 中每个区建有独立副本；
    /// 其中 `primary`（需求最大的主区）同时兜底供应未建副本的小需求区。
    SplitAcrossZones {
        primary: usize,
        zones: Vec<usize>,
    },
}

impl NodePlacement {
    /// 计算节点在各个副本区的精确产能占比（严格守恒，总和 = 1.0）。
    /// 对于未建独立副本的小需求区，其份额归并到 `primary` 区的副本中（由 `primary` 跨区导出）。
    pub fn zone_shares(&self, attr_u: &[f64]) -> Vec<(Option<usize>, f64)> {
        match self {
            NodePlacement::Boundary | NodePlacement::SharedUtility => vec![(None, 1.0)],
            NodePlacement::SingleZone(z) => vec![(Some(*z), 1.0)],
            NodePlacement::SplitAcrossZones { primary, zones } => {
                let total: f64 = attr_u.iter().sum();
                if total <= 0.0 {
                    return vec![(Some(*primary), 1.0)];
                }
                let mut uncovered = 0.0f64;
                for (z, &val) in attr_u.iter().enumerate() {
                    if !zones.contains(&z) {
                        uncovered += val;
                    }
                }
                zones
                    .iter()
                    .map(|&z| {
                        let base = attr_u[z];
                        let share = if z == *primary {
                            (base + uncovered) / total
                        } else {
                            base / total
                        };
                        (Some(z), share)
                    })
                    .collect()
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SplitCostConfig {
    /// 跨分区传输 1 条满蓝带（45/s）的物流惩罚权重
    pub inter_zone_flow_cost: f64,
    /// 每多一种跨分区传输的“不同物料种类”接口惩罚
    pub inter_zone_type_cost: f64,
    /// 每多拆出 1 个节点副本的基础建造成本（空间/站台/心智开销）
    pub base_split_setup_cost: f64,
    /// 绝对取整浪费惩罚：每多耗 1 台向上取整机器的代价
    pub rounding_machine_cost: f64,
    /// 相对取整浪费惩罚：多耗机器数 / 原总机器数（天然抑制 0.6 台拆成 1+1 台的 100% 浪费，无需硬编码阈值）
    pub relative_rounding_cost: f64,
    /// 多产物耦合配方（distinct_outputs > 1）的不可拆惩罚倍数
    pub multi_output_penalty: f64,
    /// 原始外部资源是否视为各区可直供（火车/矿区）
    pub raw_input_is_free_per_zone: bool,
    /// 未拆分的多区共享节点被强塞入单个功能区时的归因不纯度惩罚
    pub shared_impurity_penalty: f64,
}

impl Default for SplitCostConfig {
    fn default() -> Self {
        Self {
            inter_zone_flow_cost: 1.0,
            inter_zone_type_cost: 0.35,
            base_split_setup_cost: 0.45,
            rounding_machine_cost: 0.15,
            relative_rounding_cost: 0.90,
            multi_output_penalty: 3.5,
            raw_input_is_free_per_zone: true,
            shared_impurity_penalty: 0.90,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PartitionResult {
    pub zone_names: Vec<String>,
    pub placements: Vec<NodePlacement>,
    pub attribution: Vec<Vec<f64>>,
    pub total_cost: f64,
    pub inter_zone_belt_flow: f64,
    pub inter_zone_distinct_links: usize,
    pub split_node_count: usize,
    pub extra_rounded_machines: f64,
    pub cyclic_scc_count: usize,
}

fn discover_zone_seeds(g: &FactoryGraph) -> (Vec<(usize, String)>, HashSet<usize>) {
    let sinks: Vec<usize> = g
        .nodes
        .iter()
        .filter(|n| n.is_target_sink)
        .map(|n| n.id)
        .collect();

    let mut peeled_boundary = HashSet::new();
    let upstream_internal = |target: usize| -> Vec<usize> {
        let mut seen = HashSet::new();
        let mut res = Vec::new();
        for e in &g.edges {
            if e.to == target && !g.nodes[e.from].is_external_source && seen.insert(e.from) {
                res.push(e.from);
            }
        }
        res
    };

    if sinks.len() == 1 {
        let mut cur = sinks[0];
        for _ in 0..3 {
            let ups = upstream_internal(cur);
            if ups.len() == 1 {
                peeled_boundary.insert(ups[0]);
                cur = ups[0];
            } else if ups.len() >= 2 {
                let seeds = ups
                    .into_iter()
                    .map(|id| (id, g.nodes[id].name.clone()))
                    .collect();
                return (seeds, peeled_boundary);
            } else {
                break;
            }
        }
        return (vec![(cur, g.nodes[cur].name.clone())], peeled_boundary);
    }

    if sinks.len() > 1 {
        let mut seeds = Vec::new();
        let mut seen = HashSet::new();
        for s in sinks {
            let ups = upstream_internal(s);
            if ups.len() == 1 && seen.insert(ups[0]) {
                seeds.push((ups[0], g.nodes[ups[0]].name.clone()));
            } else if seen.insert(s) {
                seeds.push((s, g.nodes[s].name.clone()));
            }
        }
        return (seeds, peeled_boundary);
    }

    (Vec::new(), peeled_boundary)
}

// Keep small catalyst loops together. In a larger SCC, use roughly sqrt(n)
// connected regions, retaining demand seeds and preferentially keeping high-volume
// exchanges local. Every node in a region anchors upstream attribution to its zone.
const MIN_REGIONAL_CYCLE: usize = 8;

fn refine_cycle_seeds(
    g: &FactoryGraph,
    sccs: &[Vec<usize>],
    seeds: &mut Vec<(usize, String)>,
    peeled_boundary: &mut HashSet<usize>,
) -> Vec<Option<usize>> {
    let n = g.nodes.len();
    let mut zones = vec![None; n];
    for (zone, (id, _)) in seeds.iter().enumerate() {
        zones[*id] = Some(zone);
    }
    let mut component = vec![None; n];
    let mut large = Vec::new();
    for scc in sccs.iter().filter(|s| s.len() >= MIN_REGIONAL_CYCLE) {
        for &u in scc {
            component[u] = Some(large.len());
            peeled_boundary.remove(&u);
        }
        large.push(scc);
    }
    if large.is_empty() {
        return zones;
    }

    let mut exchanges = vec![BTreeMap::new(); large.len()];
    for e in &g.edges {
        if let Some(id) = component[e.from]
            && component[e.to] == Some(id)
            && e.from != e.to
        {
            let pair = (e.from.min(e.to), e.from.max(e.to));
            *exchanges[id].entry(pair).or_insert(0.0_f64) += e.logistics_weight;
        }
    }
    fn root(parents: &mut [usize], mut u: usize) -> usize {
        while parents[u] != u {
            parents[u] = parents[parents[u]];
            u = parents[u];
        }
        u
    }
    let mut parents: Vec<_> = (0..n).collect();
    let mut size = vec![1; n];
    for (scc, weights) in large.into_iter().zip(exchanges) {
        let mut edges: Vec<_> = weights.into_iter().collect();
        edges.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let target = scc.len().isqrt();
        let mut groups = scc.len();
        // The size cap keeps equal-weight rings balanced. Relax it for stars
        // and hubs where the cap would otherwise leave many singleton zones.
        for cap in [scc.len().div_ceil(target), usize::MAX] {
            for &((u, v), _) in &edges {
                if groups <= target {
                    break;
                }
                let mut a = root(&mut parents, u);
                let mut b = root(&mut parents, v);
                if a == b || size[a] + size[b] > cap || (zones[a].is_some() && zones[b].is_some()) {
                    continue;
                }
                if size[a] < size[b] {
                    std::mem::swap(&mut a, &mut b);
                }
                parents[b] = a;
                size[a] += size[b];
                zones[a] = zones[a].or(zones[b]);
                groups -= 1;
            }
        }
    }
    // Allocate names in mechanic order, independent of Tarjan traversal order.
    for u in 0..n {
        if component[u].is_some() {
            let r = root(&mut parents, u);
            let zone = *zones[r].get_or_insert_with(|| {
                seeds.push((u, g.nodes[u].name.clone()));
                seeds.len() - 1
            });
            zones[u] = Some(zone);
        }
    }
    zones
}

fn compute_flow_attribution(
    g: &FactoryGraph,
    seed_zones: &[Option<usize>],
    k: usize,
    peeled_boundary: &HashSet<usize>,
) -> Vec<Vec<f64>> {
    let n = g.nodes.len();
    let mut p = vec![vec![0.0f64; k]; n];
    for (u, &zone) in seed_zones.iter().enumerate() {
        if let Some(z) = zone {
            p[u][z] = 1.0;
        }
    }

    let mut out_edges: Vec<Vec<&FlowEdge>> = vec![Vec::new(); n];
    for e in &g.edges {
        out_edges[e.from].push(e);
    }

    let mut order = g.topo_order();
    order.reverse();

    for _ in 0..30 {
        let mut max_diff = 0.0f64;
        for &u in &order {
            if seed_zones[u].is_some() || g.nodes[u].is_target_sink || peeled_boundary.contains(&u)
            {
                continue;
            }
            let total_out: f64 = out_edges[u]
                .iter()
                .filter(|e| {
                    (!g.nodes[e.to].is_target_sink && !peeled_boundary.contains(&e.to))
                        || seed_zones[e.to].is_some()
                })
                .map(|e| e.logistics_weight)
                .sum();
            if total_out <= 0.0 {
                continue;
            }
            let mut next_p = vec![0.0f64; k];
            for e in &out_edges[u] {
                if (g.nodes[e.to].is_target_sink || peeled_boundary.contains(&e.to))
                    && seed_zones[e.to].is_none()
                {
                    continue;
                }
                let frac = e.logistics_weight / total_out;
                for z in 0..k {
                    next_p[z] += frac * p[e.to][z];
                }
            }
            for z in 0..k {
                max_diff = max_diff.max((next_p[z] - p[u][z]).abs());
            }
            p[u] = next_p;
        }
        if max_diff < 1e-9 {
            break;
        }
    }
    p
}

/// 辅助：按归因份额从大到小排序的活跃功能区列表
fn ranked_active_zones(attr_u: &[f64]) -> Vec<usize> {
    let mut zs: Vec<usize> = (0..attr_u.len()).filter(|&z| attr_u[z] > 1e-4).collect();
    zs.sort_by(|&a, &b| attr_u[b].partial_cmp(&attr_u[a]).unwrap());
    zs
}

type Link<'a> = (Option<usize>, Option<usize>, FlowKind, &'a str);

struct PlanScorer<'a> {
    g: &'a FactoryGraph,
    attr: &'a [Vec<f64>],
    cfg: &'a SplitCostConfig,
    active_edges: Vec<usize>,
    incident: Vec<Vec<usize>>,
    links: HashMap<Link<'a>, usize>,
}

impl<'a> PlanScorer<'a> {
    fn new(
        g: &'a FactoryGraph,
        attr: &'a [Vec<f64>],
        cfg: &'a SplitCostConfig,
        peeled: &HashSet<usize>,
        placements: &[NodePlacement],
    ) -> Self {
        let mut active_edges = Vec::new();
        let mut incident = vec![Vec::new(); g.nodes.len()];
        let mut links = HashMap::new();
        for (i, e) in g.edges.iter().enumerate() {
            if g.nodes[e.to].is_target_sink
                || peeled.contains(&e.to)
                || (g.nodes[e.from].is_external_source && cfg.raw_input_is_free_per_zone)
            {
                continue;
            }
            active_edges.push(i);
            incident[e.from].push(i);
            if e.from != e.to {
                incident[e.to].push(i);
            }
            visit_links(e, placements, attr, |key, _| {
                *links.entry(key).or_default() += 1
            });
        }
        Self {
            g,
            attr,
            cfg,
            active_edges,
            incident,
            links,
        }
    }

    // Detach the affected edges once. Unchanged flow and node costs cancel,
    // and a link still used elsewhere never incurs a second interface charge.
    fn choose<T: IntoIterator<Item = NodePlacement>>(
        &mut self,
        placements: &mut [NodePlacement],
        nodes: &[usize],
        alternatives: impl IntoIterator<Item = T>,
        force: bool,
    ) -> bool {
        let mut union;
        let edges = if nodes.len() == 1 {
            &self.incident[nodes[0]]
        } else {
            union = nodes
                .iter()
                .flat_map(|&u| self.incident[u].iter().copied())
                .collect::<Vec<_>>();
            union.sort_unstable();
            union.dedup();
            &union
        };
        for &i in edges {
            visit_links(&self.g.edges[i], placements, self.attr, |key, _| {
                let count = self.links.get_mut(&key).unwrap();
                *count -= 1;
                if *count == 0 {
                    self.links.remove(&key);
                }
            });
        }
        let mut local = HashSet::new();
        let mut cost = |plan: &[NodePlacement]| {
            local.clear();
            self.evaluate(plan, nodes.iter().copied(), edges.iter().copied(), |key| {
                !self.links.contains_key(&key) && local.insert(key)
            })
            .0
        };
        let mut best_cost = cost(placements);
        let mut best: Vec<_> = nodes.iter().map(|&u| placements[u].clone()).collect();
        let mut changed = false;
        for trial in alternatives {
            for (&u, pl) in nodes.iter().zip(trial) {
                placements[u] = pl;
            }
            let score = cost(placements);
            if force || score + 1e-9 < best_cost {
                best_cost = score;
                for (&u, pl) in nodes.iter().zip(&mut best) {
                    pl.clone_from(&placements[u]);
                }
                changed = true;
            }
        }
        for (&u, pl) in nodes.iter().zip(best) {
            placements[u] = pl;
        }
        for &i in edges {
            visit_links(&self.g.edges[i], placements, self.attr, |key, _| {
                *self.links.entry(key).or_default() += 1;
            });
        }
        changed
    }

    fn evaluate(
        &self,
        placements: &[NodePlacement],
        nodes: impl Iterator<Item = usize>,
        edges: impl Iterator<Item = usize>,
        mut first: impl FnMut(Link<'a>) -> bool,
    ) -> (f64, f64, usize, usize, f64) {
        let Self { g, attr, cfg, .. } = self;
        let mut inter_zone_flow = 0.0;
        let mut cross_types = 0;
        for i in edges {
            visit_links(&g.edges[i], placements, attr, |key, weight| {
                inter_zone_flow += weight;
                cross_types += usize::from(first(key));
            });
        }
        let (
            mut split_setup_cost,
            mut extra_rounded,
            mut rounding_penalty_total,
            mut split_count,
            mut impurity_cost,
        ) = (0.0, 0.0, 0.0, 0usize, 0.0);

        for u in nodes {
            let pl = &placements[u];
            let node = &g.nodes[u];
            match pl {
                NodePlacement::SplitAcrossZones { zones, .. } if zones.len() > 1 => {
                    split_count += 1;
                    let extra_copies = (zones.len() - 1) as f64;
                    let multi_out_mult = if node.distinct_outputs > 1 {
                        cfg.multi_output_penalty * (node.distinct_outputs as f64)
                    } else {
                        1.0
                    };
                    split_setup_cost += extra_copies
                        * cfg.base_split_setup_cost
                        * node.setup_complexity
                        * multi_out_mult;

                    let base_ceil = node.machines.ceil().max(1.0);
                    let split_ceil: f64 = pl
                        .zone_shares(&attr[u])
                        .into_iter()
                        .map(|(_, frac)| (node.machines * frac).ceil())
                        .sum();
                    let delta = (split_ceil - base_ceil).max(0.0);
                    extra_rounded += delta;
                    // 绝对多耗机器数 + 相对冗余比例（无硬编码阈值，自然惩罚 0.6 台拆 2 台的 +100% 冗余）
                    rounding_penalty_total += cfg.rounding_machine_cost * delta
                        + cfg.relative_rounding_cost * (delta / base_ceil);
                }
                NodePlacement::SingleZone(z) => {
                    let non_self = (1.0 - attr[u][*z]).max(0.0);
                    if non_self > 0.25 {
                        impurity_cost +=
                            cfg.shared_impurity_penalty * non_self * node.setup_complexity;
                    }
                }
                _ => {}
            }
        }

        let total_cost = cfg.inter_zone_flow_cost * inter_zone_flow
            + cfg.inter_zone_type_cost * (cross_types as f64)
            + split_setup_cost
            + rounding_penalty_total
            + impurity_cost;

        (
            total_cost,
            inter_zone_flow,
            cross_types,
            split_count,
            extra_rounded,
        )
    }
}

fn visit_links<'a>(
    e: &'a FlowEdge,
    placements: &[NodePlacement],
    attr: &[Vec<f64>],
    mut emit: impl FnMut(Link<'a>, f64),
) {
    let (u, v) = (e.from, e.to);
    let from = match &placements[u] {
        NodePlacement::SingleZone(z) => Some(*z),
        NodePlacement::SplitAcrossZones { primary, .. } => Some(*primary),
        _ => None,
    };
    let mut route = |to: Option<usize>, weight: f64| {
        if weight <= 0.0 {
            return;
        }
        if let NodePlacement::SplitAcrossZones { zones, .. } = &placements[u] {
            if to.is_some_and(|z| zones.contains(&z)) {
                return;
            }
        } else if from == to {
            return;
        }
        emit((from, to, e.kind, &e.item), weight);
    };
    match placements[v] {
        NodePlacement::SingleZone(z) => route(Some(z), e.logistics_weight),
        NodePlacement::SharedUtility | NodePlacement::Boundary => route(None, e.logistics_weight),
        NodePlacement::SplitAcrossZones { .. } => {
            for (z, share) in placements[v].zone_shares(&attr[v]) {
                route(z, share * e.logistics_weight);
            }
        }
    }
}

/// 按需求归属进行 FAFP-NS 分区。小环整体归区，大型强连通分量按物流权重细分。
pub fn fafp_ns_partition(
    g: &FactoryGraph,
    cfg: &SplitCostConfig,
    allow_splitting: bool,
) -> PartitionResult {
    let sccs = g.tarjan_sccs();
    let cyclic_scc_count = sccs.iter().filter(|scc| scc.len() > 1).count();
    let (mut seeds, mut peeled_boundary) = discover_zone_seeds(g);
    let seed_zones = refine_cycle_seeds(g, &sccs, &mut seeds, &mut peeled_boundary);
    let k = seeds.len();
    let zone_names: Vec<String> = seeds.iter().map(|(_, name)| name.clone()).collect();
    let attr = compute_flow_attribution(g, &seed_zones, k, &peeled_boundary);
    if k == 0 {
        return PartitionResult {
            zone_names,
            placements: g
                .nodes
                .iter()
                .map(|node| {
                    if node.is_external_source || node.is_target_sink {
                        NodePlacement::Boundary
                    } else {
                        NodePlacement::SharedUtility
                    }
                })
                .collect(),
            attribution: attr,
            total_cost: 0.0,
            inter_zone_belt_flow: 0.0,
            inter_zone_distinct_links: 0,
            split_node_count: 0,
            extra_rounded_machines: 0.0,
            cyclic_scc_count,
        };
    }

    let n = g.nodes.len();
    let mut placements = vec![NodePlacement::Boundary; n];
    for u in 0..n {
        if g.nodes[u].is_external_source
            || g.nodes[u].is_target_sink
            || peeled_boundary.contains(&u)
        {
            placements[u] = NodePlacement::Boundary;
            continue;
        }
        let best_z = seed_zones[u].or_else(|| {
            (0..k)
                .filter(|&z| attr[u][z] > 0.0)
                .max_by(|&a, &b| attr[u][a].total_cmp(&attr[u][b]))
        });
        placements[u] = best_z.map_or(NodePlacement::SharedUtility, NodePlacement::SingleZone);
    }

    let mut locked = vec![false; n];
    // Small feedback loops retain the original whole-component assignment.
    for scc in &sccs {
        if (2..MIN_REGIONAL_CYCLE).contains(&scc.len()) {
            let mut sum_attr = vec![0.0f64; k];
            for &u in scc {
                for z in 0..k {
                    sum_attr[z] += attr[u][z];
                }
            }
            let best_z = (0..k)
                .filter(|&z| sum_attr[z] > 0.0)
                .max_by(|&a, &b| sum_attr[a].total_cmp(&sum_attr[b]));
            for &u in scc {
                locked[u] = true;
                if !peeled_boundary.contains(&u) {
                    placements[u] =
                        best_z.map_or(NodePlacement::SharedUtility, NodePlacement::SingleZone);
                }
            }
        }
    }

    let mut in_neighbors = vec![Vec::new(); n];
    let mut out_neighbors = vec![Vec::new(); n];
    for e in &g.edges {
        if !g.nodes[e.from].is_external_source {
            in_neighbors[e.to].push(e.from);
            out_neighbors[e.from].push(e.to);
        }
    }

    for (u, zone) in seed_zones.iter().enumerate() {
        locked[u] |= zone.is_some();
    }
    let rankings: Vec<_> = attr.iter().map(|row| ranked_active_zones(row)).collect();
    let mut scorer = PlanScorer::new(g, &attr, cfg, &peeled_boundary, &placements);

    for _ in 0..25 {
        let mut improved = false;

        for u in 0..n {
            if g.nodes[u].is_external_source
                || g.nodes[u].is_target_sink
                || peeled_boundary.contains(&u)
                || locked[u]
            {
                continue;
            }
            let ranked = &rankings[u];
            if ranked.len() <= 1 {
                let target = ranked
                    .first()
                    .copied()
                    .map_or(NodePlacement::SharedUtility, NodePlacement::SingleZone);
                if placements[u] != target {
                    scorer.choose(&mut placements, &[u], [[target]], true);
                    improved = true;
                }
                continue;
            }

            let candidates = ranked
                .iter()
                .map(|&z| [NodePlacement::SingleZone(z)])
                .chain([[NodePlacement::SharedUtility]])
                .chain(
                    (2..=if allow_splitting { ranked.len() } else { 0 }).map(|r| {
                        [NodePlacement::SplitAcrossZones {
                            primary: ranked[0],
                            zones: ranked[..r].to_vec(),
                        }]
                    }),
                );
            improved |= scorer.choose(&mut placements, &[u], candidates, false);
        }

        // 多产物耦合块整体迁入 SharedUtility
        for u in 0..n {
            if g.nodes[u].distinct_outputs > 1 && placements[u] == NodePlacement::SharedUtility {
                for &v in &out_neighbors[u] {
                    if !g.nodes[v].is_target_sink
                        && !peeled_boundary.contains(&v)
                        && !locked[v]
                        && placements[v] != NodePlacement::SharedUtility
                        && in_neighbors[v]
                            .iter()
                            .all(|&p| p == u || placements[p] == NodePlacement::SharedUtility)
                    {
                        improved |= scorer.choose(
                            &mut placements,
                            &[v],
                            [[NodePlacement::SharedUtility]],
                            false,
                        );
                    }
                }
            }
        }

        // 上游链联合部分分裂移动（例如绿板 + 铜线 + 铜板一起对 Top-r 大区做部分分裂）
        if allow_splitting {
            for u in 0..n {
                if g.nodes[u].is_external_source
                    || g.nodes[u].is_target_sink
                    || peeled_boundary.contains(&u)
                    || locked[u]
                    || matches!(placements[u], NodePlacement::SplitAcrossZones { .. })
                {
                    continue;
                }
                let ranked_u = &rankings[u];
                if ranked_u.len() <= 1 {
                    continue;
                }
                let mut chain = vec![u];
                for &p in &in_neighbors[u] {
                    if g.nodes[p].distinct_outputs == 1
                        && !locked[p]
                        && rankings[p].len() > 1
                        && !chain.contains(&p)
                    {
                        chain.push(p);
                    }
                }
                if chain.len() <= 1 {
                    continue;
                }

                let trials = (2..=ranked_u.len()).map(|r| {
                    let target = &ranked_u[..r];
                    chain.iter().map(|&id| {
                        let ranked = &rankings[id];
                        let mut zones: Vec<_> = ranked
                            .iter()
                            .copied()
                            .filter(|z| target.contains(z))
                            .collect();
                        if zones.len() < 2 {
                            zones = ranked[..2].to_vec();
                        }
                        NodePlacement::SplitAcrossZones {
                            primary: zones[0],
                            zones,
                        }
                    })
                });
                improved |= scorer.choose(&mut placements, &chain, trials, false);
            }
        }

        if !improved {
            break;
        }
    }

    // Recompute the reported metrics in original edge order without accumulating deltas.
    let mut seen = HashSet::new();
    let cur_eval = scorer.evaluate(
        &placements,
        0..n,
        scorer.active_edges.iter().copied(),
        |key| seen.insert(key),
    );
    debug_assert_eq!(seen.len(), scorer.links.len());
    PartitionResult {
        zone_names,
        placements,
        attribution: attr,
        total_cost: cur_eval.0,
        inter_zone_belt_flow: cur_eval.1,
        inter_zone_distinct_links: cur_eval.2,
        split_node_count: cur_eval.3,
        extra_rounded_machines: cur_eval.4,
        cyclic_scc_count,
    }
}
