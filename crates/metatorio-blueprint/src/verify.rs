//! Independent physical & topological verifier for generated Factorio 2.1 blueprints.

mod receivers;
mod reclamation;
mod sandbox;

use std::collections::{HashMap, HashSet, VecDeque};

use metatorio_data::store::PrototypeStore;
use serde::{Deserialize, Serialize};

use crate::extract::FactoryPlan;
use crate::layout::{LayoutOptions, LayoutReport};
use crate::schema::{
    Blueprint, BlueprintEntity, Direction, WIRE_CONNECTOR_POLE_COPPER, decode_blueprint_string,
    encode_blueprint_string,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    /// All static checks passed and no known production obligation is unverified.
    /// Real delivery rates still require an in-game run.
    pub passed: bool,
    /// A layout can be usable after manual connections even when its complete
    /// production semantics cannot be certified from the emitted entities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified: Vec<String>,
    pub tile_collisions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub site_errors: Vec<String>,
    pub unpowered_entities: Vec<String>,
    pub power_grid_components: usize,
    pub invalid_wires: Vec<String>,
    pub invalid_inserters: Vec<String>,
    /// Advisory cycle estimates. Placement and reachability still have
    /// independent hard checks, and only the game measures real delivery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arm_rate_gaps: Vec<crate::ArmRateGap>,
    pub unpaired_undergrounds: Vec<String>,
    #[serde(default)]
    pub item_transport_errors: Vec<String>,
    #[serde(default)]
    pub fluid_transport_errors: Vec<String>,
    pub uncovered_beacons: Vec<String>,
    #[serde(default)]
    pub beacon_count_mismatches: Vec<String>,
    #[serde(default)]
    pub max_pipe_extent: i32,
    #[serde(default)]
    pub pipeline_extent_exceeded: Option<String>,
    pub roundtrip_ok: bool,
}

impl VerificationReport {
    pub(crate) fn include_plan(&mut self, plan: &FactoryPlan) {
        for note in &plan.unverified_production {
            if !self.unverified.contains(note) {
                self.unverified.push(note.clone());
            }
        }
        if !self.unverified.is_empty() {
            self.passed = false;
        }
    }

    /// Search may retain a correctly routed partial layout. A missing proof
    /// must never relax any collision, connectivity or throughput check.
    /// This reproduces the original static layout checks. Callers certifying
    /// the whole production plan must use `passed`, which includes outstanding
    /// obligations such as an unplaced heating network.
    pub fn routing_passed(&self) -> bool {
        self.site_errors.is_empty()
            && self.tile_collisions.is_empty()
            && self.unpowered_entities.is_empty()
            && self.power_grid_components <= 1
            && self.invalid_wires.is_empty()
            && self.invalid_inserters.is_empty()
            && self.unpaired_undergrounds.is_empty()
            && self.item_transport_errors.is_empty()
            && self.fluid_transport_errors.is_empty()
            && self.uncovered_beacons.is_empty()
            && self.beacon_count_mismatches.is_empty()
            && self.pipeline_extent_exceeded.is_none()
            && self.roundtrip_ok
    }
}

pub(crate) fn entity_size(e: &BlueprintEntity) -> (i32, i32) {
    let name = e.name.as_str();
    if name == "recycler" {
        let dir = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        return match dir {
            Direction::North | Direction::South => (2, 4),
            Direction::East | Direction::West => (4, 2),
        };
    }
    if name.ends_with("splitter") {
        let dir = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        return match dir {
            Direction::North | Direction::South => (2, 1),
            Direction::East | Direction::West => (1, 2),
        };
    }
    if matches!(
        name,
        "pump" | "arithmetic-combinator" | "decider-combinator"
    ) || name.ends_with("loader")
    {
        let dir = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        return match dir {
            Direction::North | Direction::South => (1, 2),
            Direction::East | Direction::West => (2, 1),
        };
    }
    match name {
        "oil-refinery" | "foundry" | "cryogenic-plant" => (5, 5),
        "electromagnetic-plant" | "big-mining-drill" => (4, 4),
        "assembling-machine-1"
        | "assembling-machine-2"
        | "assembling-machine-3"
        | "electric-furnace"
        | "chemical-plant"
        | "centrifuge"
        | "biochamber"
        | "beacon" => (3, 3),
        "stone-furnace"
        | "steel-furnace"
        | "substation"
        | "big-electric-pole"
        | "electric-energy-interface" => (2, 2),
        _ => (1, 1),
    }
}

pub(crate) fn top_left(e: &BlueprintEntity, (w, h): (i32, i32)) -> (i32, i32, i32, i32) {
    let tx = (e.position.x - w as f64 / 2.0).round() as i32;
    let ty = (e.position.y - h as f64 / 2.0).round() as i32;
    (tx, ty, w, h)
}

pub(crate) fn is_electric_consumer(name: &str) -> bool {
    name.starts_with("assembling-machine")
        || name == "electric-furnace"
        || name == "cryogenic-plant"
        || name == "chemical-plant"
        || name == "oil-refinery"
        || name == "foundry"
        || name == "electromagnetic-plant"
        || name == "centrifuge"
        || name == "recycler"
        || name == "beacon"
        || name == "pump"
        || name == "arithmetic-combinator"
        || name == "decider-combinator"
        || name == "electric-energy-interface"
        || name.ends_with("inserter")
}

fn is_belt_like(name: &str) -> bool {
    name.ends_with("transport-belt")
        || name.ends_with("underground-belt")
        || name.ends_with("splitter")
}

fn is_machine(name: &str) -> bool {
    name.starts_with("assembling-machine")
        || name == "electric-furnace"
        || name == "cryogenic-plant"
        || name == "chemical-plant"
        || name == "oil-refinery"
        || name == "foundry"
        || name == "electromagnetic-plant"
        || name == "centrifuge"
        || name == "recycler"
        || matches!(name, "biochamber" | "stone-furnace" | "steel-furnace")
}

/// Check geometry and connectivity without any game context. A passing
/// report says nothing about recipe availability or production rates. Use
/// [verify_generated] to check recipe obligations and circuit settings.
pub fn verify_blueprint(bp: &Blueprint, options: &LayoutOptions) -> VerificationReport {
    verify_layout(bp, options, None, None, None)
}

/// Check imported entities against their game context, including explicit
/// recipe replacements. A bare blueprint lacks the plan needed to confirm a
/// force's rule projection and automatic furnace recipes.
pub fn verify_blueprint_with_prototypes(
    bp: &Blueprint,
    options: &LayoutOptions,
    prototypes: &crate::FluidPortRegistry,
) -> VerificationReport {
    verify_layout(bp, options, None, Some(prototypes), None)
}

/// Validate a production or sandbox blueprint against its originating
/// plan. This is also useful after a codec round trip or an edit that
/// preserves entity IDs. A plain import has no expected meters or rates.
pub fn verify_generated(
    bp: &Blueprint,
    options: &LayoutOptions,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    store: &PrototypeStore,
    prototypes: &crate::FluidPortRegistry,
) -> VerificationReport {
    verify_layout(
        bp,
        options,
        Some((plan, layout)),
        Some(prototypes),
        Some(store),
    )
}

/// A bin may collect a spoiled input, never a normal product or a
/// catalyst. The same condition protects private returns and the
/// physical inserter-contact check.
pub(crate) fn residue_only(
    arm: &BlueprintEntity,
    machine: Option<&BlueprintEntity>,
    to: &BlueprintEntity,
    plan: &FactoryPlan,
    ports: &crate::FluidPortRegistry,
) -> bool {
    let [filter] = arm.filters.as_slice() else {
        return false;
    };
    to.name == "steel-chest"
        && arm.use_filters == Some(true)
        && ports.can_filter(&arm.name)
        && plan.branches.iter().any(|b| {
            machine.is_none_or(|from| {
                b.machine == from.name && from.recipe.as_ref() == Some(&b.recipe)
            }) && b
                .item_inputs
                .iter()
                .any(|(k, _)| ports.spoil_result(k) == Some(filter.name.as_str()))
                && b.item_outputs
                    .iter()
                    .all(|(k, _)| k.split('@').next() != Some(filter.name.as_str()))
        })
}

/// Loads shared by the verifier and the post-placement power pass. Arms
/// and user-selected roboports are recognized separately by the caller.
pub(crate) fn requires_electricity(
    name: &str,
    store: Option<&PrototypeStore>,
    prototypes: Option<&crate::FluidPortRegistry>,
) -> bool {
    store
        .and_then(|s| crate::catalog::is_electric_entity(s, name))
        .or_else(|| prototypes?.crafting_entity(name)?.electric)
        .or_else(|| {
            prototypes?
                .transfer
                .inventories
                .get(name)
                .map(|i| i.requires_power())
        })
        .unwrap_or_else(|| is_electric_consumer(name))
}

pub(crate) fn verify_layout(
    bp: &Blueprint,
    options: &LayoutOptions,
    generated: Option<(&FactoryPlan, &LayoutReport)>,
    prototypes: Option<&crate::FluidPortRegistry>,
    store: Option<&PrototypeStore>,
) -> VerificationReport {
    let registry = prototypes.map(|p| p.at_inserter_speed(options.inserter_multiplier()));
    let prototypes = registry.as_deref();
    let arm_reach = |name: &str| {
        prototypes.and_then(|p| p.inserter_reach(name)).or_else(|| {
            (prototypes.is_none()
                && (name.ends_with("inserter")
                    || name == options.inserter_name
                    || name == options.long_inserter_name))
                .then_some(if name == options.long_inserter_name {
                    2
                } else {
                    1
                })
        })
    };
    let mut sizes = HashMap::new();
    if store.is_none() {
        sizes.insert(options.pole_name.as_str(), (options.pole_size(), false));
    }
    let roboport = |name: &str| {
        prototypes
            .and_then(|p| p.roboports.iter().find(|r| r.name == name))
            .or_else(|| options.roboport.as_ref().filter(|r| r.name == name))
    };
    if let Some(p) = prototypes {
        for r in &p.roboports {
            sizes.insert(r.name.as_str(), (r.footprint, false));
        }
    } else if let Some(r) = &options.roboport {
        sizes.insert(r.name.as_str(), (r.footprint, false));
    }
    let channels = prototypes
        .and_then(crate::FluidPortRegistry::channel_layout)
        .filter(|(rules, _)| {
            bp.entities
                .iter()
                .any(|e| rules.has_channel_beacon(&e.name))
        });
    let mut machines = HashSet::new();
    let mut radii = HashMap::new();
    if let Some((plan, _)) = generated {
        for branch in &plan.branches {
            sizes.insert(
                branch.machine.as_str(),
                (branch.footprint, branch.is_direct_drop),
            );
            machines.insert(branch.machine.as_str());
            // Channel towers take their footprint and quality-specific
            // reach from the actual prototype, never a planned row.
            if let Some(b) = &branch.beacon
                && !channels.is_some_and(|(rules, _)| rules.has_channel_beacon(&b.beacon))
            {
                let (size, radius) = b
                    .geometry
                    .map_or(((3, 3), 3), |g| (g.beacon_size, g.radius));
                sizes.insert(b.beacon.as_str(), (size, false));
                radii.insert((b.beacon.as_str(), b.quality.as_str()), radius);
            }
        }
    }
    let crafting = |name: &str| prototypes.and_then(|p| p.crafting_entity(name));
    let entity_top_left = |e: &BlueprintEntity| {
        let sz = sizes
            .get(e.name.as_str())
            .copied()
            .map(|(size, chute)| {
                crate::topology::oriented_size(size, chute, crate::topology::dir(e))
            })
            .or_else(|| {
                store
                    .and_then(|s| crate::catalog::entity_footprint_from_store(s, &e.name))
                    .or_else(|| crafting(&e.name)?.size)
                    .or_else(|| channels?.1.size(&e.name))
                    .or_else(|| {
                        prototypes?
                            .transfer
                            .inventories
                            .get(&e.name)
                            .map(|i| i.size)
                    })
                    .map(|(w, h)| {
                        let dir = e
                            .direction
                            .and_then(Direction::from_u8)
                            .unwrap_or(Direction::North);
                        match dir {
                            Direction::East | Direction::West => (h, w),
                            _ => (w, h),
                        }
                    })
            })
            .unwrap_or_else(|| entity_size(e));
        top_left(e, sz)
    };
    let is_electric =
        |name: &str| roboport(name).is_some() || requires_electricity(name, store, prototypes);
    // Storage may be a destination or an aging buffer. It can neither
    // receive beacon effects nor make a beacon useful.
    let is_machine = |name: &str| {
        name != "steel-chest"
            && (machines.contains(name) || crafting(name).is_some() || is_machine(name))
    };
    let mut tile_collisions = Vec::new();
    let mut tile_map: HashMap<(i32, i32), usize> = HashMap::new();
    let mut id_to_idx: HashMap<u32, usize> = HashMap::new();

    for (idx, e) in bp.entities.iter().enumerate() {
        if e.entity_number == 0 || id_to_idx.insert(e.entity_number, idx).is_some() {
            tile_collisions.push(format!(
                "invalid or duplicate entity id #{}",
                e.entity_number
            ));
        }
        let (tx, ty, w, h) = entity_top_left(e);
        for dx in 0..w {
            for dy in 0..h {
                let tile = (tx + dx, ty + dy);
                if let Some(&prev_idx) = tile_map.get(&tile) {
                    tile_collisions.push(format!(
                        "tile ({},{}) occupied by #{} ({}) and #{} ({})",
                        tile.0,
                        tile.1,
                        bp.entities[prev_idx].entity_number,
                        bp.entities[prev_idx].name,
                        e.entity_number,
                        e.name
                    ));
                } else {
                    tile_map.insert(tile, idx);
                }
            }
        }
    }

    // Power coverage check.
    let poles: Vec<(usize, i32, i32)> = bp
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.name == options.pole_name)
        .map(|(i, e)| {
            let (tx, ty, _, _) = entity_top_left(e);
            (i, tx, ty)
        })
        .collect();

    let mut unpowered_entities = Vec::new();
    let coverage = crate::layout::power::Coverage::new(&poles, options);
    for e in &bp.entities {
        if !is_electric(&e.name) && arm_reach(&e.name).is_none() {
            continue;
        }
        if coverage.suppliers(entity_top_left(e)).next().is_none() {
            unpowered_entities.push(format!(
                "#{} ({}) at ({:.1}, {:.1})",
                e.entity_number, e.name, e.position.x, e.position.y
            ));
        }
    }

    // Power wire length & connectivity check.
    let mut invalid_wires = Vec::new();
    if let Some(store) = store
        && let Err(err) = options.check_qualities(store)
    {
        invalid_wires.push(err);
    }
    if generated.is_some() || options.pole_quality.is_some() {
        let grade = options
            .pole_quality
            .as_ref()
            .map_or("normal", |q| q.name.as_str());
        for e in bp.entities.iter().filter(|e| e.name == options.pole_name) {
            if e.quality.as_deref().unwrap_or("normal") != grade {
                invalid_wires.push(format!(
                    "pole #{} expected quality {grade}",
                    e.entity_number
                ));
            }
        }
    }
    if let Some((plan, layout)) = generated {
        if let Some(counter) = &layout.export_quota
            && !counter.verify(bp, &id_to_idx, plan, layout, options, arm_reach)
        {
            invalid_wires.push("共享出口计数电路设置或连线异常".into());
        }
        if crate::layout::mixed::verify(
            bp, plan, layout, options, prototypes, &id_to_idx, &tile_map,
        )
        .is_none()
        {
            invalid_wires.push("混带库存、流量、过滤或计数电路异常".into());
        }
        let paths = crate::layout::quota::ForkPaths::new(&bp.entities, arm_reach);
        let mut supplies = None;
        for q in &layout.bank_quotas {
            let supply = if !q.counter.supplies.is_empty()
                && let Some(ports) = prototypes
            {
                let requests = supplies.get_or_insert_with(|| {
                    crate::layout::quota::intakes::requests(plan, layout, ports, options)
                });
                requests.get(&q.branch).copied()
            } else {
                None
            };
            if !q.verify(
                bp, &id_to_idx, plan, layout, options, &paths, &tile_map, supply,
            ) {
                invalid_wires.push(format!("第 {} 组机器的过带计数电路异常", q.branch + 1));
            }
        }
        for clock in layout.paced_output.iter().chain(&layout.branch_clocks) {
            if !clock.verify(bp, &id_to_idx, plan, layout, options) {
                invalid_wires.push(format!("{} 出口定速电路设置或连线异常", clock.item));
            }
        }
        if let Some(ports) = prototypes {
            if !crate::layout::duty::verify(bp, layout, plan, ports, options, &id_to_idx) {
                invalid_wires.push("供料分配的机器负荷、时钟设置或连线异常".into());
            }
            crate::layout::fluid_control::verify(
                bp,
                layout,
                plan,
                ports,
                options,
                &id_to_idx,
                &mut invalid_wires,
            );
        }
        crate::layout::freshness::verify(
            bp,
            layout,
            &id_to_idx,
            &options.effective_belt_spec().belt_name,
            prototypes,
            &mut invalid_wires,
        );
    }
    let mut adj: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(idx, _, _) in &poles {
        adj.entry(bp.entities[idx].entity_number).or_default();
    }
    for w in &bp.wires {
        if w[1] != WIRE_CONNECTOR_POLE_COPPER || w[3] != WIRE_CONNECTOR_POLE_COPPER {
            continue;
        }
        let (Some(&i1), Some(&i2)) = (id_to_idx.get(&w[0]), id_to_idx.get(&w[2])) else {
            invalid_wires.push(format!("wire references unknown entity: {w:?}"));
            continue;
        };
        let p1 = bp.entities[i1].position;
        let p2 = bp.entities[i2].position;
        let dist = ((p1.x - p2.x).powi(2) + (p1.y - p2.y).powi(2)).sqrt();
        if dist > options.wire_reach() + 1e-6 {
            invalid_wires.push(format!(
                "wire #{} <-> #{} length {dist:.2} > reach {:.1}",
                w[0],
                w[2],
                options.wire_reach()
            ));
        }
        adj.entry(w[0]).or_default().push(w[2]);
        adj.entry(w[2]).or_default().push(w[0]);
    }

    let mut seen: HashSet<u32> = HashSet::new();
    let mut power_grid_components = 0usize;
    for &pole_id in adj.keys() {
        if seen.contains(&pole_id) {
            continue;
        }
        power_grid_components += 1;
        let mut q = VecDeque::from([pole_id]);
        seen.insert(pole_id);
        while let Some(u) = q.pop_front() {
            if let Some(nbrs) = adj.get(&u) {
                for &v in nbrs {
                    if seen.insert(v) {
                        q.push_back(v);
                    }
                }
            }
        }
    }

    let spec = options.effective_belt_spec();
    let is_belt_like = |name: &str| {
        name == spec.belt_name
            || name == spec.underground_name
            || name == spec.splitter_name
            || is_belt_like(name)
    };
    // Inserter pickup/drop reach check.
    let mut invalid_inserters = Vec::new();
    if generated.is_some() || options.inserter_quality.is_some() {
        let grade = options
            .inserter_quality
            .as_ref()
            .map_or("normal", |q| q.name.as_str());
        for e in bp.entities.iter().filter(|e| arm_reach(&e.name).is_some()) {
            if e.quality.as_deref().unwrap_or("normal") != grade {
                invalid_inserters.push(format!(
                    "inserter #{} expected quality {grade}",
                    e.entity_number
                ));
            }
        }
    }
    let products: HashSet<_> = generated
        .into_iter()
        .flat_map(|(_, l)| l.output_chests.iter().map(|d| d.entity))
        .collect();
    let mut cleanup_bins = HashSet::new();
    let closed = match generated {
        Some((plan, layout)) if !layout.recovery_loops.is_empty() => prototypes
            .and_then(|p| reclamation::check(bp, plan, layout, p, &id_to_idx, &tile_map))
            .unwrap_or_else(|| {
                invalid_inserters.push("回收环路的机器、接驳或库存控制无效".into());
                Default::default()
            }),
        _ => reclamation::Checked::default(),
    };
    for e in &bp.entities {
        let Some(reach) = arm_reach(&e.name) else {
            continue;
        };
        let dir = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        let (dx, dy) = dir.delta();

        let (tx, ty, _, _) = entity_top_left(e);
        let pickup = (tx + dx * reach, ty + dy * reach);
        let drop = (tx - dx * reach, ty - dy * reach);
        let p_ent = tile_map.get(&pickup).map(|&i| bp.entities[i].name.as_str());
        let d_ent = tile_map.get(&drop).map(|&i| bp.entities[i].name.as_str());
        let is_endpoint = |n: &str| {
            is_machine(n)
                || matches!(n, "steel-chest" | "infinity-chest")
                || (generated.is_none()
                    && prototypes.is_some_and(|r| r.transfer.inventories.contains_key(n)))
        };
        let from_inventory = generated.is_some_and(|(plan, _)| {
            tile_map.get(&pickup).is_some_and(|&i| {
                plan.transfer_inventories
                    .contains_key(&bp.entities[i].entity_number)
            })
        });
        let valid = match (p_ent, d_ent) {
            (Some(p), Some(_)) if closed.transfers.contains_key(&e.entity_number) => {
                let (from, to) = closed.transfers[&e.entity_number];
                from.map_or_else(
                    || is_belt_like(p),
                    |id| bp.entities[tile_map[&pickup]].entity_number == id,
                ) && bp.entities[tile_map[&drop]].entity_number == to
            }
            (Some(p), Some(d))
                if products.contains(&bp.entities[tile_map[&drop]].entity_number) =>
            {
                prototypes.and_then(crate::FluidPortRegistry::output_container) == Some(d)
                    && (is_belt_like(p) || is_machine(p))
            }
            (Some(p), Some("steel-chest")) if generated.is_some() => {
                let i = tile_map[&drop];
                cleanup_bins.insert(i);
                let machine = is_machine(p).then(|| &bp.entities[tile_map[&pickup]]);
                (machine.is_some() || is_belt_like(p))
                    && generated.zip(prototypes).is_some_and(|((plan, _), meta)| {
                        residue_only(e, machine, &bp.entities[i], plan, meta)
                    })
            }
            (Some(p), Some(d)) => {
                (is_belt_like(p) && is_endpoint(d)) || ((is_endpoint(p) || from_inventory) && is_belt_like(d))
                    // A belt relay is also a capacity-constrained vertex in
                    // the dense flow audit, just like a transfer arm.
                    || (p == spec.belt_name && d == spec.belt_name
                        && tile_map.get(&pickup) != tile_map.get(&drop))
                    // A direct handoff joins distinct machines. The plan-aware
                    // check also verifies recipe compatibility and flow.
                    || (is_machine(p) && is_machine(d)
                        && tile_map.get(&pickup) != tile_map.get(&drop))
            }
            _ => false,
        };
        if !valid {
            invalid_inserters.push(format!(
                "#{} ({}) at ({tx},{ty}) dir={dir:?}: pickup={p_ent:?}, drop={d_ent:?}",
                e.entity_number, e.name
            ));
        }
    }

    if let Some((_, layout)) = generated
        && cleanup_bins.len() != layout.cleanup_chests
    {
        invalid_inserters.push(format!(
            "cleanup bins with filtered inputs: {} / {}",
            cleanup_bins.len(),
            layout.cleanup_chests
        ));
    }
    // Underground belt pairing check.
    let mut unpaired_undergrounds = Vec::new();
    let is_underground =
        |name: &str| name == spec.underground_name || name.ends_with("underground-belt");
    let mut paired_outputs = HashSet::new();
    let mut terminals = generated
        .map(|(_, layout)| layout.underground_terminals.clone())
        .unwrap_or_default();
    // A terminal is a short physical item path: a surface belt feeds
    // straight into a closed input and an inserter takes the item away.
    // Never excuse an arbitrary broken tunnel, even with a declared ID.
    let isolated_pickup = |e: &BlueprintEntity, tile| {
        let d = crate::topology::dir(e);
        let at = |n| {
            tile_map
                .get(&crate::topology::step(tile, d, n))
                .map(|&i| &bp.entities[i])
        };
        let span = spec.max_underground_span();
        at(-1).is_some_and(|prev| prev.name == spec.belt_name && crate::topology::dir(prev) == d)
            && at(1).is_some_and(|front| {
                crate::belt_routing::BeltPort::from_entity(front, &spec).is_some()
            })
            && (1..=span).all(|n| {
                [n, -n].into_iter().all(|k| {
                    at(k).is_none_or(|other| {
                        other.name != e.name
                            || !crate::topology::same_axis(crate::topology::dir(other), d)
                    })
                })
            })
            && bp.entities.iter().any(|a| {
                arm_reach(&a.name).is_some_and(|reach| {
                    let (x, y, _, _) = entity_top_left(a);
                    crate::topology::step((x, y), crate::topology::dir(a), reach) == tile
                })
            })
    };
    for e in &bp.entities {
        if !is_underground(&e.name) || e.io_type.as_deref() != Some("input") {
            continue;
        }
        let dir = crate::topology::dir(e);
        let (tx, ty, _, _) = entity_top_left(e);
        let partner = crate::topology::underground_partner(
            e,
            (tx, ty),
            spec.max_underground_span(),
            |tile| tile_map.get(&tile).map(|&idx| &bp.entities[idx]),
        );
        if let Some(output) = partner {
            paired_outputs.insert(output.entity_number);
        } else if (generated.is_none() || terminals.contains(&e.entity_number))
            && isolated_pickup(e, (tx, ty))
        {
            if let Some(index) = terminals.iter().position(|&id| id == e.entity_number) {
                terminals.swap_remove(index);
            }
        } else {
            unpaired_undergrounds.push(format!(
                "#{} ({}) input at ({tx},{ty}) dir={dir:?} has no matching output",
                e.entity_number, e.name
            ));
        }
    }

    for id in terminals {
        unpaired_undergrounds.push(format!(
            "#{id} is not an isolated underground pickup terminal"
        ));
    }
    for e in &bp.entities {
        if is_underground(&e.name)
            && e.io_type.as_deref() == Some("output")
            && !paired_outputs.contains(&e.entity_number)
        {
            let (x, y, _, _) = entity_top_left(e);
            unpaired_undergrounds.push(format!(
                "#{} ({}) output at ({x},{y}) has no matching input",
                e.entity_number, e.name
            ));
        }
    }

    // Count real intersections in the emitted blueprint, including towers in neighbouring branches.
    let mut uncovered_beacons = Vec::new();
    let mut beacon_count_mismatches = Vec::new();
    let placed_machines: Vec<_> = bp
        .entities
        .iter()
        .filter(|e| is_machine(&e.name) || channels.is_some_and(|(_, g)| g.extra_receiver(&e.name)))
        .collect();
    let mut effects = vec![Vec::new(); placed_machines.len()];
    let mut receiver_boxes = None;
    for e in &bp.entities {
        let quality = e.quality.as_deref().unwrap_or("normal");
        let channel_radius = if let Some((_, geometry)) = channels {
            match geometry.radius(&e.name, quality) {
                Ok(radius) => radius,
                Err(message) => {
                    beacon_count_mismatches.push(format!("#{} {message}", e.entity_number));
                    continue;
                }
            }
        } else {
            None
        };
        let radius = channel_radius
            .or_else(|| radii.get(&(e.name.as_str(), quality)).copied())
            .or_else(|| (e.name == "beacon").then_some(3));
        let Some(r) = radius else { continue };
        let (bx, by, bw, bh) = entity_top_left(e);
        // Resolve dimensions and receiver flags once per machine, and
        // only when there is a tower to test against them.
        let boxes = receiver_boxes.get_or_insert_with(|| {
            placed_machines
                .iter()
                .map(|m| {
                    let accepts = channels.is_none_or(|(_, g)| g.accepts(&m.name));
                    (entity_top_left(m), accepts)
                })
                .collect::<Vec<_>>()
        });
        let mut reaches_machine = false;
        for (&((mx, my, mw, mh), accepts), hits) in boxes.iter().zip(&mut effects) {
            if channel_radius.is_some() && !accepts {
                continue;
            }
            if bx - r < mx + mw && bx + bw + r > mx && by - r < my + mh && by + bh + r > my {
                reaches_machine = true;
                hits.push(e);
            }
        }
        if !reaches_machine {
            uncovered_beacons.push(format!(
                "#{} {} at ({bx},{by}) reaches no machine",
                e.entity_number, e.name
            ));
        }
    }
    // Interference depends on the towers covering each receiver, even if
    // empty, omitted from the plan or supplied by neighbouring branches.
    if let Some((rules, geometry)) = channels {
        for (m, hits) in placed_machines.iter().zip(&effects) {
            if !geometry.accepts(&m.name) {
                continue;
            }
            if crafting(&m.name).and_then(|c| c.size).is_none() && geometry.size(&m.name).is_none()
            {
                beacon_count_mismatches.push(format!(
                    "#{} 无法核对设备 {} 的插件塔覆盖尺寸",
                    m.entity_number, m.name
                ));
            }
            if hits.len() > 1
                && let Err(reason) =
                    rules.check_beacon_channels(&m.name, hits.iter().map(|e| (e.name.as_str(), 1)))
            {
                beacon_count_mismatches.push(format!("#{} {reason}", m.entity_number));
            }
        }
    }
    if let Some((plan, layout)) = generated {
        let mut receivers =
            (!layout.beacon_adjustments.is_empty()).then(|| vec![vec![]; plan.branches.len()]);
        let scheduled: HashMap<_, _> = layout
            .beacon_adjustments
            .iter()
            .flat_map(|row| &row.receivers)
            .map(|load| ((load.branch, load.ordinal), load.coverage))
            .collect();
        for (m, hits) in placed_machines.into_iter().zip(effects) {
            let actual = hits.len();
            if closed.units.contains(&m.entity_number) {
                if prototypes
                    .and_then(crate::FluidPortRegistry::receiver_limit)
                    .is_some_and(|n| actual > n)
                {
                    beacon_count_mismatches
                        .push(format!("回流设备 #{} 超出信标限制", m.entity_number));
                }
                continue;
            }
            let Some(i) = layout.branch_layouts.iter().position(|b| {
                b.machine == m.name && b.contains_machine(m.position.x, m.position.y)
            }) else {
                beacon_count_mismatches.push(format!(
                    "machine #{} outside branch bounds",
                    m.entity_number
                ));
                continue;
            };
            if let Some(b) = plan.branches.get(i)
                && b.machine == m.name
            {
                if let Some(max) = prototypes.and_then(crate::FluidPortRegistry::receiver_limit)
                    && actual > max
                {
                    beacon_count_mismatches.push(format!(
                        "#{} {} receives {actual} beacons, scripted overload limit {max}",
                        m.entity_number, b.recipe
                    ));
                }
                let mut expected = b.beacon.as_ref().map_or(0, |bc| bc.count_per_machine);
                if let Some(ms) = &mut receivers {
                    if let Some(&hits) = scheduled.get(&(i, ms[i].len())) {
                        expected = hits;
                    }
                    ms[i].push(m);
                }
                if actual != expected {
                    beacon_count_mismatches.push(format!(
                        "#{} {} receives {actual} beacons, expected {expected}",
                        m.entity_number, b.recipe
                    ));
                }
                if let Some(bc) = &b.beacon {
                    // Counts alone miss a neighbour with a different quality,
                    // transmission profile or module loadout. Preserve the
                    // full per-receiver input to the nonlinear effect model.
                    let items = crate::schema::build_module_insert_plans(
                        &bc.modules_per_beacon,
                        crate::schema::INVENTORY_BEACON_MODULES,
                    );
                    let quality = if bc.quality.is_empty() {
                        "normal"
                    } else {
                        &bc.quality
                    };
                    for tower in hits {
                        if tower.name != bc.beacon
                            || tower.quality.as_deref().unwrap_or("normal") != quality
                            || tower.items != items
                        {
                            beacon_count_mismatches.push(format!(
                                "#{} {} receives a different loadout from beacon #{}",
                                m.entity_number, b.recipe, tower.entity_number
                            ));
                        }
                    }
                }
            }
        }
        if let (Some(ports), Some(actual)) = (prototypes, receivers) {
            receivers::check(plan, layout, &actual, ports, &mut beacon_count_mismatches);
        }
    }

    // Round-trip encode/decode verification.
    let roundtrip_ok = encode_blueprint_string(bp)
        .and_then(|s| decode_blueprint_string(&s))
        .map(|decoded| decoded == *bp)
        .unwrap_or(false);

    // Factorio 2.0/2.1 pipeline extent hard gate (pipes + connected machines, split at pumps).
    let crate::topology::TransportChecks {
        items: mut item_transport_errors,
        fluids: mut fluid_transport_errors,
        arm_rate_gaps,
        mut max_pipe_extent,
    } = prototypes
        .map(|ports| crate::topology::verify_transport(bp, generated, ports, options))
        .unwrap_or_default();
    if let (Some((plan, _)), Some(store), Some(ports)) = (generated, store, prototypes) {
        // The plan and emitted requests can agree but refer to a mod that
        // is no longer installed. Check each loadout once, not every copy.
        for branch in &plan.branches {
            let tower = branch.beacon.as_ref();
            let names = branch
                .machine_modules
                .iter()
                .chain(tower.into_iter().flat_map(|b| &b.modules_per_beacon));
            let check = || {
                crate::extract::check_quality(store, &branch.machine_quality)?;
                crate::extract::check_quality(store, &branch.recipe_quality)?;
                crate::extract::check_module_requests(
                    store,
                    tower.map(|b| (b.beacon.as_str(), b.quality.as_str())),
                    names.map(|(name, grade)| (name.as_str(), grade.as_str())),
                )
            };
            if let Err(message) = check() {
                item_transport_errors.push(message);
                break;
            }
        }
        for (&id, inventory) in &plan.transfer_inventories {
            let batch = options.belt_stack_size.max(1);
            if !bp
                .entities
                .iter()
                .find(|e| e.entity_number == id)
                .is_some_and(|e| {
                    ports
                        .transfer
                        .inventories
                        .get(&e.name)
                        .is_some_and(|spec| spec.has_room(store, &e.name, &inventory.items, batch))
                })
            {
                item_transport_errors.push(format!("insufficient transfer capacity #{id}"));
            }
        }
    }
    if options.include_sandbox_io
        && let (Some((plan, layout)), Some(store)) = (generated, store)
    {
        let (items, fluids) = sandbox::check(bp, &tile_map, plan, layout, store, options);
        item_transport_errors.extend(items);
        fluid_transport_errors.extend(fluids);
    }
    let limit = prototypes.map_or(0, |ports| ports.pipeline_extent());
    let pipeline_extent_exceeded = (limit > 0 && max_pipe_extent > limit).then(|| {
        format!(
            "max pipeline extent {max_pipe_extent} exceeds Factorio limit {limit} (insert pump)"
        )
    });
    let mut site_errors = crate::dense::site::verify(
        bp,
        options,
        generated.map(|(_, l)| l),
        prototypes,
        entity_top_left,
    );
    if let (Some((plan, _)), Some(store), Some(ports)) = (generated, store, prototypes) {
        match crate::planner::equipment::check(
            bp,
            plan,
            store,
            ports,
            options,
            &tile_map,
            entity_top_left,
        ) {
            Err(issue) => site_errors.push(issue),
            Ok(()) => {
                // Direct connections have no pipe entities. They were
                // checked above against the individual fluid-box limits.
                for c in &plan.circuits {
                    max_pipe_extent = max_pipe_extent.max(c.extent);
                }
            }
        }
    }
    let mut report = VerificationReport {
        passed: false,
        unverified: prototypes
            .map(|p| p.unverified_energy(bp, generated.map(|(plan, _)| plan), store))
            .unwrap_or_default(),
        site_errors,
        tile_collisions,
        unpowered_entities,
        power_grid_components,
        invalid_wires,
        invalid_inserters,
        arm_rate_gaps,
        unpaired_undergrounds,
        item_transport_errors,
        fluid_transport_errors,
        uncovered_beacons,
        beacon_count_mismatches,
        max_pipe_extent,
        pipeline_extent_exceeded,
        roundtrip_ok,
    };
    // Identical recipe and machine IDs need not imply the same throughput.
    // Check the plan even after an independent codec/JSON round trip.
    if let Some(ports) = prototypes {
        if let Err(message) = ports.check_profile_usage(store, bp, generated.map(|(plan, _)| plan))
        {
            report.item_transport_errors.push(message);
        }
        match (ports.check_profile(store), generated) {
            (Err(message), _) => report.item_transport_errors.push(message),
            (Ok(id), Some((plan, _))) if plan.profile_id != id => report
                .item_transport_errors
                .push("生产计划与当前原型的规则档不同，请重新求解并生成蓝图。".into()),
            (Ok(Some(_)), None) => report
                .unverified
                .push("缺少蓝图对应的生产计划，无法确认当前规则档下的生产速率。".into()),
            _ => {}
        }
    }
    if let Some((plan, _)) = generated
        && plan.installations.iter().any(|a| a.contract.is_some())
    {
        report.unverified.push(
            "设备契约只核对额定负荷与布置条件。需另行实现物料装卸、场外交接和运行控制，涉及热流时还须核对热网。".into()
        );
    }
    report.passed = report.routing_passed() && report.unverified.is_empty();
    if let Some((plan, _)) = generated {
        report.include_plan(plan);
    }
    report
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    fn sample() -> (Blueprint, LayoutOptions) {
        let opt = LayoutOptions::default();
        let spec = opt.effective_belt_spec();
        let mut bp = Blueprint::new("isolation", None, vec![]);
        for (x, y, name, dir) in [
            (0., 0., &spec.belt_name, Direction::East),
            (1., 0., &spec.underground_name, Direction::East),
            (2., 0., &spec.belt_name, Direction::South),
            (1., 1., &opt.inserter_name, Direction::North),
            (1., 2., &spec.belt_name, Direction::East),
        ] {
            let mut entity =
                BlueprintEntity::new(bp.entities.len() as u32 + 1, name, x + 0.5, y + 0.5);
            entity.direction = Some(dir.as_u8());
            if name == &spec.underground_name {
                entity.io_type = Some("input".into());
            }
            bp.entities.push(entity);
        }
        (bp, opt)
    }

    #[test]
    fn a_generated_pickup_terminal_requires_both_the_declaration_and_the_physical_contact() {
        let (bp, options) = sample();
        let plan = FactoryPlan::default();
        let check = |bp: &Blueprint, ids: &[u32]| {
            let report = LayoutReport {
                underground_terminals: ids.to_vec(),
                ..Default::default()
            };
            verify_layout(bp, &options, Some((&plan, &report)), None, None).unpaired_undergrounds
        };
        assert!(check(&bp, &[2]).is_empty());
        assert!(!check(&bp, &[]).is_empty());
        assert!(!check(&bp, &[2, 2]).is_empty());
        assert!(!check(&bp, &[2, 10]).is_empty());
        assert!(
            verify_blueprint(&bp, &options)
                .unpaired_undergrounds
                .is_empty()
        );
        for remove in [0, 1, 2, 3] {
            let mut damaged = bp.clone();
            damaged.entities.remove(remove);
            assert!(!check(&damaged, &[2]).is_empty(), "removed {remove}");
        }
        let mut tunnel = bp.clone();
        let mut output = tunnel.entities[1].clone();
        output.entity_number = 6;
        output.position.x += 3.;
        output.io_type = Some("output".into());
        tunnel.entities.push(output);
        assert!(check(&tunnel, &[]).is_empty());
        assert!(!check(&tunnel, &[2]).is_empty());
    }
}
