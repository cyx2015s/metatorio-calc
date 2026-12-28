//! Demand-driven matrices use the same planner as an empty desktop factory.
//! Only supply and desired products are prescribed. No recipe is preselected.
use super::{Mechanic, PrototypeStore, ScenarioConfig, matrix::valid_slug};
use metatorio_data::{Temperature, store::PrototypeGroup};
use metatorio_runtime::solve::{FactoryFrame, SolveResult, mechanic_usage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Suite {
    free_items: Vec<String>,
    /// Apply the desktop factory's strict output balance to the
    /// planner. Surplus materials require actual consumers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    strict_sink: bool,
    #[serde(default)]
    free_fluids: BTreeMap<String, [Temperature; 2]>,
    machine_preferences: Option<Vec<String>>,
    /// The product quality stays normal. Equipment and its modules use the
    /// requested quality, just like the planner's major quality setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    equipment_quality: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    modules: Vec<String>,
    /// Exact research bonuses, before machine effects. An explicit map
    /// disables automatic research estimates for all other recipes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_productivity: Option<BTreeMap<String, f64>>,
    /// Keep the requested recipes available while using only the machines'
    /// base yields and the unresearched inserter hand sizes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_research_bonuses: bool,
    /// Keep fixed-planet comparison plans reproducible even when played
    /// on an SE orbit. Opt in for prototypes not present on any planet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan_without_planet: bool,
    /// Repeat each ordinary demand with the same tower offered to the
    /// planner. Only the generated variant gets a leading 'b' on its ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    also_with_beacon: Option<Tower>,
    demands: Vec<Demand>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Demand {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    beacon: Option<Tower>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    se_orbit: bool,
    /// A real surface with planetary recipe restrictions, e.g. Gleba.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    planet: Option<String>,
    targets: BTreeMap<String, f64>,
}

/// Offer the planner a fully populated tower. The
/// resulting solution records actual coverage, including omitted towers.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Tower {
    name: String,
    module: String,
    strategy: super::BeaconLayoutStrategy,
}

impl Tower {
    fn plan(&self, store: &PrototypeStore, quality: &str) -> Result<super::AutoBeaconPlan, String> {
        use super::{
            AutoBeaconPlan, BeaconConfig, BeaconLayoutStrategy, IdWithQuality, ModuleConfig,
        };
        use metatorio_runtime::beacon_strategy::effective_beacon_module_slots;

        if self.strategy == BeaconLayoutStrategy::Custom {
            return Err("matrix towers require an automatic placement strategy".into());
        }
        let beacon = IdWithQuality::new(&self.name, quality);
        let slots = effective_beacon_module_slots(store, &beacon);
        if slots == 0
            || store
                .entity(&self.name)
                .and_then(|e| e.component::<metatorio_data::BeaconComponent>())
                .is_none()
        {
            return Err(format!("unknown tower or no slots: {}", self.name));
        }
        if store
            .get(PrototypeGroup::Item, &self.module)
            .and_then(|e| e.component::<metatorio_data::ModuleComponent>())
            .is_none()
        {
            return Err(format!("unknown tower module: {}", self.module));
        }
        Ok(AutoBeaconPlan {
            strategy: self.strategy,
            module_config: ModuleConfig {
                modules: vec![],
                beacons: vec![BeaconConfig {
                    beacon,
                    count: 1,
                    share: 1.,
                    modules: vec![(IdWithQuality::new(&self.module, quality), slots)],
                }],
            },
        })
    }
}

impl Suite {
    pub fn expand_variants(&mut self) -> Result<(), String> {
        if let Some(tower) = self.also_with_beacon.take() {
            let len = self.demands.len();
            for i in 0..len {
                let mut variant = self.demands[i].clone();
                if variant.beacon.is_some() {
                    return Err(
                        "also_with_beacon requires demands without individual beacons".into(),
                    );
                }
                variant.id.insert(0, 'b');
                variant.beacon = Some(tower.clone());
                self.demands.push(variant);
            }
        }
        self.validate()
    }

    pub fn se_orbit(&self, id: &str) -> bool {
        self.demands.iter().any(|d| d.id == id && d.se_orbit)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        let free: BTreeSet<_> = self.free_items.iter().collect();
        if self.demands.is_empty() || free.len() != self.free_items.len() {
            return Err("auto_plan requires demands and distinct free_items".into());
        }
        for (fluid, [lo, hi]) in &self.free_fluids {
            if lo > hi {
                return Err(format!("reversed temperature range for {fluid}"));
            }
        }
        for d in &self.demands {
            if !valid_slug(&d.id) || !ids.insert(d.id.to_ascii_lowercase()) {
                return Err(format!("invalid or duplicate demand ID: {}", d.id));
            }
            if d.targets.is_empty() {
                return Err(format!("{}: missing targets", d.id));
            }
            for (item, &rate) in &d.targets {
                if free.contains(item)
                    || item
                        .strip_prefix("fluid:")
                        .is_some_and(|key| self.free_fluids.contains_key(key))
                    || !rate.is_finite()
                    || rate <= 0.
                {
                    return Err(format!(
                        "{}: {item} must have a finite positive rate and cannot be a free input",
                        d.id
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn scenarios(&self, store: &PrototypeStore) -> Result<Vec<ScenarioConfig<'_>>, String> {
        let quality = self.equipment_quality.as_deref().unwrap_or("normal");
        if self.equipment_quality.is_some() && store.get(PrototypeGroup::Quality, quality).is_none()
        {
            return Err(format!("unknown equipment quality in auto_plan: {quality}"));
        }
        for module in &self.modules {
            if store
                .item(module)
                .and_then(|m| m.component::<metatorio_data::ModuleComponent>())
                .is_none()
            {
                return Err(format!("unknown machine module in auto_plan: {module}"));
            }
        }
        if let Some(overrides) = &self.recipe_productivity {
            for (name, bonus) in overrides {
                if store.get(PrototypeGroup::Recipe, name).is_none()
                    || !bonus.is_finite()
                    || *bonus < 0.
                {
                    return Err(format!(
                        "invalid recipe productivity in auto_plan: {name}={bonus}"
                    ));
                }
            }
        }
        let products = self.demands.iter().flat_map(|d| d.targets.keys());
        for item in self
            .free_items
            .iter()
            .chain(products.filter(|k| !k.starts_with("fluid:")))
        {
            if store.item(item).is_none() {
                return Err(format!("unknown item in auto_plan: {item}"));
            }
        }
        for fluid in self.free_fluids.keys() {
            if store.get(PrototypeGroup::Fluid, fluid).is_none() {
                return Err(format!("unknown fluid in auto_plan: {fluid}"));
            }
        }
        if let Some(machines) = &self.machine_preferences {
            for name in machines {
                if store.entity(name).is_none() {
                    return Err(format!("unknown machine preference in auto_plan: {name}"));
                }
            }
        }
        let mut scenarios = Vec::with_capacity(self.demands.len());
        for demand in &self.demands {
            let mut cfg = ScenarioConfig::default_nauvis(&demand.id, &demand.id);
            if let Some(planet) = &demand.planet {
                if demand.se_orbit || store.get(PrototypeGroup::Planet, planet).is_none() {
                    return Err(format!(
                        "{}: invalid planet or orbit selection: {planet}",
                        demand.id
                    ));
                }
                cfg.planet = planet;
            }
            cfg.free_imports = true;
            for name in demand
                .targets
                .keys()
                .filter_map(|k| k.strip_prefix("fluid:"))
            {
                let fluid = store
                    .get(PrototypeGroup::Fluid, name)
                    .and_then(|r| r.component::<metatorio_data::FluidComponent>())
                    .ok_or_else(|| format!("unknown fluid target in auto_plan: {name}"))?;
                let temperature = Temperature::new(fluid.default_temperature)
                    .ok_or_else(|| format!("non-finite default temperature for {name}"))?;
                cfg.target_temperatures.insert(name, temperature.point());
            }
            if let Some(tower) = &demand.beacon {
                cfg.beacons.push(tower.plan(store, quality)?);
            }
            cfg.equipment_quality = quality;
            cfg.modules = self.modules.iter().map(String::as_str).collect();
            cfg.recipe_productivity = self.recipe_productivity.as_ref();
            cfg.strict_sink = self.strict_sink;
            cfg.plan_without_planet = self.plan_without_planet && demand.se_orbit;
            cfg.no_research_bonuses = self.no_research_bonuses;
            cfg.external_items = self.free_items.iter().map(String::as_str).collect();
            cfg.external_fluids = self
                .free_fluids
                .iter()
                .map(|(n, &temp)| (n.as_str(), temp))
                .collect();
            cfg.machine_prefs_override = self
                .machine_preferences
                .as_ref()
                .map(|machines| machines.iter().map(String::as_str).collect());
            cfg.targets = demand
                .targets
                .iter()
                .map(|(n, &rate)| (n.as_str(), rate))
                .collect();
            scenarios.push(cfg);
        }
        Ok(scenarios)
    }
}

/// Keep solver evidence even when the selected chain cannot be laid out.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Report {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    strict_sink: bool,
    targets_per_sec: BTreeMap<String, f64>,
    candidates_total: usize,
    candidates_used: usize,
    recipes: Vec<Recipe>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Recipe {
    recipe: String,
    machine: String,
    exact_machines: f64,
}

impl Report {
    pub fn new(cfg: &ScenarioConfig, factory: &FactoryFrame, result: &SolveResult) -> Self {
        let usage = mechanic_usage(result).unwrap_or_default();
        let recipes = factory
            .mechanics
            .iter()
            .filter_map(|m| {
                let Mechanic::Recipe(r) = &m.mechanic else {
                    return None;
                };
                let &amount = usage.get(&m.id)?;
                (amount > 0.).then(|| Recipe {
                    recipe: r.recipe.id.clone(),
                    machine: r.machine.id.clone(),
                    exact_machines: amount,
                })
            })
            .collect();
        Self {
            strict_sink: factory.strict_sink,
            targets_per_sec: cfg
                .targets
                .iter()
                .map(|&(n, rate)| (n.to_owned(), rate))
                .collect(),
            candidates_total: result.report.plan.as_ref().unwrap().candidates,
            candidates_used: result.report.plan.as_ref().unwrap().candidates_used,
            recipes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "highs")]
    use crate::{DualVar, Runtime, matrix, scale_scenario, solve_case};
    use crate::{build_doc, load_store_and_ports};
    use serde_json::json;
    #[cfg(feature = "highs")]
    use std::path::Path;

    #[cfg(feature = "highs")]
    fn sample(edition: &str) -> matrix::Matrix {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../docs/blueprint-{edition}-auto-matrix.json"));
        matrix::Matrix::load(&path).unwrap()
    }

    #[cfg(feature = "highs")]
    #[test]
    fn matrix_keeps_fractional_target_and_supply_temperatures() {
        let store = PrototypeStore::load(&json!({"fluid":{
            "cold":{"default_temperature":10.0,"max_temperature":20.0},
            "hot":{"default_temperature":90.125,"max_temperature":120.0}
        }}))
        .unwrap();
        let suite: Suite = serde_json::from_value(json!({
            "free_items":[], "free_fluids":{"cold":[15.25,15.625]},
            "demands":[{"id":"fractional","targets":{"fluid:hot":1.0}}]
        }))
        .unwrap();
        suite.validate().unwrap();
        let cases = suite.scenarios(&store).unwrap();
        let doc = build_doc(&cases[0]);
        let factory = &doc.projects[0].factories[0];
        assert_eq!(
            factory.targets[0].flow,
            DualVar::Fluid {
                name: "hot".into(),
                temperature: Temperature::new(90.125).unwrap().point(),
            }
        );
        let inlet = DualVar::Fluid {
            name: "cold".into(),
            temperature: Temperature::range([15.25, 15.625]).unwrap(),
        };
        assert!(
            factory
                .external_inputs
                .iter()
                .any(|input| input.flow == inlet)
        );
    }

    #[cfg(feature = "highs")]
    #[test]
    fn sample_matrices_share_demands_and_plan_real_multi_output_factories() {
        let spec = sample("vanilla");
        let se = sample("se");
        let shared = &spec.auto_plan.as_ref().unwrap().demands;
        let extended = &se.auto_plan.as_ref().unwrap().demands;
        assert!(extended.starts_with(shared) && extended.len() > shared.len());
        let (store, _) = load_store_and_ports();
        let mut fixed = Vec::new();
        let scenarios = spec
            .scenarios(&serde_json::Value::Null, &store, &mut fixed)
            .unwrap();
        let demand = scenarios
            .into_iter()
            .find(|s| s.slug == "ap14_science")
            .unwrap();
        let cfg = scale_scenario(demand, 2.);
        let doc = build_doc(&cfg);
        let f = &doc.projects[0].factories[0];
        assert!(cfg.fixed_recipes.is_empty() && f.mechanics.is_empty());
        assert!(f.external_inputs.iter().all(|i| i.penalty == 0.));
        for flow in [DualVar::Heat, DualVar::Electricity] {
            assert!(f.external_inputs.iter().any(|i| i.flow == flow));
        }
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("demo".into(), store).unwrap();
        let solved = solve_case(&mut rt, &cfg).unwrap();
        let report = Report::new(&cfg, solved.snapshot.frame(), &solved.result);
        assert!(report.candidates_used > 0 && report.candidates_total >= report.candidates_used);
        assert_eq!(report.targets_per_sec.len(), 2);
        for item in ["automation-science-pack", "logistic-science-pack"] {
            assert_eq!(report.targets_per_sec[item], 1.);
            assert!(
                report
                    .recipes
                    .iter()
                    .any(|r| r.recipe == item && r.exact_machines > 0.)
            );
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn independent_outputs_get_local_exits_without_stealing_recovered_inputs() {
        use metatorio_blueprint::schema::Direction;
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/blueprint-vanilla-many-targets-matrix.json");
        let spec = matrix::Matrix::load(&path).unwrap();
        let (store, ports) = load_store_and_ports();
        let cfg = spec
            .auto_plan
            .as_ref()
            .unwrap()
            .scenarios(&store)
            .unwrap()
            .into_iter()
            .find(|s| s.slug == "many65")
            .unwrap();
        let mut rt = Runtime::from_document(build_doc(&cfg)).unwrap();
        rt.install_context("demo".into(), store.clone()).unwrap();
        let solved = solve_case(&mut rt, &cfg).unwrap();
        let options = spec
            .logistics(&crate::LogisticsCatalog::from_store(&store, &ports, None))
            .unwrap();
        let bp = solved.build(&ports, &options).unwrap();
        let report = &bp.layout_report;
        assert!(bp.verification.passed);
        assert_eq!(bp.plan.target_outputs.len(), 65);
        assert!(bp.plan.branches.len() > 64);
        assert!(bp.plan.branches.iter().any(|b| b.is_direct_drop));
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, report, &options).is_minimal());
        let south = report
            .item_ports
            .iter()
            .filter(|p| p.output && p.side == Direction::South)
            .count();
        assert!(south > 32, "{south} southbound exits");
        assert!(report.area() < 80_000, "{:?}", report.dimensions());
    }

    #[cfg(feature = "highs")]
    #[test]
    fn a_faster_export_cannot_drain_the_shared_cable_supply() {
        let spec = sample("vanilla");
        let (store, ports) = load_store_and_ports();
        let mut fixed = Vec::new();
        let cfg = spec
            .scenarios(&serde_json::Value::Null, &store, &mut fixed)
            .unwrap()
            .into_iter()
            .find(|s| s.slug == "ap15_outpost")
            .unwrap();
        let mut rt = Runtime::from_document(build_doc(&cfg)).unwrap();
        rt.install_context("demo".into(), store.clone()).unwrap();
        let solved = solve_case(&mut rt, &cfg).unwrap();
        let options = spec
            .logistics(&crate::LogisticsCatalog::from_store(&store, &ports, None))
            .unwrap();
        let bp = solved.build(&ports, &options).unwrap();
        assert!(bp.verification.passed);
        let counter = bp.layout_report.export_quota.as_ref().unwrap();
        assert!(counter.gates.contains_key("small-electric-pole"));
    }

    #[cfg(feature = "highs")]
    #[test]
    fn fluid_terminals_meter_coproducts_and_cannot_import_the_target() {
        let spec = matrix::Matrix::load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/blueprint-vanilla-fluids-matrix.json"),
        )
        .unwrap();
        let (store, ports) = load_store_and_ports();
        let catalog = crate::LogisticsCatalog::from_store(&store, &ports, None);
        let options = spec.logistics(&catalog).unwrap();
        let scenarios = spec.auto_plan.as_ref().unwrap().scenarios(&store).unwrap();
        for id in ["fv04_", "fv05_", "fv07_", "fv10_", "fv12_", "fv13_"] {
            let cfg = scenarios.iter().find(|s| s.slug.starts_with(id)).unwrap();
            let mut rt = Runtime::from_document(build_doc(cfg)).unwrap();
            rt.install_context("demo".into(), store.clone()).unwrap();
            let solved = solve_case(&mut rt, cfg).unwrap();
            let mut bp = metatorio_blueprint::dense::build_with_budget(
                solved.snapshot.frame(),
                &solved.result.status,
                &solved.snapshot.store,
                &ports,
                &solved.game,
                &options,
                metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
            )
            .unwrap();
            assert!(bp.verification.passed, "{id}");
            let ends = &bp.layout_report.fluid_ports;
            for (key, demand) in &cfg.targets {
                let Some(fluid) = key.strip_prefix("fluid:") else {
                    continue;
                };
                let matches: Vec<_> = ends.iter().filter(|p| p.resource == fluid).collect();
                assert_eq!(matches.len(), 1, "{id} {key}");
                assert!(matches[0].output && matches[0].rate + 1e-6 >= *demand);
            }
            if id == "fv04_" {
                // Charge the input of a self-returning refinery exactly once.
                let seed = &bp.plan.cold_start_loops[0].seeds[0];
                assert_eq!(seed.item, "fluid:heavy-oil");
                assert_eq!((seed.per_machine, seed.machines), (25, 1));
                assert!(crate::recovery::internal_seed(seed, &bp.plan));
                assert!(
                    !bp.plan
                        .external_fluids
                        .iter()
                        .any(|(k, _)| k == "heavy-oil")
                );
            }
            if id == "fv05_" {
                assert_eq!(ends.len(), 5);
                assert!(bp.layout_report.item_ports.is_empty());
                assert_eq!(ends.iter().filter(|e| e.output).count(), 3);
                assert!(bp.layout_report.work_clocks.is_empty());
            }
            let mut sandbox = options.clone();
            sandbox.include_sandbox_io = true;
            let (drains, sources) = metatorio_blueprint::sandbox_io::attach_with_sources(
                &mut bp.blueprint.clone(),
                &mut bp.layout_report.clone(),
                &bp.plan,
                &store,
                Some(&catalog),
                &sandbox,
            );
            for (name, _) in &cfg.targets {
                assert!(drains.iter().any(|d| d.target && d.resource == *name));
                assert!(sources.iter().all(|d| d.resource != *name));
            }
            if matches!(id, "fv07_" | "fv10_" | "fv12_") {
                let check =
                    |blueprint: &metatorio_blueprint::Blueprint,
                     layout: &metatorio_blueprint::LayoutReport| {
                        metatorio_blueprint::verify_generated(
                            blueprint, &options, &bp.plan, layout, &store, &ports,
                        )
                        .passed
                    };
                assert!(!bp.layout_report.work_clocks.is_empty());
                let mut missing = bp.layout_report.clone();
                missing.work_clocks.clear();
                assert!(!check(&bp.blueprint, &missing));
                let clock = &bp.layout_report.work_clocks[0];
                let mut broken = bp.blueprint.clone();
                broken
                    .wires
                    .retain(|w| w[0] != clock.clock || w[2] != clock.clock);
                assert!(!check(&broken, &bp.layout_report));
                if id != "fv12_" {
                    let pump = bp
                        .layout_report
                        .fluid_controls
                        .iter()
                        .find(|c| {
                            c.reserve_input
                                && bp
                                    .blueprint
                                    .entities
                                    .iter()
                                    .any(|e| e.entity_number == c.gate && e.name == "pump")
                        })
                        .unwrap();
                    let e = bp
                        .blueprint
                        .entities
                        .iter_mut()
                        .find(|e| e.entity_number == pump.gate)
                        .unwrap();
                    e.direction = Some(4);
                    assert!(!check(&bp.blueprint, &bp.layout_report));
                }
            }
        }
    }

    #[test]
    fn strict_sink_is_an_opt_in_planning_constraint() {
        let (store, _) = load_store_and_ports();
        for requested in [None, Some(false), Some(true)] {
            let mut spec = json!({
                "free_items": ["iron-plate"],
                "demands": [{"id":"strict", "targets":{"steel-plate":1.}}]
            });
            if let Some(flag) = requested {
                spec["strict_sink"] = json!(flag);
            }
            let suite: Suite = serde_json::from_value(spec).unwrap();
            let cases = suite.scenarios(&store).unwrap();
            let document = build_doc(&cases[0]);
            let factory = &document.projects[0].factories[0];
            assert!(factory.strict_source);
            assert_eq!(factory.strict_sink, requested.unwrap_or(false));
            let saved = serde_json::to_value(suite).unwrap();
            assert_eq!(saved.get("strict_sink").is_some(), factory.strict_sink);
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn auto_plan_keeps_normal_products_with_researched_equipment() {
        let mut value = json!({
            "belt": "turbo-transport-belt", "belt_stack_size": 4, "pole": "substation",
            "auto_plan": {
                "free_items":["iron-plate"], "machine_preferences":["electric-furnace"],
                "equipment_quality":"legendary",
                "recipe_productivity":{"steel-plate":0.6},
                "demands":[{"id":"steel","targets":{"steel-plate":16.}}]
            }
        });
        let spec: matrix::Matrix = serde_json::from_value(value.clone()).unwrap();
        let (store, ports) = load_store_and_ports();
        let catalog = crate::LogisticsCatalog::from_store(&store, &ports, None);
        let cfg = spec
            .auto_plan
            .as_ref()
            .unwrap()
            .scenarios(&store)
            .unwrap()
            .remove(0);
        let options = spec.logistics(&catalog).unwrap();
        assert_eq!(options.belt_stack_size, 4);
        let mut rt = Runtime::from_document(build_doc(&cfg)).unwrap();
        rt.install_context("demo".into(), store.clone()).unwrap();
        let solved = solve_case(&mut rt, &cfg).unwrap();
        let bp = solved.build(&ports, &options).unwrap();
        assert!(bp.verification.passed);
        let [(item, rate)] = bp.plan.external_items.as_slice() else {
            panic!("unexpected imports")
        };
        assert_eq!(item, "iron-plate");
        assert!((rate - 50.).abs() < 1e-6);
        assert!(
            bp.plan
                .branches
                .iter()
                .all(|b| b.recipe_quality == "normal" && b.machine_quality == "legendary")
        );

        value["belt_stack_size"] = json!(0);
        assert!(
            serde_json::from_value::<matrix::Matrix>(value.clone())
                .unwrap()
                .logistics(&catalog)
                .is_err()
        );
        for (key, bad) in [
            ("modules", json!(["iron-plate"])),
            ("equipment_quality", json!("missing")),
            ("recipe_productivity", json!({"steel-plate":-1.})),
        ] {
            let mut invalid = value["auto_plan"].clone();
            invalid[key] = bad;
            let suite: Suite = serde_json::from_value(invalid).unwrap();
            assert!(suite.scenarios(&store).is_err());
        }
    }

    #[test]
    fn invalid_demands_cannot_be_skipped_or_satisfied_by_imports() {
        for demands in [
            json!([]),
            json!([{"id":"../outside","targets":{"x":1}}]),
            json!([{"id":"a","targets":{"x":1}}, {"id":"A","targets":{"x":2}}]),
            json!([{"id":"a","targets":{}}]),
            json!([{"id":"a","targets":{"x":0}}]),
            json!([{"id":"a","targets":{"plate":1}}]),
            json!([{"id":"a","targets":{"fluid:water":1}}]),
        ] {
            let suite: Suite = serde_json::from_value(json!({
                "free_items":["plate"], "free_fluids":{"water":[15,15]}, "demands":demands
            }))
            .unwrap();
            assert!(suite.validate().is_err());
        }
    }
}
