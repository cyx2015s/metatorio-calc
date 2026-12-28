//! A standby loop can accept an item only if every possible product can
//! also be disposed of by that same automatic furnace. Use the actual
//! categories and item signals, never the spelling of a recipe or item.
use super::{FluidPortRegistry, output_distribution};
use crate::extract::BranchSpec;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Rule {
    slot: usize,
    recipe: String,
    products: BTreeMap<String, f64>,
    seconds: f64,
}

#[derive(Debug, Clone)]
struct Furnace {
    /// None is an ambiguous or unsupported input. A second matching
    /// recipe must not silently replace the first one.
    rules: BTreeMap<String, Option<Rule>>,
    productivity_floor: f64,
    forced_quality: bool,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Catalog {
    machines: Arc<BTreeMap<String, Furnace>>,
    // Only this mask changes with factory milestones. Never clone product maps.
    enabled: Vec<bool>,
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
                    let mut products = BTreeMap::new();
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
                        if n > 0. {
                            *products.entry(child.to_owned()).or_default() += n;
                        }
                    }
                    let slot = catalog.enabled.len();
                    catalog.enabled.push(true);
                    Some(Rule {
                        slot,
                        recipe: recipe.clone(),
                        products,
                        seconds: v["energy_required"].as_f64().unwrap_or(0.5),
                    })
                })();
                rules
                    .entry(item.to_owned())
                    .and_modify(|r| *r = None)
                    .or_insert(rule);
            }
            if !rules.is_empty() {
                let floor = |field: &str| {
                    furnace["effect_receiver"][field]["low"]
                        .as_f64()
                        .unwrap_or_default()
                        .max(0.)
                };
                Arc::make_mut(&mut catalog.machines).insert(
                    name.clone(),
                    Furnace {
                        rules,
                        productivity_floor: floor("productivity_limits"),
                        forced_quality: floor("quality_limits") > 0.,
                    },
                );
            }
        }
        catalog
    }

    pub(super) fn restrict(&mut self, allowed: impl Fn(&str) -> bool) {
        for furnace in self.machines.values() {
            for rule in furnace.rules.values().flatten() {
                self.enabled[rule.slot] &= allowed(&rule.recipe);
            }
        }
    }

    fn rule<'a>(&self, furnace: &'a Furnace, item: &str) -> Option<&'a Rule> {
        let rule = furnace.rules.get(item)?.as_ref()?;
        self.enabled[rule.slot].then_some(rule)
    }
}

/// Expected service per incoming item in a pair of automatic furnaces.
/// Only the first one takes external feed. Each product crosses to the
/// opposite furnace. Values bound the work from above when a recipe
/// ignores part of the productivity bonus. No queue stability is implied.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct ReclamationWork {
    /// Craft counts at the feed side and the opposite side, respectively.
    pub crafts: [f64; 2],
    /// Recipe time at unit crafting speed, excluding transport and switching.
    pub seconds: [f64; 2],
}

impl ReclamationWork {
    fn add(&mut self, q: f64, other: Self) {
        for i in 0..2 {
            self.crafts[i] += q * other.crafts[i];
            self.seconds[i] += q * other.seconds[i];
        }
    }

    fn scale(&mut self, q: f64) {
        for v in self.crafts.iter_mut().chain(&mut self.seconds) {
            *v *= q;
        }
    }
}

// W_i = t_i + sum_j M_ij W_j. Eliminate one material at a time using
// only positive terms. A pivot >= 1 is a non-decaying return, including
// returns through all previously eliminated materials. Test a witness
// against the original rows as well, so an unstable solve cannot turn
// a closed or amplifying component into an accepted disposal path.
fn finite_work(
    mut rows: Vec<BTreeMap<usize, f64>>,
    mut cost: Vec<ReclamationWork>,
) -> Option<ReclamationWork> {
    let original = rows.clone();
    for i in 0..rows.len() {
        let pivot = rows[i].remove(&i).unwrap_or(0.);
        if !pivot.is_finite() || pivot >= 1. - 1e-9 {
            return None;
        }
        let scale = 1. / (1. - pivot);
        cost[i].scale(scale);
        for v in rows[i].values_mut() {
            *v *= scale;
        }
        let known = cost[i];
        let (left, right) = rows.split_at_mut(i + 1);
        let reduced = &left[i];
        for (row, c) in right.iter_mut().zip(&mut cost[i + 1..]) {
            if let Some(coeff) = row.remove(&i) {
                c.add(coeff, known);
                for (&j, &v) in reduced {
                    *row.entry(j).or_default() += coeff * v;
                }
            }
        }
    }
    for i in (0..rows.len()).rev() {
        for (&j, &q) in &rows[i] {
            let w = cost[j];
            cost[i].add(q, w);
        }
    }
    for (i, row) in original.iter().enumerate() {
        let w = cost[i].crafts.iter().sum::<f64>();
        let future = row
            .iter()
            .map(|(&j, v)| v * cost[j].crafts.iter().sum::<f64>())
            .sum::<f64>();
        if !cost[i]
            .seconds
            .iter()
            .chain(&cost[i].crafts)
            .all(|n| n.is_finite() && *n >= 0.)
            || !(w >= 1. && future >= 0. && future + 1e-10 * w < w)
        {
            return None;
        }
    }
    cost.first().copied()
}

impl FluidPortRegistry {
    pub(crate) fn automatic_recipe(&self, machine: &str, key: &str) -> Option<&str> {
        let name = key.split('@').next()?;
        let furnace = self.reclamation.machines.get(machine)?;
        let rule = self.reclamation.rule(furnace, name)?;
        Some(&rule.recipe)
    }

    pub(crate) fn can_reclaim(
        &self,
        b: &BranchSpec,
        key: &str,
        bonus: impl Fn(&str) -> f64,
    ) -> bool {
        self.reclamation_work(b, key, bonus).is_some()
    }

    /// Follow every reachable solid output through the same automatic
    /// machine, accounting for technology productivity on every recipe.
    /// Returns no certificate for ambiguous, unavailable or non-decaying
    /// transfers. A certificate does not certify belt or inserter capacity.
    pub fn reclamation_work(
        &self,
        b: &BranchSpec,
        key: &str,
        bonus: impl Fn(&str) -> f64,
    ) -> Option<ReclamationWork> {
        if !b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || self.changes_quality(b)
            || key.contains('@')
            || b.recipe_quality != "normal"
        {
            return None;
        }
        let furnace = self.reclamation.machines.get(&b.machine)?;
        // This standby proof is for normal quality only. Keep automatic
        // recipe lookup available even if the loop cannot be certified.
        if furnace.forced_quality {
            return None;
        }
        let slots = self.buffer_slots(self.buffer(16)?)?;
        let mut keys = vec![key];
        let mut indices = BTreeMap::from([(key, 0)]);
        let mut rows = Vec::new();
        let mut cost = Vec::new();
        while rows.len() / 2 < keys.len() {
            let item = keys[rows.len() / 2];
            if self.spoil_ticks(item).is_some() || keys.len() > slots / 2 {
                return None;
            }
            let r = self.reclamation.rule(furnace, item)?;
            // Load excludes positive module and base productivity. A positive
            // receiver minimum still applies before research. Ignoring recipe
            // caps remains conservative for this upper bound on returns.
            let productivity = furnace.productivity_floor + bonus(&r.recipe);
            if !productivity.is_finite() {
                return None;
            }
            let mut row = BTreeMap::new();
            for (name, amount) in &r.products {
                let id = *indices.entry(name).or_insert_with(|| {
                    keys.push(name);
                    keys.len() - 1
                });
                row.insert(id, amount * (1. + productivity.max(0.)));
            }
            // Keep the two sides distinct even for self-returns. The
            // first machine must process fresh feed plus even returns.
            for side in 0..2 {
                rows.push(
                    row.iter()
                        .map(|(&id, &n)| (2 * id + (1 - side), n))
                        .collect(),
                );
                let mut load = ReclamationWork::default();
                load.crafts[side] = 1.;
                load.seconds[side] = r.seconds;
                cost.push(load);
            }
        }
        finite_work(rows, cost)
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
        let load = p.reclamation_work(&b, "dust", |_| 0.).unwrap();
        assert!((load.crafts[0] - 1. / (1. - 0.25 * 0.25)).abs() < 1e-10);
        assert!((load.crafts[1] - 0.25 * load.crafts[0]).abs() < 1e-10);
        assert!(p.can_reclaim(&b, "part", |r| if r == "abrade" { 0.99 } else { 0. }));
        assert!(!p.can_reclaim(&b, "part", |r| if r == "abrade" { 1. } else { 0. }));
        assert!(!p.can_reclaim(&b, "part", |r| if r == "fines" { 3. } else { 0. }));
        assert!(!p.can_reclaim(&b, "part@rare", |_| 0.));
        assert!(!p.can_reclaim(&b, "unknown", |_| 0.));
        let mut locked = p.clone();
        locked.reclamation.restrict(|r| r != "fines");
        assert!(!locked.can_reclaim(&b, "part", |_| 0.));
        locked.reclamation.restrict(|_| true);
        assert!(locked.automatic_recipe("mill", "dust").is_none());
        assert!(p.can_reclaim(&b, "part", |_| 0.));
    }

    #[test]
    fn receiver_floors_can_close_a_return_loop_or_change_its_quality() {
        let (mut d, b) = fixture();
        d["recipe"]["fines"]["results"][0]["probability"] = json!(0.8);
        let with_floor = |mut d: Value, field: &str, low: f64| {
            d["furnace"]["mill"]["effect_receiver"][field] = json!({"low": low});
            FluidPortRegistry::from_raw_dump(&d)
        };
        let critical = with_floor(d.clone(), "productivity_limits", 0.25);
        // 0.8 * (1 + 0.25) = 1 even before research.
        assert!(!critical.can_reclaim(&b, "dust", |_| 0.));
        let safe = with_floor(d.clone(), "productivity_limits", 0.125);
        let load = safe.reclamation_work(&b, "dust", |_| 0.).unwrap();
        assert!((load.crafts.iter().sum::<f64>() - 10.).abs() < 1e-10);
        assert!(!safe.can_reclaim(&b, "dust", |_| 0.125));
        let upgrades = with_floor(d, "quality_limits", 0.1);
        assert!(!upgrades.can_reclaim(&b, "dust", |_| 0.));
        assert_eq!(upgrades.automatic_recipe("mill", "dust"), Some("fines"));
    }

    fn typed_fixture() -> (Value, BranchSpec) {
        let (mut dump, b) = fixture();
        // The standalone port fixture needs no material tags. Passing a
        // complete dump through the typed store does.
        for recipe in dump["recipe"].as_object_mut().unwrap().values_mut() {
            for side in ["ingredients", "results"] {
                for item in recipe[side].as_array_mut().unwrap() {
                    item["type"] = "item".into();
                }
            }
        }
        dump["module"]["refine"]["hidden"] = true.into();
        dump["module"]["refine"]["category"] = "quality".into();
        (dump, b)
    }

    #[test]
    fn manual_logistics_cannot_unlock_a_downstream_reclamation_recipe() {
        use metatorio_core::Accessible;
        use metatorio_data::store::PrototypeStore;
        use metatorio_runtime::{
            AppDocument, FactoryDocument, FactoryId, Milestone, ProjectDocument, ProjectId, Runtime,
        };

        for has_arm in [true, false] {
            let (mut dump, b) = typed_fixture();
            if has_arm {
                // A locked logistics device must remain available in manual mode.
                dump["item"]["arm"] = json!({"place_result":"arm","stack_size":50});
                dump["inserter"] = json!({"arm":{
                    "pickup_position":[0,-1],"insert_position":[0,1],
                    "rotation_speed":0.03,"extension_speed":0.04,
                    "energy_source":{"type":"electric"}
                }});
            }
            let store = PrototypeStore::load(&dump).unwrap();
            let template = FluidPortRegistry::from_raw_dump(&dump);
            for unlocked in [true, false, true] {
                let mut project = ProjectDocument {
                    id: ProjectId(1),
                    context_id: Some("mill".into()),
                    factories: vec![FactoryDocument {
                        id: FactoryId(2),
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                project.settings.milestones = [
                    (Accessible::Item("vault".into()), true),
                    (Accessible::Entity("vault".into()), true),
                    (Accessible::Entity("arm".into()), false),
                    (Accessible::Recipe("split".into()), true),
                    (Accessible::Recipe("abrade".into()), true),
                    (Accessible::Recipe("fines".into()), unlocked),
                ]
                .into_iter()
                .map(|(node, unlocked)| Milestone { node, unlocked })
                .collect();
                let mut runtime = Runtime::from_document(AppDocument {
                    projects: vec![project],
                    ..Default::default()
                })
                .unwrap();
                runtime
                    .install_context("mill".into(), store.clone())
                    .unwrap();
                let snapshot = runtime
                    .solve_snapshot_inputs(ProjectId(1), FactoryId(2))
                    .unwrap();
                let access = snapshot.resolve_accessibility();
                assert_eq!(
                    access.is_accessible(&Accessible::Recipe("fines".into())),
                    unlocked
                );
                for manual in [false, true] {
                    let mut ports = template.clone();
                    let menu = crate::LogisticsCatalog::for_factory(
                        &snapshot, &mut ports, &access, manual,
                    );
                    assert_eq!(
                        menu.inserters.iter().any(|a| a.name == "arm"),
                        has_arm && manual
                    );
                    assert!(Arc::ptr_eq(&ports.physical, &template.physical));
                    assert!(Arc::ptr_eq(
                        &ports.reclamation.machines,
                        &template.reclamation.machines
                    ));
                    assert_eq!(ports.buffer(16), Some("vault"));
                    assert_eq!(ports.automatic_recipe("mill", "part"), Some("split"));
                    assert_eq!(
                        ports.automatic_recipe("mill", "dust"),
                        unlocked.then_some("fines"),
                        "has_arm={has_arm}, manual={manual}"
                    );
                    // Splitting a part emits dust. Losing its only sink invalidates
                    // the standby loop even when both upstream recipes are allowed.
                    assert_eq!(ports.can_reclaim(&b, "part", |_| 0.), unlocked);
                }
            }
        }
    }

    #[test]
    fn script_quality_prevents_a_normal_only_loop_even_with_empty_slots() {
        use metatorio_data::profile::{context_id, materialize};

        let (mut dump, b) = typed_fixture();
        dump["beacon"]["script"] = json!({
            "hidden":true, "module_slots":1, "distribution_effectivity":1.,
            "energy_source":{"type":"void"}
        });
        for accepts in [true, false] {
            dump["furnace"]["mill"]["effect_receiver"]["uses_beacon_effects"] = accepts.into();
            let raw = serde_json::to_vec(&dump).unwrap();
            let rules = json!({
                "version":2,"base_context":context_id(&raw),"save":"fixture","force":"player","revision":"1",
                "selections":[{"source":"demo","choice":"refine",
                    "reserved_modules":["refine"],"reserved_beacons":["script"],
                    "scripted_beacons":[{"machine":"mill","module":"refine","beacon":"script"}]
                }]
            });
            let effective = materialize(&raw, &rules.to_string()).unwrap();
            let p = FluidPortRegistry::from_raw_dump(&serde_json::from_slice(&effective).unwrap());
            assert_eq!(p.changes_quality(&b), accepts);
            assert_eq!(p.can_reclaim(&b, "dust", |_| 0.), !accepts);
        }
    }

    #[test]
    fn multi_item_returns_must_shrink_jointly_even_when_a_step_expands() {
        let (mut d, b) = fixture();
        // The names bear no relation to the entities or recipes in the game.
        d["recipe"]["split"]["results"] = json!([{"name":"flake","amount":2}]);
        d["recipe"]["split"]["energy_required"] = json!(2.);
        d["recipe"]["abrade"]["results"] = json!([{"name":"part","amount":1,"probability":0.2}]);
        d["recipe"]["abrade"]["energy_required"] = json!(1.);
        let p = FluidPortRegistry::from_raw_dump(&d);
        let work = p.reclamation_work(&b, "part", |_| 0.).unwrap();
        assert!((work.crafts.iter().sum::<f64>() - 5.).abs() < 1e-8);
        assert!((work.seconds.iter().sum::<f64>() - 4. / 0.6).abs() < 1e-8);
        assert!(!p.can_reclaim(&b, "part", |s| if s == "split" { 1.5 } else { 0. }));
        // Independent return paths can each shrink and still amplify in sum.
        d["recipe"]["split"]["results"] =
            json!([{"name":"flake","amount":2},{"name":"dust","amount":1}]);
        d["recipe"]["fines"]["results"] = json!([{"name":"part","amount":1,"probability":0.65}]);
        assert!(!FluidPortRegistry::from_raw_dump(&d).can_reclaim(&b, "part", |_| 0.));
        d["recipe"]["fines"]["results"][0]["probability"] = json!(0.55);
        assert!(FluidPortRegistry::from_raw_dump(&d).can_reclaim(&b, "part", |_| 0.));
    }

    #[test]
    fn only_unique_enabled_single_item_recipes_can_switch() {
        let (mut d, _) = fixture();
        let p = FluidPortRegistry::from_raw_dump(&d);
        assert_eq!(p.automatic_recipe("mill", "part"), Some("split"));
        assert_eq!(p.automatic_recipe("assembler", "part"), None);
        d["recipe"]["also-split"] = d["recipe"]["split"].clone();
        let p = FluidPortRegistry::from_raw_dump(&d);
        assert_eq!(p.automatic_recipe("mill", "part"), None);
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
