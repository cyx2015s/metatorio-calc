//! Check actual inserter access after belt routing, filtering and rotation.
//! Capacity here is a planning estimate, not a static pass/fail condition.
//! A single hand reachable by two ingredients cannot work at full speed
//! for both at once. Check the cuts of the item -> hand assignment graph.
use super::machines::Machines;
use crate::schema::BlueprintEntity;
use crate::{FluidPortRegistry, LayoutOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArmRateGap {
    pub branch_index: usize,
    pub recipe: String,
    pub output: bool,
    pub items: Vec<String>,
    pub arms: usize,
    pub required_per_sec: f64,
    pub estimated_per_sec: f64,
}

#[derive(Default)]
pub(super) struct Access<'a> {
    // Repeated visits through multiple lanes of the same belt still refer
    // to one inserter. Keep IDs sorted for deterministic rate sums.
    by_machine: BTreeMap<(u32, bool), BTreeMap<u32, BTreeSet<&'a str>>>,
}

impl<'a> Access<'a> {
    pub fn record(&mut self, machine: u32, output: bool, arm: u32, item: &'a str) {
        self.by_machine
            .entry((machine, output))
            .or_default()
            .entry(arm)
            .or_default()
            .insert(item);
    }

    pub fn gaps(
        self,
        machines: &Machines<'_>,
        by_id: &HashMap<u32, &BlueprintEntity>,
        ports: &FluidPortRegistry,
        options: &LayoutOptions,
        lanes: &super::transport_lanes::Lanes,
        deliveries: &[crate::OutputChest],
    ) -> Vec<ArmRateGap> {
        let mut branches = BTreeMap::new();
        for ((id, output), row) in self.by_machine {
            let branch = machines[&id];
            if branch.is_spoil_buffer || (output && branch.is_direct_drop) {
                continue;
            }
            // machines::bind checks that each index denotes exactly one row.
            let (_, hands) = branches
                .entry((branch.index, output))
                .or_insert_with(|| (branch, Vec::new()));
            for (id, items) in row {
                let entity = by_id[&id];
                if ports.inserter_reach(&entity.name).is_some() {
                    hands.push(Hand {
                        capacity: if items.len() == 1 && lanes.direct_hand(id, machines, deliveries)
                        {
                            ports.direct_arm_rate(
                                &entity.name,
                                options.tech_bonuses,
                                ports.hand_limit_for_item(
                                    items.first().unwrap(),
                                    entity.override_stack_size,
                                ),
                            )
                        } else {
                            ports.stacked_arm_rate(
                                &entity.name,
                                options.tech_bonuses,
                                entity.override_stack_size,
                                if branch.beacon.is_some() {
                                    options.belt_stack_size
                                } else {
                                    1
                                },
                                options.effective_belt_spec().items_per_sec,
                            )
                        },
                        items,
                    });
                }
            }
        }
        branches
            .into_iter()
            .filter_map(|((branch_index, output), (b, hands))| {
                let rates = if output {
                    &b.item_outputs
                } else {
                    &b.item_inputs
                };
                let cut = weakest(rates, &hands)?;
                Some(ArmRateGap {
                    branch_index,
                    recipe: b.recipe.clone(),
                    output,
                    items: cut.items.into_iter().map(str::to_owned).collect(),
                    arms: cut.arms,
                    required_per_sec: cut.required,
                    estimated_per_sec: cut.estimated,
                })
            })
            .collect()
    }
}

struct Hand<'a> {
    capacity: f64,
    items: BTreeSet<&'a str>,
}

struct Cut<'a> {
    items: Vec<&'a str>,
    arms: usize,
    required: f64,
    estimated: f64,
}

/// A violating cut rules out even a perfectly divisible allocation under
/// the estimated cycle times. Passing is only a necessary condition: a
/// branch may have less capacity at one particular machine or belt lane.
fn weakest<'a>(rates: &'a [(String, f64)], hands: &[Hand<'_>]) -> Option<Cut<'a>> {
    if rates.is_empty() || hands.is_empty() {
        return None;
    }
    let mut worst: Option<Cut<'_>> = None;
    let mut check = |selected: &[usize]| {
        let required = selected.iter().map(|&i| rates[i].1).sum::<f64>();
        let mut estimated = 0.;
        let mut arms = 0;
        for h in hands {
            if selected
                .iter()
                .any(|&i| h.items.contains(rates[i].0.as_str()))
            {
                arms += 1;
                estimated += h.capacity;
            }
        }
        // Missing paths are already hard errors in the topology check.
        if arms > 0
            && required > estimated + 1e-6
            && worst
                .as_ref()
                .is_none_or(|w| w.estimated * required > estimated * w.required)
        {
            worst = Some(Cut {
                items: selected.iter().map(|&i| rates[i].0.as_str()).collect(),
                arms,
                required,
                estimated,
            });
        }
    };
    let n = rates.len();
    let mut indices = Vec::with_capacity(n);
    if n <= 10 {
        for mask in 1..1usize << n {
            indices.clear();
            indices.extend((0..n).filter(|i| mask & (1 << i) != 0));
            check(&indices);
        }
    } else {
        // Keep large modded output lists cheap. These two bounds remain
        // valid even when not enumerating the intermediate subsets.
        for i in 0..n {
            check(&[i]);
        }
        indices.extend(0..n);
        check(&indices);
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm<'a>(items: &[&'a str], rate: f64) -> Hand<'a> {
        Hand {
            capacity: rate,
            items: items.iter().copied().collect(),
        }
    }

    #[test]
    fn shared_access_does_not_duplicate_a_hand_or_pool_unrelated_capacity() {
        let rates = [("a".into(), 7.), ("b".into(), 6.), ("a@rare".into(), 1.)];
        let hands = [arm(&["a", "b"], 10.), arm(&["a@rare"], 12.)];
        let gap = weakest(&rates, &hands).unwrap();
        assert_eq!(gap.items, ["a", "b"]);
        assert_eq!((gap.arms, gap.estimated, gap.required), (1, 10., 13.));
        let mut fixed = Vec::from(hands);
        fixed.push(arm(&["b"], 3.));
        assert!(weakest(&rates, &fixed).is_none());
    }

    #[test]
    fn repeated_routes_from_the_same_arm_are_idempotent() {
        let mut a = Access::default();
        for item in ["x", "x", "y"] {
            a.record(5, false, 17, item);
        }
        assert_eq!(a.by_machine[&(5, false)].len(), 1);
        assert_eq!(a.by_machine[&(5, false)][&17].len(), 2);
    }
}
