//! Necessary conditions for a rejected steady-state order. Never ask a
//! generator for a second set of choices or treat a startup loop as a deficit.
use super::{
    CapacityKey, Material, ModelBindings, Project, Site, SolveFailure, Sum, Supply, Target,
};
use crate::{mechanism::Draw, report::number};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

/// One proven necessary condition in the admitted model. Meeting this
/// lower bound alone need not make an order feasible.
#[derive(Debug)]
pub enum Gap {
    /// Rates in items/s. Available includes purchases. A missing supply
    /// differs from an existing supply with a zero limit.
    Material {
        material: Material,
        required: f64,
        available: f64,
        purchase_limit: Option<f64>,
    },
    /// Both amounts use the shared limit's own unit.
    Capacity {
        material: Material,
        key: Arc<CapacityKey>,
        required: f64,
        available: f64,
    },
}

struct Column<'a> {
    net: BTreeMap<Material, Sum>,
    draws: &'a [Draw],
}

#[derive(Default)]
struct Flow<'a> {
    target: f64,
    purchase_limit: Option<f64>,
    consumed: bool,
    producers: Vec<(usize, f64)>,
    independent: f64,
    sites: BTreeMap<&'a str, f64>,
}

impl Flow<'_> {
    // A mix cannot beat the smallest amount per net unit across ALL
    // producers. An alternative that omits this input invalidates the bound.
    fn minimum(&self, production: f64, coefficient: impl Fn(usize) -> f64) -> Option<f64> {
        let mut ratio = f64::INFINITY;
        for &(i, made) in &self.producers {
            let amount = coefficient(i);
            if amount <= 0. {
                return None;
            }
            ratio = ratio.min((amount / made).next_down());
        }
        let bound = (production * ratio).next_down();
        (bound > 0. && bound.is_finite()).then_some(bound)
    }
}

pub(super) fn explain(project: &Project, model: &ModelBindings<'_>) -> Option<SolveFailure> {
    let world = project.world();
    let mut flows = BTreeMap::<Material, Flow<'_>>::new();
    for (_, t) in world.iter::<Target>() {
        flows.entry(Material::raw(t.item)).or_default().target = t.per_second;
    }
    for (_, s) in world.iter::<Supply>() {
        flows
            .entry(Material::raw(s.item))
            .or_default()
            .purchase_limit = Some(s.max_per_second.unwrap_or(f64::INFINITY));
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
            // Upper-bound supply before considering power and shared limits.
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
        columns.push(Column {
            net,
            draws: &c.process.draws,
        });
    }

    // Follow one demand at a time. Two branches could share a coproduct, so
    // never add inferred needs from distinct paths. Round each bound outward.
    for (_, target) in world.iter::<Target>() {
        let mut pending = VecDeque::from([(Material::raw(target.item), target.per_second)]);
        let mut seen = BTreeSet::new();
        while let Some((key, need)) = pending.pop_front() {
            let flow = &flows[&key];
            let purchase = flow.purchase_limit.unwrap_or_default();
            if !seen.insert(key) || need <= purchase {
                continue;
            }
            let limit = if flow.producers.is_empty() {
                purchase
            } else {
                flow.sites
                    .values()
                    .fold((flow.independent + purchase).next_up(), |total, site| {
                        (total + site).next_up()
                    })
            };
            if need > limit {
                let name = key.label(model.catalog).ok()?;
                let source = if key.points > 0 {
                    "请检查对应增产点数的供料产线。".to_owned()
                } else if let Some((site, _)) = flow.sites.first_key_value() {
                    format!("请检查“{site}”的覆盖数和采集位置，或补充外供。")
                } else {
                    "请检查生产或采集配置、设备上限和外供。".to_owned()
                };
                let available = if flow.producers.is_empty() && purchase == 0. {
                    "当前没有可用来源".to_owned()
                } else {
                    format!("当前产线和外供合计至多 {}/s", number(limit))
                };
                return Some(SolveFailure {
                    message: format!("{name} 至少需要 {}/s，{available}。{source}", number(need)),
                    gap: Some(Gap::Material {
                        material: key,
                        required: need,
                        available: limit,
                        purchase_limit: flow.purchase_limit,
                    }),
                });
            }
            let Some(&(first, _)) = flow.producers.first() else {
                continue;
            };
            let production = (need - purchase).next_down();
            // Only limits drawn by the first producer can be shared by all.
            // Never combine the requirements of two dependency paths.
            for draw in columns[first].draws {
                let Some(required) = flow.minimum(production, |i| {
                    columns[i]
                        .draws
                        .iter()
                        .find(|d| d.key == draw.key)
                        .map_or(0., |d| d.amount)
                }) else {
                    continue;
                };
                let capacity = &model.choices.capacities[&draw.key];
                if required > capacity.maximum {
                    return Some(SolveFailure {
                        message: format!(
                            "供应{}至少需要{} {} {}，当前上限为 {} {}。",
                            key.label(model.catalog).ok()?,
                            capacity.label,
                            number(required),
                            capacity.unit,
                            number(capacity.maximum),
                            capacity.unit,
                        ),
                        gap: Some(Gap::Capacity {
                            material: key,
                            key: draw.key.clone(),
                            required,
                            available: capacity.maximum,
                        }),
                    });
                }
            }
            for (&other, term) in &columns[first].net {
                if other == key || term.value() == 0. {
                    continue;
                }
                let sign = term.value().signum();
                let Some(amount) = flow.minimum(production, |i| {
                    sign * columns[i].net.get(&other).map_or(0., Sum::value)
                }) else {
                    continue;
                };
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
                    ).into());
                }
            }
        }
    }
    None
}
