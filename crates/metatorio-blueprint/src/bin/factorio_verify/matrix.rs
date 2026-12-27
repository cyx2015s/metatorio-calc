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
    // Fixed variants are solid-only unless explicitly selecting recipes
    // with fluid inputs. Keep the two populations disjoint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    require_fluid_input: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    no_research_bonuses: bool,
    pub platform_tile: Option<String>,
    belt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    belt_stack_size: Option<u32>,
    underground: Option<String>,
    splitter: Option<String>,
    pole: String,
    inserter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inserter_quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pole_quality: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Variant {
    id: String,
    machine: String,
    load: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fuel: Option<String>,
}

/// Preserve demand even if no layout or machine port can be routed.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Topology {
    machine: String,
    footprint: Option<(i32, i32)>,
    inputs_per_sec: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fluid_inputs_per_sec: BTreeMap<String, f64>,
    output_per_sec: f64,
    min_input_belts: usize,
    min_output_belts: usize,
}

// Fixed variants bypass the auto-planner's environmental filter. Find
// a matching lab pad without changing the set of recipes under test.
#[derive(Debug, PartialEq)]
pub(super) enum LabSite {
    Planet(String),
    Surface(String),
}

fn lab_site(store: &PrototypeStore, recipe: &str, machine: &str) -> Option<LabSite> {
    use metatorio_core::planet::{surface_condition_satisfied, surface_properties_of};
    use metatorio_data::{EntityComponent, RecipeComponent, store::PrototypeGroup};

    let recipe = store
        .get(PrototypeGroup::Recipe, recipe)?
        .component::<RecipeComponent>()?;
    let machine = store.entity(machine)?.component::<EntityComponent>()?;
    let accepts = |properties: &BTreeMap<String, f64>| {
        surface_condition_satisfied(store, &recipe.surface_conditions, properties)
            && surface_condition_satisfied(store, &machine.surface_conditions, properties)
    };
    // Some mods define no planets. In that case an ordinary lab still
    // has the surface-property defaults.
    let default = surface_properties_of(store, Some("nauvis"), None).unwrap_or_default();
    if accepts(&default) {
        return Some(LabSite::Planet("nauvis".into()));
    }
    for group in [PrototypeGroup::Planet, PrototypeGroup::Surface] {
        let name = store
            .group(group)
            .map(|r| &r.identity().name)
            .filter(|name| {
                let props = if group == PrototypeGroup::Planet {
                    surface_properties_of(store, Some(name), None)
                } else {
                    surface_properties_of(store, None, Some(name))
                };
                props.as_ref().is_some_and(accepts)
            })
            .min();
        if let Some(name) = name {
            return Some(if group == PrototypeGroup::Planet {
                LabSite::Planet(name.to_string())
            } else {
                LabSite::Surface(name.to_string())
            });
        }
    }
    None
}

pub(super) struct Case {
    pub site: Option<LabSite>,
    slug: String,
    inputs: BTreeMap<String, f64>,
    fluids: Vec<(String, i32, f64)>,
    fuel: Option<String>,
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
        let mut fluid_inputs_per_sec = BTreeMap::new();
        for (name, _, amount) in &self.fluids {
            *fluid_inputs_per_sec.entry(name.clone()).or_insert(0.) += amount * scale;
        }
        Topology {
            fluid_inputs_per_sec,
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

    pub fn surface(&self) -> Option<&str> {
        match &self.site {
            Some(LabSite::Surface(name)) => Some(name),
            _ => None,
        }
    }

    pub fn config(&self) -> ScenarioConfig<'_> {
        let mut cfg = ScenarioConfig::default_nauvis(&self.slug, &self.recipe);
        if let Some(LabSite::Planet(name) | LabSite::Surface(name)) = &self.site {
            cfg.planet = name;
        }
        cfg.plan_without_planet = self.surface().is_some();
        cfg.fixed_recipes.push((&self.recipe, &self.machine));
        cfg.targets.push((&self.product, self.target));
        cfg.external_items = self.inputs.keys().map(String::as_str).collect();
        cfg.external_fluids = self
            .fluids
            .iter()
            .map(|(name, temp, _)| (name.as_str(), [*temp; 2]))
            .collect();
        cfg.fuel = self.fuel.as_deref();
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
            if spec.require_fluid_input || spec.no_research_bonuses {
                return Err("fixed-variant flags cannot be combined with auto_plan (set no_research_bonuses inside auto_plan)".into());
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
        self.no_research_bonuses
            || self
                .auto_plan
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
        let stack = self.belt_stack_size.unwrap_or(1);
        let (mut options, _) =
            LayoutOptions::from_catalog(catalog, Some(&self.belt), stack, Some(&self.pole));
        if options.belt_stack_size != stack || (stack > 1 && self.no_research_bonuses()) {
            return Err(format!("unavailable belt stack size: {stack}"));
        }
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
        options.set_logistics_qualities(
            catalog,
            self.inserter_quality.as_deref(),
            self.pole_quality.as_deref(),
        )?;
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
        Ok(fixed
            .iter()
            .map(|case| {
                let mut cfg = case.config();
                cfg.no_research_bonuses = self.no_research_bonuses;
                cfg
            })
            .collect())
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
            if !name.starts_with(&self.recipe_prefix) || !eligible(r, self.require_fluid_input) {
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
                    fuel: variant
                        .fuel
                        .as_ref()
                        .map(|item| metatorio_core::Fuel::Item {
                            item: super::IdWithQuality::new(item, "normal"),
                        }),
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
                // Pin each external fluid to the lower end of the admissible
                // temperature interval, as a physical inlet needs one value.
                let fluids = flows
                    .iter()
                    .filter_map(|(k, rate)| match k {
                        super::DualVar::Fluid { name, temperature } => {
                            Some((name.clone(), temperature[0], -rate * variant.load))
                        }
                        _ => None,
                    })
                    .collect();
                let inputs = flows
                    .into_iter()
                    .filter_map(|(k, rate)| match k {
                        super::DualVar::Item(item) if rate < 0. => {
                            Some((item.id, -rate * variant.load))
                        }
                        _ => None,
                    })
                    .collect();
                cases.push(Case {
                    site: lab_site(store, name, &variant.machine),
                    slug,
                    machine: variant.machine.clone(),
                    product: product.to_owned(),
                    recipe: name.to_owned(),
                    target,
                    inputs,
                    fluids,
                    fuel: variant.fuel.clone(),
                });
            }
        }
        if cases.is_empty() {
            return Err("matrix has no common deterministic item-output recipes".into());
        }
        Ok(cases)
    }
}

fn eligible(recipe: &Value, require_fluid_input: bool) -> bool {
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
                && items.iter().any(|i| i["type"] == "fluid") == require_fluid_input
                && items.iter().all(|i| {
                    i["type"] == "fluid" || (i["type"] == "item" && i["name"] != product["name"])
                })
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
        assert_eq!(cases[0].config().planet, "nauvis");
        let site = |r| lab_site(&store, r, "assembling-machine-3");
        assert_eq!(site("biochamber"), Some(LabSite::Planet("gleba".into())));
        assert_eq!(
            site("electromagnetic-plant"),
            Some(LabSite::Planet("fulgora".into()))
        );
        assert_eq!(
            site("space-science-pack"),
            Some(LabSite::Surface("space-platform".into()))
        );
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
    fn wet_and_dry_groups_exclude_random_and_self_consuming_recipes() {
        let mut recipe = json!({"ingredients":[{"name":"x","type":"item"}],"results":[{"name":"y","type":"item","amount":1}]});
        assert!(eligible(&recipe, false));
        assert!(!eligible(&recipe, true));
        recipe["results"][0]["probability"] = json!(0.5);
        assert!(!eligible(&recipe, false));
        recipe["results"][0]["probability"] = json!(1.);
        recipe["ingredients"][0]["type"] = json!("fluid");
        assert!(!eligible(&recipe, false));
        assert!(eligible(&recipe, true));
        recipe["results"][0]["probability"] = json!(0.5);
        assert!(!eligible(&recipe, true));
        recipe["results"][0]["probability"] = json!(1.);
        recipe["ingredients"][0] = json!({"name":"y","type":"item"});
        assert!(!eligible(&recipe, false));
    }

    #[cfg(feature = "highs")]
    #[test]
    fn fixed_variants_supply_utilities_and_empty_a_short_hatching_input() {
        let dump =
            super::super::environment::read_json(Path::new(super::super::DEFAULT_DUMP)).unwrap();
        let store = PrototypeStore::load(&dump).unwrap();
        let ports = super::super::FluidPortRegistry::from_raw_dump(&dump);
        let catalog = LogisticsCatalog::from_store(&store, &ports, None);
        for (recipe, location) in [
            ("cryogenic-plant", "aquilo"),
            ("biolab", "nauvis"),
            ("space-science-pack", "space-platform"),
        ] {
            let spec: Matrix = serde_json::from_value(json!({
                "recipe_prefix": recipe, "belt": "express-transport-belt", "pole": "medium-electric-pole",
                "inserter": "fast-inserter",
                "variants": [{"id":"fixed","machine":"assembling-machine-3","load":1.}]
            })).unwrap();
            let mut fixed = vec![];
            let cases = spec.scenarios(&dump, &store, &mut fixed).unwrap();
            let cfg = cases.iter().find(|case| case.name == recipe).unwrap();
            assert_eq!(cfg.planet, location);
            let mut rt =
                super::super::Runtime::from_document(super::super::build_doc(cfg)).unwrap();
            rt.install_context("demo".into(), store.clone());
            let solve = super::super::solve_case(&mut rt, cfg).unwrap();
            let project = &rt.state.document().projects[0];
            let factory = &project.factories[0];
            let mut game = metatorio_runtime::solve::make_game_state(&store, project);
            metatorio_runtime::solve::apply_environment_to_game_state(
                &store,
                &mut game,
                factory.settings.planet.as_deref(),
                factory.settings.surface.as_deref(),
            );
            let bp = super::super::build_factory_blueprint(
                factory,
                &solve.status,
                &store,
                &ports,
                &game,
                &spec.logistics(&catalog).unwrap(),
            )
            .unwrap();
            // Keep all of the original layout checks on all three planets.
            // Importing Heat pays the operating cost, not a physical heat
            // connection. The native Aquilo case has a further obligation.
            let verified = &bp.verification;
            assert!(verified.routing_passed(), "{recipe}: {verified:?}");
            let issues = super::super::verification_issues(verified);
            if location == "aquilo" {
                assert!(game.entities_require_heating);
                assert!(!verified.passed);
                assert_eq!(
                    verified.unverified,
                    ["当前表面的设备需要防冻供暖，蓝图未布置或验证供暖热网。"]
                );
                assert_eq!(issues, verified.unverified);
            } else {
                assert!(verified.passed, "{recipe}: {verified:?}");
                assert!(issues.is_empty(), "{issues:?}");
            }
            if recipe == "biolab" {
                let meters = &bp.layout_report.metered_inputs;
                assert_eq!(meters.len(), 1);
                assert_eq!(meters[0].item, "biter-egg");
                assert!(meters[0].terminal);
                assert_eq!(meters[0].limit, 1);
            }
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn slow_hands_and_wet_perishables_still_use_minimum_external_belts() {
        let dump =
            super::super::environment::read_json(Path::new(super::super::DEFAULT_DUMP)).unwrap();
        let store = PrototypeStore::load(&dump).unwrap();
        let ports = super::super::FluidPortRegistry::from_raw_dump(&dump);
        let catalog = LogisticsCatalog::from_store(&store, &ports, None);
        for (recipe, machine, wet, fuel) in [
            ("hazard-concrete", "assembling-machine-1", false, None),
            ("captive-biter-spawner", "cryogenic-plant", true, None),
            (
                "rocket-fuel-from-jelly",
                "biochamber",
                true,
                Some("nutrients"),
            ),
        ] {
            let spec: Matrix = serde_json::from_value(json!({
                "recipe_prefix":recipe,
                "belt":if wet {"express-transport-belt"}else{"transport-belt"},
                "pole":if wet {"medium-electric-pole"}else{"small-electric-pole"},
                "inserter":if wet {"fast-inserter"}else{"inserter"},
                "require_fluid_input":wet, "no_research_bonuses":!wet,
                "variants":[{"id":"fixed","machine":machine,"load":1.,"fuel":fuel}]
            }))
            .unwrap();
            let mut fixed = vec![];
            let specs = spec.scenarios(&dump, &store, &mut fixed).unwrap();
            let cfg = &specs[0];
            let mut rt =
                super::super::Runtime::from_document(super::super::build_doc(cfg)).unwrap();
            rt.install_context("demo".into(), store.clone());
            let solve = super::super::solve_case(&mut rt, cfg).unwrap();
            let project = &rt.state.document().projects[0];
            let options = spec.logistics(&catalog).unwrap();
            let game = metatorio_runtime::solve::make_game_state(&store, project);
            let bp = super::super::build_factory_blueprint(
                &project.factories[0],
                &solve.status,
                &store,
                &ports,
                &game,
                &options,
            )
            .unwrap();
            assert!(bp.verification.passed);
            let layout = &bp.layout_report;
            let budget = metatorio_blueprint::boundary::measure(&bp.plan, layout, &options);
            assert!(budget.is_minimal());
            assert_eq!(budget.actual_belts, 4);
            assert!(
                (bp.plan
                    .branches
                    .iter()
                    .map(|b| b.exact_machines)
                    .sum::<f64>()
                    - 1.)
                    .abs()
                    < 1e-7
            );
            assert!(layout.unmetered_inputs.is_empty());
            if !wet {
                assert!(layout.additional_machines > 0);
                assert_eq!((budget.input_ports, budget.output_ports), (2, 2));
                assert_eq!(bp.plan.target_outputs[0].1, 20.);
            } else if let Some(key) = fuel {
                assert!(bp.plan.inferred_fuels.is_empty());
                assert!(
                    bp.plan
                        .external_items
                        .iter()
                        .any(|(k, r)| k == key && (*r - 0.25).abs() < 1e-8)
                );
            } else {
                assert!(layout.metered_inputs.iter().any(|m| m.item == "biter-egg"));
            }
        }
    }

    #[test]
    fn fixed_wet_probe_preserves_fluid_temperature_and_belt_counts() {
        let spec: Matrix = serde_json::from_value(json!({
            "recipe_prefix":"electric-engine-unit", "belt":"transport-belt", "pole":"small-electric-pole",
            "require_fluid_input": true, "no_research_bonuses":true,
            "variants":[{"id":"wet","machine":"assembling-machine-3","load":1.}]
        })).unwrap();
        let dump =
            super::super::environment::read_json(Path::new(super::super::DEFAULT_DUMP)).unwrap();
        let store = PrototypeStore::load(&dump).unwrap();
        let mut fixed = vec![];
        let cases = spec.scenarios(&dump, &store, &mut fixed).unwrap();
        assert_eq!(cases.len(), 1);
        assert!(spec.no_research_bonuses() && cases[0].no_research_bonuses);
        assert_eq!(cases[0].external_fluids, [("lubricant", [25, 25])]);
        let t = cases[0].probe.unwrap().topology(&store, 2., 15.);
        assert_eq!(t.min_input_belts, 2);
        assert_eq!(t.fluid_inputs_per_sec["lubricant"], 3.75);
    }
}
