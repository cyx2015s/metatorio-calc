//! Flow attribution, community detection and incremental split scoring.
//! The resulting regions are heuristics, not new production constraints.
use crate::{FlowEdge, Graph, Role};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::Hash,
};

fn cancelled() -> Result<(), String> {
    metatorio_tasks::check_cancelled().map_err(|e| e.to_string())
}

/// Baseline A: 标准无向加权 Louvain（仅对内部节点聚类，不允许分裂）
pub fn louvain_baseline<A, M>(g: &Graph<A, M>, resolution: f64) -> Result<Vec<usize>, String> {
    g.check()?;
    if !resolution.is_finite() || resolution < 0. {
        return Err("网络分辨率需要非负有限数值".into());
    }
    let n = g.nodes.len();
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut k = vec![0.0f64; n];
    let mut two_m = 0.0f64;

    for e in &g.edges {
        if g.nodes[e.from].role != Role::Activity || g.nodes[e.to].role != Role::Activity {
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
        return Ok(comm);
    }
    let mut sigma_tot = k.clone();

    for _ in 0..50 {
        cancelled()?;
        let mut moved = false;
        for u in 0..n {
            if g.nodes[u].role != Role::Activity {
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
        if g.nodes[u].role != Role::Activity {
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
    Ok(comm)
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

/// Nonzero downstream shares, keyed by zone index. A plan with many
/// independent orders need not materialize a node-by-order matrix.
pub type Attribution = BTreeMap<usize, f64>;

impl NodePlacement {
    /// 计算节点在各个副本区的精确产能占比（严格守恒，总和 = 1.0）。
    /// 对于未建独立副本的小需求区，其份额归并到 `primary` 区的副本中（由 `primary` 跨区导出）。
    pub fn zone_shares(&self, attr_u: &Attribution) -> Vec<(Option<usize>, f64)> {
        match self {
            NodePlacement::Boundary | NodePlacement::SharedUtility => vec![(None, 1.0)],
            NodePlacement::SingleZone(z) => vec![(Some(*z), 1.0)],
            NodePlacement::SplitAcrossZones { primary, zones } => {
                let total: f64 = attr_u.values().sum();
                if total <= 0.0 {
                    return vec![(Some(*primary), 1.0)];
                }
                let mut uncovered = 0.0f64;
                for (&z, &val) in attr_u {
                    if !zones.contains(&z) {
                        uncovered += val;
                    }
                }
                zones
                    .iter()
                    .map(|&z| {
                        let base = attr_u[&z];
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
    /// 跨分区每单位通量的惩罚权重，单位由调用者指定
    pub inter_zone_flow_cost: f64,
    /// 每多一种跨分区传输的“不同物料种类”接口惩罚
    pub inter_zone_type_cost: f64,
    /// 每多拆出 1 个节点副本的基础建造成本（空间/站台/心智开销）
    pub base_split_setup_cost: f64,
    /// 绝对取整浪费惩罚：每多耗 1 个向上取整单位的代价
    pub rounding_unit_cost: f64,
    /// 相对取整浪费惩罚：额外单位 / 原有取整单位
    pub relative_rounding_cost: f64,
    /// 多输出活动（distinct_outputs > 1）的不可拆惩罚倍数
    pub multi_output_penalty: f64,
    /// 是否忽略来自边界节点的输入运输
    pub external_supply_is_free: bool,
    /// 未拆分的多区共享节点被强塞入单个功能区时的归因不纯度惩罚
    pub shared_impurity_penalty: f64,
}

impl Default for SplitCostConfig {
    fn default() -> Self {
        Self {
            inter_zone_flow_cost: 1.0,
            inter_zone_type_cost: 0.35,
            base_split_setup_cost: 0.45,
            rounding_unit_cost: 0.15,
            relative_rounding_cost: 0.90,
            multi_output_penalty: 3.5,
            external_supply_is_free: true,
            shared_impurity_penalty: 0.90,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PartitionResult {
    /// Node index for each zone. Captions may be duplicated or localized.
    pub zone_seeds: Vec<usize>,
    pub placements: Vec<NodePlacement>,
    pub attribution: Vec<Attribution>,
    pub total_cost: f64,
    pub inter_zone_transport: f64,
    pub inter_zone_distinct_links: usize,
    pub split_node_count: usize,
    pub extra_rounded_units: f64,
    pub cyclic_scc_count: usize,
}

fn discover_zone_seeds<A, M>(g: &Graph<A, M>, sccs: &[Vec<usize>]) -> (Vec<usize>, HashSet<usize>) {
    // A small indivisible feedback loop is one supplier. Seeding its
    // members independently would leave empty, conflicting zones.
    let mut unit: Vec<usize> = (0..g.nodes.len()).collect();
    let mut cyclic = vec![false; g.nodes.len()];
    for scc in sccs.iter().filter(|s| s.len() > 1) {
        let representative = scc.iter().copied().find(|&u| g.nodes[u].units > 0.);
        let indivisible = regional_size(g, scc).is_none();
        for &u in scc {
            cyclic[u] = true;
            if indivisible {
                unit[u] = representative.unwrap_or(scc[0]);
            }
        }
    }
    let mut upstream = vec![Vec::new(); g.nodes.len()];
    let mut pairs = HashSet::new();
    for e in &g.edges {
        let (from, to) = (unit[e.from], unit[e.to]);
        if from != to && g.nodes[from].role == Role::Activity && pairs.insert((from, to)) {
            upstream[to].push(from);
        }
    }
    // Follow purchased inputs through passive steps in source-first
    // component order. Without any internal producer they remain external.
    let mut boundary = HashSet::new();
    for component in sccs.iter().rev() {
        let u = unit[component[0]];
        if g.nodes[u].units == 0. && upstream[u].iter().all(|v| boundary.contains(v)) {
            boundary.extend(component.iter().copied());
        }
    }
    if !boundary.is_empty() {
        for row in &mut upstream {
            row.retain(|v| !boundary.contains(v));
        }
    }
    // A purchased order with no internal supplier is not an extra zone.
    let sinks: Vec<_> = g
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| (n.role == Role::Demand && !upstream[i].is_empty()).then_some(i))
        .collect();
    // A passive last leg has no equipment to anchor a region. Follow
    // such legs up to the first producers, once across all orders.
    let mut seeds = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    let mut anchor = |id: usize| {
        pending.push(id);
        while let Some(u) = pending.pop() {
            if !seen.insert(u) {
                continue;
            }
            let node = &g.nodes[u];
            if node.role == Role::Activity && node.units == 0. {
                pending.extend(upstream[u].iter().rev().copied());
            } else {
                seeds.push(u);
            }
        }
    };
    if let &[sink] = sinks.as_slice() {
        // Only peel final assembly if we actually reach an upstream
        // branch. A single serial chain belongs to its own one zone.
        let mut cur = sink;
        let mut peeled = HashSet::new();
        loop {
            match upstream[cur].as_slice() {
                &[one] if !cyclic[one] && peeled.insert(one) => cur = one,
                branch if branch.len() >= 2 && branch.iter().all(|u| !peeled.contains(u)) => {
                    for &u in branch {
                        anchor(u);
                    }
                    boundary.extend(peeled);
                    return (seeds, boundary);
                }
                _ => break,
            }
        }
    }
    for sink in sinks {
        anchor(match upstream[sink].as_slice() {
            &[one] => one,
            _ => sink,
        });
    }
    (seeds, boundary)
}

// Keep small catalyst loops together. In a larger SCC, use roughly sqrt(n)
// connected regions, retaining demand seeds and preferentially keeping high-volume
// exchanges local. Every node in a region anchors upstream attribution to its zone.
const MIN_REGIONAL_CYCLE: usize = 8;

fn regional_size<A, M>(g: &Graph<A, M>, component: &[usize]) -> Option<usize> {
    if component.len() < MIN_REGIONAL_CYCLE {
        return None;
    }
    let count = component.iter().filter(|&&u| g.nodes[u].units > 0.).count();
    (count >= MIN_REGIONAL_CYCLE).then_some(count)
}

fn refine_cycle_seeds<A, M>(
    g: &Graph<A, M>,
    sccs: &[Vec<usize>],
    seeds: &mut Vec<usize>,
    peeled_boundary: &mut HashSet<usize>,
) -> Vec<Option<usize>> {
    let n = g.nodes.len();
    let mut zones = vec![None; n];
    for (zone, id) in seeds.iter().enumerate() {
        zones[*id] = Some(zone);
    }
    let mut component = vec![None; n];
    let mut large = Vec::new();
    for scc in sccs {
        let Some(count) = regional_size(g, scc) else {
            continue;
        };
        for &u in scc {
            component[u] = Some(large.len());
            peeled_boundary.remove(&u);
        }
        large.push((scc, count));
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
    let mut size: Vec<_> = g
        .nodes
        .iter()
        .map(|node| usize::from(node.units > 0.))
        .collect();
    for ((scc, count), weights) in large.into_iter().zip(exchanges) {
        let mut edges: Vec<_> = weights.into_iter().collect();
        edges.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let target = count.isqrt();
        let mut groups = scc.len();
        // Join passive steps to a producer before merging equipment groups.
        let attach = (count < groups).then_some(1);
        // The size cap keeps equal-weight rings balanced. Relax it for stars
        // and hubs where the cap would otherwise leave many singleton zones.
        for cap in attach
            .into_iter()
            .chain([count.div_ceil(target), usize::MAX])
        {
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
    // Allocate zones in node order, independent of Tarjan traversal order.
    for u in 0..n {
        if component[u].is_some() {
            let r = root(&mut parents, u);
            let zone = *zones[r].get_or_insert_with(|| {
                seeds.push(if g.nodes[u].units > 0. { u } else { r });
                seeds.len() - 1
            });
            zones[u] = Some(zone);
        }
    }
    zones
}

// Propagate once through the condensation DAG, in Tarjan output order.
// A small feedback loop is placed as a whole. Its internal turnover is
// not another order. Using only exits makes the result independent of how
// many times a catalyst circulates before the product leaves the loop.
fn compute_flow_attribution<A, M>(
    g: &Graph<A, M>,
    sccs: &[Vec<usize>],
    seed_zones: &[Option<usize>],
    peeled: &HashSet<usize>,
) -> Result<Vec<Attribution>, String> {
    let mut shares = vec![Attribution::new(); g.nodes.len()];
    for (u, &zone) in seed_zones.iter().enumerate() {
        if let Some(z) = zone {
            shares[u].insert(z, 1.);
        }
    }
    let mut downstream = vec![Vec::new(); g.nodes.len()];
    for e in &g.edges {
        if seed_zones[e.to].is_some()
            || (g.nodes[e.to].role == Role::Activity && !peeled.contains(&e.to))
        {
            downstream[e.from].push((e.to, e.logistics_weight));
        }
    }
    for component in sccs {
        cancelled()?;
        let (&first, rest) = component.split_first().unwrap();
        // Large components were already partitioned and anchored.
        if regional_size(g, component).is_some() || peeled.contains(&first) {
            continue;
        }
        if let Some(zone) = component.iter().find_map(|&u| seed_zones[u]) {
            for &u in component {
                shares[u].insert(zone, 1.);
            }
            continue;
        }
        // Downstream components have already been assigned. The current
        // loop and outlets reaching no order contribute no demand.
        let exits = component
            .iter()
            .flat_map(|&u| downstream[u].iter().copied())
            .filter(|(v, _)| !shares[*v].is_empty());
        let total: f64 = exits.clone().map(|(_, w)| w).sum();
        let mut row = Attribution::new();
        for (v, weight) in exits {
            for (&z, &demand) in &shares[v] {
                let amount = (weight / total) * demand;
                if amount > 0. {
                    *row.entry(z).or_default() += amount;
                }
            }
        }
        for &u in rest {
            shares[u] = row.clone();
        }
        shares[first] = row;
    }
    Ok(shares)
}

fn ranked_active_zones(row: &Attribution) -> Vec<usize> {
    let mut ranked: Vec<_> = row.keys().copied().collect();
    ranked.sort_by(|a, b| row[b].total_cmp(&row[a]));
    ranked
}

type Link<'a, M> = (Option<usize>, Option<usize>, &'a M);

struct PlanScorer<'a, A, M> {
    g: &'a Graph<A, M>,
    attr: &'a [Attribution],
    cfg: &'a SplitCostConfig,
    active_edges: Vec<usize>,
    incident: Vec<Vec<usize>>,
    links: HashMap<Link<'a, M>, usize>,
}

impl<'a, A, M: Eq + Hash> PlanScorer<'a, A, M> {
    fn new(
        g: &'a Graph<A, M>,
        attr: &'a [Attribution],
        cfg: &'a SplitCostConfig,
        peeled: &HashSet<usize>,
        placements: &[NodePlacement],
    ) -> Self {
        let mut active_edges = Vec::new();
        let mut incident = vec![Vec::new(); g.nodes.len()];
        let mut links = HashMap::new();
        for (i, e) in g.edges.iter().enumerate() {
            if g.nodes[e.to].role != Role::Activity
                || peeled.contains(&e.to)
                || (g.nodes[e.to].units == 0. && attr[e.to].is_empty())
                || ((g.nodes[e.from].role != Role::Activity || peeled.contains(&e.from))
                    && cfg.external_supply_is_free)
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
        mut first: impl FnMut(Link<'a, M>) -> bool,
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
            let node = &g.nodes[u];
            // A passive transfer carries attribution and shipment costs,
            // but distributing its flow does not duplicate any equipment.
            if node.units == 0. {
                continue;
            }
            let pl = &placements[u];
            match pl {
                NodePlacement::SplitAcrossZones { zones, .. } if zones.len() > 1 => {
                    split_count += 1;
                    let extra_copies = (zones.len() - 1) as f64;
                    let multi_out_mult = if node.distinct_outputs > 1 {
                        cfg.multi_output_penalty * (node.distinct_outputs as f64)
                    } else {
                        1.0
                    };
                    split_setup_cost += extra_copies * cfg.base_split_setup_cost * multi_out_mult;

                    let base_ceil = node.units.ceil();
                    let split_ceil: f64 = pl
                        .zone_shares(&attr[u])
                        .into_iter()
                        .map(|(_, frac)| (node.units * frac).ceil())
                        .sum();
                    let delta = (split_ceil - base_ceil).max(0.0);
                    extra_rounded += delta;
                    // 绝对多耗机器数 + 相对冗余比例（无硬编码阈值，自然惩罚 0.6 台拆 2 台的 +100% 冗余）
                    rounding_penalty_total += cfg.rounding_unit_cost * delta
                        + cfg.relative_rounding_cost * (delta / base_ceil);
                }
                NodePlacement::SingleZone(z) => {
                    let non_self = (1.0 - attr[u].get(z).copied().unwrap_or_default()).max(0.0);
                    if non_self > 0.25 {
                        impurity_cost += cfg.shared_impurity_penalty * non_self;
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

fn visit_links<'a, M>(
    e: &'a FlowEdge<M>,
    placements: &[NodePlacement],
    attr: &[Attribution],
    mut emit: impl FnMut(Link<'a, M>, f64),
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
        emit((from, to, e.material.as_ref()), weight);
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
pub fn fafp_ns_partition<A, M: Eq + Hash>(
    g: &Graph<A, M>,
    cfg: &SplitCostConfig,
    allow_splitting: bool,
) -> Result<PartitionResult, String> {
    cancelled()?;
    g.check()?;
    if [
        cfg.inter_zone_flow_cost,
        cfg.inter_zone_type_cost,
        cfg.base_split_setup_cost,
        cfg.rounding_unit_cost,
        cfg.relative_rounding_cost,
        cfg.multi_output_penalty,
        cfg.shared_impurity_penalty,
    ]
    .iter()
    .any(|x| !x.is_finite() || *x < 0.)
    {
        return Err("分区代价需要非负有限数值".into());
    }
    let sccs = g.tarjan_sccs();
    let cyclic_scc_count = sccs.iter().filter(|scc| scc.len() > 1).count();
    let (mut seeds, mut peeled_boundary) = discover_zone_seeds(g, &sccs);
    let seed_zones = refine_cycle_seeds(g, &sccs, &mut seeds, &mut peeled_boundary);
    let attr = compute_flow_attribution(g, &sccs, &seed_zones, &peeled_boundary)?;
    if seeds.is_empty() {
        return Ok(PartitionResult {
            zone_seeds: seeds,
            placements: g
                .nodes
                .iter()
                .map(|node| {
                    if node.role != Role::Activity {
                        NodePlacement::Boundary
                    } else {
                        NodePlacement::SharedUtility
                    }
                })
                .collect(),
            attribution: attr,
            total_cost: 0.0,
            inter_zone_transport: 0.0,
            inter_zone_distinct_links: 0,
            split_node_count: 0,
            extra_rounded_units: 0.0,
            cyclic_scc_count,
        });
    }

    let n = g.nodes.len();
    let mut placements = vec![NodePlacement::Boundary; n];
    let mut locked = vec![false; n];
    for scc in &sccs {
        for &u in scc {
            if !peeled_boundary.contains(&u) {
                let best = attr[u].iter().max_by(|a, b| a.1.total_cmp(b.1));
                placements[u] = best.map_or(NodePlacement::SharedUtility, |(&z, _)| {
                    NodePlacement::SingleZone(z)
                });
                locked[u] = scc.len() > 1 || seed_zones[u].is_some();
            }
        }
    }

    let mut in_neighbors = vec![Vec::new(); n];
    let mut out_neighbors = vec![Vec::new(); n];
    for e in &g.edges {
        if g.nodes[e.from].role == Role::Activity {
            in_neighbors[e.to].push(e.from);
            out_neighbors[e.from].push(e.to);
        }
    }

    let rankings: Vec<_> = attr.iter().map(ranked_active_zones).collect();
    let mut scorer = PlanScorer::new(g, &attr, cfg, &peeled_boundary, &placements);

    for _ in 0..25 {
        cancelled()?;
        let mut improved = false;

        for u in 0..n {
            if g.nodes[u].role != Role::Activity || peeled_boundary.contains(&u) || locked[u] {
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
                    if g.nodes[v].role == Role::Activity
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

        // 上游链联合部分分裂移动
        if allow_splitting {
            for u in 0..n {
                if g.nodes[u].role != Role::Activity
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
    if !cur_eval.0.is_finite() || !cur_eval.1.is_finite() || !cur_eval.4.is_finite() {
        return Err("分区代价超出可表示范围".into());
    }
    Ok(PartitionResult {
        zone_seeds: seeds,
        placements,
        attribution: attr,
        total_cost: cur_eval.0,
        inter_zone_transport: cur_eval.1,
        inter_zone_distinct_links: cur_eval.2,
        split_node_count: cur_eval.3,
        extra_rounded_units: cur_eval.4,
        cyclic_scc_count,
    })
}
