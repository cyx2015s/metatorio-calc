//! Share a finite intermediate between rounded-up downstream machines.
//! Each gate reports item pulses on green. One arithmetic combinator
//! scales all pulses, one constant subtracts a per-tick allowance, and a
//! decider feeds back only positive balances. Red carries those balances
//! back to the gates. A blocked output accumulates no future credit.
use super::{
    Blueprint, BlueprintEntity, Direction, FactoryPlan, FluidPortRegistry, GridBuilder,
    LayoutOptions, LayoutReport, parse_item_signal,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

mod hands;
pub(crate) mod intakes;
mod shared;

const TAP_MARGIN: f64 = 1.002;

const SCALE: i32 = 6_000_000;
const INPUT_RED: u32 = 1;
const INPUT_GREEN: u32 = 2;
const OUTPUT_RED: u32 = 3;
const OUTPUT_GREEN: u32 = 4;
const MULTIPLY: &str = "arithmetic-combinator";
const BALANCE: &str = "decider-combinator";
const RATES: &str = "constant-combinator";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportQuota {
    pub multiply: u32,
    pub balance: u32,
    pub rates: u32,
    pub gates: BTreeMap<String, u32>,
    /// For a mixed drop the gate is on the internal branch. The
    /// corresponding external output is always allowed to drain.
    pub diversions: BTreeSet<String>,
    /// Dedicated feed to a make-up arm or a stochastic input belt.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub supplies: BTreeSet<String>,
}

fn allowance(rate: f64) -> i32 {
    (rate * f64::from(SCALE) / 60. - 1e-7).ceil().max(1.) as i32
}
fn controls(rates: &BTreeMap<&str, f64>) -> [Value; 3] {
    let each = json!({"type":"virtual","name":"signal-each"});
    let filters:Vec<_>=rates.iter().enumerate().map(|(i,(&key,&r))|{
        let item=parse_item_signal(key);
        json!({"index":i+1,"type":"item","name":item.name,
            "quality":item.quality.as_deref().unwrap_or("normal"),"comparator":"=","count":-allowance(r)})
    }).collect();
    [
        json!({"arithmetic_conditions":{
            "first_signal":each,"operation":"*","second_constant":SCALE,"output_signal":each
        }}),
        json!({"decider_conditions":{
            "conditions":[{"first_signal":each,"comparator":">","constant":0}],
            "outputs":[{"signal":each,"copy_count_from_input":true}]
        }}),
        json!({"sections":{"sections":[{"index":1,"filters":filters}]}}),
    ]
}
fn gate(key: &str, rate: f64) -> Value {
    // A carrier reports arrivals rather than departures. Leave a lane's
    // worth of room for irregular batches and the counter's two-tick delay.
    json!({
        "circuit_enabled":true,
        "circuit_contents_read_mode":0,"circuit_read_hand_contents":true,
        "circuit_condition":{"first_signal":parse_item_signal(key),"comparator":"<","constant":allowance(rate)*60+4*SCALE}
    })
}

/// Only a producer whose entire useful output can be made by its
/// sibling is replaceable. Counting products alone may mistakenly stop
/// the sole source of an ingredient needed by the sibling itself.
pub(crate) fn supplemental_recipes(plan: &FactoryPlan) -> BTreeSet<&str> {
    let wanted: BTreeSet<_> = plan
        .branches
        .iter()
        .flat_map(|b| b.item_inputs.iter().map(|(k, _)| k.as_str()))
        .chain(plan.target_outputs.iter().map(|(k, _)| k.as_str()))
        .collect();
    let outputs: Vec<_> = plan
        .branches
        .iter()
        .filter(|b| b.fluid_outputs.is_empty())
        .map(|b| {
            (
                &b.recipe,
                b.item_outputs
                    .iter()
                    .filter(|(k, _)| wanted.contains(k.as_str()))
                    .map(|(k, _)| k.as_str())
                    .collect::<BTreeSet<_>>(),
            )
        })
        .collect();
    outputs
        .iter()
        .filter(|(_, o)| {
            !o.is_empty()
                && outputs
                    .iter()
                    .any(|(_, other)| o.len() < other.len() && o.is_subset(other))
        })
        .map(|(key, _)| key.as_str())
        .collect()
}

/// A direct drop can block its whole collector when any product has no
/// relief outlet. Do not send all the surplus of an earlier stage into
/// such a processor. In particular an imported make-up ingredient can
/// hide this feedback loop until several buffers have filled.
pub(crate) fn limited_recovery(plan: &FactoryPlan) -> BTreeSet<&str> {
    plan.overflow_items
        .iter()
        .filter(|(_, surplus)| *surplus > 1e-7)
        .filter(|(key, _)| {
            plan.branches
                .iter()
                .any(|b| b.is_direct_drop && b.item_outputs.iter().any(|(k, _)| k == key))
                && plan.branches.iter().any(|b| {
                    b.is_direct_drop
                        && b.item_inputs.iter().any(|(k, _)| k == key)
                        && b.item_outputs.iter().any(|(p, _)| {
                            !plan
                                .overflow_items
                                .iter()
                                .chain(&plan.target_outputs)
                                .any(|(k, _)| k == p)
                        })
                })
        })
        .map(|(key, _)| key.as_str())
        .collect()
}

// Trace demand backwards. Raw materials fed directly from outside do
// not by themselves imply a shared production bottleneck.
#[derive(Default)]
struct Quotas<'a> {
    rates: BTreeMap<&'a str, f64>,
    diversions: BTreeSet<String>,
    supplies: BTreeSet<String>,
}

fn competing(plan: &FactoryPlan) -> Quotas<'_> {
    let mut reach = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (key, _) in &plan.target_outputs {
        reach.entry(key).or_default().insert(key);
    }
    for _ in 0..plan.branches.len() {
        let mut changed = false;
        for b in plan.branches.iter().rev() {
            let products: BTreeSet<_> = b
                .item_outputs
                .iter()
                .chain(&b.fluid_outputs)
                .filter_map(|(k, _)| reach.get(k.as_str()))
                .flatten()
                .copied()
                .collect();
            if products.is_empty() {
                continue;
            }
            for (k, _) in b.item_inputs.iter().chain(&b.fluid_inputs) {
                let set = reach.entry(k).or_default();
                let old = set.len();
                set.extend(&products);
                changed |= old < set.len();
            }
        }
        if !changed {
            break;
        }
    }
    let mut shared = BTreeSet::new();
    for (k, _) in plan
        .branches
        .iter()
        .flat_map(|b| b.item_outputs.iter().chain(&b.fluid_outputs))
    {
        // Two coproducts can reach different targets without competing
        // for the ingredient. Require a real fork in consumption first.
        if let Some(targets) = reach.get(k.as_str()).filter(|v| v.len() > 1) {
            let consumers: BTreeSet<_> = plan
                .branches
                .iter()
                .filter(|b| {
                    b.item_inputs
                        .iter()
                        .chain(&b.fluid_inputs)
                        .any(|(key, _)| key == k)
                })
                .map(|b| (&b.recipe, &b.recipe_quality))
                .collect();
            let export = plan.target_outputs.iter().any(|(key, _)| key == k);
            if consumers.len() + usize::from(export) > 1 {
                shared.extend(targets.iter().copied());
            }
        }
    }
    // With coproducts an exact ceiling on a fast sink can also cap the
    // production of an independent, random output. Leave room to catch
    // up, bounded by installed capacity and the existing recovery reserve.
    // Only the ceiling changes. Port rates and the LP stay unchanged.
    let ceiling = if plan.branches.iter().any(|b| b.item_outputs.len() > 1) {
        plan.branches
            .iter()
            .map(|b| b.machine_count as f64 / b.exact_machines)
            .fold(crate::extract::RECOVERY_RESERVE, f64::min)
            .max(1.)
    } else {
        1.
    };
    let mut rates = BTreeMap::new();
    let mut diversions = BTreeSet::new();
    let limited = limited_recovery(plan);
    for (key, rate) in plan.target_outputs.iter().chain(
        plan.overflow_items
            .iter()
            .filter(|(k, _)| limited.contains(k.as_str())),
    ) {
        if plan
            .branches
            .iter()
            .any(|b| b.is_direct_drop && b.item_outputs.iter().any(|p| p.0 == *key))
        {
            let demand: f64 = plan
                .branches
                .iter()
                .flat_map(|b| &b.item_inputs)
                .filter(|(k, _)| k == key)
                .map(|p| p.1)
                .sum();
            if demand > 0. {
                diversions.insert(key.clone());
                // A stochastic secondary recipe needs to catch up after
                // short batches. Borrow only from its own *positive*
                // surplus, never from a target or a closed balance.
                let spare = if limited.contains(key.as_str())
                    && !plan.target_outputs.iter().any(|(k, _)| k == key)
                {
                    (demand * (crate::extract::RECOVERY_RESERVE - 1.)).min(*rate)
                } else {
                    0.
                };
                rates.insert(key.as_str(), demand + spare);
            }
        } else if shared.contains(key.as_str()) {
            // The same product may be a requested export and an input
            // to another target. Keep reserve for the downstream line:
            // over-delivering its ingredient at the boundary consumes
            // shared feed twice (upstream and in the replacement batch).
            let intermediate = plan
                .branches
                .iter()
                .any(|b| b.item_inputs.iter().any(|(k, _)| k == key));
            rates.insert(
                key.as_str(),
                *rate * if intermediate { 1. } else { ceiling },
            );
        }
    }
    // If there is already a drain for the common product, a fast
    // supplemental line cannot back up its sibling. In particular,
    // throttling a batch producer here would put the slowest target at
    // the mercy of a single late batch. Regulate only closed merges.
    let mut supplies = BTreeSet::new();
    let secondary = supplemental_recipes(plan);
    let closed = |k: &str| {
        !plan
            .overflow_items
            .iter()
            .chain(&plan.target_outputs)
            .any(|(p, _)| p == k)
            && plan
                .branches
                .iter()
                .any(|b| b.item_inputs.iter().any(|(p, _)| p == k))
    };
    for (key, rate) in &plan.external_items {
        if rates.contains_key(key.as_str()) {
            continue;
        }
        let mut users = plan
            .branches
            .iter()
            .filter(|b| b.item_inputs.iter().any(|(k, _)| k == key))
            .peekable();
        let top_up = plan
            .branches
            .iter()
            .any(|b| b.item_outputs.iter().any(|(p, _)| p == key));
        if top_up && users.clone().count() == 1
            || users.peek().is_some()
                && users.all(|b| {
                    b.item_outputs.len() > 1
                        && secondary.contains(b.recipe.as_str())
                        && !b.is_direct_drop
                        && b.item_outputs.iter().any(|(k, _)| {
                            closed(k)
                                && !plan.external_items.iter().any(|(p, _)| p == k)
                                && plan
                                    .branches
                                    .iter()
                                    .filter(|u| u.item_inputs.iter().any(|(p, _)| p == k))
                                    .count()
                                    == 1
                        })
                })
        {
            rates.insert(key.as_str(), *rate * ceiling);
            supplies.insert(key.clone());
        }
    }
    Quotas {
        rates,
        diversions,
        supplies,
    }
}

/// An inserter dropping directly onto a stopped belt can bypass its
/// pulse counter. Leave a separate belt tile after the last unload for
/// competing exports. Diversions and supplements use their own contacts.
pub(crate) fn metered_exports(plan: &FactoryPlan) -> BTreeSet<&str> {
    if plan.target_outputs.len() < 2 {
        return BTreeSet::new();
    }
    let quotas = competing(plan);
    quotas
        .rates
        .into_keys()
        .filter(|key| !quotas.diversions.contains(*key) && !quotas.supplies.contains(*key))
        .collect()
}

pub(crate) fn place(
    grid: &mut GridBuilder,
    layout: &mut LayoutReport,
    plan: &FactoryPlan,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    (w, h): (i32, i32),
    release: &BTreeMap<&str, (i32, i32)>,
) -> Result<(), String> {
    let belt = options.effective_belt_spec();
    let mut quotas = competing(plan);
    let hands = hands::select(&mut quotas, plan, layout, &grid.entities, |name| {
        ports.inserter_reach(name)
    });
    let Quotas {
        rates,
        diversions,
        supplies,
    } = quotas;
    if rates.is_empty() {
        return Ok(());
    }
    if !options.pace_recovery
        || !ports.pulse_counter
        || !ports.clock_lane_rates.contains_key(&belt.belt_name)
        || rates.len() > 20
        || rates.values().any(|&r| !(0.0001..=120.).contains(&r))
    {
        return if diversions.is_empty() {
            Ok(())
        } else {
            Err("内外共用产物缺少分配控制".into())
        };
    }
    let mut gates = BTreeMap::new();
    let mut centers = vec![];
    for (&key, &rate) in &rates {
        if let Some(&id) = hands.get(key) {
            let e = &mut grid.entities[id as usize - 1];
            if e.control_behavior.is_some() {
                return Err("配额臂已有控制信号".into());
            }
            if !supplies.contains(key)
                && options.belt_stack_size == 1
                && rate < 0.2
                && ports.arm_rate_with_limit(&e.name, options.tech_bonuses, Some(1)) >= 2. * rate
            {
                e.override_stack_size = Some(1);
            }
            e.control_behavior = Some(hands::gate(key, rate, supplies.contains(key)));
            gates.insert(key.to_owned(), id);
            centers.push((e.position.x.floor() as i32, e.position.y.floor() as i32));
            continue;
        }
        let lane = layout
            .item_ports
            .iter()
            .find(|l| l.output != supplies.contains(key) && l.resource == key && l.rate > 0.)
            .ok_or("出口缺少独立计数带")?;
        let (x, y) = if supplies.contains(key) {
            lane.tile()
        } else {
            release.get(key).copied().unwrap_or(lane.tile())
        };
        let id = grid
            .entity_at(x, y)
            .filter(|e| e.name == belt.belt_name && e.control_behavior.is_none())
            .ok_or("计数带占用")?
            .entity_number;
        gates.insert(key.to_owned(), id);
        centers.push((x, y));
        grid.entities[id as usize - 1].control_behavior = Some(gate(key, rate));
    }
    let ids = components(grid, &rates, &centers, (w, h), false, None)?;
    layout.export_quota = Some(ExportQuota {
        multiply: ids[0],
        balance: ids[1],
        rates: ids[2],
        gates,
        diversions,
        supplies,
    });
    Ok(())
}

type Pin = (u32, u32);
fn within(a: &BlueprintEntity, b: &BlueprintEntity, options: &LayoutOptions) -> bool {
    let pole = |e: &BlueprintEntity| e.name == options.pole_name;
    let reach = if pole(a) || pole(b) {
        options.wire_reach().min(9.)
    } else {
        9.
    };
    (a.position.x - b.position.x).hypot(a.position.y - b.position.y) <= reach
}

impl ExportQuota {
    fn groups(&self) -> [Vec<Pin>; 4] {
        let feedback = vec![(self.balance, OUTPUT_GREEN), (self.balance, INPUT_GREEN)];
        let credit = vec![
            (self.multiply, OUTPUT_RED),
            (self.balance, INPUT_RED),
            (self.rates, INPUT_RED),
        ];
        let mut read = vec![(self.multiply, INPUT_GREEN)];
        let mut enable = vec![(self.balance, OUTPUT_RED)];
        for &id in self.gates.values() {
            read.push((id, INPUT_GREEN));
            enable.push((id, INPUT_RED));
        }
        [feedback, credit, read, enable]
    }
    pub(crate) fn wire(&self, bp: &mut Blueprint, options: &LayoutOptions) -> Result<(), String> {
        let by_id: HashMap<_, _> = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
        for (i, mut pins) in self.groups().into_iter().enumerate() {
            let count = pins.len();
            if i >= 2 {
                let color = pins[1].1;
                pins.extend(
                    bp.entities
                        .iter()
                        .filter(|e| e.name == options.pole_name)
                        .map(|e| (e.entity_number, color)),
                );
            }
            let mut prev = vec![usize::MAX; pins.len()];
            prev[0] = 0;
            let mut queue = VecDeque::from([0]);
            while let Some(a) = queue.pop_front() {
                for j in 1..pins.len() {
                    if prev[j] == usize::MAX
                        && within(by_id[&pins[a].0], by_id[&pins[j].0], options)
                    {
                        prev[j] = a;
                        queue.push_back(j);
                    }
                }
            }
            let mut used = BTreeSet::new();
            for mut j in 1..count {
                while j != 0 && used.insert(j) {
                    let (a, p) = *pins.get(prev[j]).ok_or("计数电路超出电线距离")?;
                    let (b, q) = pins[j];
                    bp.wires.push([a, p, b, q]);
                    j = prev[j];
                }
            }
        }
        bp.description.get_or_insert_default().push_str(
            "\nShared material flows use a pulse counter. Keep both combinators powered.",
        );
        Ok(())
    }

    pub(crate) fn verify(
        &self,
        bp: &Blueprint,
        indices: &HashMap<u32, usize>,
        plan: &FactoryPlan,
        layout: &LayoutReport,
        options: &LayoutOptions,
        reach: impl Fn(&str) -> Option<i32>,
    ) -> bool {
        let mut quotas = competing(plan);
        let hands = hands::select(&mut quotas, plan, layout, &bp.entities, reach);
        let Quotas {
            rates,
            diversions,
            supplies,
        } = quotas;
        if rates.is_empty()
            || rates.len() > 20
            || rates.values().any(|&r| !(0.0001..=120.).contains(&r))
            || self.gates.len() != rates.len()
            || self.diversions != diversions
            || self.supplies != supplies
        {
            return false;
        }
        self.verify_circuit(bp, indices, options, &rates, &hands, |key, _| {
            hands.contains_key(key.as_str())
                || (!supplies.contains(key)
                    && layout.output_chests.iter().any(|d| d.resource == *key))
                || layout.item_ports.iter().any(|l| {
                    l.output != supplies.contains(key)
                        && l.resource == *key
                        && (if supplies.contains(key) {
                            &plan.external_items
                        } else if diversions.contains(key)
                            && !plan.target_outputs.iter().any(|(k, _)| k == key)
                        {
                            &plan.overflow_items
                        } else {
                            &plan.target_outputs
                        })
                        .iter()
                        .any(|(k, target)| k == key && (l.rate - target).abs() < 1e-7)
                })
        })
    }
    fn verify_circuit(
        &self,
        bp: &Blueprint,
        indices: &HashMap<u32, usize>,
        options: &LayoutOptions,
        rates: &BTreeMap<&str, f64>,
        hands: &BTreeMap<&str, u32>,
        valid: impl Fn(&String, &BlueprintEntity) -> bool,
    ) -> bool {
        let entity = |id: u32| indices.get(&id).and_then(|&i| bp.entities.get(i));
        for ((id, name), c) in [
            (self.multiply, MULTIPLY),
            (self.balance, BALANCE),
            (self.rates, RATES),
        ]
        .into_iter()
        .zip(controls(&rates))
        {
            if !entity(id)
                .is_some_and(|e| e.name == name && e.control_behavior.as_ref() == Some(&c))
            {
                return false;
            }
        }
        for (key, &id) in &self.gates {
            let Some(&rate) = rates.get(key.as_str()) else {
                return false;
            };
            let Some(e) = entity(id) else {
                return false;
            };
            let expected = if let Some(arm) = hands.get(key.as_str()) {
                if *arm != id {
                    return false;
                }
                hands::gate(key, rate, self.supplies.contains(key))
            } else {
                if e.name != options.effective_belt_spec().belt_name {
                    return false;
                }
                gate(key, rate)
            };
            if e.control_behavior != Some(expected) || !valid(key, e) {
                return false;
            }
        }
        let mut graph = HashMap::<Pin, Vec<Pin>>::new();
        for &[a, p, b, q] in &bp.wires {
            if p >= 5 || q >= 5 {
                continue;
            }
            graph.entry((a, p)).or_default().push((b, q));
            graph.entry((b, q)).or_default().push((a, p));
        }
        for group in self.groups() {
            let mut seen = BTreeSet::new();
            let mut stack = vec![group[0]];
            while let Some(pin) = stack.pop() {
                if !seen.insert(pin) {
                    continue;
                }
                let Some(e) = entity(pin.0) else {
                    return false;
                };
                if !group.contains(&pin) && (e.name != options.pole_name || pin.1 > 2) {
                    return false;
                }
                for &other in graph.get(&pin).into_iter().flatten() {
                    if pin.1 % 2 != other.1 % 2
                        || !entity(other.0).is_some_and(|b| within(e, b, options))
                    {
                        return false;
                    }
                    stack.push(other);
                }
            }
            if !group.iter().all(|p| seen.contains(p)) {
                return false;
            }
        }
        true
    }
}

fn components(
    grid: &mut GridBuilder,
    rates: &BTreeMap<&str, f64>,
    centers: &[(i32, i32)],
    (w, h): (i32, i32),
    local: bool,
    power: Option<&super::power::Coverage>,
) -> Result<[u32; 3], String> {
    let mut pos = vec![];
    let mut ids = [0; 3];
    for (i, (name, control)) in [MULTIPLY, BALANCE, RATES]
        .into_iter()
        .zip(controls(&rates))
        .enumerate()
    {
        let mut best = None;
        let (l, t, r, b) = if local {
            let (u, v) = centers[0];
            (
                (u - 6).max(0),
                (v - 6).max(0),
                (u + 7).min(w),
                (v + 7).min(h),
            )
        } else {
            (0, 0, w, h)
        };
        for y in t..b {
            for x in l..r {
                for (a, b) in if i == 2 {
                    &[(1, 1)][..]
                } else {
                    &[(1, 2), (2, 1)][..]
                } {
                    if x + a > w
                        || y + b > h
                        || !grid.belt_tile_is_free(x, y)
                        || !grid.belt_tile_is_free(x + a - 1, y + b - 1)
                    {
                        continue;
                    }
                    let dist = |&(u, v): &(i32, i32)| (x - u).pow(2) + (y - v).pow(2);
                    if pos.iter().any(|p| dist(p) > 56) || local && dist(&centers[0]) > 49 {
                        continue;
                    }
                    let cost = centers.iter().map(dist).sum::<i32>()
                        + pos.iter().map(dist).sum::<i32>() * 5;
                    // Only the first two components need electricity.
                    // Final power can still find a different pole for
                    // an uncovered alternative when no such site fits.
                    let remote = i != 2
                        && power.is_some_and(|p| p.suppliers((x, y, *a, *b)).next().is_none());
                    let candidate = (remote, cost, x, y, *a, *b);
                    if best.is_none_or(|prev| candidate < prev) {
                        best = Some(candidate);
                    }
                }
            }
        }
        let (_, _, x, y, a, b) = best.ok_or("共享计数器缺少空间")?;
        pos.push((x, y));
        ids[i] = grid
            .place_rect(
                name,
                x,
                y,
                a,
                b,
                Some(if a == 2 {
                    Direction::East
                } else {
                    Direction::North
                }),
                |e| e.control_behavior = Some(control),
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(ids)
}

/// When a rate cut straddles a machine, the extra whole machine would
/// otherwise draw at full speed from a neighbouring bank's allocation.
/// Count actual discharges immediately before the first merge. Each
/// isolated counter can reuse the same item signal on another channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BankQuota {
    pub branch: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splitter: Option<u32>,
    pub counter: ExportQuota,
}
pub(super) fn bank_rate(plan: &FactoryPlan, index: usize) -> Option<(&str, f64)> {
    let b = plan.branches.get(index)?;
    // Parallel copies delivering the same final product do not compete
    // for separate targets. Throttling their common discharge can leave
    // the last machines idle with a full inventory of perishable inputs.
    if plan.target_outputs.len() == 1
        && plan
            .branches
            .iter()
            .all(|q| q.recipe == b.recipe && q.recipe_quality == b.recipe_quality)
    {
        return None;
    }
    let [(item, rate)] = b.item_outputs.as_slice() else {
        return None;
    };
    if !b.fluid_outputs.is_empty()
        || b.is_direct_drop
        || !b
            .item_inputs
            .iter()
            .chain(&b.fluid_inputs)
            .any(|(input, _)| {
                plan.branches.iter().any(|other| {
                    other.index != index
                        && other
                            .item_inputs
                            .iter()
                            .chain(&other.fluid_inputs)
                            .any(|(key, _)| key == input)
                })
            })
    {
        return None;
    }
    let headroom = b.machine_count as f64 / b.exact_machines;
    let pace = rate * 1.005;
    (headroom > 1.01 && (0.0001..=120.).contains(&pace)).then_some((item.as_str(), pace))
}

/// At a fork, the first machine bank may fill a long input line before
/// any material reaches the other consumers. Pace that tap and let the
/// remaining flow continue. A terminal tap never needs such a counter.
#[derive(Clone)]
pub(crate) struct Tap {
    pub branch: usize,
    pub item: String,
    pub x: i32,
    pub y: i32,
    pub splitter: u32,
    /// The first belt belongs to the junction. A routed branch can turn
    /// or enter a tunnel, so never search down the same column for it.
    pub detached: bool,
}
fn tap_rate(plan: &FactoryPlan, layout: &LayoutReport, index: usize, item: &str) -> Option<f64> {
    let b = plan.branches.get(index)?;
    let (_, value) = b.item_inputs.iter().find(|(k, _)| k == item)?;
    let net = if let Some(m) = layout.mixed_loops.iter().find(|m| m.owns(index)) {
        m.net_input(plan, item)?
    } else {
        *value
    };
    let pace = net * TAP_MARGIN;
    (0.0001..=120.).contains(&pace).then_some(pace)
}

#[derive(Clone, Default)]
pub(crate) struct Contacts {
    pub share_counters: bool,
    /// A hint for retrying counter placement after final power failed.
    pub power: Option<std::sync::Arc<super::power::Coverage>>,
    pub taps: Vec<Tap>,
    /// On a routed floor an adjacent column may be a through belt for
    /// another producer. A direct handoff or a two-port bank has no single
    /// discharge line. Legacy strips have a fixed right-hand service face.
    pub outlets: BTreeMap<usize, Option<i32>>,
    /// Banks whose output heads south, towards the centre of the plant.
    pub north: BTreeSet<usize>,
}

// On a detached fork the routed belt can turn immediately. Determine the
// preferred side in the splitter's local frame, independent of the bank.
fn fork_side(split: &BlueprintEntity, gate: &BlueprintEntity) -> Option<&'static str> {
    let d = split.direction.and_then(Direction::from_u8)?;
    let (dx, dy) = d.delta();
    let x = gate.position.x - split.position.x;
    let y = gate.position.y - split.position.y;
    if f64::from(dx) * x + f64::from(dy) * y != 1.
        || gate.direction.and_then(Direction::from_u8)? == d.opposite()
    {
        return None;
    }
    match f64::from(dx) * y - f64::from(dy) * x {
        -0.5 => Some("left"),
        0.5 => Some("right"),
        _ => None,
    }
}

type Tile = (i32, i32);

// A fork can lead straight into a tunnel. Only a surface belt can read
// pulses, and a hand on either hood could remove material before the
// count. Keep the side of the original fork even if the reader turns.
pub(crate) struct ForkPaths {
    touched: std::collections::HashSet<Tile>,
}
impl ForkPaths {
    pub(crate) fn new(entities: &[BlueprintEntity], reach: impl Fn(&str) -> Option<i32>) -> Self {
        let mut touched = std::collections::HashSet::new();
        for e in entities {
            let Some(n) = reach(&e.name) else { continue };
            let (dx, dy) = e
                .direction
                .and_then(Direction::from_u8)
                .unwrap_or(Direction::North)
                .delta();
            let (x, y) = (e.position.x.floor() as i32, e.position.y.floor() as i32);
            for k in [-n, n] {
                touched.insert((x + k * dx, y + k * dy));
            }
        }
        Self { touched }
    }
    fn reader<'a>(
        &self,
        split: &BlueprintEntity,
        side: &str,
        belt: &super::BeltSpec,
        at: impl Fn(Tile) -> Option<&'a BlueprintEntity>,
    ) -> Option<&'a BlueprintEntity> {
        let d = split.direction.and_then(Direction::from_u8)?;
        let (dx, dy) = d.delta();
        let offset = match side {
            "left" => -0.5,
            "right" => 0.5,
            _ => return None,
        };
        let mut pos = (
            (split.position.x + f64::from(dx) - offset * f64::from(dy)).floor() as i32,
            (split.position.y + f64::from(dy) + offset * f64::from(dx)).floor() as i32,
        );
        loop {
            let e = at(pos)?;
            let dir = e.direction.and_then(Direction::from_u8)?;
            if e.name == belt.belt_name {
                return (dir != d.opposite()).then_some(e);
            }
            if e.name != belt.underground_name
                || e.io_type.as_deref() != Some("input")
                || dir != d
                || self.touched.contains(&pos)
            {
                return None;
            }
            let advance = |n: i32| (pos.0 + n * dx, pos.1 + n * dy);
            let (exit, q) = (1..=belt.max_underground_span()).find_map(|n| {
                let p = advance(n);
                let e = at(p)?;
                (e.name == belt.underground_name && e.direction == Some(d.as_u8()))
                    .then_some((p, e))
            })?;
            if q.io_type.as_deref() != Some("output") || self.touched.contains(&exit) {
                return None;
            }
            pos = (exit.0 + dx, exit.1 + dy);
        }
    }
}

// Prefer the transport side to leave room for poles. When the counter
// won't fit there, power coverage can also be solved with it beside
// the machines. Roll back each failed partial placement in full.
fn bank_components(
    grid: &mut GridBuilder,
    rates: &BTreeMap<&str, f64>,
    center: Tile,
    size: Tile,
    ceiling: i32,
    power: Option<&super::power::Coverage>,
) -> Result<[u32; 3], String> {
    let mount = |grid: &mut GridBuilder, h| {
        let mark = grid.placement_mark();
        let result = components(grid, rates, &[center], (size.0, h), true, power);
        if result.is_err() {
            grid.undo_placement(mark);
        }
        result
    };
    if power.is_some() {
        // A powered slot can be just beyond the machine face.
        return mount(grid, size.1);
    }
    mount(grid, ceiling).or_else(|err| {
        if ceiling < size.1 {
            mount(grid, size.1)
        } else {
            Err(err)
        }
    })
}

// A receiver can drop onto the outlet of its own discharge tunnel.
// Count on the next surface tile only when the cell supplied an
// unambiguous column. A neighbouring bank can use an identical belt.
fn bank_gate<'a>(
    x: i32,
    edge: i32,
    dir: Direction,
    spec: &super::BeltSpec,
    routed: bool,
    at: impl Fn(i32, i32) -> Option<&'a BlueprintEntity>,
) -> Option<&'a BlueprintEntity> {
    let mut e = at(x, edge)?;
    if routed
        && e.name == spec.underground_name
        && e.io_type.as_deref() == Some("output")
        && e.direction == Some(dir.as_u8())
        && e.control_behavior.is_none()
    {
        e = at(x, edge + dir.delta().1)?;
    }
    (e.name == spec.belt_name && e.direction == Some(dir.as_u8())).then_some(e)
}

pub(crate) fn place_banks(
    contacts: &Contacts,
    grid: &mut GridBuilder,
    layout: &mut LayoutReport,
    plan: &FactoryPlan,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    size: (i32, i32),
) {
    let belt = options.effective_belt_spec();
    if !options.pace_recovery
        || !ports.pulse_counter
        || !ports.clock_lane_rates.contains_key(&belt.belt_name)
    {
        return;
    }
    let mut gates = vec![];
    let paths = ForkPaths::new(&grid.entities, |name| ports.inserter_reach(name));
    for tap in &contacts.taps {
        let Some(rate) = tap_rate(plan, layout, tap.branch, &tap.item) else {
            continue;
        };
        let Some((top, bottom)) = layout.branch_layouts[tap.branch].machine_rows else {
            continue;
        };
        if tap.detached {
            let split = &grid.entities[tap.splitter as usize - 1];
            if split.name == belt.splitter_name
                && split.filter.is_none()
                && let Some(first) = grid.entity_at(tap.x, tap.y)
                && let Some(side) = fork_side(split, first)
                && let Some(e) = paths.reader(split, side, &belt, |(x, y)| grid.entity_at(x, y))
                && e.control_behavior.is_none()
            {
                gates.push((
                    tap.branch,
                    tap.item.as_str(),
                    rate,
                    e.position.x.floor() as i32,
                    e.position.y.floor() as i32,
                    e.entity_number,
                    Some((tap.splitter, side)),
                ));
            }
            continue;
        }
        // An inline feed can enter from the opposite end of a bank.
        // Walk from its splitter to the first machine, independently
        // of the direction in which that bank discharges.
        let north = tap.y > bottom;
        let dir = if north {
            Direction::North
        } else {
            Direction::South
        };
        let length = if north { tap.y - bottom } else { top - tap.y };
        let Some((y, id)) = (0..length).find_map(|i| {
            let y = tap.y + dir.delta().1 * i;
            let e = grid.entity_at(tap.x, y)?;
            (e.name == belt.belt_name
                && e.direction == Some(dir.as_u8())
                && e.control_behavior.is_none())
            .then_some((y, e.entity_number))
        }) else {
            continue;
        };
        gates.push((
            tap.branch,
            tap.item.as_str(),
            rate,
            tap.x,
            y,
            id,
            Some((tap.splitter, {
                let west = grid.entities[tap.splitter as usize - 1].direction
                    == Some(Direction::West.as_u8());
                if north != west { "left" } else { "right" }
            })),
        ));
    }
    for (i, row) in layout.branch_layouts.iter().enumerate() {
        let Some((item, rate)) = bank_rate(plan, i) else {
            continue;
        };
        if let Some(m) = layout
            .mixed_loops
            .iter()
            .flat_map(|m| &m.makers)
            .find(|m| m.branch == i)
        {
            let id = m.product_belt;
            let e = &grid.entities[id as usize - 1];
            gates.push((
                i,
                item,
                rate,
                e.position.x.floor() as i32,
                e.position.y.floor() as i32,
                id,
                None,
            ));
            continue;
        }
        let Some((top, bottom)) = row.machine_rows else {
            continue;
        };
        let (y, dir) = if contacts.north.contains(&i) {
            (bottom, Direction::South)
        } else {
            (top, Direction::North)
        };
        let mut columns = match contacts.outlets.get(&i) {
            Some(Some(x)) => *x..=*x,
            Some(None) => continue,
            None => row.x_end + 2..=row.x_end + 3,
        };
        let Some((x, y, id)) = columns.find_map(|x| {
            let routed = contacts.outlets.get(&i) == Some(&Some(x));
            let e = bank_gate(x, y, dir, &belt, routed, |u, v| grid.entity_at(u, v))?;
            e.control_behavior.is_none().then_some((
                x,
                e.position.y.floor() as i32,
                e.entity_number,
            ))
        }) else {
            continue;
        };
        gates.push((i, item, rate, x, y, id, None));
    }
    let mut pool = contacts.share_counters.then(shared::Pool::default);
    for (i, item, rate, x, top, id, splitter) in gates {
        // A shared-input inventory sensor already controls this exit.
        // Overwriting its reader with a pulse clock invalidates both.
        if layout
            .metered_inputs
            .iter()
            .any(|m| m.gate == id || m.readers.contains(&id))
        {
            continue;
        }
        let rates = BTreeMap::from([(item, rate)]);
        // Preserve the narrow gaps between hands for power poles.
        // Prefer the transport side of the bank for additional logic.
        let ceiling = layout.branch_layouts[i].machine_rows.map_or(size.1, |r| {
            if splitter.is_some_and(|(fork, _)| {
                fork_side(
                    &grid.entities[fork as usize - 1],
                    &grid.entities[id as usize - 1],
                )
                .is_none()
            }) || layout.mixed_loops.iter().any(|m| m.owns(i))
                || top > r.1
                || contacts.north.contains(&i)
            {
                size.1
            } else {
                r.0
            }
        });
        if grid.entities[id as usize - 1].control_behavior.is_some() {
            continue;
        }
        let joined = pool
            .as_mut()
            .and_then(|p| p.join(grid, options, id, item, rate));
        let [multiply, balance, constant] = if let Some(ids) = joined {
            ids
        } else {
            let Ok(ids) = bank_components(
                grid,
                &rates,
                (x, top),
                size,
                ceiling,
                contacts.power.as_deref(),
            ) else {
                continue;
            };
            if let Some(p) = &mut pool {
                p.add(ids, item, rate);
            }
            ids
        };
        grid.entities[id as usize - 1].control_behavior = Some(gate(item, rate));
        if let Some((fork, side)) = splitter {
            grid.entities[fork as usize - 1].output_priority = Some(side.into());
        }
        let splitter = splitter.map(|(fork, _)| fork);
        layout.bank_quotas.push(BankQuota {
            branch: i,
            splitter,
            counter: ExportQuota {
                multiply,
                balance,
                rates: constant,
                gates: BTreeMap::from([(item.to_owned(), id)]),
                diversions: BTreeSet::new(),
                supplies: BTreeSet::new(),
            },
        });
    }
}

/// Count items at the intake of a single, partially loaded machine.
/// It may share its source with a downstream consumer, but must never
/// share a counter signal with a separate outlet of that material.
pub(crate) fn pace_intake(
    grid: &mut GridBuilder,
    layout: &mut LayoutReport,
    plan: &FactoryPlan,
    size: (i32, i32),
    branch: usize,
    item: &str,
    id: u32,
) -> Result<(), String> {
    let rate = intake_rate(plan, branch, item).ok_or("调速臂没有对应的部分负荷")?;
    let e = &grid.entities[id as usize - 1];
    if e.control_behavior.is_some() {
        return Err("调速臂已有控制信号".into());
    }
    let xy = (e.position.x.floor() as i32, e.position.y.floor() as i32);
    let rates = BTreeMap::from([(item, rate)]);
    let [multiply, balance, constant] = components(grid, &rates, &[xy], size, false, None)?;
    grid.entities[id as usize - 1].control_behavior = Some(hands::gate(item, rate, true));
    layout.bank_quotas.push(BankQuota {
        branch,
        splitter: None,
        counter: ExportQuota {
            multiply,
            balance,
            rates: constant,
            gates: BTreeMap::from([(item.to_owned(), id)]),
            diversions: BTreeSet::new(),
            supplies: BTreeSet::from([item.to_owned()]),
        },
    });
    Ok(())
}

fn intake_rate(plan: &FactoryPlan, branch: usize, item: &str) -> Option<f64> {
    let b = plan.branches.get(branch)?;
    let rate = b.item_inputs.iter().find(|(k, _)| k == item)?.1;
    (b.machine_count == 1 && b.exact_machines < 1. && (0.0001..=120.).contains(&rate))
        .then_some(rate)
}

impl BankQuota {
    pub(crate) fn wire_all(banks: &[Self], bp: &mut Blueprint) {
        let mut wired = BTreeSet::new();
        for bank in banks {
            bank.wire(bp, wired.insert(bank.counter.multiply));
        }
    }

    pub(super) fn wire(&self, bp: &mut Blueprint, first: bool) {
        // Feedback and credit are common. The reader and enable leads
        // are separate for every belt.
        let skip = if first { 0 } else { 2 };
        for pins in self.counter.groups().into_iter().skip(skip) {
            let (a, p) = pins[0];
            for &(b, q) in &pins[1..] {
                bp.wires.push([a, p, b, q]);
            }
        }
    }

    pub(crate) fn verify(
        &self,
        bp: &Blueprint,
        indices: &HashMap<u32, usize>,
        plan: &FactoryPlan,
        layout: &LayoutReport,
        options: &LayoutOptions,
        paths: &ForkPaths,
        tiles: &HashMap<Tile, usize>,
        supply: Option<(&str, f64)>,
    ) -> bool {
        let q = &self.counter;
        if !q.supplies.is_empty() {
            let Some(row) = layout.branch_layouts.get(self.branch) else {
                return false;
            };
            let Some((_, bottom)) = row.machine_rows else {
                return false;
            };
            let Some((key, &id)) = q.gates.first_key_value() else {
                return false;
            };
            if self.splitter.is_some()
                || q.gates.len() != 1
                || !q.diversions.is_empty()
                || q.supplies.len() != 1
                || !q.supplies.contains(key)
            {
                return false;
            }
            if let Some((item, rate)) = supply
                && indices.get(&id).is_some_and(|&i| {
                    bp.entities[i].name == options.effective_belt_spec().belt_name
                })
            {
                return item == key
                    && q.verify_circuit(
                        bp,
                        indices,
                        options,
                        &BTreeMap::from([(item, rate)]),
                        &BTreeMap::new(),
                        |_, _| true,
                    );
            }
            let Some(rate) = intake_rate(plan, self.branch, key) else {
                return false;
            };
            return q.verify_circuit(
                bp,
                indices,
                options,
                &BTreeMap::from([(key.as_str(), rate)]),
                &BTreeMap::from([(key.as_str(), id)]),
                |_, e| {
                    e.name == options.inserter_name
                        && e.direction == Some(Direction::South.as_u8())
                        && (row.x_start..=row.x_end).contains(&(e.position.x.floor() as i32))
                        && e.position.y.floor() as i32 == bottom + 1
                },
            );
        }
        let Some((item, _)) = self.counter.gates.first_key_value() else {
            return false;
        };
        let Some(row) = layout.branch_layouts.get(self.branch) else {
            return false;
        };
        let Some((top, bottom)) = row.machine_rows else {
            return false;
        };
        let Some((pooled, rates)) = self.channels(plan, layout) else {
            return false;
        };
        pooled.verify_circuit(bp, indices, options, &rates, &BTreeMap::new(), |key, e| {
            // The complete connected component is checked together.
            // Each member verifies its own physical tap below.
            if key != item {
                return true;
            }
            if let Some(id) = self.splitter {
                // The transport audit follows the controlled lanes
                // all the way to the assigned machine bank.
                let Some(s) = indices.get(&id).and_then(|&n| bp.entities.get(n)) else {
                    return false;
                };
                let belt = options.effective_belt_spec();
                if s.filter.is_some() || s.name != belt.splitter_name {
                    return false;
                }
                let Some(side) = s.output_priority.as_deref() else {
                    return false;
                };
                if paths
                    .reader(s, side, &belt, |p| bp.entities.get(*tiles.get(&p)?))
                    .is_some_and(|gate| gate.entity_number == e.entity_number)
                {
                    return true;
                }
                // Older bank-aligned spurs can run along the edge
                // of the row for several tiles before counting.
                let above = if e.direction == Some(Direction::North.as_u8())
                    && e.position.y > f64::from(bottom + 1)
                    && e.position.y < s.position.y
                {
                    true
                } else if e.direction == Some(Direction::South.as_u8())
                    && e.position.y < f64::from(top)
                    && e.position.y > s.position.y
                {
                    false
                } else {
                    return false;
                };
                let Some(d @ (Direction::East | Direction::West)) =
                    s.direction.and_then(Direction::from_u8)
                else {
                    return false;
                };
                let toward = if above != (d == Direction::West) {
                    "left"
                } else {
                    "right"
                };
                return s.name == options.effective_belt_spec().splitter_name
                    && s.output_priority.as_deref() == Some(toward)
                    && s.position.x + f64::from(d.delta().0) == e.position.x;
            }
            if layout
                .mixed_loops
                .iter()
                .flat_map(|m| &m.makers)
                .any(|m| m.branch == self.branch && m.product_belt == e.entity_number)
            {
                return true;
            }
            // Side may be mirrored. The independent transport audit
            // below follows both physical lanes back to their sources.
            let x = e.position.x.floor() as i32;
            ((row.x_end + 2..=row.x_end + 3).contains(&x)
                || (row.x_start - 3..=row.x_start - 2).contains(&x))
                && [(top, Direction::North), (bottom, Direction::South)]
                    .into_iter()
                    .any(|(edge, dir)| {
                        bank_gate(
                            x,
                            edge,
                            dir,
                            &options.effective_belt_spec(),
                            true,
                            |u, v| bp.entities.get(*tiles.get(&(u, v))?),
                        )
                        .is_some_and(|gate| gate.entity_number == e.entity_number)
                    })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_meter_reads_the_actual_side_of_the_fork_even_on_a_corner() {
        use Direction::*;
        for dir in [North, East, South, West] {
            let mut grid = GridBuilder::new();
            let (dx, dy) = dir.delta();
            let (w, h) = if dx == 0 { (2, 1) } else { (1, 2) };
            grid.place_rect("fork", 10, 10, w, h, Some(dir), |_| {})
                .unwrap();
            grid.place_rect("reader", 0, 0, 1, 1, Some(dir), |_| {})
                .unwrap();
            let split = &grid.entities[0];
            let mut gate = grid.entities[1].clone();
            for (sign, expected) in [(-0.5, "left"), (0.5, "right")] {
                gate.position.x = split.position.x + f64::from(dx) - sign * f64::from(dy);
                gate.position.y = split.position.y + f64::from(dy) + sign * f64::from(dx);
                for turn in [North, East, South, West] {
                    gate.direction = Some(turn.as_u8());
                    assert_eq!(
                        fork_side(split, &gate),
                        (turn != dir.opposite()).then_some(expected)
                    );
                }
                gate.direction = Some(dir.as_u8());
                gate.position.x += f64::from(dx);
                gate.position.y += f64::from(dy);
                assert_eq!(fork_side(split, &gate), None);
            }
        }
    }

    #[test]
    fn a_meter_can_move_away_from_the_reader_to_reach_power() {
        let mut grid = GridBuilder::new();
        grid.place_rect("reader", 2, 4, 1, 1, Some(Direction::North), |_| {})
            .unwrap();
        let mut options = crate::LayoutOptions::default();
        options.set_pole(&crate::PoleSpec {
            name: "test-post".into(),
            footprint: (1, 1),
            supply_radius: 1.5,
            wire_reach: 9.,
        });
        let power = crate::layout::power::Coverage::new(&[(0, 7, 4)], &options);
        grid.reserve_unused_outlet(7, 4);
        let rates = BTreeMap::from([("part", 0.25)]);
        let place = |g: &mut GridBuilder, hint| {
            bank_components(g, &rates, (2, 4), (12, 10), 10, hint).unwrap()
        };
        let supplied = |g: &GridBuilder, id: u32| {
            let e = &g.entities[id as usize - 1];
            let r = crate::verify::top_left(
                e,
                crate::topology::oriented_size((1, 2), false, crate::topology::dir(e)),
            );
            power.suppliers(r).next().is_some()
        };
        let mut first = grid.clone();
        let [near, _, _] = place(&mut first, None);
        assert!(!supplied(&first, near));
        let [multiply, balance, _] = place(&mut grid, Some(&power));
        assert!(supplied(&grid, multiply) && supplied(&grid, balance));
        assert!(grid.is_free(7, 4));
    }

    #[test]
    fn full_transport_side_can_still_meter_the_bank_without_leaking_partial_circuits() {
        let mut grid = GridBuilder::new();
        grid.place_rect("reader", 1, 1, 1, 1, Some(Direction::North), |_| {})
            .unwrap();
        let rates = BTreeMap::from([("part", 0.25)]);
        // A single row fits one arithmetic combinator, but not its
        // balance and rate. A failed retry must leave the site empty.
        assert!(bank_components(&mut grid, &rates, (1, 1), (2, 2), 1, None).is_err());
        assert_eq!(grid.entities.len(), 1);
        assert!(grid.belt_tile_is_free(0, 0));
        let ids = bank_components(&mut grid, &rates, (1, 1), (3, 3), 1, None).unwrap();
        assert_eq!(ids, [2, 3, 4]);
        assert_eq!(grid.entities.len(), 4);
        assert_eq!(grid.entity_at(1, 1).unwrap().name, "reader");
        assert_eq!(grid.entities[ids[2] as usize - 1].name, RATES);
    }

    #[test]
    fn count_at_the_first_accessible_tile_of_a_tunnelled_fork() {
        use Direction::*;
        let belt = super::super::BeltSpec::from_tier(super::super::BeltTier::Yellow);
        let mut g = GridBuilder::new();
        g.place_rect(&belt.splitter_name, 10, 15, 2, 1, Some(North), |_| {})
            .unwrap();
        for (y, end) in [(14, "input"), (9, "output"), (8, "input"), (6, "output")] {
            g.place_rect(&belt.underground_name, 10, y, 1, 1, Some(North), |e| {
                e.io_type = Some(end.into())
            })
            .unwrap();
        }
        g.place_rect(&belt.belt_name, 10, 5, 1, 1, Some(East), |_| {})
            .unwrap();
        let read = |grid: &GridBuilder, side: &str| {
            let view = ForkPaths::new(&grid.entities, |n| (n == "hand").then_some(2));
            view.reader(&grid.entities[0], side, &belt, |(x, y)| {
                grid.entity_at(x, y)
            })
            .map(|e| e.entity_number)
        };
        assert_eq!(read(&g, "left"), Some(6));
        assert_eq!(read(&g, "right"), None);
        g.entities[5].direction = Some(South.as_u8());
        assert_eq!(read(&g, "left"), None);
        g.entities[5].direction = Some(East.as_u8());
        g.entities[2].io_type = Some("input".into());
        assert_eq!(read(&g, "left"), None);
        g.entities[2].io_type = Some("output".into());
        g.entities[2].direction = Some(East.as_u8());
        assert_eq!(read(&g, "left"), None);
        g.entities[2].direction = Some(North.as_u8());
        g.place_rect("hand", 8, 9, 1, 1, Some(East), |_| {})
            .unwrap();
        assert_eq!(read(&g, "left"), None);
    }

    #[test]
    fn measure_the_first_surface_after_a_known_discharge_mouth() {
        use Direction::*;
        let mut spec = super::super::BeltSpec::from_tier(super::super::BeltTier::Yellow);
        spec.belt_name = "custom-belt".into();
        spec.underground_name = "custom-tunnel".into();
        for dir in [North, South] {
            let step = dir.delta().1;
            let mut g = GridBuilder::new();
            g.place_rect(&spec.underground_name, 3, 8, 1, 1, Some(dir), |e| {
                e.io_type = Some("output".into())
            })
            .unwrap();
            let lookup = |g: &GridBuilder, known| {
                bank_gate(3, 8, dir, &spec, known, |x, y| g.entity_at(x, y))
                    .map(|e| e.entity_number)
            };
            assert_eq!(lookup(&g, true), None);
            g.place_rect(&spec.belt_name, 3, 8 + step, 1, 1, Some(dir), |_| {})
                .unwrap();
            assert_eq!(lookup(&g, true), Some(2));
            assert_eq!(lookup(&g, false), None);
            assert_eq!(
                bank_gate(3, 8 + step, dir, &spec, false, |x, y| g.entity_at(x, y))
                    .unwrap()
                    .entity_number,
                2
            );
            g.entities[0].io_type = Some("input".into());
            assert_eq!(lookup(&g, true), None);
            g.entities[0].io_type = Some("output".into());
            g.entities[0].direction = Some(East.as_u8());
            assert_eq!(lookup(&g, true), None);
            g.entities[0].direction = Some(dir.as_u8());
            g.entities[1].direction = Some(East.as_u8());
            assert_eq!(lookup(&g, true), None);
            g.entities[1].direction = Some(dir.as_u8());
            g.entities[0].name = "another-tier".into();
            assert_eq!(lookup(&g, true), None);
        }
    }

    #[test]
    fn recovery_may_only_borrow_positive_unrequested_spill() {
        let mut plan = FactoryPlan::default();
        for (index, feed, product, rate) in [(0, "raw", "part", 2.), (1, "part", "dust", 1.)] {
            plan.branches.push(
                serde_json::from_value(json!({
                    "index":index,"recipe":product,"recipe_quality":"normal",
                    "machine":"mill","machine_quality":"normal","machine_modules":[],
                    "machine_count":1,"exact_machines":0.5,"footprint":[4,2],"is_direct_drop":true,
                    "item_inputs":[[feed,rate]],"item_outputs":[[product,rate]],
                    "fluid_inputs":[],"fluid_outputs":[]
                }))
                .unwrap(),
            );
        }
        plan.overflow_items.push(("part".into(), 1.));
        assert_eq!(
            competing(&plan).rates["part"],
            crate::extract::RECOVERY_RESERVE
        );
        plan.overflow_items[0].1 = 0.01;
        assert_eq!(competing(&plan).rates["part"], 1.01);
        plan.overflow_items[0].1 = 0.;
        assert!(!competing(&plan).rates.contains_key("part"));
        plan.overflow_items.clear();
        plan.target_outputs.push(("part".into(), 1.));
        assert_eq!(competing(&plan).rates["part"], 1.);
    }
}
