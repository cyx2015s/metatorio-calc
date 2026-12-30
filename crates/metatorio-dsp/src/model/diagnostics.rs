//! Necessary conditions for a rejected steady-state order. Never ask a
//! generator for a second set of choices or treat a startup loop as a deficit.
use super::{Material, ModelBindings, Project, Site, Sum, Supply, Target};
use crate::report::number;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default)]
struct Flow<'a> {
    target: f64,
    purchase: f64,
    consumed: bool,
    producers: Vec<(usize, f64)>,
    independent: f64,
    sites: BTreeMap<&'a str, f64>,
}

pub(super) fn explain(project: &Project, model: &ModelBindings<'_>) -> Option<String> {
    let world = project.world();
    let mut flows = BTreeMap::<Material, Flow<'_>>::new();
    for (_, t) in world.iter::<Target>() {
        flows.entry(Material::raw(t.item)).or_default().target = t.per_second;
    }
    for (_, s) in world.iter::<Supply>() {
        flows.entry(Material::raw(s.item)).or_default().purchase =
            s.max_per_second.unwrap_or(f64::INFINITY);
    }
    let positions: BTreeMap<_, _> = world
        .iter::<Site>()
        .filter_map(|(_, s)| Some((s.id.as_str(), s.positions?)))
        .collect();
    let mut columns = Vec::new();
    for c in &model.choices.candidates {
        if c.line.max_machines == Some(0.) {
            continue;
        }
        // Match Builder's summation order, including returns and coated goods.
        let mut net = BTreeMap::<Material, Sum>::new();
        for (key, amount) in c.process.contributions() {
            net.entry(key).or_default().add(amount);
        }
        for (&key, value) in &net {
            let amount = value.value();
            let flow = flows.entry(key).or_default();
            if amount <= 0. {
                flow.consumed |= amount < 0.;
                continue;
            }
            flow.producers.push((columns.len(), amount));
            // An upper bound may ignore power and other shared constraints.
            // Different machines at the same site compete for its positions.
            let rate = (amount / c.process.machine_seconds).next_up();
            if let Some(site) = c.process.site.as_deref()
                && let Some(&count) = positions.get(site)
            {
                let limit = flow.sites.entry(site).or_default();
                *limit = limit.max((rate * f64::from(count)).next_up());
            } else {
                let max = c.line.max_machines.unwrap_or(f64::INFINITY);
                flow.independent = (flow.independent + (rate * max).next_up()).next_up();
            }
        }
        columns.push(net);
    }

    // Follow one demand at a time. Two branches could share a coproduct, so
    // never add inferred needs from distinct paths. Round each bound outward.
    for (_, target) in world.iter::<Target>() {
        let mut pending = VecDeque::from([(Material::raw(target.item), target.per_second)]);
        let mut seen = BTreeSet::new();
        while let Some((key, need)) = pending.pop_front() {
            let flow = &flows[&key];
            if !seen.insert(key) || need <= flow.purchase {
                continue;
            }
            let limit = flow.sites.values().fold(
                (flow.independent + flow.purchase).next_up(),
                |total, site| (total + site).next_up(),
            );
            if need > limit {
                let name = key.label(model.catalog).ok()?;
                let source = if key.points > 0 {
                    "请检查对应增产点数的供料产线。".to_owned()
                } else if let Some((site, _)) = flow.sites.first_key_value() {
                    format!("请检查“{site}”的覆盖数和采集位置，或补充外供。")
                } else {
                    "请检查生产或采集配置、设备上限和外供。".to_owned()
                };
                let available = if flow.producers.is_empty() && flow.purchase == 0. {
                    "当前没有可用来源".to_owned()
                } else {
                    format!("当前产线和外供合计至多 {}/s", number(limit))
                };
                return Some(format!(
                    "{name} 至少需要 {}/s，{available}。{source}",
                    number(need)
                ));
            }
            let Some(&(first, _)) = flow.producers.first() else {
                continue;
            };
            // Only propagate an input or coproduct common to EVERY way of
            // supplying this material, after exhausting possible purchases.
            for (&other, term) in &columns[first] {
                if other == key || term.value() == 0. {
                    continue;
                }
                let sign = term.value().signum();
                let ratio = flow
                    .producers
                    .iter()
                    .map(|&(i, made)| {
                        let amount = columns[i].get(&other).map_or(0., Sum::value);
                        (sign * amount / made).next_down()
                    })
                    .fold(f64::INFINITY, f64::min);
                let amount = ((need - flow.purchase).next_down() * ratio).next_down();
                if amount <= 0. || !amount.is_finite() {
                    continue;
                }
                let side = &flows[&other];
                if sign < 0. {
                    pending.push_back((other, (amount + side.target).next_down()));
                } else if !side.consumed
                    && amount > side.target
                    && (other.points > 0 || !project.rules().allow_surplus.contains(&other.item))
                {
                    let name = other.label(model.catalog).ok()?;
                    let action = if other.points > 0 {
                        "请增加使用该点数物料的产线。"
                    } else {
                        "请增加消耗或交付，或允许该物品产生余量。"
                    };
                    return Some(format!(
                        "同时产出的{name}至少有 {}/s，交付目标为 {}/s，剩余部分没有去向。{action}",
                        number(amount),
                        number(side.target)
                    ));
                }
            }
        }
    }
    None
}
