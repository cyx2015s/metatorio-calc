//! A standby loop can accept an item only if every possible product can
//! also be disposed of by that same automatic furnace. Use the actual
//! categories and item signals, never the spelling of a recipe or item.
use super::{FluidPortRegistry, output_distribution};
use crate::extract::BranchSpec;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
struct Rule {
    recipe: String,
    children: Vec<String>,
    returned: f64,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Catalog {
    /// None is an ambiguous or unsupported input. A second matching
    /// recipe must not silently replace the first one.
    machines: BTreeMap<String, BTreeMap<String, Option<Rule>>>,
}

fn names<'a>(v: &'a Value, one: &'a Value) -> impl Iterator<Item = &'a str> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(one.as_str())
}

impl Catalog {
    pub(super) fn load(dump: &Value) -> Self {
        let mut catalog = Self::default();
        let Some(recipes) = dump["recipe"].as_object() else {
            return catalog;
        };
        let Some(furnaces) = dump["furnace"].as_object() else {
            return catalog;
        };
        for (name, furnace) in furnaces {
            // Extra productivity from modules or neighbouring beacons
            // must not invalidate the bound for a self-return.
            let Some(effects) = furnace["allowed_effects"].as_array() else {
                continue;
            };
            if !furnace["vector_to_place_result"].is_array()
                || !furnace["fixed_recipe"].is_null()
                || effects.iter().any(|e| e == "productivity")
                || ["productivity", "quality"].into_iter().any(|effect| {
                    furnace["effect_receiver"]["base_effect"][effect]
                        .as_f64()
                        .is_some_and(|v| v > 0.)
                })
                || furnace["energy_source"]["type"] != "electric"
            {
                continue;
            }
            let kinds: BTreeSet<_> = names(&furnace["crafting_categories"], &Value::Null).collect();
            if kinds.is_empty() {
                continue;
            }
            let mut rules = BTreeMap::new();
            for (recipe, v) in recipes {
                if !names(&v["categories"], &v["category"]).any(|s| kinds.contains(s)) {
                    continue;
                }
                let Some([ingredient]) = v["ingredients"].as_array().map(Vec::as_slice) else {
                    continue;
                };
                let Some(item) = ingredient["name"].as_str() else {
                    continue;
                };
                if ingredient["type"] == "fluid" {
                    continue;
                }
                let rule = (|| {
                    if ingredient["type"]
                        .as_str()
                        .is_some_and(|kind| kind != "item")
                        || !ingredient["quality"].is_null()
                        || ingredient["amount"].as_f64() != Some(1.)
                        || v["surface_conditions"]
                            .as_array()
                            .is_some_and(|v| !v.is_empty())
                        || v["energy_required"].as_f64().is_some_and(|v| v <= 0.)
                    {
                        return None;
                    }
                    let mut returned = 0.;
                    let mut children = BTreeSet::new();
                    for r in v["results"].as_array()? {
                        if r["type"].as_str().is_some_and(|t| t != "item")
                            || !r["quality"].is_null()
                            || r.get("amount")
                                .or_else(|| r.get("amount_max"))
                                .and_then(Value::as_f64)
                                .is_none()
                        {
                            return None;
                        }
                        let child = r["name"].as_str()?;
                        let n = output_distribution(std::slice::from_ref(r)).mean_per_craft;
                        if !n.is_finite() || n < 0. {
                            return None;
                        }
                        if child == item {
                            returned += n;
                        } else if n > 0. {
                            children.insert(child.to_owned());
                        }
                    }
                    Some(Rule {
                        recipe: recipe.clone(),
                        children: children.into_iter().collect(),
                        returned,
                    })
                })();
                rules
                    .entry(item.to_owned())
                    .and_modify(|r| *r = None)
                    .or_insert(rule);
            }
            if !rules.is_empty() {
                catalog.machines.insert(name.clone(), rules);
            }
        }
        catalog
    }

    pub(super) fn restrict(&mut self, allowed: impl Fn(&str) -> bool) {
        for rules in self.machines.values_mut() {
            rules.retain(|_, r| r.as_ref().is_some_and(|r| allowed(&r.recipe)));
        }
    }
}

impl FluidPortRegistry {
    /// Ignoring self edges, each transfer descends a finite DAG. Each
    /// diagonal coefficient is strictly less than one, so the expected
    /// number of passes is finite. This says nothing about belt queues
    /// or finite-window service rates, which still require measurement.
    pub(crate) fn can_reclaim(
        &self,
        b: &BranchSpec,
        key: &str,
        bonus: impl Fn(&str) -> f64,
    ) -> bool {
        if !b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || self.changes_quality(&b.machine_modules)
            || b.beacon
                .as_ref()
                .is_some_and(|t| self.changes_quality(&t.modules_per_beacon))
            || key.contains('@')
            || b.recipe_quality != "normal"
        {
            return false;
        }
        let Some(rules) = self.reclamation.machines.get(&b.machine) else {
            return false;
        };
        let Some(slots) = self.buffer(16).and_then(|x| self.buffer_slots(x)) else {
            return false;
        };
        let mut visited = BTreeMap::new();
        let mut stack = vec![(key, false)];
        while let Some((item, leaving)) = stack.pop() {
            if leaving {
                visited.insert(item, true);
                continue;
            }
            if let Some(&closed) = visited.get(item) {
                if !closed {
                    return false;
                }
                continue;
            }
            if self.spoil_ticks(item).is_some() || visited.len() >= slots / 2 {
                return false;
            }
            let Some(Some(r)) = rules.get(item) else {
                return false;
            };
            let productivity = bonus(&r.recipe);
            if !productivity.is_finite() || r.returned * (1. + productivity.max(0.)) >= 1. - 1e-9 {
                return false;
            }
            visited.insert(item, false);
            stack.push((item, true));
            stack.extend(r.children.iter().map(|k| (k.as_str(), false)));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::BranchBeaconSpec;
    use serde_json::json;

    fn fixture() -> (Value, BranchSpec) {
        let d = json!({
            "container":{"vault":{"circuit_connector":{},"circuit_wire_max_distance":9,
                "collision_box":[[-0.35,-0.35],[0.35,0.35]],"inventory_size":16}},
            "item":{"vault":{"place_result":"vault"}},
            "module":{"refine":{"effect":{"quality":0.1}}},
            "furnace":{"mill":{
                "crafting_categories":["millable"],"energy_source":{"type":"electric"},
                "vector_to_place_result":[0,-1],"allowed_effects":["quality","speed"]
            }},
            "recipe":{
                "split":{"category":"millable","ingredients":[{"name":"part","amount":1}],
                    "results":[{"name":"flake","amount":2},{"name":"dust","amount":1}]},
                "abrade":{"category":"millable","ingredients":[{"name":"flake","amount":1}],
                    "results":[{"name":"dust","amount":1},{"name":"flake","amount":1,"probability":0.5}]},
                "fines":{"categories":["millable"],"ingredients":[{"name":"dust","amount":1}],
                    "results":[{"name":"dust","amount":1,"probability":0.25}]}
            }
        });
        let b = serde_json::from_value(json!({
            "index":0,"recipe":"split","recipe_quality":"normal","machine":"mill",
            "machine_quality":"normal","exact_machines":1.,"machine_count":1,"footprint":[4,2],
            "is_direct_drop":true,"machine_modules":[],"item_inputs":[["part",1.]],
            "item_outputs":[["flake",2.],["dust",1.]],"fluid_inputs":[],"fluid_outputs":[]
        }))
        .unwrap();
        (d, b)
    }

    #[test]
    fn automatic_furnace_must_close_every_descendant_after_productivity() {
        let (d, b) = fixture();
        let p = FluidPortRegistry::from_raw_dump(&d);
        assert!(p.can_reclaim(&b, "part", |r| if r == "abrade" { 0.99 } else { 0. }));
        assert!(!p.can_reclaim(&b, "part", |r| if r == "abrade" { 1. } else { 0. }));
        assert!(!p.can_reclaim(&b, "part", |r| if r == "fines" { 3. } else { 0. }));
        assert!(!p.can_reclaim(&b, "part@rare", |_| 0.));
        assert!(!p.can_reclaim(&b, "unknown", |_| 0.));
        let mut p = p;
        std::sync::Arc::make_mut(&mut p.reclamation).restrict(|r| r != "fines");
        assert!(!p.can_reclaim(&b, "part", |_| 0.));
    }

    #[test]
    fn unknown_cycles_and_mixed_signals_are_not_sinks() {
        let (d, mut b) = fixture();
        for (key, value) in [
            ("/recipe/fines/results/0/name", json!("part")),
            (
                "/recipe/fines/results/0",
                json!({"name":"oil","type":"fluid","amount":1}),
            ),
            (
                "/recipe/fines/results/0",
                json!({"name":"unhandled","amount":1}),
            ),
            ("/recipe/fines/ingredients/0/amount", json!(2)),
            (
                "/furnace/mill/allowed_effects",
                json!(["speed", "productivity"]),
            ),
            ("/furnace/mill/energy_source/type", json!("burner")),
            ("/container/vault/inventory_size", json!(1)),
        ] {
            let mut invalid = d.clone();
            *invalid.pointer_mut(key).unwrap() = value;
            assert!(
                !FluidPortRegistry::from_raw_dump(&invalid).can_reclaim(&b, "part", |_| 0.),
                "{key}"
            );
        }
        let mut two = d.clone();
        two["recipe"]["ambiguous"] = d["recipe"]["fines"].clone();
        assert!(!FluidPortRegistry::from_raw_dump(&two).can_reclaim(&b, "part", |_| 0.));
        let p = FluidPortRegistry::from_raw_dump(&d);
        b.machine_modules.push(("refine".into(), "normal".into()));
        assert!(!p.can_reclaim(&b, "part", |_| 0.));
        b.beacon = Some(BranchBeaconSpec {
            beacon: "aux".into(),
            quality: "normal".into(),
            count_per_machine: 1,
            share: 1.,
            geometry: None,
            modules_per_beacon: std::mem::take(&mut b.machine_modules),
        });
        assert!(!p.can_reclaim(&b, "part", |_| 0.));
    }
}
