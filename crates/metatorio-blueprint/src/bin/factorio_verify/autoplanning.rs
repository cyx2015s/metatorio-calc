//! Demand-driven matrices use the same planner as an empty desktop factory.
//! Only supply and desired products are prescribed. No recipe is preselected.
use super::{FactoryDocument, Mechanic, PrototypeStore, ScenarioConfig, matrix::valid_slug};
use metatorio_data::store::PrototypeGroup;
use metatorio_runtime::solve::{SolveResult, mechanic_usage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Suite {
    free_items: Vec<String>,
    #[serde(default)]
    free_fluids: BTreeMap<String, [i32; 2]>,
    machine_preferences: Option<Vec<String>>,
    /// Keep fixed-planet comparison plans reproducible even when played
    /// on an SE orbit. Opt in for prototypes not present on any planet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan_without_planet: bool,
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
    targets: BTreeMap<String, f64>,
}

/// Offer the planner a fully populated, normal-quality tower. The
/// resulting solution records actual coverage, including omitted towers.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Tower {
    name: String,
    module: String,
    strategy: super::BeaconLayoutStrategy,
}

impl Tower {
    fn plan(&self, store: &PrototypeStore) -> Result<super::AutoBeaconPlan, String> {
        use super::{
            AutoBeaconPlan, BeaconConfig, BeaconLayoutStrategy, IdWithQuality, ModuleConfig,
        };
        use metatorio_runtime::beacon_strategy::effective_beacon_module_slots;

        if self.strategy == BeaconLayoutStrategy::Custom {
            return Err("matrix towers require an automatic placement strategy".into());
        }
        let beacon = IdWithQuality::new(&self.name, "normal");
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
                    modules: vec![(IdWithQuality::new(&self.module, "normal"), slots)],
                }],
            },
        })
    }
}

impl Suite {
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
                if free.contains(item) || !rate.is_finite() || rate <= 0. {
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
        let products = self.demands.iter().flat_map(|d| d.targets.keys());
        for item in self.free_items.iter().chain(products) {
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
            cfg.free_imports = true;
            if let Some(tower) = &demand.beacon {
                cfg.beacons.push(tower.plan(store)?);
            }
            cfg.plan_without_planet = self.plan_without_planet && demand.se_orbit;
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
    pub fn new(cfg: &ScenarioConfig, factory: &FactoryDocument, result: &SolveResult) -> Self {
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
            targets_per_sec: cfg
                .targets
                .iter()
                .map(|&(n, rate)| (n.to_owned(), rate))
                .collect(),
            candidates_total: result.report.candidates_total,
            candidates_used: result.report.candidates_used,
            recipes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DualVar, Runtime, build_doc, load_store_and_ports, matrix, scale_scenario, solve_case,
    };
    use serde_json::json;
    use std::path::Path;

    fn sample(edition: &str) -> matrix::Matrix {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../docs/blueprint-{edition}-auto-matrix.json"));
        matrix::Matrix::load(&path).unwrap()
    }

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
        let mut rt = Runtime::from_document(doc);
        rt.install_context("demo".into(), store);
        let result = solve_case(&mut rt, &cfg).unwrap();
        let report = Report::new(&cfg, &rt.state.document.projects[0].factories[0], &result);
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
        let mut rt = Runtime::from_document(build_doc(&cfg));
        rt.install_context("demo".into(), store.clone());
        let solve = solve_case(&mut rt, &cfg).unwrap();
        let project = &rt.state.document.projects[0];
        let game = metatorio_runtime::solve::make_game_state(&store, project);
        let options = spec
            .logistics(&crate::LogisticsCatalog::from_store(&store, &ports, None))
            .unwrap();
        let bp = crate::build_factory_blueprint(
            &project.factories[0],
            &solve.status,
            &store,
            &ports,
            &game,
            &options,
        )
        .unwrap();
        assert!(bp.verification.passed);
        let counter = bp.layout_report.export_quota.as_ref().unwrap();
        assert!(counter.gates.contains_key("small-electric-pole"));
        // The original regression was a bus layout. Exercise its clock
        // explicitly even when a smaller dense layout wins by default.
        let bp = metatorio_blueprint::build_bus_blueprint(
            &project.factories[0],
            &solve.status,
            &store,
            &ports,
            &game,
            &options,
        )
        .unwrap();
        assert!(bp.verification.passed);
        let report = &bp.layout_report;
        let gate = report.paced_output.as_ref().unwrap();
        assert_eq!(gate.item, "small-electric-pole");
        assert_eq!((gate.open_ticks, gate.cycle_ticks), (2, 30));
        let start = report
            .bus_item_lanes
            .iter()
            .find(|l| l.item == gate.item)
            .unwrap()
            .path[0];
        let pos = &bp
            .blueprint
            .entities
            .iter()
            .find(|e| e.entity_number == gate.gate)
            .unwrap()
            .position;
        assert_eq!((pos.x.floor() as i32, pos.y.floor() as i32), start);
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
        ] {
            let suite: Suite = serde_json::from_value(json!({
                "free_items":["plate"], "demands":demands
            }))
            .unwrap();
            assert!(suite.validate().is_err());
        }
    }
}
