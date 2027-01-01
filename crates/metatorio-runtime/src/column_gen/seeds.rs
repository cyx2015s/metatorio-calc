//! Decide which empty loadouts can wait for pricing. This is a search
//! heuristic, never a rule for physically deleting an operation. Both
//! scopes use the same balance keys. Only a cargo pool adds transfer edges.
use super::{LocationPricing, RouteIndex};
use crate::solve::ExpandedVarId;
#[cfg(test)]
use metatorio_core::DualVar;
use metatorio_core::resource::FlowView;
use metatorio_core::{LocalActivity, Location, Resource};
use metatorio_data::store::PrototypeGroup;
use metatorio_factorio_project::id::MechanicId;
use metatorio_production::BalanceModel;
use metatorio_production::IndexKey;
use metatorio_solver::{AIndexMap, AIndexSet};

// The layering collapses quality and temperature, never site or namespace.
// No owned prototype name is copied per nonzero or per route.
type Node<'a> = (
    Option<&'a Location>,
    (PrototypeGroup, &'a str),
    &'a metatorio_core::dimensions::Dimensions,
);

fn node(key: &Resource) -> Option<Node<'_>> {
    Some((
        key.location(),
        key.flow().access_prototype()?,
        key.dimensions(),
    ))
}

// A self-propagating field has no purchase column for its initial seed.
// Mark its material outputs as roots in the heuristic only.
fn is_crop(row: &LocalActivity) -> bool {
    row.kind() == metatorio_factorio_project::MechanicKind::Plant
}

fn classifier<'a, V: IndexKey>(
    problem: &'a BalanceModel<Resource, V>,
    crops: impl Fn(&V) -> bool,
    cargo: Option<&'a RouteIndex>,
) -> Option<impl Fn(&V) -> bool + 'a> {
    let targets: AIndexSet<_> = problem
        .target
        .iter()
        .flat_map(|t| t.coefficients.iter())
        .filter(|&(key, &c)| c != 0. && !problem.unconstrained.contains(key))
        .map(|(key, _)| key.clone())
        .collect();
    let mut roots: AIndexSet<_> = problem.sources.keys().filter_map(node).collect();
    let mut edges = AIndexSet::default();
    for (i, spec) in problem.activities.iter().enumerate() {
        let var = spec.key;
        if i.is_multiple_of(1024) {
            metatorio_tasks::check_cancelled().ok()?;
        }
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let crop = crops(var);
        for (flow, coefficient) in spec.terms() {
            if coefficient == 0. {
                continue;
            }
            let Some(key) = node(flow) else { continue };
            if crop && coefficient > 0. {
                roots.insert(key);
            }
            if problem.unconstrained.contains(flow) {
                continue;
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
    let routes = cargo.filter(|c| !c.is_empty());
    let depths = compute_forward_depths(roots, edges, |key| shipments(routes, key))?;
    Some(move |id: &V| {
        let Some(column) = problem.activities.get(id) else {
            return false;
        };
        is_back_edge_seed_flow(
            column.terms(),
            &problem.unconstrained,
            &targets,
            problem.strict_sink,
            |flow| match node(flow) {
                Some(key) => (true, depths.get(&key).copied()),
                None => (false, None),
            },
        )
    })
}

/// This heuristic ignores quality and load, as for local recipes. A parcel
/// can take one step only from an endpoint it has actually reached.
fn shipments<'a>(
    routes: Option<&'a RouteIndex>,
    (site, material, dimensions): Node<'a>,
) -> impl Iterator<Item = Node<'a>> {
    use metatorio_core::expand::Terminal;
    let departure = routes.and_then(|routes| {
        let (PrototypeGroup::Item, name) = material else {
            return None;
        };
        let at = Terminal {
            location: site?,
            dimensions,
        };
        Some((routes, at, routes.items.get(name)?))
    });
    departure.into_iter().flat_map(move |(routes, at, goods)| {
        routes.incident(at).filter_map(move |id| {
            let m = routes.movement(id);
            (m.input == at
                && (m.lift.is_none() || goods.debit != crate::solve::rockets::Debit::Blocked))
                .then_some((Some(m.output.location), material, m.output.dimensions))
        })
    })
}

// A seed owns the activity column, never a conversion or another seed's
// witness. Deferring it must leave every other numeric identity unchanged.
fn defer<G>(
    problem: &mut BalanceModel<Resource, ExpandedVarId>,
    links: impl IntoIterator<Item = (MechanicId, G)>,
    crop: impl Fn(MechanicId) -> bool,
    cargo: Option<&RouteIndex>,
    mut defer_group: impl FnMut(G),
) {
    let mut links = links.into_iter().peekable();
    if !problem.strict_source || links.peek().is_none() {
        return;
    }
    // Cancellation before classification leaves all seeds in the master.
    // The caller reports it at the next solve checkpoint.
    let Some(back_edge) = classifier(problem, |id| id.mechanic().is_some_and(&crop), cargo) else {
        return;
    };
    let mut deferred = AIndexSet::default();
    for (id, group) in links {
        let var = ExpandedVarId::Mechanic(id);
        if back_edge(&var) {
            defer_group(group);
            deferred.insert(var);
        }
    }
    drop(back_edge);
    if !deferred.is_empty() {
        problem.activities.retain(|id| !deferred.contains(id));
    }
    trace(
        if cargo.is_some() { "UNIV" } else { "SINGLE" },
        deferred.len(),
        problem.activities.len(),
    );
}

pub(super) fn universe(
    problem: &mut BalanceModel<Resource, ExpandedVarId>,
    locations: &mut [LocationPricing],
    rows: &[metatorio_factorio_project::document::ProductionEntry],
    links: Vec<(MechanicId, (usize, usize))>,
    cargo: &RouteIndex,
) {
    defer(
        problem,
        links,
        |id| {
            matches!(
                crate::solve::support::located_candidate(rows, id),
                Ok(row) if is_crop(&row.activity)
            )
        },
        Some(cargo),
        |(site, i)| locations[site].groups[i].defer_seed(),
    );
    for local in locations {
        local.groups.retain(|g| g.has_pending());
    }
}

fn trace(scope: &str, deferred: usize, remaining: usize) {
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        eprintln!("[{scope}-BACKEDGE] deferred={deferred}, remaining_flows={remaining}");
    }
}

/// FIFO visits inputs in nondecreasing depth. The first exporter to reach
/// a platform sets its depth. A recipe fires only on arrival of its last input.
fn compute_forward_depths<K: Eq + std::hash::Hash + Copy, Next: IntoIterator<Item = K>>(
    roots: impl IntoIterator<Item = K>,
    raw_edges: impl IntoIterator<Item = (Vec<K>, Vec<K>)>,
    shipments: impl Fn(K) -> Next,
) -> Option<AIndexMap<K, usize>> {
    let mut nodes = AIndexMap::<K, usize>::default();
    for key in roots {
        nodes.insert(key, 0);
    }
    let mut queue: Vec<_> = (0..nodes.len()).collect();
    let intern = |nodes: &mut AIndexMap<K, usize>, key| {
        let entry = nodes.entry(key);
        let id = entry.index();
        entry.or_insert(usize::MAX);
        id
    };
    let discover = |nodes: &mut AIndexMap<K, usize>, queue: &mut Vec<usize>, id: usize, depth| {
        if nodes[id] == usize::MAX {
            nodes[id] = depth;
            queue.push(id);
        }
    };

    // Keep local rules indexed. A port reached only by transport needs
    // neither an input list nor preallocated rules for its neighbours.
    let mut readers = Vec::<Vec<usize>>::new();
    let mut rules = Vec::new();
    for (i, (inputs, outputs)) in raw_edges.into_iter().enumerate() {
        if i.is_multiple_of(1024) {
            metatorio_tasks::check_cancelled().ok()?;
        }
        if inputs.is_empty() {
            for key in outputs {
                let id = intern(&mut nodes, key);
                discover(&mut nodes, &mut queue, id, 1);
            }
            continue;
        }
        let pending = inputs.len();
        for key in inputs {
            let id = intern(&mut nodes, key);
            if id >= readers.len() {
                readers.resize_with(id + 1, Vec::new);
            }
            readers[id].push(rules.len());
        }
        let outputs = outputs
            .into_iter()
            .map(|k| intern(&mut nodes, k))
            .collect::<Vec<_>>();
        rules.push((pending, outputs));
    }

    let mut head = 0usize;
    while let Some(&id) = queue.get(head) {
        if head.is_multiple_of(1024) {
            metatorio_tasks::check_cancelled().ok()?;
        }
        head += 1;
        let (&key, &depth) = nodes.get_index(id).unwrap();
        for &index in readers.get(id).into_iter().flatten() {
            let (pending, outputs) = &mut rules[index];
            *pending -= 1;
            if *pending == 0 {
                for &out in outputs.iter() {
                    discover(&mut nodes, &mut queue, out, depth + 1);
                }
            }
        }
        for next in shipments(key) {
            let to = intern(&mut nodes, next);
            discover(&mut nodes, &mut queue, to, depth + 1);
        }
    }
    nodes.retain(|_, d| *d < usize::MAX);
    Some(nodes)
}

/// 纯图论回边与纯耗散空槽判据（零配方名/类别名依赖，适用于任意 Mod）：
/// 1. 在 `!strict_sink` 且不消耗目标流的前提下，净流没有任何受约束正产出（如自回收 `X -> 0.25 X`
///    净流为 `-0.75 X`，或任意销毁/粉碎配方）的空槽列，在初始种子中严格无益，延迟至定价组；
/// 2. 所有受约束正产出均为物质流，输入与产出均具有限前向深度，且所有产出深度严格浅于最大输入深度
///   （`max_out < max_in`），说明该配方是反馈回边（拆解/回收/反装桶/废料回用等），延迟至定价组。
fn is_back_edge_seed_flow<'a, I: 'a, F>(
    coefficients: impl IntoIterator<Item = (&'a I, f64)>,
    unconstrained: &metatorio_solver::AIndexSet<I>,
    target_items: &metatorio_solver::AIndexSet<I>,
    strict_sink: bool,
    mut mat_depth: F,
) -> bool
where
    I: metatorio_production::IndexKey,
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

    for (item, coef) in coefficients {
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
        DualVar::item(IdWithQuality::new(name, "normal"))
    }

    fn fluid_var(name: &str) -> DualVar {
        DualVar::fluid(name.to_string(), [15.into(); 2])
    }

    fn flow_from<I: metatorio_production::IndexKey>(
        pairs: Vec<(I, f64)>,
    ) -> metatorio_solver::Sparse<I> {
        pairs.into_iter().collect()
    }

    #[test]
    fn forward_depth_keeps_source_extraction_and_defers_strict_back_edge() {
        let mk_scrap = (PrototypeGroup::Item, "raw-scrap");
        let mk_ore = (PrototypeGroup::Item, "rare-ore");
        let mk_gear = (PrototypeGroup::Item, "gear");
        let mk_plate = (PrototypeGroup::Item, "rare-plate");

        let depths = compute_forward_depths(
            vec![mk_scrap],
            vec![
                (vec![mk_scrap], vec![mk_ore, mk_gear]),
                (vec![mk_ore], vec![mk_plate]),
                (vec![mk_plate], vec![mk_ore]),
            ],
            |_| [],
        )
        .unwrap();

        assert_eq!(depths.get(&mk_scrap), Some(&0));
        assert_eq!(depths.get(&mk_ore), Some(&1));
        assert_eq!(depths.get(&mk_gear), Some(&1));
        assert_eq!(depths.get(&mk_plate), Some(&2));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("rare-plate")].into_iter().collect();
        let lookup = |v: &DualVar| match v.access_prototype() {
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
            extract.iter().map(|(k, &v)| (k, v)),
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
            recycle.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn dissipative_self_loop_respects_strict_sink_and_target() {
        let mk_x = (PrototypeGroup::Item, "widget");
        let depths = compute_forward_depths([mk_x], [], |_| []).unwrap();
        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let empty_target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let x_target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("widget")].into_iter().collect();
        let lookup = |v: &DualVar| match v.access_prototype() {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 自回收（1 widget -> 0.25 widget）展开后净流为 -0.75 widget，无任何正产出。
        let self_recycle = flow_from(vec![
            (item_var("widget"), -0.75),
            (DualVar::electricity(), -100.0),
        ]);
        assert!(is_back_edge_seed_flow(
            self_recycle.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &empty_target,
            false,
            lookup
        ));
        // strict_sink 模式下可能需要销毁副产物，不可延迟。
        assert!(!is_back_edge_seed_flow(
            self_recycle.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &empty_target,
            true,
            lookup
        ));
        // 消耗目标流时保守保留。
        assert!(!is_back_edge_seed_flow(
            self_recycle.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &x_target,
            false,
            lookup
        ));
    }

    #[test]
    fn catalytic_cycle_and_non_material_outputs_are_not_deferred() {
        let mk_a = (PrototypeGroup::Item, "cat-a");
        let mk_b = (PrototypeGroup::Item, "cat-b");
        let mk_raw = (PrototypeGroup::Item, "raw");
        let mk_fuel = (PrototypeGroup::Item, "processed-fuel");

        let depths = compute_forward_depths(
            vec![mk_raw],
            vec![
                (vec![mk_a], vec![mk_b]),
                (vec![mk_b], vec![mk_a]),
                (vec![mk_raw], vec![mk_fuel]),
            ],
            |_| [],
        )
        .unwrap();

        assert!(!depths.contains_key(&mk_a));
        assert!(!depths.contains_key(&mk_b));
        assert_eq!(depths.get(&mk_fuel), Some(&1));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let lookup = |v: &DualVar| match v.access_prototype() {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 不可达自催化循环（深度为 ∞）保守保留。
        let catalytic = flow_from(vec![(item_var("cat-a"), -1.0), (item_var("cat-b"), 1.0)]);
        assert!(!is_back_edge_seed_flow(
            catalytic.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // 含非物质正产出（如发电/火箭运力）即便附带浅层物质副产物也不视作回边。
        let power_gen = flow_from(vec![
            (item_var("processed-fuel"), -1.0),
            (item_var("raw"), 0.1),
            (DualVar::electricity(), 1000.0),
        ]);
        assert!(!is_back_edge_seed_flow(
            power_gen.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn universe_one_hop_item_transfer_distinguishes_local_vs_remote_unbarreling() {
        use metatorio_core::OrbitalLink;
        use metatorio_data::store::PrototypeStore;

        let aquilo = Location::planet("aquilo");
        let nauvis = Location::planet("nauvis");
        let pier = Location::space().named("pier");
        let relay = Location::orbit("nauvis").named("relay");
        let factory = nauvis.clone().named("factory");
        let isolated = nauvis.clone().named("isolated");
        let private = Location::orbit("nauvis").named("private");
        let store = PrototypeStore::load(&serde_json::json!({"item":{
            "steel-plate":{"weight":1000, "stack_size":100},
            "cold-fluid-barrel":{"weight":1000, "stack_size":10},
            "cold-fluid":{"weight":1000, "stack_size":100}
        }}))
        .unwrap();
        let routes = RouteIndex::new(
            &store,
            [
                (&aquilo, &pier),
                (&nauvis, &pier),
                (&nauvis, &relay),
                (&factory, &relay),
                (&isolated, &private),
            ]
            .map(|(ground, platform)| OrbitalLink {
                ground: ground.clone(),
                platform: platform.clone(),
            })
            .into(),
            &["normal".into()],
            Default::default(),
            &crate::solve::rockets::Lifts::compile(
                &store,
                &metatorio_factorio_project::FactoryFrame::default(),
            ),
        );
        let mk_steel = (PrototypeGroup::Item, "steel-plate");
        let mk_barrel = (PrototypeGroup::Item, "cold-fluid-barrel");
        let mk_fluid = (PrototypeGroup::Fluid, "cold-fluid");
        let bare = &metatorio_core::dimensions::Dimensions::default();
        let a = Some(&aquilo);
        let n = Some(&nauvis);
        let depths = compute_forward_depths(
            [
                (a, mk_steel, bare),
                (a, mk_fluid, bare),
                (n, mk_steel, bare),
            ],
            [
                (
                    vec![(a, mk_steel, bare), (a, mk_fluid, bare)],
                    vec![(a, mk_barrel, bare)],
                ),
                (
                    vec![(a, mk_barrel, bare)],
                    vec![(a, mk_steel, bare), (a, mk_fluid, bare)],
                ),
                (
                    vec![(n, mk_barrel, bare)],
                    vec![(n, mk_steel, bare), (n, mk_fluid, bare)],
                ),
            ],
            |node| shipments(Some(&routes), node),
        )
        .unwrap();
        assert_eq!(depths[&(a, mk_fluid, bare)], 0);
        assert_eq!(depths[&(a, mk_barrel, bare)], 1);
        assert_eq!(depths[&(Some(&pier), mk_barrel, bare)], 2);
        assert_eq!(depths[&(n, mk_barrel, bare)], 3);
        assert_eq!(depths[&(n, mk_fluid, bare)], 4);
        assert_eq!(depths[&(Some(&factory), mk_barrel, bare)], 5);
        assert!(!depths.contains_key(&(Some(&isolated), mk_barrel, bare)));
        assert!(!depths.contains_key(&(Some(&pier), mk_fluid, bare)));

        let unconstrained = AIndexSet::default();
        let target = AIndexSet::default();
        let lookup = |located: &Resource| match node(located) {
            Some(key) => (true, depths.get(&key).copied()),
            None => (false, None),
        };

        // Aquilo 本地拆桶：depth 1 -> depth 0，纯回边，应延迟。
        let local_unbarrel = flow_from(vec![
            (
                Resource::new(aquilo.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (Resource::new(aquilo.clone(), item_var("steel-plate")), 1.0),
            (Resource::new(aquilo.clone(), fluid_var("cold-fluid")), 50.0),
        ]);
        assert!(is_back_edge_seed_flow(
            local_unbarrel.iter().map(|(k, &v)| (k, v)),
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // Nauvis receives the barrel at depth 3. Its fluid first appears at depth 4.
        let remote_unbarrel = flow_from(vec![
            (
                Resource::new(nauvis.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (Resource::new(nauvis.clone(), item_var("steel-plate")), 1.0),
            (Resource::new(nauvis.clone(), fluid_var("cold-fluid")), 50.0),
        ]);
        assert!(!is_back_edge_seed_flow(
            remote_unbarrel.iter().map(|(k, &v)| (k, v)),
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
            let h = compute_forward_depths([0], rules.clone(), |at| match at {
                3 | 4 | 8 => vec![7],
                7 => vec![4, 3, 8],
                _ => vec![],
            })
            .unwrap();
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
        let h = compute_forward_depths([0], backwards, |_| []).unwrap();
        assert_eq!(h.get(&n), Some(&n));
    }
}
