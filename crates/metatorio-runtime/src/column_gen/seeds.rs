//! Decide which empty loadouts can wait for pricing. This is a search
//! heuristic, never a rule for physically deleting an operation. Both
//! scopes use the same balance keys. Only a cargo pool adds transfer edges.
use super::{CargoRoutes, LocationPricing, PricingGroup};
use crate::{flow::FlowKey, id::MechanicId, solve::ExpandedVarId, universe::UniverseVarId};
use metatorio_core::{DualVar, LocalActivity, LocatedDualVar, LocatedMechanic, Location};
use metatorio_production::BalanceModel;
use metatorio_solver::{AIndexMap, AIndexSet, IndexKey, Sparse};
use std::collections::HashMap;

// The layering collapses quality and temperature, never site or namespace.
// No owned prototype name is copied per nonzero or per route.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MaterialKey<'a> {
    Item(&'a str),
    Fluid(&'a str),
    Entity(&'a str),
}

fn material_key(var: &DualVar) -> Option<MaterialKey<'_>> {
    match var {
        DualVar::Item(id) => Some(MaterialKey::Item(&id.id)),
        DualVar::Fluid { name, .. } => Some(MaterialKey::Fluid(name)),
        DualVar::Entity(id) => Some(MaterialKey::Entity(&id.id)),
        _ => None,
    }
}

type Node<'a> = (Option<&'a Location>, MaterialKey<'a>);

fn node(key: &impl FlowKey) -> Option<Node<'_>> {
    Some((key.location(), material_key(key.flow())?))
}

// A self-propagating field has no purchase column for its initial seed.
// Mark its material outputs as roots in the heuristic only.
fn is_crop(row: &LocalActivity) -> bool {
    row.kind() == crate::MechanicKind::Plant
}

fn classifier<'a, I: FlowKey, V: IndexKey>(
    problem: &'a BalanceModel<I, V>,
    crops: impl Fn(&V) -> bool,
    cargo: Option<&'a CargoRoutes>,
) -> impl Fn(&Sparse<I>) -> bool + 'a {
    let targets: AIndexSet<_> = problem
        .target
        .iter()
        .flat_map(|t| t.coefficients.iter())
        .filter(|&(key, &c)| c != 0. && !problem.unconstrained.contains(key))
        .map(|(key, _)| key.clone())
        .collect();
    let mut roots: AIndexSet<_> = problem.sources.keys().filter_map(node).collect();
    let mut items = AIndexSet::<&'a str>::default();
    let mut edges = AIndexSet::default();
    let routes = cargo.filter(|c| !c.planets.is_empty());
    for (var, spec) in &problem.flows {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let crop = crops(var);
        for (flow, &coefficient) in &spec.coefficients {
            if coefficient == 0. {
                continue;
            }
            let Some(key) = node(flow) else { continue };
            if crop && coefficient > 0. {
                roots.insert(key.clone());
            }
            if problem.unconstrained.contains(flow) {
                continue;
            }
            if routes.is_some()
                && let MaterialKey::Item(name) = &key.1
            {
                items.insert(*name);
            }
            let part = if coefficient < 0. {
                &mut inputs
            } else {
                &mut outputs
            };
            if !part.contains(&key) {
                part.push(key);
            }
        }
        if !outputs.is_empty() {
            edges.insert((inputs, outputs));
        }
    }
    let mut transfers = Vec::new();
    if let Some(routes) = routes {
        for (_, material) in &roots {
            if let MaterialKey::Item(name) = material {
                items.insert(*name);
            }
        }
        for name in items {
            let export = routes.can_export_item_name(name);
            let drop = routes.can_drop_item_name(name);
            if !export && !drop {
                continue;
            }
            let space = (Some(&Location::Space), MaterialKey::Item(name));
            let planets = routes
                .planets
                .iter()
                .map(|p| (Some(p), MaterialKey::Item(name)))
                .collect();
            transfers.push((space, planets, export, drop));
        }
    }
    let depths = compute_forward_depths(roots, edges, &transfers);
    move |coefficients| {
        is_back_edge_seed_flow(
            coefficients,
            &problem.unconstrained,
            &targets,
            problem.strict_sink,
            |flow| match node(flow) {
                Some(key) => (true, depths.get(&key).copied()),
                None => (false, None),
            },
        )
    }
}

pub(super) fn factory(
    problem: &mut BalanceModel<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    rows: &[LocalActivity],
    links: &[(usize, usize)],
) {
    if problem.strict_source {
        let back_edge = classifier(
            problem,
            |id| match id {
                ExpandedVarId::Mechanic(m) => rows.get(m.0 as usize).is_some_and(is_crop),
                _ => false,
            },
            None,
        );
        let mut deferred = AIndexSet::default();
        for &(row, index) in links {
            let var = ExpandedVarId::Mechanic(MechanicId(row as u64));
            if problem
                .flows
                .get(&var)
                .is_some_and(|s| back_edge(&s.coefficients))
            {
                groups[index].defer_seed();
                deferred.insert(var);
            }
        }
        drop(back_edge);
        if !deferred.is_empty() {
            problem.flows.retain(|id, _| !deferred.contains(id));
        }
        trace("SINGLE", deferred.len(), problem.flows.len());
    }
    groups.retain(|g| g.has_pending_combos());
}

pub(super) fn universe(
    problem: &mut BalanceModel<LocatedDualVar, UniverseVarId>,
    locations: &mut [LocationPricing],
    rows: &[crate::document::UniverseMechanicEntry],
    owners: &HashMap<UniverseVarId, MechanicId>,
    groups: &HashMap<MechanicId, (usize, usize)>,
    cargo: &CargoRoutes,
) {
    if problem.strict_source {
        let crops: AIndexSet<_> = rows
            .iter()
            .filter_map(|r| match &r.mechanic {
                LocatedMechanic::Local(local) if is_crop(&local.mechanic) => Some(r.id),
                _ => None,
            })
            .collect();
        let back_edge = classifier(
            problem,
            |id| owners.get(id).is_some_and(|m| crops.contains(m)),
            Some(cargo),
        );
        // A located operation can expand to several columns. Its seed can
        // only be returned to pricing if every column is a back edge.
        let mut all_back = AIndexMap::default();
        for (var, spec) in &problem.flows {
            let Some(&mid) = owners.get(var) else {
                continue;
            };
            if groups.contains_key(&mid) {
                *all_back.entry(mid).or_insert(true) &= back_edge(&spec.coefficients);
            }
        }
        drop(back_edge);
        let before = problem.flows.len();
        all_back.retain(|_, back| *back);
        if !all_back.is_empty() {
            problem
                .flows
                .retain(|v, _| !owners.get(v).is_some_and(|m| all_back.contains_key(m)));
            for mid in all_back.keys() {
                let (site, i) = groups[mid];
                locations[site].groups[i].defer_seed();
            }
        }
        trace("UNIV", before - problem.flows.len(), problem.flows.len());
    }
    for local in locations {
        local.groups.retain(|g| g.has_pending_combos());
    }
}

fn trace(scope: &str, deferred: usize, remaining: usize) {
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        eprintln!("[{scope}-BACKEDGE] deferred={deferred}, remaining_flows={remaining}");
    }
}

/// The last arriving input determines a recipe's first possible
/// output depth. FIFO visits inputs in nondecreasing depth, so each rule
/// fires only once. Alternative exporters share an OR gate into orbit.
fn compute_forward_depths<K: Eq + std::hash::Hash + Clone>(
    roots: impl IntoIterator<Item = K>,
    raw_edges: impl IntoIterator<Item = (Vec<K>, Vec<K>)>,
    transfer_edges: &[(K, Vec<K>, bool, bool)],
) -> AIndexMap<K, usize> {
    struct Rule {
        pending: usize,
        outputs: Vec<usize>,
    }

    let mut nodes = AIndexMap::<K, usize>::default();
    let mut readers = Vec::<Vec<usize>>::new();
    let mut intern = |key| nodes.insert_full(key, usize::MAX).0;
    // Delay writing distances until the full key space has been interned.
    let sources: Vec<_> = roots.into_iter().map(&mut intern).collect();
    let mut rules = Vec::new();
    let mut link = |inputs: Vec<K>, outputs: Vec<K>, any: bool| {
        if outputs.is_empty() || (any && inputs.is_empty()) {
            return;
        }
        let pending = if any { 1 } else { inputs.len() };
        let index = rules.len();
        for input in inputs {
            let id = intern(input);
            if readers.len() <= id {
                readers.resize_with(id + 1, Vec::new);
            }
            readers[id].push(index);
        }
        rules.push(Rule {
            pending,
            outputs: outputs.into_iter().map(&mut intern).collect(),
        });
    };
    for (inputs, outputs) in raw_edges {
        link(inputs, outputs, false);
    }
    for (space, planets, export, drop) in transfer_edges {
        if *export {
            link(planets.clone(), vec![space.clone()], true);
        }
        if *drop {
            link(vec![space.clone()], planets.clone(), false);
        }
    }

    readers.resize_with(nodes.len(), Vec::new);
    let mut queue = Vec::with_capacity(nodes.len());
    let discover = |rows: &mut AIndexMap<K, usize>, queue: &mut Vec<usize>, id: usize, depth| {
        if rows[id] == usize::MAX {
            rows[id] = depth;
            queue.push(id);
        }
    };
    for id in sources {
        discover(&mut nodes, &mut queue, id, 0);
    }
    for rule in rules.iter().filter(|r| r.pending == 0) {
        for &id in &rule.outputs {
            discover(&mut nodes, &mut queue, id, 1);
        }
    }
    let mut head = 0;
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        for &i in &readers[id] {
            let rule = &mut rules[i];
            if rule.pending == 0 {
                continue;
            }
            rule.pending -= 1;
            if rule.pending == 0 {
                let depth = nodes[id] + 1;
                for &out in &rule.outputs {
                    discover(&mut nodes, &mut queue, out, depth);
                }
            }
        }
    }
    nodes.retain(|_, d| *d < usize::MAX);
    nodes
}

/// 纯图论回边与纯耗散空槽判据（零配方名/类别名依赖，适用于任意 Mod）：
/// 1. 在 `!strict_sink` 且不消耗目标流的前提下，净流没有任何受约束正产出（如自回收 `X -> 0.25 X`
///    净流为 `-0.75 X`，或任意销毁/粉碎配方）的空槽列，在初始种子中严格无益，延迟至定价组；
/// 2. 所有受约束正产出均为物质流，输入与产出均具有限前向深度，且所有产出深度严格浅于最大输入深度
///   （`max_out < max_in`），说明该配方是反馈回边（拆解/回收/反装桶/废料回用等），延迟至定价组。
fn is_back_edge_seed_flow<I, F>(
    coefficients: &metatorio_solver::Sparse<I>,
    unconstrained: &metatorio_solver::AIndexSet<I>,
    target_items: &metatorio_solver::AIndexSet<I>,
    strict_sink: bool,
    mut mat_depth: F,
) -> bool
where
    I: metatorio_solver::IndexKey,
    F: FnMut(&I) -> (bool, Option<usize>),
{
    let mut has_any_positive = false;
    let mut has_non_material_positive = false;
    let mut consumes_target = false;
    let mut mat_in_count = 0usize;
    let mut mat_out_count = 0usize;
    let mut max_in = 0usize;
    let mut max_out = 0usize;
    let mut any_in_inf = false;
    let mut any_out_inf = false;

    for (item, &coef) in coefficients {
        if coef == 0.0 || unconstrained.contains(item) {
            continue;
        }
        let (is_mat, depth) = mat_depth(item);
        if coef > 0.0 {
            has_any_positive = true;
            if is_mat {
                mat_out_count += 1;
                match depth {
                    Some(d) => max_out = max_out.max(d),
                    None => any_out_inf = true,
                }
            } else {
                has_non_material_positive = true;
            }
        } else {
            if target_items.contains(item) {
                consumes_target = true;
            }
            if is_mat {
                mat_in_count += 1;
                match depth {
                    Some(d) => max_in = max_in.max(d),
                    None => any_in_inf = true,
                }
            }
        }
    }

    if !has_any_positive && !strict_sink && !consumes_target {
        return true;
    }
    !has_non_material_positive
        && mat_in_count > 0
        && mat_out_count > 0
        && !any_in_inf
        && !any_out_inf
        && max_out < max_in
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::IdWithQuality;
    fn item_var(name: &str) -> DualVar {
        DualVar::Item(IdWithQuality::new(name, "normal"))
    }

    fn fluid_var(name: &str) -> DualVar {
        DualVar::Fluid {
            name: name.to_string(),
            temperature: [15.into(); 2],
        }
    }

    fn flow_from<I: metatorio_solver::IndexKey>(
        pairs: Vec<(I, f64)>,
    ) -> metatorio_solver::Sparse<I> {
        pairs.into_iter().collect()
    }

    #[test]
    fn forward_depth_keeps_source_extraction_and_defers_strict_back_edge() {
        let mk_scrap = MaterialKey::Item("raw-scrap");
        let mk_ore = MaterialKey::Item("rare-ore");
        let mk_gear = MaterialKey::Item("gear");
        let mk_plate = MaterialKey::Item("rare-plate");

        let depths = compute_forward_depths(
            vec![mk_scrap.clone()],
            vec![
                (
                    vec![mk_scrap.clone()],
                    vec![mk_ore.clone(), mk_gear.clone()],
                ),
                (vec![mk_ore.clone()], vec![mk_plate.clone()]),
                (vec![mk_plate.clone()], vec![mk_ore.clone()]),
            ],
            &[],
        );

        assert_eq!(depths.get(&mk_scrap), Some(&0));
        assert_eq!(depths.get(&mk_ore), Some(&1));
        assert_eq!(depths.get(&mk_gear), Some(&1));
        assert_eq!(depths.get(&mk_plate), Some(&2));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("rare-plate")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 源提取配方（类似废料拆解）：depth 0 -> depth 1，严格前向，保留在种子中。
        let extract = flow_from(vec![
            (item_var("raw-scrap"), -1.0),
            (item_var("rare-ore"), 0.05),
            (item_var("gear"), 0.2),
        ]);
        assert!(!is_back_edge_seed_flow(
            &extract,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // 多产物拆解/回收回边：depth 2 -> depth 1，max_out < max_in，延迟至定价组。
        let recycle = flow_from(vec![
            (item_var("rare-plate"), -1.0),
            (item_var("rare-ore"), 0.25),
        ]);
        assert!(is_back_edge_seed_flow(
            &recycle,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn dissipative_self_loop_respects_strict_sink_and_target() {
        let mk_x = MaterialKey::Item("widget");
        let depths = compute_forward_depths(vec![mk_x.clone()], vec![], &[]);
        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let empty_target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let x_target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("widget")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 自回收（1 widget -> 0.25 widget）展开后净流为 -0.75 widget，无任何正产出。
        let self_recycle = flow_from(vec![
            (item_var("widget"), -0.75),
            (DualVar::Electricity, -100.0),
        ]);
        assert!(is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            false,
            lookup
        ));
        // strict_sink 模式下可能需要销毁副产物，不可延迟。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            true,
            lookup
        ));
        // 消耗目标流时保守保留。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &x_target,
            false,
            lookup
        ));
    }

    #[test]
    fn catalytic_cycle_and_non_material_outputs_are_not_deferred() {
        let mk_a = MaterialKey::Item("cat-a");
        let mk_b = MaterialKey::Item("cat-b");
        let mk_raw = MaterialKey::Item("raw");
        let mk_fuel = MaterialKey::Item("processed-fuel");

        let depths = compute_forward_depths(
            vec![mk_raw.clone()],
            vec![
                (vec![mk_a.clone()], vec![mk_b.clone()]),
                (vec![mk_b.clone()], vec![mk_a.clone()]),
                (vec![mk_raw.clone()], vec![mk_fuel.clone()]),
            ],
            &[],
        );

        assert!(!depths.contains_key(&mk_a));
        assert!(!depths.contains_key(&mk_b));
        assert_eq!(depths.get(&mk_fuel), Some(&1));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 不可达自催化循环（深度为 ∞）保守保留。
        let catalytic = flow_from(vec![(item_var("cat-a"), -1.0), (item_var("cat-b"), 1.0)]);
        assert!(!is_back_edge_seed_flow(
            &catalytic,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // 含非物质正产出（如发电/火箭运力）即便附带浅层物质副产物也不视作回边。
        let power_gen = flow_from(vec![
            (item_var("processed-fuel"), -1.0),
            (item_var("raw"), 0.1),
            (DualVar::Electricity, 1000.0),
        ]);
        assert!(!is_back_edge_seed_flow(
            &power_gen,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn universe_one_hop_item_transfer_distinguishes_local_vs_remote_unbarreling() {
        let aquilo = Location::planet("aquilo");
        let nauvis = Location::planet("nauvis");
        let mk_steel = MaterialKey::Item("steel-plate");
        let mk_barrel = MaterialKey::Item("cold-fluid-barrel");
        let mk_fluid = MaterialKey::Fluid("cold-fluid");

        let roots = vec![
            (aquilo.clone(), mk_steel.clone()),
            (aquilo.clone(), mk_fluid.clone()),
            (nauvis.clone(), mk_steel.clone()),
        ];
        let raw_edges = vec![
            // Aquilo 装桶与本地拆桶
            (
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (aquilo.clone(), mk_fluid.clone()),
                ],
                vec![(aquilo.clone(), mk_barrel.clone())],
            ),
            (
                vec![(aquilo.clone(), mk_barrel.clone())],
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (aquilo.clone(), mk_fluid.clone()),
                ],
            ),
            // Nauvis 拆桶（Nauvis 本地无 cold-fluid 源）
            (
                vec![(nauvis.clone(), mk_barrel.clone())],
                vec![
                    (nauvis.clone(), mk_steel.clone()),
                    (nauvis.clone(), mk_fluid.clone()),
                ],
            ),
        ];
        // 物品支持跨星 0 跳运送，流体不跨星运输。
        let transfers = vec![
            (
                (Location::Space, mk_barrel.clone()),
                vec![
                    (aquilo.clone(), mk_barrel.clone()),
                    (nauvis.clone(), mk_barrel.clone()),
                ],
                true,
                true,
            ),
            (
                (Location::Space, mk_steel.clone()),
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (nauvis.clone(), mk_steel.clone()),
                ],
                true,
                true,
            ),
        ];

        let depths = compute_forward_depths(roots, raw_edges, &transfers);
        assert_eq!(depths.get(&(aquilo.clone(), mk_fluid.clone())), Some(&0));
        assert_eq!(depths.get(&(aquilo.clone(), mk_barrel.clone())), Some(&1));
        assert_eq!(depths.get(&(Location::Space, mk_barrel.clone())), Some(&2));
        assert_eq!(depths.get(&(nauvis.clone(), mk_barrel.clone())), Some(&3));
        assert_eq!(depths.get(&(nauvis.clone(), mk_fluid.clone())), Some(&4));

        let unconstrained: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let lookup = |located: &LocatedDualVar| match material_key(&located.flow) {
            Some(mk) => (true, depths.get(&(located.location.clone(), mk)).copied()),
            None => (false, None),
        };

        // Aquilo 本地拆桶：depth 1 -> depth 0，纯回边，应延迟。
        let local_unbarrel = flow_from(vec![
            (
                LocatedDualVar::new(aquilo.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (
                LocatedDualVar::new(aquilo.clone(), item_var("steel-plate")),
                1.0,
            ),
            (
                LocatedDualVar::new(aquilo.clone(), fluid_var("cold-fluid")),
                50.0,
            ),
        ]);
        assert!(is_back_edge_seed_flow(
            &local_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // Nauvis 跨星进口拆桶：depth 1 -> max(0, 2) = 2，前向供液边，应保留在种子中。
        let remote_unbarrel = flow_from(vec![
            (
                LocatedDualVar::new(nauvis.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (
                LocatedDualVar::new(nauvis.clone(), item_var("steel-plate")),
                1.0,
            ),
            (
                LocatedDualVar::new(nauvis.clone(), fluid_var("cold-fluid")),
                50.0,
            ),
        ]);
        assert!(!is_back_edge_seed_flow(
            &remote_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn arrival_uses_the_last_input_but_the_first_exporter() {
        // Two source-free steps beat a long path to the same port. The
        // last planet has no supply except a drop. A disconnected cycle
        // cannot bootstrap itself. Reverse declaration order is intentional.
        let mut rules = vec![
            (vec![4, 8], vec![9]),
            (vec![2, 3], vec![4, 5]),
            (vec![1], vec![2]),
            (vec![], vec![3]),
            (vec![0], vec![1]),
            (vec![11], vec![12]),
            (vec![12], vec![11]),
        ];
        for _ in 0..2 {
            let h = compute_forward_depths([0], rules.clone(), &[(7, vec![4, 3, 8], true, true)]);
            let got = (0..13).map(|i| h.get(&i).copied()).collect::<Vec<_>>();
            assert_eq!(
                got,
                [
                    Some(0),
                    Some(1),
                    Some(2),
                    Some(1),
                    Some(3),
                    Some(3),
                    None,
                    Some(2),
                    Some(3),
                    Some(4),
                    None,
                    None,
                    None
                ]
            );
            rules.reverse();
        }
        let n = 4096;
        let backwards = (1..=n).rev().map(|i| (vec![i - 1], vec![i]));
        let h = compute_forward_depths([0], backwards, &[]);
        assert_eq!(h.get(&n), Some(&n));
    }
}
