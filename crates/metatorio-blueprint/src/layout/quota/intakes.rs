//! A branch at the end of a split tree has no fork of its own. In an
//! open random process, each extra whole machine there can consume a
//! full share of raw material even when every useful outlet is satisfied.
//! Limit the actual common feed, keeping all spillways and spare machines.
use super::*;
use crate::BeltSpec;

fn fits_counter(rate: f64, spec: &BeltSpec, stack: u32) -> bool {
    if !(0.0001..=spec.items_per_sec).contains(&rate) || !spec.items_per_sec.is_finite() {
        return false;
    }
    // The clock accumulates signed 32-bit pulses with two ticks of
    // feedback delay. Budget two extra ticks for simultaneous updates,
    // rounding each lane up to a whole stack. At least one full tile
    // per tick covers compressed batches at corners and tunnel mouths.
    let depth = f64::from(stack.max(1));
    let per_lane = (spec.items_per_sec / (120. * depth)).ceil().max(4.);
    let threshold = 60. * f64::from(allowance(rate)) + 4. * f64::from(SCALE);
    threshold + 4. * 2. * per_lane * depth * f64::from(SCALE) <= f64::from(i32::MAX)
}

// A stochastic process may have a single, slowly arriving critical
// co-product. For a ten-minute production interval, scale the nominal
// mean and variance by r and solve r*mean - 2*sqrt(r*var) >= 0.95*need.
// This is a sizing heuristic for the existing recovery reserve, not a
// tail bound. Do not multiply the safety factor by the number of cuts.
fn reserve(mean: f64, variance: f64, spare: f64) -> f64 {
    if mean <= spare || mean <= 0. || variance <= 0. {
        return TAP_MARGIN;
    }
    let relative = (variance / 600.).sqrt() / mean;
    let factor = (relative + (relative * relative + 0.95 * (1. - spare / mean)).sqrt()).powi(2);
    factor.clamp(TAP_MARGIN, crate::extract::RECOVERY_RESERVE)
}

fn margins<'a>(
    plan: &'a FactoryPlan,
    ports: &FluidPortRegistry,
) -> BTreeMap<(&'a str, &'a str), f64> {
    let mut supply = BTreeMap::<_, (f64, f64)>::new();
    for b in &plan.branches {
        let [(feed, _)] = b.item_inputs.as_slice() else {
            continue;
        };
        let Some(stats) = ports.variable_results(&b.recipe) else {
            continue;
        };
        for (key, rate) in &b.item_outputs {
            let Some(dist) = stats.get(crate::extract::item_parts(key).0) else {
                continue;
            };
            let (mean, var) = supply.entry((feed.as_str(), key.as_str())).or_default();
            *mean += rate;
            // Interpret planned output as an equivalent number of rolls.
            *var += rate * dist.var_per_craft / dist.mean_per_craft;
        }
    }
    supply
        .into_iter()
        .filter_map(|((feed, key), (mean, variance))| {
            let (_, spare) = plan.overflow_items.iter().find(|(s, _)| s == key)?;
            Some(((feed, key), reserve(mean, variance, *spare)))
        })
        .collect()
}

fn rate<'a>(
    plan: &'a FactoryPlan,
    index: usize,
    options: &LayoutOptions,
    margins: &BTreeMap<(&str, &str), f64>,
) -> Option<(&'a str, f64)> {
    let b = plan.branches.get(index)?;
    let [(item, demand)] = b.item_inputs.as_slice() else {
        return None;
    };
    let factor = b
        .item_outputs
        .iter()
        .filter_map(|(k, _)| margins.get(&(item.as_str(), k.as_str())))
        .copied()
        .fold(TAP_MARGIN, f64::max);
    // Skip final outputs, closed balances and shared or returned feeds.
    if !b.is_direct_drop
        || b.item_outputs.len() < 2
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || !b.catalyst_items.is_empty()
        || !b.furnace_modes.is_empty()
        || b.machine_count as f64 <= b.exact_machines * factor
        || !b
            .item_outputs
            .iter()
            .all(|(k, _)| plan.overflow_items.iter().any(|(v, _)| v == k))
        || !b.item_outputs.iter().any(|(k, _)| {
            plan.branches
                .iter()
                .any(|z| z.item_inputs.iter().any(|(v, _)| v == k))
        })
    {
        return None;
    }
    let pace = demand * factor;
    fits_counter(
        pace,
        &options.effective_belt_spec(),
        options.belt_stack_size,
    )
    .then_some((item, pace))
}

pub(crate) type Requests<'a> = BTreeMap<usize, (&'a str, f64)>;

pub(crate) fn requests<'a>(
    plan: &'a FactoryPlan,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Requests<'a> {
    let spec = options.effective_belt_spec();
    if !options.pace_recovery
        || !ports.pulse_counter
        || !plan.cold_start_loops.is_empty()
        || !layout.mixed_loops.is_empty()
        || !plan.transfer_inventories.is_empty()
        || !ports
            .clock_lane_rates
            .get(&spec.belt_name)
            .is_some_and(|speed| {
                let expected =
                    spec.items_per_sec / (2. * f64::from(options.belt_stack_size.max(1)));
                (speed - expected).abs() <= 1e-7
            })
    {
        return Requests::new();
    }
    let independent = plan.recovery_inputs(ports);
    if independent.is_empty() {
        return Requests::new();
    }
    let margins = margins(plan, ports);
    plan.branches
        .iter()
        .filter_map(|b| {
            let (item, pace) = rate(plan, b.index, options, &margins)?;
            if !independent.iter().any(|q| q.item == item)
                || ports.spoil_ticks(item).is_some()
                || b.item_outputs
                    .iter()
                    .any(|(k, _)| ports.spoil_ticks(k).is_some())
            {
                return None;
            }
            Some((b.index, (item, pace)))
        })
        .collect()
}

/// Fit optional clocks after compaction. Work in a local frame, borrow
/// existing power and never enlarge the winning envelope. The caller
/// verifies the whole candidate before replacing the original.
pub(crate) fn attach(
    bp: &Blueprint,
    layout: &LayoutReport,
    plan: &FactoryPlan,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
) -> Option<(Blueprint, LayoutReport)> {
    let mut targets = requests(plan, layout, ports, options);
    for q in &layout.bank_quotas {
        if targets
            .get(&q.branch)
            .is_some_and(|(item, _)| q.counter.gates.contains_key(*item))
        {
            targets.remove(&q.branch);
        }
    }
    if targets.is_empty() {
        return None;
    }
    let inlets = crate::topology::intakes::find(bp, plan, layout, ports, options);
    if !targets.keys().any(|i| inlets.contains_key(i)) {
        return None;
    }
    let geo = crate::topology::Geometry::new(plan, options);
    let mut grid = GridBuilder::new();
    let mut base = 0;
    let (l, t, _, _) = layout.bounding_box;
    let mut poles = vec![];
    let mut indices = HashMap::new();
    for (i, e) in bp.entities.iter().enumerate() {
        let (x, y, w, h) = geo.rect(e);
        let (x, y) = (x - l, y - t);
        indices.insert(e.entity_number, i);
        base = base.max(e.entity_number);
        if e.name == options.pole_name {
            poles.push((i, x, y));
        }
        for u in x..x + w {
            for v in y..y + h {
                grid.reserve_unused_outlet(u, v);
            }
        }
    }
    let wired = bp
        .wires
        .iter()
        .flat_map(|&[a, _, b, _]| [a, b])
        .collect::<BTreeSet<_>>();
    let power = crate::layout::power::Coverage::new(&poles, options);
    let (w, h) = layout.dimensions();
    let size = (w as i32, h as i32);
    let mut placed = vec![];
    for (branch, (item, pace)) in targets {
        let Some(line) = inlets.get(&branch) else {
            continue;
        };
        if line
            .iter()
            .any(|id| wired.contains(id) || bp.entities[indices[id]].control_behavior.is_some())
        {
            continue;
        }
        let rates = BTreeMap::from([(item, pace)]);
        for &id in line {
            let index = *indices.get(&id)?;
            let p = &bp.entities[index].position;
            let xy = (p.x.floor() as i32 - l, p.y.floor() as i32 - t);
            let mark = grid.placement_mark();
            let Ok([a, b, c]) = bank_components(&mut grid, &rates, xy, size, size.1, Some(&power))
            else {
                continue;
            };
            if [a, b].iter().any(|id| {
                power
                    .suppliers(geo.rect(&grid.entities[*id as usize - 1]))
                    .next()
                    .is_none()
            }) {
                grid.undo_placement(mark);
                continue;
            }
            let counter = BankQuota {
                branch,
                splitter: None,
                counter: ExportQuota {
                    multiply: base.checked_add(a)?,
                    balance: base.checked_add(b)?,
                    rates: base.checked_add(c)?,
                    gates: BTreeMap::from([(item.to_owned(), id)]),
                    diversions: BTreeSet::new(),
                    supplies: BTreeSet::from([item.to_owned()]),
                },
            };
            placed.push((index, gate(item, pace), counter));
            break;
        }
    }
    if placed.is_empty() {
        return None;
    }
    let mut bp = bp.clone();
    let mut layout = layout.clone();
    for (index, control, counter) in placed {
        bp.entities[index].control_behavior = Some(control);
        counter.wire(&mut bp, true);
        layout.bank_quotas.push(counter);
    }
    for mut e in grid.entities {
        e.entity_number = base.checked_add(e.entity_number)?;
        e.position.x += f64::from(l);
        e.position.y += f64::from(t);
        bp.entities.push(e);
    }
    layout.total_wires = bp.wires.len();
    layout.total_entities = bp.entities.len();
    Some((bp, layout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowances_fit_both_the_belt_and_the_signed_feedback_register() {
        let mut spec = LayoutOptions::default().effective_belt_spec();
        spec.items_per_sec = 240.;
        assert!(fits_counter(120.1, &spec, 4));
        assert!(!fits_counter(240.1, &spec, 4));
        assert!(!fits_counter(240., &spec, 4));
        assert!(!fits_counter(f64::NAN, &spec, 1));
        spec.items_per_sec = 1e8;
        assert!(!fits_counter(20., &spec, 1));
    }

    #[test]
    fn rare_rolls_share_the_reserve_across_cuts_and_require_an_open_balance() {
        let mut ports = FluidPortRegistry::from_raw_dump(&json!({
            "recipe":{"roll":{"results":[
                {"type":"item","name":"trace","amount":1,"independent_probability":0.02},
                {"type":"item","name":"chaff","amount":1}
            ]}}
        }));
        let mut options = LayoutOptions {
            pace_recovery: true,
            ..Default::default()
        };
        let belt = options.effective_belt_spec();
        ports.pulse_counter = true;
        ports.clock_lane_rates.insert(
            belt.belt_name,
            belt.items_per_sec / (2. * f64::from(options.belt_stack_size.max(1))),
        );
        let layout = LayoutReport::default();
        let mut plan = FactoryPlan::default();
        for (index, recipe, feed, outputs) in [
            (0, "roll", "ore", json!([["trace", 0.2], ["chaff", 10]])),
            (1, "roll", "ore", json!([["trace", 0.2], ["chaff", 10]])),
            (2, "weave", "trace", json!([["yarn", 1]])),
        ] {
            plan.branches.push(
                serde_json::from_value(json!({
                    "index":index,"recipe":recipe,"recipe_quality":"normal",
                    "machine":"mill","machine_quality":"normal","machine_modules":[],
                    "machine_count":1,"exact_machines":0.5,"footprint":[4,2],"is_direct_drop":true,
                    "item_inputs":[[feed,if index<2{10.}else{0.4}]],"item_outputs":outputs,
                    "fluid_inputs":[],"fluid_outputs":[]
                }))
                .unwrap(),
            );
        }
        plan.external_items = vec![("ore".into(), 20.)];
        plan.overflow_items = vec![("trace".into(), 0.), ("chaff".into(), 20.)];
        let q = requests(&plan, &layout, &ports, &options);
        assert_eq!(q.len(), 2);
        assert_eq!(q[&0], q[&1]);
        assert!((q[&0].1 - 10. * reserve(0.4, 0.392, 0.)).abs() < 1e-8);
        assert!(q[&0].1 > 10. * TAP_MARGIN && q[&0].1 < 10. * crate::extract::RECOVERY_RESERVE);
        assert_eq!(reserve(0.01, 1., 0.), crate::extract::RECOVERY_RESERVE);
        assert_eq!(reserve(0.01, 1., 0.01), TAP_MARGIN);
        options.pace_recovery = false;
        assert!(requests(&plan, &layout, &ports, &options).is_empty());
        options.pace_recovery = true;
        plan.branches[2].item_outputs.push(("ore".into(), 0.1));
        assert!(requests(&plan, &layout, &ports, &options).is_empty());
        plan.branches[2].item_outputs.pop();
        plan.overflow_items.remove(0);
        assert!(requests(&plan, &layout, &ports, &options).is_empty());
    }
}
