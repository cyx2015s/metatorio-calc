//! Real-machine Factorio 2.1 headless blueprint verifier and benchmark suite.
//!
//! Generates a broad matrix of Vanilla + Space Age blueprints (excluding Aquilo,
//! automatically skipping any blueprint with non-empty `cold_start_loops`), attaches
//! `sandbox_io` infinity sources/drains, boots `factorio.exe --benchmark` ONCE with
//! an isolated temporary config/mod directory, runs every blueprint on its own clean
//! planet-matched lab surface, and verifies:
//!   1. Zero placement/revive failures (exact entity count revived, all module proxies fulfilled)
//!   2. Zero unpowered entities & zero unpaired underground belts
//!   3. Warmup + Window 1 + Window 2 steady-state target delivery >= min_ratio (default 95%)
//!      of the LP-planned target rate (proving end-to-end throughput & no delayed jamming).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use metatorio_blueprint::{
    BeltSpec, BeltTier, FluidPortRegistry, LayoutOptions, LogisticsCatalog,
    build_clustered_factory_blueprint, build_factory_blueprint, encode_blueprint_string, sandbox_io,
};
use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{DualVar, IdWithQuality, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::{
    AppDocument, AutoBeaconPlan, BeaconLayoutStrategy, ExternalInput, FactoryDocument,
    FactorySettings, FlowTarget, PlanningPreferences, ProjectDocument, ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_runtime::solve::Runtime;
use metatorio_solver::LpSolver;
use serde::{Deserialize, Serialize};

const DEFAULT_FACTORIO_EXE: &str = r"D:\异星工厂\Factorio_2.1\bin\x64\factorio.exe";

struct ScenarioConfig {
    slug: &'static str,
    name: &'static str,
    planet: &'static str,
    targets: Vec<(&'static str, f64)>,
    external_items: Vec<&'static str>,
    external_fluids: Vec<(&'static str, [i32; 2])>,
    external_entities: Vec<&'static str>,
    modules: Vec<&'static str>,
    beacons: Vec<AutoBeaconPlan>,
    machine_prefs_override: Option<Vec<&'static str>>,
    belt_tier: BeltTier,
    stack_size: u32,
    keep_bus_straight: bool,
    pole_override: Option<&'static str>,
}

impl ScenarioConfig {
    fn default_nauvis(slug: &'static str, name: &'static str) -> Self {
        Self {
            slug,
            name,
            planet: "nauvis",
            targets: Vec::new(),
            external_items: Vec::new(),
            external_fluids: Vec::new(),
            external_entities: Vec::new(),
            modules: Vec::new(),
            beacons: Vec::new(),
            machine_prefs_override: None,
            belt_tier: BeltTier::Red,
            stack_size: 1,
            keep_bus_straight: false,
            pole_override: None,
        }
    }
}

fn two_speed3_beacons() -> Vec<AutoBeaconPlan> {
    vec![AutoBeaconPlan {
        strategy: BeaconLayoutStrategy::DualColumnSandwich,
        module_config: ModuleConfig {
            modules: Vec::new(),
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "normal"),
                count: 2,
                share: 2.0,
                modules: vec![(IdWithQuality::new("speed-module-3", "normal"), 2)],
            }],
        },
    }]
}

fn build_scenarios() -> Vec<ScenarioConfig> {
    let mut s = Vec::new();

    // 1-2: Red science (Yellow, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s01_red_science_straight" } else { "s01_red_science_folded" },
            "Red Science 1/s (Yellow)",
        );
        c.targets = vec![("automation-science-pack", 1.0)];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.belt_tier = BeltTier::Yellow;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 3-4: Red + Green science (Red, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s02_red_green_straight" } else { "s02_red_green_folded" },
            "Red + Green Science 1/s (Red)",
        );
        c.targets = vec![
            ("automation-science-pack", 1.0),
            ("logistic-science-pack", 1.0),
        ];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.belt_tier = BeltTier::Red;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 5-6: Blue science + fluids (Red, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s03_blue_science_fluids_straight" } else { "s03_blue_science_fluids_folded" },
            "Blue Science + Fluids 1/s (Red)",
        );
        c.targets = vec![("chemical-science-pack", 1.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal"];
        c.external_fluids = vec![("petroleum-gas", [25, 25])];
        c.belt_tier = BeltTier::Red;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 7-8: Beaconed Processing Units 3/s (Blue, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s04_blue_circuits_beaconed_straight" } else { "s04_blue_circuits_beaconed_folded" },
            "Processing Units 3/s Beaconed (Blue)",
        );
        c.targets = vec![("processing-unit", 3.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "plastic-bar"];
        c.external_fluids = vec![("sulfuric-acid", [25, 25])];
        c.modules = vec!["productivity-module-3", "speed-module-3"];
        c.beacons = two_speed3_beacons();
        c.belt_tier = BeltTier::Blue;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 9-10: Oil Refinery + Cracking + Rocket Fuel + Sulfur (Red, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s05_oil_rocket_fuel_straight" } else { "s05_oil_rocket_fuel_folded" },
            "Oil Refinery + Cracking + Rocket Fuel 2/s (Red)",
        );
        c.targets = vec![("rocket-fuel", 2.0), ("sulfur", 2.0)];
        c.external_fluids = vec![("crude-oil", [25, 25])];
        c.belt_tier = BeltTier::Red;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 11-12: Fulgora EM Science 1/s (Turbo, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s06_fulgora_em_science_straight" } else { "s06_fulgora_em_science_folded" },
            "Fulgora EM Science 1/s (Turbo)",
        );
        c.planet = "fulgora";
        c.targets = vec![("electromagnetic-science-pack", 1.0)];
        c.external_entities = vec!["scrap"];
        c.belt_tier = BeltTier::Turbo;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 13-14: Fulgora EM Science 1/s Stacked x4 (Turbo, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s06b_fulgora_stacked4_straight" } else { "s06b_fulgora_stacked4_folded" },
            "Fulgora EM Science 1/s Stacked x4 (Turbo)",
        );
        c.planet = "fulgora";
        c.targets = vec![("electromagnetic-science-pack", 1.0)];
        c.external_entities = vec!["scrap"];
        c.belt_tier = BeltTier::Turbo;
        c.stack_size = 4;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 15: Gleba Ag Science (expected to auto-skip due to cold_start_loops)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s07_gleba_ag_science",
            "Gleba Ag Science (auto-skip cold start)",
        );
        c.planet = "gleba";
        c.targets = vec![("agricultural-science-pack", 1.0), ("spoilage", 2.0)];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // 16-17: Vulcanus Metallurgic Science 1/s (Turbo, folded + straight)
    for straight in [false, true] {
        let mut c = ScenarioConfig::default_nauvis(
            if straight { "s08_vulcanus_metallurgic_straight" } else { "s08_vulcanus_metallurgic_folded" },
            "Vulcanus Metallurgic Science 1/s (Turbo)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("metallurgic-science-pack", 1.0)];
        c.external_items = vec!["tungsten-ore", "calcite", "coal"];
        c.external_fluids = vec![("lava", [1500, 1500]), ("sulfuric-acid", [25, 25])];
        c.belt_tier = BeltTier::Turbo;
        c.keep_bus_straight = straight;
        s.push(c);
    }

    // 18: Military Science 2/s (Red)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s09_military_science_2ps",
            "Military Science 2/s (Red)",
        );
        c.targets = vec![("military-science-pack", 2.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal", "stone"];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // 19: Production Science 1.5/s (Blue)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s10_production_science",
            "Production Science 1.5/s (Blue)",
        );
        c.targets = vec![("production-science-pack", 1.5)];
        c.external_items = vec![
            "iron-plate",
            "copper-plate",
            "steel-plate",
            "stone",
            "plastic-bar",
        ];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 20: Utility Science 1.5/s (Blue, lubricant + sulfuric acid)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s11_utility_science",
            "Utility Science 1.5/s (Blue + 2 Fluids)",
        );
        c.targets = vec![("utility-science-pack", 1.5)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "plastic-bar"];
        c.external_fluids = vec![("lubricant", [25, 25]), ("sulfuric-acid", [25, 25])];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 21: Many-input 5-item recipe (Rocket Silo 0.2/s -> paired feeds)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s12_rocket_silo_5in",
            "Rocket Silo 0.2/s (5 Solid Inputs)",
        );
        c.targets = vec![("rocket-silo", 0.2)];
        c.external_items = vec![
            "steel-plate",
            "concrete",
            "pipe",
            "processing-unit",
            "electric-engine-unit",
        ];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 22: Many-input 6-item recipe (Fusion Reactor Equipment 0.2/s -> paired feeds)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s13_fusion_equip_6in",
            "Fusion Reactor Equipment 0.2/s (6 Solid Inputs)",
        );
        c.targets = vec![("fusion-reactor-equipment", 0.2)];
        c.external_items = vec![
            "fission-reactor-equipment",
            "fusion-power-cell",
            "tungsten-plate",
            "carbon-fiber",
            "supercapacitor",
            "quantum-processor",
        ];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 23: Many-input 5-item + fluid (Foundry on Vulcanus, 0.5/s)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s14_foundry_5in_fluid",
            "Foundry 0.5/s (5 Solid + 1 Fluid on Vulcanus)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("foundry", 0.5)];
        c.external_items = vec![
            "tungsten-carbide",
            "steel-plate",
            "electronic-circuit",
            "refined-concrete",
        ];
        c.external_fluids = vec![("lubricant", [25, 25])];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 24: Multi-lane high-throughput Yellow belts (Green Circuits 35/s -> multiple lanes on gap=4!)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s15_green_circuits_multilane_yellow",
            "Green Circuits 35/s Multi-Lane (Yellow)",
        );
        c.targets = vec![("electronic-circuit", 35.0)];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.belt_tier = BeltTier::Yellow;
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        s.push(c);
    }

    // 25: High-rate Red Circuits 15/s (Blue, double-row + multi-lane)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s16_red_circuits_15ps_blue",
            "Advanced Circuits 15/s (Blue)",
        );
        c.targets = vec![("advanced-circuit", 15.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "plastic-bar"];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 26: Stacked x4 Turbo high throughput (Gears 120/s + Steel 25/s)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s17_gears_steel_stacked4",
            "Gears 120/s + Steel 25/s Stacked x4 (Turbo)",
        );
        c.targets = vec![("iron-gear-wheel", 120.0), ("steel-plate", 25.0)];
        c.external_items = vec!["iron-plate"];
        c.belt_tier = BeltTier::Turbo;
        c.stack_size = 4;
        s.push(c);
    }

    // 27: Beaconed LDS 6/s (Blue + lane sharing + beacons)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s18_lds_beaconed_blue",
            "Low Density Structure 6/s Beaconed (Blue)",
        );
        c.targets = vec![("low-density-structure", 6.0)];
        c.external_items = vec!["copper-plate", "steel-plate", "plastic-bar"];
        c.modules = vec!["productivity-module-3", "speed-module-3"];
        c.beacons = two_speed3_beacons();
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 28: Multi-fluid refinery + lubricant + sulfuric acid + batteries + flying robot frame
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s19_multifluid_robot_frames",
            "Multi-Fluid Oil -> Batteries + Robot Frames 1/s (Red)",
        );
        c.targets = vec![("flying-robot-frame", 1.0), ("battery", 2.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate"];
        c.external_fluids = vec![("crude-oil", [25, 25])];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // 29: Vulcanus molten-metal Processing Units 8/s (lava + calcite + coal + sulfuric acid)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s20_vulcanus_molten_blue_circuits",
            "Vulcanus Molten Processing Units 8/s (Turbo)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("processing-unit", 8.0)];
        c.external_items = vec!["calcite", "coal"];
        c.external_fluids = vec![
            ("lava", [1500, 1500]),
            ("sulfuric-acid", [25, 25]),
            ("petroleum-gas", [25, 25]),
        ];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // 30: Fulgora higher-rate EM science 2/s (multi-lane scrap + 12-output recycler)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s21_fulgora_em_science_2ps",
            "Fulgora EM Science 2/s (Turbo)",
        );
        c.planet = "fulgora";
        c.targets = vec![("electromagnetic-science-pack", 2.0)];
        c.external_entities = vec!["scrap"];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // 31: 4 Nauvis Sciences Combined (large bus ~15+ branches, items + fluids)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s22_four_nauvis_sciences",
            "Red + Green + Military + Blue Science 1/s (Blue)",
        );
        c.targets = vec![
            ("automation-science-pack", 1.0),
            ("logistic-science-pack", 1.0),
            ("military-science-pack", 1.0),
            ("chemical-science-pack", 1.0),
        ];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal", "stone"];
        c.external_fluids = vec![("petroleum-gas", [25, 25])];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // 32: Substation poles (2x2 pole geometry) on Blue Science 2/s
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s23_substation_blue_science",
            "Blue Science 2/s with Substations (Blue)",
        );
        c.targets = vec![("chemical-science-pack", 2.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal"];
        c.external_fluids = vec![("petroleum-gas", [25, 25])];
        c.belt_tier = BeltTier::Blue;
        c.pole_override = Some("substation");
        s.push(c);
    }

    // 33: High-tier Modules 3 (Speed + Prod 3, multi-tier EM-plant chain)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s24_modules3_em_chain",
            "Speed Module 3 + Prod Module 3 0.5/s (Turbo)",
        );
        c.targets = vec![("speed-module-3", 0.5), ("productivity-module-3", 0.5)];
        c.external_items = vec![
            "iron-plate",
            "copper-plate",
            "plastic-bar",
            "tungsten-carbide",
            "biter-egg",
        ];
        c.external_fluids = vec![("sulfuric-acid", [25, 25])];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    s
}

fn load_store_and_ports() -> (PrototypeStore, FluidPortRegistry) {
    let dump_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/data-raw-dump.json");
    let raw = std::fs::read(dump_path).expect("failed to read assets/data-raw-dump.json");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("failed to parse dump JSON");
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = PrototypeStore::load(&dump).expect("failed to load PrototypeStore");
    (store, ports)
}

fn build_doc(cfg: &ScenarioConfig) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);

    let mut settings = ProjectSettings::default();
    settings.all_accessible = true;
    settings.quality_limit = Some("normal".to_string());
    settings.major_quality = "normal".to_string();
    settings.solver = LpSolver::Highs;

    let machine_preferences = if let Some(ref ov) = cfg.machine_prefs_override {
        ov.iter().map(|m| IdWithQuality::new(*m, "normal")).collect()
    } else if cfg.planet == "fulgora" || cfg.planet == "gleba" {
        Vec::new()
    } else {
        vec![
            IdWithQuality::new("assembling-machine-3", "normal"),
            IdWithQuality::new("electric-furnace", "normal"),
            IdWithQuality::new("chemical-plant", "normal"),
            IdWithQuality::new("oil-refinery", "normal"),
            IdWithQuality::new("foundry", "normal"),
            IdWithQuality::new("electromagnetic-plant", "normal"),
        ]
    };

    let planning = PlanningPreferences {
        alternative_count: 1,
        machine_preferences,
        enumerate_modules: cfg
            .modules
            .iter()
            .map(|m| IdWithQuality::new(*m, "normal"))
            .collect(),
        enumerate_beacons: cfg.beacons.clone(),
        preserve_existing_mechanics: false,
    };

    let targets: Vec<FlowTarget> = cfg
        .targets
        .iter()
        .enumerate()
        .map(|(i, (item, amount))| FlowTarget {
            id: TargetId((i + 1) as u64),
            flow: DualVar::Item(IdWithQuality::new(*item, "normal")),
            amount: *amount,
        })
        .collect();

    let mut external_inputs = Vec::new();
    let mut ext_id = 1u64;
    external_inputs.push(ExternalInput {
        id: ExternalInputId(ext_id),
        flow: DualVar::Electricity,
        penalty: 0.0,
    });
    ext_id += 1;

    for item in &cfg.external_items {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Item(IdWithQuality::new(*item, "normal")),
            penalty: 1.0,
        });
        ext_id += 1;
    }
    for ent in &cfg.external_entities {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Entity(IdWithQuality::new(*ent, "normal")),
            penalty: 1.0,
        });
        ext_id += 1;
    }
    for (fluid, temp) in &cfg.external_fluids {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Fluid {
                name: (*fluid).to_string(),
                temperature: *temp,
            },
            penalty: 1.0,
        });
        ext_id += 1;
    }

    let factory = FactoryDocument {
        id: factory_id,
        name: cfg.name.to_string(),
        settings: FactorySettings {
            planet: Some(cfg.planet.to_string()),
            surface: None,
            ..FactorySettings::default()
        },
        strict_source: true,
        strict_sink: false,
        targets,
        target_expressions: Vec::new(),
        external_inputs,
        mechanics: Vec::new(),
    };

    AppDocument {
        projects: vec![ProjectDocument {
            id: project_id,
            name: cfg.name.to_string(),
            settings,
            planning,
            context_id: Some("demo".to_string()),
            factories: vec![factory],
            universes: Vec::new(),
        }],
        ..AppDocument::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TargetExpectation {
    name: String,
    quality: String,
    rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScenarioMetrics {
    slug: String,
    name: String,
    planet: String,
    skipped_cold_start: bool,
    cold_start_loops: usize,
    build_error: Option<String>,
    build_time_ms: u128,
    clean_width: i32,
    clean_height: i32,
    clean_area: i64,
    clean_entities: usize,
    folded: bool,
    branches_total: usize,
    branches_free_routed: usize,
    static_verify_passed: bool,
    static_verify_errors: Vec<String>,
    #[serde(default)]
    factorio: Option<FactorioCaseResult>,
}

fn de_lua_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = serde_json::Value::deserialize(deserializer)?;
    match v {
        serde_json::Value::Array(arr) => arr
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<T>, _>>()
            .map_err(serde::de::Error::custom),
        serde_json::Value::Object(map) if map.is_empty() => Ok(Vec::new()),
        other => Err(serde::de::Error::custom(format!(
            "expected array or empty object, got {other}"
        ))),
    }
}

fn de_lua_map<'de, D>(deserializer: D) -> Result<BTreeMap<String, usize>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(deserializer)?;
    match v {
        serde_json::Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| Ok((k, v.as_u64().unwrap_or(0) as usize)))
            .collect(),
        serde_json::Value::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        other => Err(serde::de::Error::custom(format!(
            "expected object or empty array, got {other}"
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FactorioCaseResult {
    slug: String,
    import_code: i32,
    expected_entities: usize,
    ghosts_created: usize,
    revived_entities: usize,
    revive_failed: usize,
    proxies_fulfilled: usize,
    proxies_remaining: usize,
    drain_chests_hooked: usize,
    no_power_count: usize,
    unpaired_undergrounds: usize,
    fluid_mixed_or_error: usize,
    #[serde(deserialize_with = "de_lua_map")]
    machine_statuses: BTreeMap<String, usize>,
    #[serde(default)]
    recipe_statuses: serde_json::Value,
    #[serde(default, deserialize_with = "de_lua_vec")]
    starved_details: Vec<String>,
    #[serde(deserialize_with = "de_lua_vec")]
    targets: Vec<FactorioTargetResult>,
    passed: bool,
    #[serde(deserialize_with = "de_lua_vec")]
    failure_reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FactorioTargetResult {
    name: String,
    quality: String,
    expected_rate: f64,
    delivered_w1_rate: f64,
    delivered_w2_rate: f64,
    crafted_w1_rate: f64,
    crafted_w2_rate: f64,
    ratio_w1: f64,
    ratio_w2: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SuiteReport {
    scenarios: Vec<ScenarioMetrics>,
}

struct PreparedCase {
    slug: String,
    planet: String,
    blueprint_string: String,
    expected_entities: usize,
    bp_width: i32,
    bp_height: i32,
    targets: Vec<TargetExpectation>,
}

fn lua_escape_long_string(s: &str) -> String {
    let mut eq = String::new();
    while s.contains(&format!("]{eq}]")) || s.contains(&format!("[{eq}[")) {
        eq.push('=');
    }
    format!("[{eq}[{s}]{eq}]")
}

fn write_factorio_mod(
    mod_dir: &Path,
    cases: &[PreparedCase],
    warmup_ticks: u32,
    window_ticks: u32,
    min_ratio: f64,
) {
    let pkg_dir = mod_dir.join("metatorio-verify_0.1.0");
    std::fs::create_dir_all(&pkg_dir).expect("create mod dir");

    std::fs::write(
        mod_dir.join("mod-list.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "mods": [
                {"name": "base", "enabled": true},
                {"name": "elevated-rails", "enabled": true},
                {"name": "quality", "enabled": true},
                {"name": "recycler", "enabled": true},
                {"name": "space-age", "enabled": true},
                {"name": "metatorio-verify", "enabled": true}
            ]
        }))
        .unwrap(),
    )
    .expect("write mod-list.json");

    std::fs::write(
        pkg_dir.join("info.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "name": "metatorio-verify",
            "version": "0.1.0",
            "title": "Metatorio Blueprint Verifier",
            "author": "metatorio",
            "factorio_version": "2.1",
            "dependencies": ["base", "space-age", "quality", "recycler"]
        }))
        .unwrap(),
    )
    .expect("write info.json");

    // Generate blueprints_data.lua
    let mut data_lua = String::new();
    data_lua.push_str("return {\n");
    data_lua.push_str(&format!("  warmup_ticks = {warmup_ticks},\n"));
    data_lua.push_str(&format!("  window_ticks = {window_ticks},\n"));
    data_lua.push_str(&format!("  min_ratio = {min_ratio:.6},\n"));
    data_lua.push_str("  cases = {\n");
    for c in cases {
        data_lua.push_str("    {\n");
        data_lua.push_str(&format!("      slug = {:?},\n", c.slug));
        data_lua.push_str(&format!("      planet = {:?},\n", c.planet));
        data_lua.push_str(&format!("      expected_entities = {},\n", c.expected_entities));
        data_lua.push_str(&format!("      bp_width = {},\n", c.bp_width));
        data_lua.push_str(&format!("      bp_height = {},\n", c.bp_height));
        data_lua.push_str(&format!(
            "      blueprint_string = {},\n",
            lua_escape_long_string(&c.blueprint_string)
        ));
        data_lua.push_str("      targets = {\n");
        for t in &c.targets {
            data_lua.push_str(&format!(
                "        {{ name = {:?}, quality = {:?}, rate = {:.6} }},\n",
                t.name, t.quality, t.rate
            ));
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("    },\n");
    }
    data_lua.push_str("  },\n");
    data_lua.push_str("}\n");
    std::fs::write(pkg_dir.join("blueprints_data.lua"), data_lua).expect("write blueprints_data.lua");

    let control_lua = r#"
local cfg = require("blueprints_data")

local function status_name(st)
  if st == nil then return "nil" end
  for k, v in pairs(defines.entity_status) do
    if v == st then return k end
  end
  return tostring(st)
end

local function fulfill_proxies(surf)
  local fulfilled = 0
  local remaining = 0
  for _, proxy in pairs(surf.find_entities_filtered{name = "item-request-proxy"}) do
    local target = proxy.proxy_target
    if target and target.valid then
      local plans = proxy.insert_plan
      if plans then
        for _, plan in pairs(plans) do
          local id = plan.id
          local item_name = id and id.name
          local item_qual = (id and id.quality) or "normal"
          if item_name and plan.items and plan.items.in_inventory then
            for _, slot in pairs(plan.items.in_inventory) do
              local inv = target.get_inventory(slot.inventory)
              if inv and inv.valid then
                local count = slot.count or 1
                local inserted = inv.insert({name = item_name, quality = item_qual, count = count})
                fulfilled = fulfilled + inserted
              end
            end
          end
        end
      end
      proxy.destroy()
    else
      remaining = remaining + 1
    end
  end
  remaining = remaining + #surf.find_entities_filtered{name = "item-request-proxy"}
  return fulfilled, remaining
end

local function init_all()
  local force = game.forces.player
  force.research_all_technologies()
  storage.runs = {}
  storage.initialized = true
  storage.start_tick = game.tick

  for idx, case in ipairs(cfg.cases) do
    local sname = "mv_" .. idx
    local half_w = math.max(96, math.ceil(case.bp_width / 2) + 64)
    local half_h = math.max(96, math.ceil(case.bp_height / 2) + 64)
    local mgs = {
      width = half_w * 2 + 64,
      height = half_h * 2 + 64,
      default_enable_all_autoplace_controls = false,
      autoplace_controls = {},
      cliff_settings = { name = "", richness = 0 },
      property_expression_names = {},
    }
    local surf = game.create_surface(sname, mgs)
    surf.always_day = true

    local planet = game.planets[case.planet]
    if planet and planet.prototype and planet.prototype.surface_properties then
      for prop, val in pairs(planet.prototype.surface_properties) do
        pcall(function() surf.set_property(prop, val) end)
      end
    end

    local chunk_r = math.ceil(math.max(half_w, half_h) / 32) + 1
    surf.request_to_generate_chunks({0, 0}, chunk_r)
    surf.force_generate_chunk_requests()

    local tiles = {}
    local n = 0
    for y = -half_h, half_h do
      for x = -half_w, half_w do
        n = n + 1
        tiles[n] = { name = "lab-dark-1", position = {x, y} }
      end
    end
    surf.set_tiles(tiles, true, false, false, false)

    local inv = game.create_inventory(1)
    local stack = inv[1]
    local import_code = stack.import_stack(case.blueprint_string)
    local ghosts_created = 0
    local revived_entities = 0
    local revive_failed = 0
    local failure_reasons = {}

    if import_code == 0 or import_code == 1 then
      local ghosts = stack.build_blueprint{
        surface = surf,
        force = force,
        position = {0, 0},
        direction = defines.direction.north,
        build_mode = defines.build_mode.normal,
        skip_fog_of_war = false,
      }
      ghosts_created = #ghosts
      -- Revive non-pole/non-proxy first, then two passes to handle any order dependencies
      for pass = 1, 2 do
        local pending = surf.find_entities_filtered{type = "entity-ghost"}
        if #pending == 0 then break end
        for _, g in pairs(pending) do
          if g.valid then
            local _, ent = g.revive{raise_revive = false}
            if ent and ent.valid then
              revived_entities = revived_entities + 1
            elseif pass == 2 then
              revive_failed = revive_failed + 1
              if #failure_reasons < 8 then
                table.insert(failure_reasons, "revive failed: " .. g.ghost_name .. " at (" .. g.position.x .. "," .. g.position.y .. ")")
              end
            end
          end
        end
      end
    else
      table.insert(failure_reasons, "import_stack failed with code " .. tostring(import_code))
    end
    inv.destroy()

    local proxies_fulfilled, proxies_remaining = fulfill_proxies(surf)

    -- Hook void drain infinity-chests so we measure exact delivered items per window
    local drain_chests = {}
    for _, chest in pairs(surf.find_entities_filtered{name = "infinity-chest"}) do
      if chest.remove_unfiltered_items then
        chest.remove_unfiltered_items = false
        table.insert(drain_chests, chest)
      end
    end

    storage.runs[idx] = {
      slug = case.slug,
      surface_name = sname,
      import_code = import_code,
      expected_entities = case.expected_entities,
      ghosts_created = ghosts_created,
      revived_entities = revived_entities,
      revive_failed = revive_failed,
      proxies_fulfilled = proxies_fulfilled,
      proxies_remaining = proxies_remaining,
      drain_chests = drain_chests,
      targets = case.targets,
      failure_reasons = failure_reasons,
      w1_delivered = {},
      w2_delivered = {},
      w0_crafted = {},
      w1_crafted = {},
      w2_crafted = {},
    }
  end
end

local function snapshot_crafted(surf, targets)
  local stats = game.forces.player.get_item_production_statistics(surf)
  local out = {}
  for _, t in ipairs(targets) do
    local key = t.name .. "@" .. t.quality
    local ok, val = pcall(function()
      return stats.get_input_count({name = t.name, quality = t.quality})
    end)
    if ok then
      out[key] = val
    else
      out[key] = stats.get_input_count(t.name)
    end
  end
  local ok_all, all_in = pcall(function() return stats.input_counts end)
  if ok_all and all_in then
    for k, v in pairs(all_in) do
      out["__all__" .. tostring(k)] = v
    end
  end
  return out
end

local function drain_and_record(run, bucket)
  for _, chest in ipairs(run.drain_chests) do
    if chest and chest.valid then
      local inv = chest.get_inventory(defines.inventory.chest)
      if inv and not inv.is_empty() then
        if bucket then
          local contents = inv.get_contents()
          for _, item in ipairs(contents) do
            local qual = item.quality or "normal"
            local key = item.name .. "@" .. qual
            bucket[key] = (bucket[key] or 0) + item.count
          end
        end
        inv.clear()
      end
    end
  end
end

local function finalize_and_write()
  local window_secs = cfg.window_ticks / 60.0
  local results = {}
  for _, run in ipairs(storage.runs) do
    local surf = game.surfaces[run.surface_name]
    local no_power_count = 0
    local unpaired_undergrounds = 0
    local fluid_mixed_or_error = 0
    local machine_statuses = {}
    local recipe_statuses = {}
    local starved_details = {}
    local reasons = {}
    for _, r in ipairs(run.failure_reasons) do table.insert(reasons, r) end

    if run.revived_entities < run.expected_entities then
      table.insert(reasons, "revived " .. run.revived_entities .. " < expected " .. run.expected_entities)
    end
    if run.revive_failed > 0 then
      table.insert(reasons, "revive_failed=" .. run.revive_failed)
    end
    if run.proxies_remaining > 0 then
      table.insert(reasons, "proxies_remaining=" .. run.proxies_remaining)
    end

    for _, ent in pairs(surf.find_entities()) do
      if ent.valid then
        local st = ent.status
        if st == defines.entity_status.no_power or st == defines.entity_status.low_power then
          no_power_count = no_power_count + 1
        end
        if ent.type == "assembling-machine" or ent.type == "furnace" then
          local sn = status_name(st)
          machine_statuses[sn] = (machine_statuses[sn] or 0) + 1
          local r = ent.get_recipe()
          local rname = (r and r.name) or ent.name
          if not recipe_statuses[rname] then recipe_statuses[rname] = {} end
          recipe_statuses[rname][sn] = (recipe_statuses[rname][sn] or 0) + 1
          if sn ~= "working" and #starved_details < 10 then
            local extra = ""
            if r then
              local inv = defines.inventory.crafter_input and ent.get_inventory(defines.inventory.crafter_input)
              local have = {}
              if inv and inv.valid then
                for _, c in ipairs(inv.get_contents()) do
                  have[c.name] = (have[c.name] or 0) + c.count
                end
              end
              local fhave = {}
              local ok_fb, fbox = pcall(function() return ent.fluidbox end)
              if ok_fb and fbox then
                for fi = 1, #fbox do
                  local fb = fbox[fi]
                  if fb then fhave[fb.name] = (fhave[fb.name] or 0) + fb.amount end
                end
              end
              local parts = {}
              for _, ing in ipairs(r.ingredients) do
                if ing.type == "fluid" then
                  local amt = fhave[ing.name] or 0
                  if amt < ing.amount then table.insert(parts, "fluid:" .. ing.name .. "=" .. string.format("%.1f", amt)) end
                else
                  local amt = have[ing.name] or 0
                  if amt < ing.amount then table.insert(parts, ing.name .. "=" .. amt) end
                end
              end
              if #parts > 0 then extra = " missing[" .. table.concat(parts, ",") .. "]" end
            end
            table.insert(starved_details, rname .. "(" .. sn .. ")@" .. string.format("(%.1f,%.1f)", ent.position.x, ent.position.y) .. extra)
          end
        end
        if ent.type == "underground-belt" then
          local ok_n, nb = pcall(function() return ent.neighbours end)
          if ok_n then
            if nb == nil then
              unpaired_undergrounds = unpaired_undergrounds + 1
            end
          else
            local ok_un, unb = pcall(function() return ent.underground_neighbour end)
            if ok_un and unb == nil then
              unpaired_undergrounds = unpaired_undergrounds + 1
            end
          end
        end
        if ent.type == "pipe-to-ground" then
          local has_ug = false
          local ok_nb, nbs = pcall(function() return ent.neighbours end)
          if ok_nb and nbs then
            for _, list in pairs(nbs) do
              if type(list) == "table" then
                for _, nb in pairs(list) do
                  if nb and nb.valid and nb.type == "pipe-to-ground" then
                    has_ug = true
                    break
                  end
                end
              elseif list and list.valid and list.type == "pipe-to-ground" then
                has_ug = true
              end
              if has_ug then break end
            end
          end
          if not has_ug then
            fluid_mixed_or_error = fluid_mixed_or_error + 1
          end
        end
      end
    end

    if no_power_count > 0 then
      table.insert(reasons, "no_power_count=" .. no_power_count)
    end
    if unpaired_undergrounds > 0 then
      table.insert(reasons, "unpaired_undergrounds=" .. unpaired_undergrounds)
    end

    local target_results = {}
    for _, t in ipairs(run.targets) do
      local key = t.name .. "@" .. t.quality
      local d1 = (run.w1_delivered[key] or 0) / window_secs
      local d2 = (run.w2_delivered[key] or 0) / window_secs
      local c1 = ((run.w1_crafted[key] or 0) - (run.w0_crafted[key] or 0)) / window_secs
      local c2 = ((run.w2_crafted[key] or 0) - (run.w1_crafted[key] or 0)) / window_secs
      local r1 = t.rate > 0 and (d1 / t.rate) or 1.0
      local r2 = t.rate > 0 and (d2 / t.rate) or 1.0
      table.insert(target_results, {
        name = t.name,
        quality = t.quality,
        expected_rate = t.rate,
        delivered_w1_rate = d1,
        delivered_w2_rate = d2,
        crafted_w1_rate = c1,
        crafted_w2_rate = c2,
        ratio_w1 = r1,
        ratio_w2 = r2,
      })
      if r1 < cfg.min_ratio then
        table.insert(reasons, string.format("target %s W1 %.3f/%.3f/s (%.1f%% < %.0f%%; crafted=%.3f/s)",
          t.name, d1, t.rate, r1 * 100.0, cfg.min_ratio * 100.0, c1))
      end
      if r2 < cfg.min_ratio then
        table.insert(reasons, string.format("target %s W2 %.3f/%.3f/s (%.1f%% < %.0f%%; crafted=%.3f/s)",
          t.name, d2, t.rate, r2 * 100.0, cfg.min_ratio * 100.0, c2))
      end
    end

    if #reasons > 0 then
      for k, v2 in pairs(run.w2_crafted) do
        if string.sub(k, 1, 7) == "__all__" then
          local nm = string.sub(k, 8)
          local v1 = run.w1_crafted[k] or 0
          local rate2 = (v2 - v1) / window_secs
          if rate2 > 0.001 then
            table.insert(starved_details, string.format("CRAFTED:%s=%.3f/s", nm, rate2))
          end
        end
      end
    end

    table.insert(results, {
      slug = run.slug,
      import_code = run.import_code,
      expected_entities = run.expected_entities,
      ghosts_created = run.ghosts_created,
      revived_entities = run.revived_entities,
      revive_failed = run.revive_failed,
      proxies_fulfilled = run.proxies_fulfilled,
      proxies_remaining = run.proxies_remaining,
      drain_chests_hooked = #run.drain_chests,
      no_power_count = no_power_count,
      unpaired_undergrounds = unpaired_undergrounds,
      fluid_mixed_or_error = fluid_mixed_or_error,
      machine_statuses = machine_statuses,
      recipe_statuses = recipe_statuses,
      starved_details = starved_details,
      targets = target_results,
      passed = (#reasons == 0),
      failure_reasons = reasons,
    })
  end

  helpers.write_file("metatorio-verify-report.json", helpers.table_to_json(results), false)
  storage.done = true
end

script.on_event(defines.events.on_tick, function(event)
  if storage.done then return end
  if not storage.initialized then
    init_all()
    return
  end

  local elapsed = event.tick - storage.start_tick
  local w1_start = cfg.warmup_ticks
  local w1_end = cfg.warmup_ticks + cfg.window_ticks
  local w2_end = cfg.warmup_ticks + 2 * cfg.window_ticks

  if elapsed == w1_start then
    for _, run in ipairs(storage.runs) do
      drain_and_record(run, nil)
      run.w0_crafted = snapshot_crafted(game.surfaces[run.surface_name], run.targets)
    end
  elseif elapsed > w1_start and elapsed <= w1_end then
    if (elapsed % 15 == 0) or (elapsed == w1_end) then
      for _, run in ipairs(storage.runs) do
        drain_and_record(run, run.w1_delivered)
      end
    end
    if elapsed == w1_end then
      for _, run in ipairs(storage.runs) do
        run.w1_crafted = snapshot_crafted(game.surfaces[run.surface_name], run.targets)
      end
    end
  elseif elapsed > w1_end and elapsed <= w2_end then
    if (elapsed % 15 == 0) or (elapsed == w2_end) then
      for _, run in ipairs(storage.runs) do
        drain_and_record(run, run.w2_delivered)
      end
    end
    if elapsed == w2_end then
      for _, run in ipairs(storage.runs) do
        run.w2_crafted = snapshot_crafted(game.surfaces[run.surface_name], run.targets)
      end
      finalize_and_write()
    end
  elseif elapsed < w1_start then
    if elapsed % 30 == 0 then
      for _, run in ipairs(storage.runs) do
        drain_and_record(run, nil)
      end
    end
  end
end)
"#;

    std::fs::write(pkg_dir.join("control.lua"), control_lua).expect("write control.lua");
}

fn run_factorio_batch(
    factorio_exe: &Path,
    work_dir: &Path,
    cases: &[PreparedCase],
    warmup_ticks: u32,
    window_ticks: u32,
    min_ratio: f64,
) -> Vec<FactorioCaseResult> {
    if cases.is_empty() {
        return Vec::new();
    }
    let write_data = work_dir.join("write-data");
    let mods_dir = work_dir.join("mods");
    let _ = std::fs::remove_dir_all(&mods_dir);
    let _ = std::fs::remove_dir_all(write_data.join("script-output"));
    std::fs::create_dir_all(&write_data).expect("create write-data");
    std::fs::create_dir_all(&mods_dir).expect("create mods dir");

    write_factorio_mod(&mods_dir, cases, warmup_ticks, window_ticks, min_ratio);

    let factorio_root = factorio_exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("factorio root dir");
    let read_data = factorio_root.join("data");
    let config_path = work_dir.join("config.ini");
    std::fs::write(
        &config_path,
        format!(
            "[path]\nread-data={}\nwrite-data={}\n",
            read_data.display(),
            write_data.display()
        ),
    )
    .expect("write config.ini");

    let save_path = work_dir.join("verify_blank.zip");
    if save_path.exists() {
        let _ = std::fs::remove_file(&save_path);
    }

    println!(
        "\n[Factorio] Creating blank map ({} scenarios queued)...",
        cases.len()
    );
    let t0 = Instant::now();
    let create_out = Command::new(factorio_exe)
        .arg("--config")
        .arg(&config_path)
        .arg("--mod-directory")
        .arg(&mods_dir)
        .arg("--create")
        .arg(&save_path)
        .arg("--map-gen-seed")
        .arg("42")
        .output()
        .expect("failed to launch factorio --create");
    if !create_out.status.success() {
        eprintln!(
            "factorio --create failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&create_out.stdout),
            String::from_utf8_lossy(&create_out.stderr)
        );
        panic!("factorio --create failed");
    }

    let total_ticks = warmup_ticks + 2 * window_ticks + 10;
    println!(
        "[Factorio] Running --benchmark ({total_ticks} ticks: warmup={warmup_ticks}, 2x window={window_ticks})..."
    );
    let bench_out = Command::new(factorio_exe)
        .arg("--config")
        .arg(&config_path)
        .arg("--mod-directory")
        .arg(&mods_dir)
        .arg("--benchmark")
        .arg(&save_path)
        .arg("--benchmark-ticks")
        .arg(total_ticks.to_string())
        .arg("--benchmark-runs")
        .arg("1")
        .output()
        .expect("failed to launch factorio --benchmark");
    println!(
        "[Factorio] Finished in {:.2}s (exit={})",
        t0.elapsed().as_secs_f64(),
        bench_out.status
    );
    if !bench_out.status.success() {
        eprintln!(
            "factorio --benchmark failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&bench_out.stdout),
            String::from_utf8_lossy(&bench_out.stderr)
        );
        panic!("factorio --benchmark failed");
    }

    let report_path = write_data
        .join("script-output")
        .join("metatorio-verify-report.json");
    let raw = std::fs::read_to_string(&report_path).unwrap_or_else(|e| {
        eprintln!(
            "STDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&bench_out.stdout),
            String::from_utf8_lossy(&bench_out.stderr)
        );
        panic!("failed to read {}: {e}", report_path.display());
    });
    serde_json::from_str(&raw).expect("failed to parse Factorio verification JSON")
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut factorio_exe = std::env::var("FACTORIO_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_FACTORIO_EXE));
    let mut out_dir = PathBuf::from("target/factorio-verify-run");
    let mut filter: Option<String> = None;
    let mut warmup_ticks: u32 = 64800;
    let mut window_ticks: u32 = 7200;
    let mut min_ratio: f64 = 0.95;
    let mut skip_factorio = false;
    let mut cluster_layout = false;
    let mut compare_path: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--factorio-exe" => factorio_exe = PathBuf::from(args.next().expect("missing --factorio-exe")),
            "--out-dir" => out_dir = PathBuf::from(args.next().expect("missing --out-dir")),
            "--filter" => filter = Some(args.next().expect("missing --filter")),
            "--warmup-ticks" => warmup_ticks = args.next().expect("missing --warmup-ticks").parse().unwrap(),
            "--window-ticks" => window_ticks = args.next().expect("missing --window-ticks").parse().unwrap(),
            "--min-ratio" => min_ratio = args.next().expect("missing --min-ratio").parse().unwrap(),
            "--skip-factorio" => skip_factorio = true,
            "--cluster-layout" => cluster_layout = true,
            "--compare" => compare_path = Some(PathBuf::from(args.next().expect("missing --compare"))),
            other => panic!("unknown arg: {other}"),
        }
    }

    std::fs::create_dir_all(&out_dir).expect("create out_dir");
    println!("Loading Factorio 2.1 PrototypeStore + FluidPortRegistry...");
    let (store, fluid_ports) = load_store_and_ports();
    let catalog = LogisticsCatalog::from_store(&store, &fluid_ports, None);

    let scenarios: Vec<ScenarioConfig> = build_scenarios()
        .into_iter()
        .filter(|s| {
            filter.as_deref().is_none_or(|f| {
                f.split(',').any(|tok| !tok.is_empty() && s.slug.contains(tok))
            })
        })
        .collect();

    let mut metrics: Vec<ScenarioMetrics> = Vec::new();
    let mut prepared: Vec<PreparedCase> = Vec::new();

    for cfg in &scenarios {
        let doc = build_doc(cfg);
        let mut rt = Runtime::from_document(doc);
        rt.install_context("demo".to_string(), store.clone());
        let solve_res = rt
            .auto_plan(ProjectId(1), FactoryId(2))
            .unwrap_or_else(|e| panic!("{}: auto_plan failed: {e:?}", cfg.slug));

        let project = &rt.state.document.projects[0];
        let factory = &project.factories[0];
        let mut game = metatorio_runtime::solve::make_game_state(&store, project);
        metatorio_runtime::solve::apply_environment_to_game_state(
            &store,
            &mut game,
            factory.settings.planet.as_deref(),
            factory.settings.surface.as_deref(),
        );

        let mut options = LayoutOptions {
            keep_bus_straight: cfg.keep_bus_straight,
            belt_tier: cfg.belt_tier,
            belt_spec: Some(BeltSpec::from_tier(cfg.belt_tier).with_stack_size(cfg.stack_size)),
            belt_stack_size: cfg.stack_size,
            output_inserter_name: (cfg.stack_size > 1).then(|| "stack-inserter".to_string()),
            include_port_labels: false,
            include_sandbox_io: false,
            ..LayoutOptions::default()
        };
        if let Some(pole_name) = cfg.pole_override {
            if let Some(pole) = catalog.pole_by_name(pole_name) {
                options.pole_name = pole.name.clone();
                options.pole_wire_reach = pole.wire_reach;
                options.pole_supply_radius = pole.supply_radius.floor() as i32;
            }
        }

        let t0 = Instant::now();
        if let Ok(plan_preview) = metatorio_blueprint::extract_bus_plan(
            factory,
            &solve_res.status,
            &store,
            &fluid_ports,
            &game,
            options.effective_belt_spec().items_per_sec,
        ) && !plan_preview.cold_start_loops.is_empty()
        {
            let cold_loops = plan_preview.cold_start_loops.len();
            println!(
                "  [SKIP CS] {:38} | cold_start_loops={}",
                cfg.slug, cold_loops
            );
            metrics.push(ScenarioMetrics {
                slug: cfg.slug.to_string(),
                name: cfg.name.to_string(),
                planet: cfg.planet.to_string(),
                skipped_cold_start: true,
                cold_start_loops: cold_loops,
                build_error: None,
                build_time_ms: t0.elapsed().as_millis(),
                clean_width: 0,
                clean_height: 0,
                clean_area: 0,
                clean_entities: 0,
                folded: false,
                branches_total: plan_preview.branches.len(),
                branches_free_routed: 0,
                static_verify_passed: true,
                static_verify_errors: Vec::new(),
                factorio: None,
            });
            continue;
        }
        let build_res = if cluster_layout {
            build_clustered_factory_blueprint(
                factory, &solve_res.status, &store, &fluid_ports, &game, &options,
            ).map(|(blueprint, comparison)| {
                println!("  [LAYOUT] {:38} | area={:?}->{:?} pipe={:?}->{:?} selected={}",
                    cfg.slug, comparison.baseline_area, comparison.candidate_area,
                    comparison.baseline_pipe_extent, comparison.candidate_pipe_extent,
                    if comparison.used_candidate { "clustered" } else { "legacy" });
                blueprint
            })
        } else {
            build_factory_blueprint(
                factory, &solve_res.status, &store, &fluid_ports, &game, &options,
            )
        };
        let build_time_ms = t0.elapsed().as_millis();

        match build_res {
            Err(e) => {
                println!(
                    "  [BUILD ERR] {:38} | {:5}ms | {e}",
                    cfg.slug, build_time_ms
                );
                metrics.push(ScenarioMetrics {
                    slug: cfg.slug.to_string(),
                    name: cfg.name.to_string(),
                    planet: cfg.planet.to_string(),
                    skipped_cold_start: false,
                    cold_start_loops: 0,
                    build_error: Some(e.to_string()),
                    build_time_ms,
                    clean_width: 0,
                    clean_height: 0,
                    clean_area: 0,
                    clean_entities: 0,
                    folded: false,
                    branches_total: 0,
                    branches_free_routed: 0,
                    static_verify_passed: false,
                    static_verify_errors: vec![e.to_string()],
                    factorio: None,
                });
            }
            Ok(mut generated) => {
                let cold_loops = generated.plan.cold_start_loops.len();
                let bb = generated.layout_report.bounding_box;
                let clean_w = bb.2 - bb.0 + 1;
                let clean_h = bb.3 - bb.1 + 1;
                let clean_area = i64::from(clean_w) * i64::from(clean_h);
                let clean_entities = generated.blueprint.entities.len();
                let folded = generated.layout_report.compaction.as_ref().is_some_and(|c| c.folded);
                let branches_total = generated.layout_report.branch_layouts.len();
                let branches_free_routed = generated
                    .layout_report
                    .branch_layouts
                    .iter()
                    .filter(|b| b.used_free_routing)
                    .count();

                let mut static_errs = Vec::new();
                if !generated.verification.tile_collisions.is_empty() {
                    static_errs.push(format!("collisions={}", generated.verification.tile_collisions.len()));
                }
                if !generated.verification.unpowered_entities.is_empty() {
                    static_errs.push(format!("unpowered={}", generated.verification.unpowered_entities.len()));
                }
                if generated.verification.power_grid_components > 1 {
                    static_errs.push(format!("grid_comp={}", generated.verification.power_grid_components));
                }
                if !generated.verification.invalid_wires.is_empty() {
                    static_errs.push(format!("bad_wires={}", generated.verification.invalid_wires.len()));
                }
                if !generated.verification.invalid_inserters.is_empty() {
                    static_errs.push(format!("bad_ins={}", generated.verification.invalid_inserters.len()));
                }
                if !generated.verification.unpaired_undergrounds.is_empty() {
                    static_errs.push(format!("bad_ug={}", generated.verification.unpaired_undergrounds.len()));
                }
                if !generated.verification.item_transport_errors.is_empty() {
                    static_errs.push(format!("transport={}", generated.verification.item_transport_errors.len()));
                }
                if !generated.verification.beacon_count_mismatches.is_empty() {
                    static_errs.push(format!("beacon_mismatch={}", generated.verification.beacon_count_mismatches.len()));
                }
                if let Some(ref pe) = generated.verification.pipeline_extent_exceeded {
                    static_errs.push(pe.clone());
                }

                let skipped_cold_start = cold_loops > 0;
                println!(
                    "  [{}] {:38} | {:3}x{:<3} ({:6}) | {:5}ms | free {}/{} | static={}{}",
                    if skipped_cold_start { "SKIP-CS" } else if generated.verification.passed { "GEN OK " } else { "GEN ERR" },
                    cfg.slug,
                    clean_w,
                    clean_h,
                    clean_area,
                    build_time_ms,
                    branches_free_routed,
                    branches_total,
                    generated.verification.passed,
                    if skipped_cold_start {
                        format!(" (cold_start_loops={cold_loops})")
                    } else if static_errs.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", static_errs.join(", "))
                    }
                );

                if !skipped_cold_start {
                    let mut io_opts = options.clone();
                    io_opts.include_sandbox_io = true;
                    io_opts.include_port_labels = false;
                    sandbox_io::attach_port_helpers(
                        &mut generated.blueprint,
                        &mut generated.layout_report,
                        &generated.plan,
                        &store,
                        Some(&catalog),
                        &io_opts,
                    );
                    let io_bp_str = encode_blueprint_string(&generated.blueprint)
                        .expect("encode sandbox blueprint");
                    let io_bb = generated.layout_report.bounding_box;
                    std::fs::write(out_dir.join(format!("{}.sandbox.bp.txt", cfg.slug)), &io_bp_str)
                        .expect("write bp");
                    let targets = cfg
                        .targets
                        .iter()
                        .map(|(name, rate)| TargetExpectation {
                            name: (*name).to_string(),
                            quality: "normal".to_string(),
                            rate: *rate,
                        })
                        .collect();
                    prepared.push(PreparedCase {
                        slug: cfg.slug.to_string(),
                        planet: cfg.planet.to_string(),
                        blueprint_string: io_bp_str,
                        expected_entities: generated.blueprint.entities.len(),
                        bp_width: io_bb.2 - io_bb.0 + 1,
                        bp_height: io_bb.3 - io_bb.1 + 1,
                        targets,
                    });
                }

                metrics.push(ScenarioMetrics {
                    slug: cfg.slug.to_string(),
                    name: cfg.name.to_string(),
                    planet: cfg.planet.to_string(),
                    skipped_cold_start,
                    cold_start_loops: cold_loops,
                    build_error: None,
                    build_time_ms,
                    clean_width: clean_w,
                    clean_height: clean_h,
                    clean_area,
                    clean_entities,
                    folded,
                    branches_total,
                    branches_free_routed,
                    static_verify_passed: generated.verification.passed,
                    static_verify_errors: static_errs,
                    factorio: None,
                });
            }
        }
    }

    if !skip_factorio && !prepared.is_empty() {
        let factorio_results = run_factorio_batch(
            &factorio_exe,
            &out_dir.join("factorio-env"),
            &prepared,
            warmup_ticks,
            window_ticks,
            min_ratio,
        );
        let mut by_slug: BTreeMap<String, FactorioCaseResult> = factorio_results
            .into_iter()
            .map(|r| (r.slug.clone(), r))
            .collect();
        println!("\n==================== FACTORIO 2.1 REAL-MACHINE RESULTS ====================");
        for m in &mut metrics {
            if let Some(res) = by_slug.remove(&m.slug) {
                let rates: Vec<String> = res
                    .targets
                    .iter()
                    .map(|t| {
                        format!(
                            "{}:{:.0}%/{:.0}%",
                            t.name,
                            t.ratio_w1 * 100.0,
                            t.ratio_w2 * 100.0
                        )
                    })
                    .collect();
                println!(
                    "  [{}] {:38} | rev {}/{} | noPwr={} ug={} | {}",
                    if res.passed { "PASS" } else { "FAIL" },
                    m.slug,
                    res.revived_entities,
                    res.expected_entities,
                    res.no_power_count,
                    res.unpaired_undergrounds,
                    rates.join(" ")
                );
                if !res.passed {
                    for r in &res.failure_reasons {
                        println!("      -> {r}");
                    }
                }
                m.factorio = Some(res);
            }
        }
    }

    // Print aggregate summary
    let active: Vec<&ScenarioMetrics> = metrics.iter().filter(|m| !m.skipped_cold_start).collect();
    let build_ok = active.iter().filter(|m| m.build_error.is_none()).count();
    let static_ok = active.iter().filter(|m| m.static_verify_passed).count();
    let total_branches: usize = active.iter().map(|m| m.branches_total).sum();
    let free_branches: usize = active.iter().map(|m| m.branches_free_routed).sum();
    let total_area: i64 = active.iter().map(|m| m.clean_area).sum();
    let total_time_ms: u128 = active.iter().map(|m| m.build_time_ms).sum();
    let factorio_ran = active.iter().filter(|m| m.factorio.is_some()).count();
    let factorio_pass = active
        .iter()
        .filter(|m| m.factorio.as_ref().is_some_and(|f| f.passed))
        .count();

    println!("\n============================== SUMMARY ==============================");
    println!(
        "  Active scenarios: {} (skipped cold-start: {})",
        active.len(),
        metrics.len() - active.len()
    );
    println!("  Build OK:         {}/{}", build_ok, active.len());
    println!("  Static Verify OK: {}/{}", static_ok, active.len());
    println!(
        "  Free-routed:      {}/{} ({:.1}%)",
        free_branches,
        total_branches,
        if total_branches > 0 {
            100.0 * free_branches as f64 / total_branches as f64
        } else {
            0.0
        }
    );
    println!("  Total clean area: {} tiles^2", total_area);
    println!("  Total build time: {} ms", total_time_ms);
    if factorio_ran > 0 {
        println!("  Factorio 2.1 OK:  {}/{}", factorio_pass, factorio_ran);
    }

    let report = SuiteReport {
        scenarios: metrics.clone(),
    };
    let report_path = out_dir.join("suite_report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report).unwrap())
        .expect("write suite_report.json");
    println!("  Report written:   {}", report_path.display());

    if let Some(base_path) = compare_path {
        let base_raw = std::fs::read_to_string(&base_path).expect("read baseline report");
        let base: SuiteReport = serde_json::from_str(&base_raw).expect("parse baseline report");
        let base_map: BTreeMap<String, ScenarioMetrics> = base
            .scenarios
            .into_iter()
            .map(|s| (s.slug.clone(), s))
            .collect();
        println!("\n====================== BASELINE COMPARISON ======================");
        println!(
            "  {:38} | {:>11} -> {:>11} | {:>8} | {:>7} -> {:>7}",
            "Scenario", "Base WxH", "New WxH", "Area %", "BaseF", "NewF"
        );
        let mut sum_base_area = 0i64;
        let mut sum_new_area = 0i64;
        for m in &metrics {
            if m.skipped_cold_start {
                continue;
            }
            if let Some(b) = base_map.get(&m.slug)
                && b.clean_area > 0
                && m.clean_area > 0
            {
                sum_base_area += b.clean_area;
                sum_new_area += m.clean_area;
                let pct = 100.0 * (m.clean_area as f64 - b.clean_area as f64) / b.clean_area as f64;
                let bf = b.factorio.as_ref().map_or("-", |f| if f.passed { "PASS" } else { "FAIL" });
                let nf = m.factorio.as_ref().map_or("-", |f| if f.passed { "PASS" } else { "FAIL" });
                println!(
                    "  {:38} | {:>4}x{:<4}    -> {:>4}x{:<4}    | {:>+7.1}% | {:>7} -> {:>7}",
                    m.slug,
                    b.clean_width,
                    b.clean_height,
                    m.clean_width,
                    m.clean_height,
                    pct,
                    bf,
                    nf
                );
            }
        }
        if sum_base_area > 0 {
            let total_pct =
                100.0 * (sum_new_area as f64 - sum_base_area as f64) / sum_base_area as f64;
            println!(
                "  TOTAL AREA: {} -> {} ({:+.1}%)",
                sum_base_area, sum_new_area, total_pct
            );
        }
    }
}
