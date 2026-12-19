//! Compare either fixed machine variants or auto-planned demands.
//! Keep the denominator independent of synthesis success.
use super::{LayoutOptions, LogisticsCatalog, PrototypeStore, ScenarioConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(super) struct Provenance {
    pub spec: Matrix,
    pub dump_hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Matrix {
    #[serde(default)]
    recipe_prefix: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    variants: Vec<Variant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_plan: Option<super::autoplanning::Suite>,
    #[serde(default)]
    pub enable_recipes: bool,
    pub platform_tile: Option<String>,
    belt: String,
    underground: Option<String>,
    splitter: Option<String>,
    pole: String,
    inserter: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Variant {
    id: String,
    machine: String,
    load: f64,
}

/// Preserve demand even if no layout or machine port can be routed.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Topology {
    machine: String,
    footprint: Option<(i32, i32)>,
    inputs_per_sec: BTreeMap<String, f64>,
    output_per_sec: f64,
    min_input_belts: usize,
    min_output_belts: usize,
}

pub(super) struct Case {
    slug: String,
    inputs: BTreeMap<String, f64>,
    product: String,
    target: f64,
    recipe: String,
    machine: String,
}

impl Case {
    pub fn topology(&self, store: &PrototypeStore, scale: f64, speed: f64) -> Topology {
        use metatorio_blueprint::boundary::minimum;
        let inputs_per_sec: BTreeMap<_, _> = self
            .inputs
            .iter()
            .map(|(id, rate)| (id.clone(), rate * scale))
            .collect();
        Topology {
            machine: self.machine.clone(),
            footprint: metatorio_blueprint::catalog::entity_footprint_from_store(
                store,
                &self.machine,
            ),
            min_input_belts: inputs_per_sec.values().map(|&r| minimum(r, speed)).sum(),
            min_output_belts: minimum(self.target * scale, speed),
            inputs_per_sec,
            output_per_sec: self.target * scale,
        }
    }

    pub fn config(&self) -> ScenarioConfig<'_> {
        let mut cfg = ScenarioConfig::default_nauvis(&self.slug, &self.recipe);
        cfg.fixed_recipes.push((&self.recipe, &self.machine));
        cfg.targets.push((&self.product, self.target));
        cfg.external_items = self.inputs.keys().map(String::as_str).collect();
        cfg.probe = Some(self);
        cfg
    }
}

pub(super) fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Matrix {
    pub fn load(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut spec: Self = serde_json::from_value(super::environment::read_json(path)?)?;
        if let Some(plan) = &mut spec.auto_plan {
            if !spec.variants.is_empty() || !spec.recipe_prefix.is_empty() {
                return Err("auto_plan cannot be combined with variants or recipe_prefix".into());
            }
            plan.expand_variants()?;
            return Ok(spec);
        }
        let mut ids = BTreeSet::new();
        if spec.variants.is_empty()
            || spec.variants.iter().any(|v| {
                !valid_slug(&v.id)
                    || !ids.insert(v.id.to_ascii_lowercase())
                    || !v.load.is_finite()
                    || v.load <= 0.
            })
        {
            return Err("expected unique variant IDs and finite positive machine loads".into());
        }
        Ok(spec)
    }

    pub fn no_research_bonuses(&self) -> bool {
        self.auto_plan
            .as_ref()
            .is_some_and(|p| p.no_research_bonuses)
    }

    pub fn logistics(&self, catalog: &LogisticsCatalog) -> Result<LayoutOptions, String> {
        catalog
            .belt_by_name(&self.belt)
            .ok_or_else(|| format!("unavailable belt: {}", self.belt))?;
        catalog
            .pole_by_name(&self.pole)
            .ok_or_else(|| format!("unavailable pole: {}", self.pole))?;
        let (mut options, _) =
            LayoutOptions::from_catalog(catalog, Some(&self.belt), 1, Some(&self.pole));
        catalog.apply_belt_parts(
            &mut options,
            self.underground.as_deref(),
            self.splitter.as_deref(),
        )?;
        if let Some(name) = &self.inserter {
            if !catalog
                .inserters
                .iter()
                .any(|i| i.name == *name && i.reach == 1)
            {
                return Err(format!("unavailable short inserter: {name}"));
            }
            options.inserter_name.clone_from(name);
        }
        if self.no_research_bonuses() {
            options.tech_bonuses = Default::default();
        }
        options.include_port_labels = false;
        options.include_sandbox_io = false;
        Ok(options)
    }

    pub fn scenarios<'a>(
        &'a self,
        dump: &Value,
        store: &PrototypeStore,
        fixed: &'a mut Vec<Case>,
    ) -> Result<Vec<ScenarioConfig<'a>>, String> {
        if let Some(tile) = &self.platform_tile
            && dump["tile"][tile].is_null()
        {
            return Err(format!("unknown platform tile: {tile}"));
        }
        if let Some(plan) = &self.auto_plan {
            return plan.scenarios(store);
        }
        *fixed = self.cases(dump, store)?;
        Ok(fixed.iter().map(Case::config).collect())
    }

    fn cases(&self, dump: &Value, store: &PrototypeStore) -> Result<Vec<Case>, String> {
        let mut machines = Vec::new();
        for v in &self.variants {
            let machine = &dump["assembling-machine"][&v.machine];
            let categories = machine["crafting_categories"]
                .as_array()
                .ok_or_else(|| format!("unknown assembling machine: {}", v.machine))?;
            machines.push((v, categories));
        }
        let mut cases = vec![];
        let mut slugs = BTreeSet::new();
        for (name, r) in dump["recipe"].as_object().ok_or("missing recipes")? {
            if !name.starts_with(&self.recipe_prefix) || !eligible(r) {
                continue;
            }
            if !machines.iter().all(|(_, cats)| {
                cats.iter().any(|c| {
                    r["categories"].as_array().map_or_else(
                        || c == r["category"].as_str().unwrap_or("crafting"),
                        |rc| rc.contains(c),
                    )
                })
            }) {
                continue;
            }

            for (variant, _) in &machines {
                let slug = format!("{}_{}", variant.id, name);
                if !valid_slug(&slug) || !slugs.insert(slug.to_ascii_lowercase()) {
                    return Err(format!("invalid or duplicate case filename: {slug}"));
                }
                let recipe = super::RecipeMechanic {
                    machine: super::IdWithQuality::new(&variant.machine, "normal"),
                    recipe: super::IdWithQuality::new(name, "normal"),
                    ..Default::default()
                };
                let (flows, outputs) = metatorio_core::expand::recipe_port_flows(
                    &recipe,
                    &metatorio_core::Context::new(store, &Default::default()),
                )
                .ok_or_else(|| format!("cannot expand {slug}"))?;
                let product = r["results"][0]["name"]
                    .as_str()
                    .ok_or("missing product name")?;
                let target = outputs
                    .into_iter()
                    .find_map(|(k, rate)| {
                        (k == super::DualVar::Item(super::IdWithQuality::new(product, "normal")))
                            .then_some(rate * variant.load)
                    })
                    .filter(|rate| rate.is_finite() && *rate > 0.)
                    .ok_or_else(|| format!("no positive product rate: {slug}"))?;
                let inputs = flows
                    .into_iter()
                    .filter_map(|(k, rate)| match k {
                        super::DualVar::Item(item) => Some((item.id, -rate * variant.load)),
                        _ => None,
                    })
                    .collect();
                cases.push(Case {
                    slug,
                    machine: variant.machine.clone(),
                    product: product.to_owned(),
                    recipe: name.to_owned(),
                    target,
                    inputs,
                });
            }
        }
        if cases.is_empty() {
            return Err("matrix has no common deterministic solid recipes".into());
        }
        Ok(cases)
    }
}

fn eligible(recipe: &Value) -> bool {
    let Some([product]) = recipe["results"].as_array().map(Vec::as_slice) else {
        return false;
    };
    recipe["hidden"] != true
        && product["type"] == "item"
        && product["amount"].is_number()
        && product["probability"].as_f64().unwrap_or(1.) == 1.
        && product["shared_probability"].is_null()
        && recipe["ingredients"].as_array().is_some_and(|items| {
            !items.is_empty()
                && items
                    .iter()
                    .all(|i| i["type"] == "item" && i["name"] != product["name"])
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deterministic_item_matrix_uses_shared_categories_and_loaded_rate() {
        let spec: Matrix = serde_json::from_value(json!({
            "recipe_prefix":"iron-gear-wheel", "belt":"transport-belt", "pole":"medium-electric-pole",
            "variants":[{"id":"full","machine":"assembling-machine-3","load":1.},
                       {"id":"half","machine":"assembling-machine-3","load":0.5}]
        })).unwrap();
        let mut dump =
            super::super::environment::read_json(Path::new(super::super::DEFAULT_DUMP)).unwrap();
        let store = PrototypeStore::load(&dump).unwrap();
        let cases = spec.cases(&dump, &store).unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].config().external_items, ["iron-plate"]);
        assert_eq!(
            cases[0].config().fixed_recipes,
            [("iron-gear-wheel", "assembling-machine-3")]
        );
        let t = cases[0].topology(&store, 2., 8.);
        assert_eq!(t.inputs_per_sec["iron-plate"], 10.);
        assert_eq!((t.min_input_belts, t.min_output_belts), (2, 1));
        assert_eq!(cases[0].target, 2.5);
        assert_eq!(cases[1].target, 1.25);
        dump["recipe"]["iron-gear-wheel"]["categories"] = json!(["unavailable"]);
        assert!(spec.cases(&dump, &store).is_err());
    }

    #[test]
    fn random_fluid_and_self_consuming_recipes_are_outside_this_matrix() {
        let mut recipe = json!({"ingredients":[{"name":"x","type":"item"}],"results":[{"name":"y","type":"item","amount":1}]});
        assert!(eligible(&recipe));
        recipe["results"][0]["probability"] = json!(0.5);
        assert!(!eligible(&recipe));
        recipe["results"][0]["probability"] = json!(1.);
        recipe["ingredients"][0]["type"] = json!("fluid");
        assert!(!eligible(&recipe));
        recipe["ingredients"][0] = json!({"name":"y","type":"item"});
        assert!(!eligible(&recipe));
    }
}
