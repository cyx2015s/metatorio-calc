//! 实验性 2D 块级布图与高度分层子块拆分模块（Sequence-Pair 模拟退火）。
//!
//! 结合 `metatorio_runtime::cluster` 的 FAFP-NS 分区结果与现有单总线蓝图生成器：
//! 1. 对实体占空比偏低的大块分区按机器规模做高度分层拆分（将高列独立成紧凑块，缓解总线固有空白）；
//! 2. 使用 VLSI Murata (1996) Sequence-Pair `(Gamma+, Gamma-)` + 模拟退火做 2D 零重叠紧排，
//!    联合最小化总外接面积、块间曼哈顿走线长度与长宽比。

use std::collections::{BTreeMap, HashMap, HashSet};

use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::cluster::{FactoryGraph, NodePlacement, PartitionResult};
use metatorio_runtime::document::FactoryDocument;
use metatorio_runtime::id::MechanicId;
use metatorio_runtime::solve::{FlowBalance, MechanicSolution, SolveStatus};

use crate::{FluidPortRegistry, GeneratedBlueprint, LayoutOptions, build_factory_blueprint};

/// 单个已完成内部布局的蓝图黑盒规格。
#[derive(Debug, Clone)]
pub struct BlockSpec {
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub entities: usize,
    pub belts: usize,
    /// 块内真实实体占空比（实体面积之和 / 块外接面积）。
    pub internal_fill_ratio: f64,
    /// 为块四周预留的物流走廊边距（格）。
    pub corridor_pad: i32,
    pub in_items: Vec<String>,
    pub in_fluids: Vec<String>,
    pub out_items: Vec<String>,
    pub out_fluids: Vec<String>,
}

/// 块间跨区物流连边。
#[derive(Debug, Clone)]
pub struct InterBlockLink {
    pub from: usize,
    pub to: usize,
    pub lanes: usize,
    pub items: Vec<(String, bool)>,
}

/// 2D 序列对模拟退火布图配置。
#[derive(Debug, Clone, Copy)]
pub struct FloorplanConfig {
    pub allow_rotation: bool,
    pub iterations: usize,
    pub wire_weight: f64,
    pub aspect_weight: f64,
    pub seed: u64,
}

impl Default for FloorplanConfig {
    fn default() -> Self {
        Self {
            allow_rotation: false,
            iterations: 35_000,
            wire_weight: 2.5,
            aspect_weight: 0.08,
            seed: 0xDEADBEEF_CAFEBABE,
        }
    }
}

/// 单个块在 2D 全局布图中的摆位结果。
#[derive(Debug, Clone)]
pub struct PlacedBlock {
    pub block_index: usize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub rotated: bool,
}

/// 2D 块级布图结果摘要。
#[derive(Debug, Clone)]
pub struct FloorplanResult {
    pub width: i32,
    pub height: i32,
    pub area: i32,
    pub placements: Vec<PlacedBlock>,
    pub estimated_corridor_wire: usize,
    pub padding_ratio: f64,
}

/// Project a transport-weighted block arrangement back onto the main bus.
/// Width and height model relative machine capacity. The physical router still
/// builds all belts, pipes and connections from the original solved branches.
pub(crate) fn cluster_branch_ranks(
    graph: &FactoryGraph,
    partition: &PartitionResult,
) -> Option<HashMap<MechanicId, usize>> {
    let zone_count = partition.zone_names.len();
    if !(2..=32).contains(&zone_count) {
        return None;
    }
    let zone = |n: usize| match partition.placements[n] {
        NodePlacement::SingleZone(z) => Some(z),
        NodePlacement::SplitAcrossZones { primary, .. } => Some(primary),
        _ => None,
    };
    let mut machines = vec![0.0; zone_count];
    for node in &graph.nodes {
        if let Some(z) = zone(node.id) {
            machines[z] += node.machines;
        }
    }
    if machines.iter().filter(|&&count| count > 0.0).count() < 2 {
        return None;
    }
    let blocks: Vec<_> = partition
        .zone_names
        .iter()
        .zip(machines)
        .map(|(name, count)| {
            let side = count.sqrt().ceil().clamp(1.0, 500.0) as i32 * 4;
            BlockSpec {
                name: name.clone(),
                width: side,
                height: side,
                corridor_pad: 2,
                entities: 0,
                belts: 0,
                internal_fill_ratio: 0.0,
                in_items: Vec::new(),
                in_fluids: Vec::new(),
                out_items: Vec::new(),
                out_fluids: Vec::new(),
            }
        })
        .collect();
    let mut connections = BTreeMap::<_, f64>::new();
    for edge in &graph.edges {
        if let (Some(from), Some(to)) = (zone(edge.from), zone(edge.to))
            && from != to
        {
            *connections.entry((from, to)).or_default() += edge.logistics_weight;
        }
    }
    let links: Vec<_> = connections
        .into_iter()
        .map(|((from, to), weight)| InterBlockLink {
            from,
            to,
            lanes: weight.ceil() as usize,
            items: Vec::new(),
        })
        .collect();
    let mut placements = sequence_pair_floorplan(
        &blocks,
        &links,
        &FloorplanConfig {
            iterations: 2_000,
            ..FloorplanConfig::default()
        },
    )
    .placements;
    placements.sort_by_key(|p| (p.x, p.y, p.block_index));
    let mut ranks = vec![0; zone_count];
    for (rank, placement) in placements.iter().enumerate() {
        ranks[placement.block_index] = rank;
    }
    Some(
        graph
            .nodes
            .iter()
            .filter_map(|node| Some((node.mechanic_id?, ranks[zone(node.id)?])))
            .collect(),
    )
}

fn entity_footprint_approx(name: &str, dir: u8) -> (f64, f64) {
    if name.contains("splitter") {
        let horiz = dir == 4 || dir == 12;
        return if horiz { (1.0, 2.0) } else { (2.0, 1.0) };
    }
    if name == "oil-refinery" || name == "foundry" {
        return (5.0, 5.0);
    }
    if name == "rocket-silo" {
        return (9.0, 9.0);
    }
    if name == "electromagnetic-plant" {
        return (4.0, 4.0);
    }
    if name == "substation" || name == "big-electric-pole" {
        return (2.0, 2.0);
    }
    if name.contains("assembling-machine")
        || name.contains("furnace")
        || name == "chemical-plant"
        || name == "centrifuge"
    {
        return (3.0, 3.0);
    }
    (1.0, 1.0)
}

/// 计算单张蓝图的外接尺寸与真实实体占空比。
pub fn blueprint_fill_metrics(bp: &GeneratedBlueprint) -> (i32, i32, f64) {
    let (x0, y0, x1, y1) = bp.layout_report.bounding_box;
    let w = (x1 - x0 + 1).max(1);
    let h = (y1 - y0 + 1).max(1);
    let mut occ = 0.0f64;
    for e in &bp.blueprint.entities {
        let (ew, eh) = entity_footprint_approx(&e.name, e.direction.unwrap_or(0));
        occ += ew * eh;
    }
    (w, h, occ / (w as f64 * h as f64))
}

impl BlockSpec {
    pub fn from_generated(name: String, bp: &GeneratedBlueprint) -> Self {
        let (width, height, internal_fill_ratio) = blueprint_fill_metrics(bp);
        let entities = bp.blueprint.entities.len();
        let belts = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name.contains("belt") || e.name.contains("splitter"))
            .count();
        let in_items: Vec<String> = bp
            .plan
            .external_items
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        let in_fluids: Vec<String> = bp
            .plan
            .external_fluids
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        let mut out_items: Vec<String> = bp
            .plan
            .target_outputs
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        out_items.extend(bp.plan.overflow_items.iter().map(|(k, _)| k.clone()));
        let out_fluids: Vec<String> = bp
            .plan
            .overflow_fluids
            .iter()
            .map(|(k, _)| k.clone())
            .collect();

        let ports = in_items.len() + out_items.len() + (in_fluids.len() + out_fluids.len()) * 2;
        let corridor_pad = ((ports as i32) / 3).clamp(2, 6);

        Self {
            name,
            width,
            height,
            entities,
            belts,
            internal_fill_ratio,
            corridor_pad,
            in_items,
            in_fluids,
            out_items,
            out_fluids,
        }
    }
}

/// 从一组子块规格推导块间物流连边。
pub fn infer_inter_block_links(blocks: &[BlockSpec]) -> Vec<InterBlockLink> {
    let mut map: BTreeMap<(usize, usize), Vec<(String, bool)>> = BTreeMap::new();
    for (u, bu) in blocks.iter().enumerate() {
        for (v, bv) in blocks.iter().enumerate() {
            if u == v {
                continue;
            }
            for it in &bu.out_items {
                if bv.in_items.contains(it) {
                    map.entry((u, v)).or_default().push((it.clone(), false));
                }
            }
            for fl in &bu.out_fluids {
                if bv.in_fluids.contains(fl) {
                    map.entry((u, v)).or_default().push((fl.clone(), true));
                }
            }
        }
    }
    map.into_iter()
        .map(|((from, to), items)| InterBlockLink {
            from,
            to,
            lanes: items.len(),
            items,
        })
        .collect()
}

/// 为指定机制子集（带按比例分裂系数）生成独立子总线蓝图。
pub fn build_zone_blueprint(
    factory: &FactoryDocument,
    cost: f64,
    sol_by_id: &HashMap<MechanicId, &MechanicSolution>,
    all_flows: &[FlowBalance],
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
    zone_name: &str,
    mechs: &[(MechanicId, f64)],
) -> Result<GeneratedBlueprint, crate::BlueprintPipelineError> {
    let keep: HashSet<MechanicId> = mechs.iter().map(|(id, _)| *id).collect();
    let mut sf = factory.clone();
    sf.name = format!("{}::{zone_name}", factory.name);
    sf.mechanics.retain(|m| keep.contains(&m.id));
    sf.targets.clear();
    let ss: Vec<MechanicSolution> = mechs
        .iter()
        .filter_map(|&(mid, f)| {
            let mut c = (*sol_by_id.get(&mid)?).clone();
            c.amount *= f;
            c.rate *= f;
            Some(c)
        })
        .collect();
    let st = SolveStatus::Solved {
        cost,
        mechanics: ss,
        flows: all_flows.to_vec(),
    };
    build_factory_blueprint(&sf, &st, store, ports, game, options)
}

/// 高度分层子块拆分：
/// 若一个分区内部实体占空比低于 `min_fill_ratio`（高矮分支混排导致总线固有空白），
/// 将机器数达到 `tall_machine_threshold` 的大型单配方高列剥离为独立紧凑子块，
/// 其余中/矮分支按规模分层打包。
pub fn height_stratified_split(
    zone_name: &str,
    mechs: &[(MechanicId, f64)],
    factory: &FactoryDocument,
    cost: f64,
    sol_by_id: &HashMap<MechanicId, &MechanicSolution>,
    all_flows: &[FlowBalance],
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
    tall_machine_threshold: f64,
    min_fill_ratio: f64,
) -> Vec<(String, Vec<(MechanicId, f64)>)> {
    if mechs.len() <= 2 {
        return vec![(zone_name.to_string(), mechs.to_vec())];
    }
    let Ok(probe) = build_zone_blueprint(
        factory, cost, sol_by_id, all_flows, store, ports, game, options, zone_name, mechs,
    ) else {
        return vec![(zone_name.to_string(), mechs.to_vec())];
    };
    let (_, _, fill) = blueprint_fill_metrics(&probe);
    if fill >= min_fill_ratio {
        return vec![(zone_name.to_string(), mechs.to_vec())];
    }

    let mech_name_by_id: HashMap<MechanicId, String> = factory
        .mechanics
        .iter()
        .map(|m| {
            let nm = match &m.mechanic {
                metatorio_core::Mechanic::Recipe(rm) => rm.recipe.id.clone(),
                _ => format!("{:?}", m.id),
            };
            (m.id, nm)
        })
        .collect();

    let mut tall_blocks: Vec<(String, Vec<(MechanicId, f64)>)> = Vec::new();
    let mut medium_group: Vec<(MechanicId, f64)> = Vec::new();
    let mut short_group: Vec<(MechanicId, f64)> = Vec::new();

    for &(mid, frac) in mechs {
        let eff_machines = sol_by_id.get(&mid).map(|s| s.amount * frac).unwrap_or(0.0);
        let nm = mech_name_by_id.get(&mid).cloned().unwrap_or_default();
        if eff_machines >= tall_machine_threshold {
            tall_blocks.push((format!("{zone_name}/{nm}"), vec![(mid, frac)]));
        } else if eff_machines >= tall_machine_threshold * 0.35 {
            medium_group.push((mid, frac));
        } else {
            short_group.push((mid, frac));
        }
    }

    if tall_blocks.is_empty() || (medium_group.is_empty() && short_group.is_empty()) {
        return vec![(zone_name.to_string(), mechs.to_vec())];
    }

    let mut out = tall_blocks;
    if !medium_group.is_empty() {
        out.push((format!("{zone_name}/mid"), medium_group));
    }
    if !short_group.is_empty() {
        out.push((format!("{zone_name}/compact"), short_group));
    }
    out
}

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
    fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

fn decode_sequence_pair(
    blocks: &[BlockSpec],
    gp: &[usize],
    gm: &[usize],
    rot: &[bool],
) -> (i32, i32, Vec<(i32, i32)>) {
    let n = blocks.len();
    let mut pos_p = vec![0usize; n];
    let mut pos_m = vec![0usize; n];
    for i in 0..n {
        pos_p[gp[i]] = i;
        pos_m[gm[i]] = i;
    }

    let eff_dim = |i: usize| -> (i32, i32) {
        let pad = blocks[i].corridor_pad;
        if rot[i] {
            (blocks[i].height + pad, blocks[i].width + pad)
        } else {
            (blocks[i].width + pad, blocks[i].height + pad)
        }
    };

    let mut x = vec![0i32; n];
    for &b in gp {
        for &a in gp {
            if pos_p[a] < pos_p[b] && pos_m[a] < pos_m[b] {
                let (wa, _) = eff_dim(a);
                x[b] = x[b].max(x[a] + wa);
            }
        }
    }

    let mut y = vec![0i32; n];
    for &b in gm {
        for &a in gm {
            if pos_p[a] > pos_p[b] && pos_m[a] < pos_m[b] {
                let (_, ha) = eff_dim(a);
                y[b] = y[b].max(y[a] + ha);
            }
        }
    }

    let mut tw = 0i32;
    let mut th = 0i32;
    let mut coords = Vec::with_capacity(n);
    for i in 0..n {
        let (wi, hi) = eff_dim(i);
        tw = tw.max(x[i] + wi);
        th = th.max(y[i] + hi);
        coords.push((x[i], y[i]));
    }
    (tw, th, coords)
}

/// 运行 VLSI Sequence-Pair 2D 模拟退火块级布图。
pub fn sequence_pair_floorplan(
    blocks: &[BlockSpec],
    links: &[InterBlockLink],
    cfg: &FloorplanConfig,
) -> FloorplanResult {
    let n = blocks.len();
    let mut gp: Vec<usize> = (0..n).collect();
    let mut gm: Vec<usize> = (0..n).collect();
    let mut rot = vec![false; n];

    let eval =
        |gp: &[usize], gm: &[usize], rot: &[bool]| -> (f64, i32, i32, Vec<(i32, i32)>, usize) {
            let (w, h, coords) = decode_sequence_pair(blocks, gp, gm, rot);
            let mut wire = 0usize;
            for l in links {
                let (xu, yu) = coords[l.from];
                let (xv, yv) = coords[l.to];
                let (wu, hu) = if rot[l.from] {
                    (blocks[l.from].height, blocks[l.from].width)
                } else {
                    (blocks[l.from].width, blocks[l.from].height)
                };
                let (wv, hv) = if rot[l.to] {
                    (blocks[l.to].height, blocks[l.to].width)
                } else {
                    (blocks[l.to].width, blocks[l.to].height)
                };
                let dist = ((xu + wu / 2 - (xv + wv / 2)).abs()
                    + (yu + hu / 2 - (yv + hv / 2)).abs()) as usize;
                wire += dist * l.lanes;
            }
            let area = (w as f64) * (h as f64);
            let aspect_pen = ((w - h).abs() as f64).powi(2) * cfg.aspect_weight;
            let score = area + (wire as f64) * cfg.wire_weight + aspect_pen;
            (score, w, h, coords, wire)
        };

    let mut cur = eval(&gp, &gm, &rot);
    let mut best = cur.clone();
    let mut best_rot = rot.clone();
    let mut rng = Rng(cfg.seed);

    let t_start = cur.0 * 0.25 + 200.0;
    let t_end = 1.0;

    for step in 0..cfg.iterations {
        let temp = t_start * (t_end / t_start).powf(step as f64 / cfg.iterations.max(1) as f64);
        let move_kind = if cfg.allow_rotation {
            rng.usize(4)
        } else {
            rng.usize(3)
        };
        let (a, b) = (rng.usize(n.max(1)), rng.usize(n.max(1)));

        match move_kind {
            0 if n >= 2 && a != b => gp.swap(a, b),
            1 if n >= 2 && a != b => gm.swap(a, b),
            2 if n >= 2 && a != b => {
                gp.swap(a, b);
                gm.swap(a, b);
            }
            3 if cfg.allow_rotation && n >= 1 => rot[a] = !rot[a],
            _ => continue,
        }

        let cand = eval(&gp, &gm, &rot);
        let delta = cand.0 - cur.0;
        if delta <= 0.0 || rng.f64() < (-delta / temp).exp() {
            cur = cand;
            if cur.0 < best.0 {
                best = cur.clone();
                best_rot = rot.clone();
            }
        } else {
            match move_kind {
                0 => gp.swap(a, b),
                1 => gm.swap(a, b),
                2 => {
                    gp.swap(a, b);
                    gm.swap(a, b);
                }
                3 => rot[a] = !rot[a],
                _ => {}
            }
        }
    }

    let inner_area: i32 = blocks.iter().map(|b| b.width * b.height).sum();
    let area = best.1 * best.2;
    let padding_ratio = if area > 0 {
        1.0 - (inner_area as f64 / area as f64)
    } else {
        0.0
    };
    let placements = best
        .3
        .into_iter()
        .enumerate()
        .map(|(i, (x, y))| {
            let r = best_rot[i];
            let (w, h) = if r {
                (blocks[i].height, blocks[i].width)
            } else {
                (blocks[i].width, blocks[i].height)
            };
            PlacedBlock {
                block_index: i,
                x,
                y,
                width: w,
                height: h,
                rotated: r,
            }
        })
        .collect();

    FloorplanResult {
        width: best.1,
        height: best.2,
        area,
        placements,
        estimated_corridor_wire: best.4,
        padding_ratio,
    }
}
