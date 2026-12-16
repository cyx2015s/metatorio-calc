//! Share a finite intermediate between rounded-up downstream machines.
//! Each gate reports item pulses on green. One arithmetic combinator
//! scales all pulses, one constant subtracts a per-tick allowance, and a
//! decider feeds back only positive balances. Red carries those balances
//! back to the gates. A blocked output accumulates no future credit.
use super::{
    Blueprint, BlueprintEntity, BusPlan, Direction, FluidPortRegistry, GridBuilder, LayoutOptions,
    LayoutReport, parse_item_signal,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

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

// Trace demand backwards. Raw materials fed directly from outside do
// not by themselves imply a shared production bottleneck.
fn competing(plan: &BusPlan) -> (BTreeMap<&str, f64>, BTreeSet<String>) {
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
            .fold(1.125_f64, f64::min)
            .max(1.)
    } else {
        1.
    };
    let mut rates = BTreeMap::new();
    let mut diversions = BTreeSet::new();
    for (key, rate) in &plan.target_outputs {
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
                rates.insert(key.as_str(), demand);
            }
        } else if shared.contains(key.as_str()) {
            rates.insert(key.as_str(), *rate * ceiling);
        }
    }
    (rates, diversions)
}

pub(crate) fn place(
    grid: &mut GridBuilder,
    layout: &mut LayoutReport,
    plan: &BusPlan,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    (w, h): (i32, i32),
    release: &BTreeMap<&str, (i32, i32)>,
) -> Result<(), String> {
    let belt = options.effective_belt_spec();
    let (rates, diversions) = competing(plan);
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
        let lane = layout
            .bus_item_lanes
            .iter()
            .find(|l| l.item == key && l.rate_per_sec > 0.)
            .ok_or("出口缺少独立计数带")?;
        let (x, y) = release.get(key).copied().unwrap_or((lane.x_end, lane.y));
        let id = grid
            .entity_at(x, y)
            .filter(|e| e.name == belt.belt_name && e.control_behavior.is_none())
            .ok_or("计数带占用")?
            .entity_number;
        gates.insert(key.to_owned(), id);
        centers.push((x, y));
        grid.entities[id as usize - 1].control_behavior = Some(gate(key, rate));
    }
    let mut pos = vec![];
    let mut ids = [0; 3];
    for (i, (name, control)) in [MULTIPLY, BALANCE, RATES]
        .into_iter()
        .zip(controls(&rates))
        .enumerate()
    {
        let mut best = None;
        for y in 0..h {
            for x in 0..w {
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
                    if pos.iter().any(|p| dist(p) > 56) {
                        continue;
                    }
                    let cost = centers.iter().map(dist).sum::<i32>()
                        + pos.iter().map(dist).sum::<i32>() * 5;
                    let candidate = (cost, x, y, *a, *b);
                    if best.is_none_or(|prev| candidate < prev) {
                        best = Some(candidate);
                    }
                }
            }
        }
        let (_, x, y, a, b) = best.ok_or("共享计数器缺少空间")?;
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
    layout.export_quota = Some(ExportQuota {
        multiply: ids[0],
        balance: ids[1],
        rates: ids[2],
        gates,
        diversions,
    });
    Ok(())
}

type Pin = (u32, u32);
fn within(a: &BlueprintEntity, b: &BlueprintEntity, options: &LayoutOptions) -> bool {
    let pole = |e: &BlueprintEntity| e.name == options.pole_name;
    let reach = if pole(a) || pole(b) {
        options.pole_wire_reach.min(9.)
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
        bp.description
            .get_or_insert_default()
            .push_str("\nShared exports use one pulse counter. Keep both combinators powered.");
        Ok(())
    }

    pub(crate) fn verify(
        &self,
        bp: &Blueprint,
        indices: &HashMap<u32, usize>,
        plan: &BusPlan,
        layout: &LayoutReport,
        options: &LayoutOptions,
    ) -> bool {
        let entity = |id: u32| indices.get(&id).and_then(|&i| bp.entities.get(i));
        let (rates, diversions) = competing(plan);
        if rates.is_empty()
            || rates.len() > 20
            || rates.values().any(|&r| !(0.0001..=120.).contains(&r))
            || self.gates.len() != rates.len()
            || self.diversions != diversions
        {
            return false;
        }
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
            if e.name != options.effective_belt_spec().belt_name
                || e.control_behavior != Some(gate(key, rate))
                || !layout.bus_item_lanes.iter().any(|l| {
                    l.item == *key
                        && plan
                            .target_outputs
                            .iter()
                            .any(|(k, target)| k == key && (l.rate_per_sec - target).abs() < 1e-7)
                })
            {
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
