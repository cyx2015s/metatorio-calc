//! Real-machine Factorio 2.1 headless blueprint verifier and benchmark suite.
//!
//! Generates Vanilla + Space Age blueprints and attaches sandbox sources and drains.
//! Runs Factorio once for the full suite, with isolated configuration and a separate
//! planet-matched lab surface per case. By default, hold production until every
//! external belt backs up, then release the machines and seed item loops once.
//! Check the following conditions on each surface.
//!
//!   1. All requested belts backed up, no early crafts and all held machines released.
//!   2. Zero placement/revive failures (exact entity count revived, all module proxies fulfilled)
//!   3. All consumers powered and all tunnels paired, except verified pickup terminals.
//!   4. After warm-up, target delivery >= min_ratio (default 95%)
//!      of the LP-planned target rate during both observation windows.
//!   5. Physical beacon counts and minimum live crafting speeds at window boundaries.
//!   6. Optional additional --sustain-ticks interval with independent gating,
//!      cumulative deliveries, and --diagnose per-machine status histograms
//!      and net use of external resources from per-surface statistics.

mod solved;
use solved::SolvedFactory;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use metatorio_blueprint::{
    BeltSpec, BeltTier, ColdStartSeed, FluidPortRegistry, LayoutOptions, LogisticsCatalog,
    encode_blueprint_string, sandbox_io,
};
use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{DualVar, IdWithQuality, LocalActivity, ModuleConfig, RecipeMechanic};
use metatorio_data::{Temperature, store::PrototypeStore};
use metatorio_runtime::document::{
    AppDocument, AutoBeaconPlan, BeaconLayoutStrategy, ExternalInput, FactoryDocument,
    FactorySettings, FlowTarget, MechanicEntry, PlanningPreferences, ProjectDocument,
    ProjectSettings,
};
use metatorio_runtime::id::{ExternalInputId, FactoryId, MechanicId, ProjectId, TargetId};
use metatorio_runtime::solve::Runtime;
use metatorio_solver::LpSolver;
use serde::{Deserialize, Serialize};

const DEFAULT_FACTORIO_EXE: &str = r"D:\异星工厂\Factorio_2.1\bin\x64\factorio.exe";

struct ScenarioConfig<'a> {
    slug: &'a str,
    name: &'a str,
    planet: &'a str,
    /// Optional planner mode for runtime surfaces without a PlanetPrototype.
    /// The game test surface is selected independently of the LP fixture.
    plan_without_planet: bool,
    implicit_sources: bool,
    strict_sink: bool,
    targets: Vec<(&'a str, f64)>,
    external_items: Vec<&'a str>,
    external_fluids: Vec<(&'a str, [Temperature; 2])>,
    target_temperatures: BTreeMap<&'a str, [Temperature; 2]>,
    external_entities: Vec<&'a str>,
    /// A demand matrix starts from free electricity, heat and declared imports.
    free_imports: bool,
    no_research_bonuses: bool,
    electricity_penalty: f64,
    equipment_quality: &'a str,
    recipe_productivity: Option<&'a BTreeMap<String, f64>>,
    /// For auto-planning these are choices. Fixed columns receive the
    /// listed modules in order, one per occupied slot.
    modules: Vec<&'a str>,
    beacons: Vec<AutoBeaconPlan>,
    machine_prefs_override: Option<Vec<&'a str>>,
    /// Exact (recipe, machine) columns for isolated layout experiments.
    fixed_recipes: Vec<(&'a str, &'a str)>,
    belt_tier: BeltTier,
    stack_size: u32,
    pole_override: Option<&'a str>,
    fuel: Option<&'a str>,
    probe: Option<&'a matrix::Case>,
}

impl<'a> ScenarioConfig<'a> {
    fn default_nauvis(slug: &'a str, name: &'a str) -> Self {
        Self {
            slug,
            name,
            planet: "nauvis",
            plan_without_planet: false,
            implicit_sources: false,
            strict_sink: false,
            targets: Vec::new(),
            external_items: Vec::new(),
            external_fluids: Vec::new(),
            target_temperatures: BTreeMap::new(),
            external_entities: Vec::new(),
            free_imports: false,
            no_research_bonuses: false,
            electricity_penalty: 0.,
            equipment_quality: "normal",
            recipe_productivity: None,
            modules: Vec::new(),
            beacons: Vec::new(),
            machine_prefs_override: None,
            fixed_recipes: Vec::new(),
            belt_tier: BeltTier::Red,
            stack_size: 1,
            pole_override: None,
            fuel: None,
            probe: None,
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

fn build_scenarios() -> Vec<ScenarioConfig<'static>> {
    let mut s = Vec::new();

    // Red science (Yellow)
    {
        let mut c =
            ScenarioConfig::default_nauvis("s01_red_science_folded", "Red Science 1/s (Yellow)");
        c.targets = vec![("automation-science-pack", 1.0)];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.belt_tier = BeltTier::Yellow;
        s.push(c);
    }

    // Red + Green science (Red)
    {
        let mut c =
            ScenarioConfig::default_nauvis("s02_red_green_folded", "Red + Green Science 1/s (Red)");
        c.targets = vec![
            ("automation-science-pack", 1.0),
            ("logistic-science-pack", 1.0),
        ];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Blue science + fluids (Red)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s03_blue_science_fluids_folded",
            "Blue Science + Fluids 1/s (Red)",
        );
        c.targets = vec![("chemical-science-pack", 1.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal"];
        c.external_fluids = vec![("petroleum-gas", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Beaconed Processing Units 3/s (Blue)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s04_blue_circuits_beaconed_folded",
            "Processing Units 3/s Beaconed (Blue)",
        );
        c.targets = vec![("processing-unit", 3.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "plastic-bar"];
        c.external_fluids = vec![("sulfuric-acid", Temperature::from(25).point())];
        c.modules = vec!["productivity-module-3", "speed-module-3"];
        c.beacons = two_speed3_beacons();
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // Oil Refinery + Cracking + Rocket Fuel + Sulfur (Red)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s05_oil_rocket_fuel_folded",
            "Oil Refinery + Cracking + Rocket Fuel 2/s (Red)",
        );
        c.targets = vec![("rocket-fuel", 2.0), ("sulfur", 2.0)];
        c.external_fluids = vec![("crude-oil", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Fulgora EM Science 1/s (Turbo)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s06_fulgora_em_science_folded",
            "Fulgora EM Science 1/s (Turbo)",
        );
        c.planet = "fulgora";
        c.targets = vec![("electromagnetic-science-pack", 1.0)];
        c.external_entities = vec!["scrap"];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // Fulgora EM Science 1/s Stacked x4 (Turbo)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s06b_fulgora_stacked4_folded",
            "Fulgora EM Science 1/s Stacked x4 (Turbo)",
        );
        c.planet = "fulgora";
        c.targets = vec![("electromagnetic-science-pack", 1.0)];
        c.external_entities = vec!["scrap"];
        c.belt_tier = BeltTier::Turbo;
        c.stack_size = 4;
        s.push(c);
    }

    // Gleba Ag Science (finite startup stock)
    {
        let mut c = ScenarioConfig::default_nauvis("s07_gleba_ag_science", "Gleba Ag Science");
        c.planet = "gleba";
        c.targets = vec![("agricultural-science-pack", 1.0), ("spoilage", 2.0)];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Vulcanus Metallurgic Science 1/s (Turbo)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s08_vulcanus_metallurgic_folded",
            "Vulcanus Metallurgic Science 1/s (Turbo)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("metallurgic-science-pack", 1.0)];
        c.external_items = vec!["tungsten-ore", "calcite", "coal"];
        c.external_fluids = vec![
            ("lava", Temperature::from(1500).point()),
            ("sulfuric-acid", Temperature::from(25).point()),
        ];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // Military Science 2/s (Red)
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

    // Production Science 1.5/s (Blue)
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

    // Utility Science 1.5/s (Blue, lubricant + sulfuric acid)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s11_utility_science",
            "Utility Science 1.5/s (Blue + 2 Fluids)",
        );
        c.targets = vec![("utility-science-pack", 1.5)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "plastic-bar"];
        c.external_fluids = vec![
            ("lubricant", Temperature::from(25).point()),
            ("sulfuric-acid", Temperature::from(25).point()),
        ];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // Many-input 5-item recipe (Rocket Silo 0.2/s -> paired feeds)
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

    // Many-input 6-item recipe (Fusion Reactor Equipment 0.2/s -> paired feeds)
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

    // Many-input 4-item + fluid (Foundry on Vulcanus, 0.5/s)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s14_foundry_5in_fluid",
            "Foundry 0.5/s (4 Solid + 1 Fluid on Vulcanus)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("foundry", 0.5)];
        c.external_items = vec![
            "tungsten-carbide",
            "steel-plate",
            "electronic-circuit",
            "refined-concrete",
        ];
        c.external_fluids = vec![("lubricant", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // Multi-lane high-throughput Yellow belts (Green Circuits 35/s -> multiple lanes on gap=4!)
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

    // High-rate Red Circuits 15/s (Blue, double-row + multi-lane)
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

    // Stacked x4 Turbo high throughput (Gears 120/s + Steel 25/s)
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

    // Beaconed LDS 6/s (Blue + lane sharing + beacons)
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

    // Multi-fluid refinery + lubricant + sulfuric acid + batteries + flying robot frame
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s19_multifluid_robot_frames",
            "Multi-Fluid Oil -> Batteries + Robot Frames 1/s (Red)",
        );
        c.targets = vec![("flying-robot-frame", 1.0), ("battery", 2.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate"];
        c.external_fluids = vec![("crude-oil", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Vulcanus molten-metal Processing Units 8/s (lava + calcite + coal + sulfuric acid)
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s20_vulcanus_molten_blue_circuits",
            "Vulcanus Molten Processing Units 8/s (Turbo)",
        );
        c.planet = "vulcanus";
        c.targets = vec![("processing-unit", 8.0)];
        c.external_items = vec!["calcite", "coal"];
        c.external_fluids = vec![
            ("lava", Temperature::from(1500).point()),
            ("sulfuric-acid", Temperature::from(25).point()),
            ("petroleum-gas", Temperature::from(25).point()),
        ];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // Fulgora higher-rate EM science 2/s (multi-lane scrap + 12-output recycler)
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

    // 4 Nauvis Sciences Combined (15+ branches, items + fluids)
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
        c.external_fluids = vec![("petroleum-gas", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Blue;
        s.push(c);
    }

    // Substation poles (2x2 pole geometry) on Blue Science 2/s
    {
        let mut c = ScenarioConfig::default_nauvis(
            "s23_substation_blue_science",
            "Blue Science 2/s with Substations (Blue)",
        );
        c.targets = vec![("chemical-science-pack", 2.0)];
        c.external_items = vec!["iron-plate", "copper-plate", "steel-plate", "coal"];
        c.external_fluids = vec![("petroleum-gas", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Blue;
        c.pole_override = Some("substation");
        s.push(c);
    }

    // High-tier Modules 3 (Speed + Prod 3, multi-tier EM-plant chain)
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
        c.external_fluids = vec![("sulfuric-acid", Temperature::from(25).point())];
        c.belt_tier = BeltTier::Turbo;
        s.push(c);
    }

    // Same raw-resource boundary and LP settings as floorplan_2d_exp.
    // A long multi-fluid chain can require relay pumps in both directions.
    {
        let mut c = ScenarioConfig::default_nauvis("s25_six_sciences", "Nauvis 六瓶科研包各 2/s");
        c.targets = vec![
            ("automation-science-pack", 2.),
            ("logistic-science-pack", 2.),
            ("military-science-pack", 2.),
            ("chemical-science-pack", 2.),
            ("production-science-pack", 2.),
            ("utility-science-pack", 2.),
        ];
        c.external_entities = vec!["iron-ore", "copper-ore", "coal", "crude-oil", "stone"];
        c.electricity_penalty = 1e-6;
        c.modules = vec!["productivity-module-3"];
        c.machine_prefs_override = Some(vec![]);
        s.push(c);
    }
    for (slug, target, rate, inputs, tier) in [
        (
            "d01_dense_gears",
            "iron-gear-wheel",
            25.,
            vec!["iron-plate"],
            BeltTier::Blue,
        ),
        (
            "d02_dense_cable",
            "copper-cable",
            30.,
            vec!["copper-plate"],
            BeltTier::Blue,
        ),
        (
            "d03_dense_circuits",
            "electronic-circuit",
            5.,
            vec!["copper-plate", "iron-plate"],
            BeltTier::Red,
        ),
        (
            "d04_dense_science",
            "automation-science-pack",
            2.5,
            vec!["iron-gear-wheel", "copper-plate"],
            BeltTier::Red,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(target, rate)];
        c.external_items = inputs;
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        c.belt_tier = tier;
        s.push(c);
    }
    let mut pair = ScenarioConfig::default_nauvis("d05_dense_shared", "Gears and sticks");
    pair.targets = vec![("iron-gear-wheel", 5.), ("iron-stick", 10.)];
    pair.external_items = vec!["iron-plate"];
    pair.machine_prefs_override = Some(vec!["assembling-machine-3"]);
    s.push(pair);

    // Match S15's LP and equipment. At each whole output belt the 3:2
    // cable/circuit chain needs another 1.5 yellow belts of copper plates.
    for (slug, rate) in [
        ("d06_dense_circuits_yellow_15", 15.),
        ("d07_dense_circuits_yellow_30", 30.),
        ("d08_dense_circuits_yellow_45", 45.),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![("electronic-circuit", rate)];
        c.external_items = vec!["iron-plate", "copper-plate"];
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        c.belt_tier = BeltTier::Yellow;
        s.push(c);
    }

    // One iron feed, dissimilar row lengths. Reverse the dominant product,
    // then add a long smelting row (10 furnaces and two single assemblers).
    for (slug, gears, sticks, tier) in [
        ("d09_dense_wide_gears", 20., 5., BeltTier::Blue),
        ("d10_dense_wide_sticks", 2.5, 40., BeltTier::Red),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![("iron-gear-wheel", gears), ("iron-stick", sticks)];
        c.external_items = vec!["iron-plate"];
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        c.belt_tier = tier;
        s.push(c);
    }
    let mut steel =
        ScenarioConfig::default_nauvis("d11_dense_shared_steel", "Gears, sticks and steel");
    steel.targets = vec![
        ("iron-gear-wheel", 2.5),
        ("iron-stick", 5.),
        ("steel-plate", 1.25),
    ];
    steel.external_items = vec!["iron-plate"];
    steel.machine_prefs_override = Some(vec!["assembling-machine-3", "electric-furnace"]);
    steel.belt_tier = BeltTier::Yellow;
    s.push(steel);

    // Three independent feeds, 1:1 and 1:10 direct transfers, and the same
    // one-ingredient recipe at a half yellow belt and a full turbo belt.
    for (slug, target, rate, inputs, tier) in [
        (
            "d12_dense_inserters",
            "inserter",
            10.,
            vec!["iron-plate", "iron-gear-wheel", "electronic-circuit"],
            BeltTier::Yellow,
        ),
        (
            "d13_dense_belts",
            "transport-belt",
            20.,
            vec!["iron-plate"],
            BeltTier::Red,
        ),
        (
            "d14_dense_science_gears",
            "automation-science-pack",
            2.5,
            vec!["iron-plate", "copper-plate"],
            BeltTier::Yellow,
        ),
        (
            "d15_dense_cable_half_yellow",
            "copper-cable",
            7.5,
            vec!["copper-plate"],
            BeltTier::Yellow,
        ),
        (
            "d16_dense_cable_full_turbo",
            "copper-cable",
            60.,
            vec!["copper-plate"],
            BeltTier::Turbo,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(target, rate)];
        c.external_items = inputs;
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        c.belt_tier = tier;
        s.push(c);
    }
    // Local intermediates. These exercise an ingredient at several stages,
    // a three-stage chain, and one gear source shared by two final products.
    for (slug, targets, inputs) in [
        (
            "d17_dense_inserter_gears",
            vec![("inserter", 5.)],
            vec!["iron-plate", "electronic-circuit"],
        ),
        (
            "d18_dense_undergrounds",
            vec![("underground-belt", 2.)],
            vec!["iron-plate"],
        ),
        (
            "d19_dense_logistics",
            vec![("inserter", 2.5), ("transport-belt", 5.)],
            vec!["iron-plate", "electronic-circuit"],
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = targets;
        c.external_items = inputs;
        c.machine_prefs_override = Some(vec!["assembling-machine-3"]);
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Compact machine faces. Plain assemblers and chemical plants keep the
    // number of machines predictable with neither beacons nor modules.
    const ASSEMBLER: &str = "assembling-machine-3";
    const CHEMICAL: &str = "chemical-plant";
    let acid = ("sulfuric-acid", Temperature::from(25).point());
    let oil = ("lubricant", Temperature::from(25).point());
    let gas = ("petroleum-gas", Temperature::from(25).point());
    let water = ("water", Temperature::from(15).point());
    for (slug, machine, product, rate, intermediate, items, fluids) in [
        (
            "f01_faces_processor_one",
            ASSEMBLER,
            "processing-unit",
            0.125,
            None,
            vec!["electronic-circuit", "advanced-circuit"],
            vec![acid],
        ),
        (
            "f02_faces_processor_two",
            ASSEMBLER,
            "processing-unit",
            0.25,
            None,
            vec!["electronic-circuit", "advanced-circuit"],
            vec![acid],
        ),
        (
            "f03_faces_processor_six",
            ASSEMBLER,
            "processing-unit",
            0.75,
            None,
            vec!["electronic-circuit", "advanced-circuit"],
            vec![acid],
        ),
        (
            "f04_faces_electric_engines",
            ASSEMBLER,
            "electric-engine-unit",
            0.375,
            None,
            vec!["engine-unit", "electronic-circuit"],
            vec![oil],
        ),
        (
            "f05_faces_battery_one",
            CHEMICAL,
            "battery",
            0.25,
            None,
            vec!["iron-plate", "copper-plate"],
            vec![acid],
        ),
        (
            "f06_faces_battery_four",
            CHEMICAL,
            "battery",
            1.,
            None,
            vec!["iron-plate", "copper-plate"],
            vec![acid],
        ),
        (
            "f07_faces_sulfur_two",
            CHEMICAL,
            "sulfur",
            4.,
            None,
            vec![],
            vec![water, gas],
        ),
        (
            "f08_faces_sulfur_five",
            CHEMICAL,
            "sulfur",
            10.,
            None,
            vec![],
            vec![water, gas],
        ),
        (
            "f09_faces_plastic_three",
            CHEMICAL,
            "plastic-bar",
            6.,
            None,
            vec!["coal"],
            vec![gas],
        ),
        (
            "f10_faces_concrete",
            ASSEMBLER,
            "concrete",
            5.,
            None,
            vec!["stone-brick", "iron-ore"],
            vec![water],
        ),
        (
            "f11_faces_refined",
            ASSEMBLER,
            "refined-concrete",
            2.5,
            None,
            vec!["concrete", "iron-stick", "steel-plate"],
            vec![water],
        ),
        // Two stages, with water on both stages or lubricant on just the last.
        (
            "f12_faces_concrete_chain",
            ASSEMBLER,
            "refined-concrete",
            1.25,
            Some("concrete"),
            vec!["stone-brick", "iron-ore", "iron-stick", "steel-plate"],
            vec![water],
        ),
        (
            "f13_faces_engine_chain",
            ASSEMBLER,
            "electric-engine-unit",
            0.25,
            Some("engine-unit"),
            vec![
                "steel-plate",
                "iron-gear-wheel",
                "pipe",
                "electronic-circuit",
            ],
            vec![oil],
        ),
        // Small direct-transfer controls and a shared circuit feed.
        (
            "f14_faces_green_pair",
            ASSEMBLER,
            "electronic-circuit",
            1.25,
            Some("copper-cable"),
            vec!["copper-plate", "iron-plate"],
            vec![],
        ),
        (
            "f15_faces_red_pair",
            ASSEMBLER,
            "advanced-circuit",
            0.2,
            Some("copper-cable"),
            vec!["electronic-circuit", "plastic-bar", "copper-plate"],
            vec![],
        ),
        (
            "f16_faces_processor_chain",
            ASSEMBLER,
            "processing-unit",
            0.25,
            Some("advanced-circuit"),
            vec!["electronic-circuit", "plastic-bar", "copper-cable"],
            vec![acid],
        ),
        (
            "f17_faces_green_three_to_two",
            ASSEMBLER,
            "electronic-circuit",
            5.,
            Some("copper-cable"),
            vec!["copper-plate", "iron-plate"],
            vec![],
        ),
        (
            "f18_faces_green_five_to_three",
            ASSEMBLER,
            "electronic-circuit",
            7.5,
            Some("copper-cable"),
            vec!["copper-plate", "iron-plate"],
            vec![],
        ),
        (
            "f19_faces_inserter_pair",
            ASSEMBLER,
            "inserter",
            2.5,
            Some("iron-gear-wheel"),
            vec!["iron-plate", "electronic-circuit"],
            vec![],
        ),
        (
            "f20_faces_engine_single",
            ASSEMBLER,
            "engine-unit",
            0.125,
            None,
            vec!["steel-plate", "iron-gear-wheel", "pipe"],
            vec![],
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(product, rate)];
        c.external_items = items;
        c.external_fluids = fluids;
        c.fixed_recipes = intermediate
            .into_iter()
            .chain([product])
            .map(|recipe| (recipe, machine))
            .collect();
        s.push(c);
    }

    // A chain and two converging dependency trees. The fourth stage in
    // f22 consumes the output of a machine already served on two faces.
    for (slug, product, rate, upstream, items, fluid) in [
        (
            "f21_faces_geared_engine",
            "electric-engine-unit",
            0.125,
            vec!["iron-gear-wheel", "engine-unit"],
            vec!["iron-plate", "steel-plate", "pipe", "electronic-circuit"],
            oil,
        ),
        (
            "f22_faces_engine_tree",
            "electric-engine-unit",
            0.125,
            vec!["iron-gear-wheel", "pipe", "engine-unit"],
            vec!["iron-plate", "steel-plate", "electronic-circuit"],
            oil,
        ),
        // Six 10-item batches per default 120 s window. Scale by 1.25
        // with 240 s windows to exercise a fully loaded concrete plant.
        (
            "f23_faces_refined_tree",
            "refined-concrete",
            0.5,
            vec!["iron-stick", "concrete"],
            vec!["iron-plate", "steel-plate", "stone-brick", "iron-ore"],
            water,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(product, rate)];
        c.external_items = items;
        c.external_fluids = vec![fluid];
        c.fixed_recipes = upstream
            .into_iter()
            .chain([product])
            .map(|recipe| (recipe, ASSEMBLER))
            .collect();
        s.push(c);
    }

    // Repetition benchmarks. One plain assembler makes 1/8 processor/s,
    // consuming 2.5 green circuits/s. Include both exact and overfull belts.
    for (slug, machines, tier) in [
        ("r01_repeat_processor_13", 13, BeltTier::Red), // 32.5 > 30
        ("r02_repeat_processor_14", 14, BeltTier::Blue),
        ("r03_repeat_processor_16", 16, BeltTier::Blue),
        ("r04_repeat_processor_18", 18, BeltTier::Blue), // 45
        ("r05_repeat_processor_24", 24, BeltTier::Turbo), // 60
        ("r06_repeat_processor_32", 32, BeltTier::Blue), // 80
        ("r07_repeat_processor_48", 48, BeltTier::Turbo), // 120
        ("r08_repeat_processor_64", 64, BeltTier::Turbo), // 160
        ("r19_repeat_processor_96", 96, BeltTier::Turbo), // 240
        ("r20_repeat_processor_128", 128, BeltTier::Turbo), // 320
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![("processing-unit", f64::from(machines) / 8.)];
        c.external_items = vec!["electronic-circuit", "advanced-circuit"];
        c.external_fluids = vec![acid];
        c.fixed_recipes = vec![("processing-unit", ASSEMBLER)];
        c.belt_tier = tier;
        s.push(c);
    }

    // Red belts: below, above and exactly at one output belt. The battery
    // case instead stresses a prime number of slow, three-ingredient cells.
    for (slug, machine, product, rate, items, fluids) in [
        (
            "r09_repeat_sulfur_13",
            CHEMICAL,
            "sulfur",
            26.,
            vec![],
            vec![water, gas],
        ),
        (
            "r10_repeat_plastic_16",
            CHEMICAL,
            "plastic-bar",
            32.,
            vec!["coal"],
            vec![gas],
        ),
        (
            "r11_repeat_battery_17",
            CHEMICAL,
            "battery",
            4.25,
            vec!["iron-plate", "copper-plate"],
            vec![acid],
        ),
        (
            "r12_repeat_concrete_24",
            ASSEMBLER,
            "concrete",
            30.,
            vec!["stone-brick", "iron-ore"],
            vec![water],
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(product, rate)];
        c.external_items = items;
        c.external_fluids = fluids;
        c.fixed_recipes = vec![(product, machine)];
        c.belt_tier = BeltTier::Red;
        s.push(c);
    }

    // Compare supplying pipes and building them locally, then repeat the
    // 4:3 concrete and 3:2 wire chains. The last chain has fractional rows.
    for (slug, product, rate, upstream, items, fluids, tier) in [
        (
            "r13_repeat_engine_chain",
            "electric-engine-unit",
            2.5,
            vec!["iron-gear-wheel", "engine-unit"],
            vec!["iron-plate", "steel-plate", "pipe", "electronic-circuit"],
            vec![oil],
            BeltTier::Red,
        ),
        (
            "r14_repeat_engine_tree",
            "electric-engine-unit",
            2.5,
            vec!["iron-gear-wheel", "pipe", "engine-unit"],
            vec!["iron-plate", "steel-plate", "electronic-circuit"],
            vec![oil],
            BeltTier::Red,
        ),
        (
            "r15_repeat_refined_28",
            "refined-concrete",
            10.,
            vec!["concrete"],
            vec!["stone-brick", "iron-ore", "iron-stick", "steel-plate"],
            vec![water],
            BeltTier::Red,
        ),
        (
            "r16_repeat_refined_49",
            "refined-concrete",
            17.5,
            vec!["concrete"],
            vec!["stone-brick", "iron-ore", "iron-stick", "steel-plate"],
            vec![water],
            BeltTier::Red,
        ),
        (
            "r17_repeat_green_30",
            "electronic-circuit",
            30.,
            vec!["copper-cable"],
            vec!["copper-plate", "iron-plate"],
            vec![],
            BeltTier::Blue,
        ),
        (
            "r18_repeat_green_fractional",
            "electronic-circuit",
            16.25,
            vec!["copper-cable"],
            vec!["copper-plate", "iron-plate"],
            vec![],
            BeltTier::Red,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.targets = vec![(product, rate)];
        c.external_items = items;
        c.external_fluids = fluids;
        c.fixed_recipes = upstream
            .into_iter()
            .chain([product])
            .map(|recipe| (recipe, ASSEMBLER))
            .collect();
        c.belt_tier = tier;
        s.push(c);
    }
    s
}

const DEFAULT_DUMP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/data-raw-dump.json"
);

#[cfg(test)]
fn load_store_and_ports() -> (PrototypeStore, FluidPortRegistry) {
    let raw = std::fs::read(DEFAULT_DUMP).expect("failed to read assets/data-raw-dump.json");
    let dump: serde_json::Value = serde_json::from_slice(&raw).expect("failed to parse dump JSON");
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let store = PrototypeStore::load(&dump).expect("failed to load PrototypeStore");
    (store, ports)
}

fn layout_options(cfg: &ScenarioConfig, catalog: &LogisticsCatalog) -> LayoutOptions {
    let mut options = LayoutOptions {
        belt_tier: cfg.belt_tier,
        belt_spec: Some(BeltSpec::from_tier(cfg.belt_tier).with_stack_size(cfg.stack_size)),
        belt_stack_size: cfg.stack_size,
        tech_bonuses: catalog.tech_bonuses,
        output_inserter_name: (cfg.stack_size > 1).then(|| "stack-inserter".to_string()),
        include_port_labels: false,
        include_sandbox_io: false,
        ..LayoutOptions::default()
    };
    if let Some(pole_name) = cfg.pole_override
        && let Some(pole) = catalog.pole_by_name(pole_name)
    {
        options.set_pole(pole);
    }
    options
}

fn build_doc(cfg: &ScenarioConfig) -> AppDocument {
    let project_id = ProjectId(1);
    let factory_id = FactoryId(2);

    let settings = ProjectSettings {
        all_accessible: true,
        ignore_productivity: cfg.no_research_bonuses
            || cfg.recipe_productivity.is_some()
            || !cfg.fixed_recipes.is_empty(),
        recipe_productivity: cfg
            .recipe_productivity
            .into_iter()
            .flatten()
            .map(
                |(recipe, &productivity)| metatorio_runtime::document::RecipeProductivity {
                    recipe: recipe.clone(),
                    productivity,
                },
            )
            .collect(),
        quality_limit: Some(cfg.equipment_quality.to_string()),
        major_quality: cfg.equipment_quality.to_string(),
        solver: LpSolver::Highs,
        ..ProjectSettings::default()
    };

    let machine_preferences = if let Some(ref ov) = cfg.machine_prefs_override {
        ov.iter()
            .map(|m| IdWithQuality::new(*m, cfg.equipment_quality))
            .collect()
    } else if cfg.planet == "fulgora" || cfg.planet == "gleba" {
        Vec::new()
    } else {
        vec![
            IdWithQuality::new("assembling-machine-3", cfg.equipment_quality),
            IdWithQuality::new("electric-furnace", cfg.equipment_quality),
            IdWithQuality::new("chemical-plant", cfg.equipment_quality),
            IdWithQuality::new("oil-refinery", cfg.equipment_quality),
            IdWithQuality::new("foundry", cfg.equipment_quality),
            IdWithQuality::new("electromagnetic-plant", cfg.equipment_quality),
        ]
    };

    let planning = PlanningPreferences {
        alternative_count: Some(1),
        machine_preferences,
        enumerate_modules: cfg
            .modules
            .iter()
            .map(|m| IdWithQuality::new(*m, cfg.equipment_quality))
            .collect(),
        enumerate_beacons: cfg.beacons.clone(),
        preserve_existing_mechanics: false,
        ignore_surface_conditions: false,
        process_filters: Vec::new(),
    };

    let targets: Vec<FlowTarget> = cfg
        .targets
        .iter()
        .enumerate()
        .map(|(i, (item, amount))| FlowTarget {
            id: TargetId((i + 1) as u64),
            flow: if let Some(name) = item.strip_prefix("fluid:") {
                DualVar::Fluid {
                    name: name.to_string(),
                    temperature: cfg.target_temperatures[name],
                }
            } else {
                DualVar::Item(IdWithQuality::new(*item, "normal"))
            },
            amount: *amount,
        })
        .collect();

    let mut external_inputs = Vec::new();
    let mut ext_id = 1u64;
    let import_penalty = if cfg.free_imports { 0. } else { 1. };
    external_inputs.push(ExternalInput {
        id: ExternalInputId(ext_id),
        flow: DualVar::Electricity,
        penalty: cfg.electricity_penalty,
    });
    ext_id += 1;

    // Fixed-variant tests measure logistics on a lab pad. The selected
    // prototype can also require external heating on its native planet.
    if cfg.free_imports || cfg.probe.is_some() {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Heat,
            penalty: 0.,
        });
        ext_id += 1;
    }
    for item in &cfg.external_items {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Item(IdWithQuality::new(*item, "normal")),
            penalty: import_penalty,
        });
        ext_id += 1;
    }
    for ent in &cfg.external_entities {
        external_inputs.push(ExternalInput {
            id: ExternalInputId(ext_id),
            flow: DualVar::Entity(IdWithQuality::new(*ent, "normal")),
            penalty: import_penalty,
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
            penalty: import_penalty,
        });
        ext_id += 1;
    }

    let mut factory = FactoryDocument {
        id: factory_id,
        overrides: Default::default(),
        inspection_settings: Default::default(),
        name: cfg.name.to_string(),
        settings: FactorySettings {
            planet: (!cfg.plan_without_planet).then(|| cfg.planet.to_string()),
            surface: cfg.probe.and_then(matrix::Case::surface).map(str::to_owned),
            ..FactorySettings::default()
        },
        strict_source: !cfg.implicit_sources,
        strict_sink: cfg.strict_sink,
        budgets: Vec::new(),
        targets,
        target_expressions: Vec::new(),
        external_inputs,
        mechanics: cfg
            .fixed_recipes
            .iter()
            .enumerate()
            .map(|(i, &(recipe, machine))| MechanicEntry {
                id: MechanicId(i as u64 + 1),
                enabled: true,
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    recipe: IdWithQuality::new(recipe, "normal"),
                    machine: IdWithQuality::new(machine, cfg.equipment_quality),
                    module_config: ModuleConfig {
                        modules: planning.enumerate_modules.clone(),
                        beacons: vec![],
                    },
                    ..Default::default()
                }),
            })
            .collect(),
    };

    if let Some(fuel) = cfg.fuel {
        let id = MechanicId(factory.mechanics.len() as u64 + 1);
        factory.mechanics.push(MechanicEntry {
            id,
            enabled: true,
            mechanic: LocalActivity::item_fuel(metatorio_core::mechanic::ItemFuelMechanic {
                item: IdWithQuality::new(fuel, "normal"),
            }),
        });
    }
    AppDocument {
        projects: vec![ProjectDocument {
            row_annotations: Default::default(),
            inspection_settings: Default::default(),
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

fn solve_case(
    rt: &mut Runtime,
    cfg: &ScenarioConfig,
) -> Result<SolvedFactory, metatorio_runtime::RuntimeError> {
    // Preferences do not restrict candidate recipes. For example, recycling
    // a supplied green circuit could otherwise replace local wire production.
    SolvedFactory::run(rt, ProjectId(1), FactoryId(2), cfg.fixed_recipes.is_empty())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TargetExpectation {
    name: String,
    quality: String,
    rate: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ScenarioMetrics {
    slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topology: Option<matrix::Topology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_plan: Option<autoplanning::Report>,
    name: String,
    planet: String,
    skipped_cold_start: bool,
    cold_start_loops: usize,
    #[serde(default)]
    routed_candidates: usize,
    #[serde(default)]
    rejected_by_limits: usize,
    #[serde(default)]
    input_ports: usize,
    #[serde(default)]
    output_ports: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port_budget: Option<metatorio_blueprint::boundary::Budget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recovery_inputs: Vec<metatorio_blueprint::extract::RecoveryInput>,
    #[serde(default)]
    layout_hash: Option<String>,
    #[serde(default)]
    total_machines: usize,
    #[serde(default)]
    additional_machines: usize,
    build_error: Option<String>,
    build_time_ms: u128,
    clean_width: i32,
    clean_height: i32,
    clean_area: i64,
    clean_entities: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    arm_rate_gaps: Vec<metatorio_blueprint::ArmRateGap>,
    #[serde(default)]
    clean_poles: usize,
    #[serde(default)]
    clean_wires: usize,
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

fn de_lua_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = serde_json::Value::deserialize(deserializer)?;
    match v {
        serde_json::Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| {
                Ok((
                    k,
                    serde_json::from_value(v).map_err(serde::de::Error::custom)?,
                ))
            })
            .collect(),
        serde_json::Value::Array(arr) if arr.is_empty() => Ok(BTreeMap::new()),
        other => Err(serde::de::Error::custom(format!(
            "expected object or empty array, got {other}"
        ))),
    }
}

/// Sampled every 30 simulated seconds during diagnostics. A peak may
/// occur in the warm-up even if the factory subsequently recovers.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PerishableSample {
    peak_count: u64,
    #[serde(flatten)]
    oldest: PerishablePeak,
    /// Entity type, optionally followed by the transport line index.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "de_lua_map"
    )]
    by_carrier: BTreeMap<String, PerishablePeak>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PerishablePeak {
    max_spoil_fraction: f64,
    sample_tick: u32,
    carrier: String,
    blueprint_x: f64,
    blueprint_y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FactorioCaseResult {
    slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    construction: Option<ConstructionReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled_recipe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefill: Option<prefill::Report>,
    import_code: i32,
    expected_entities: usize,
    ghosts_created: usize,
    revived_entities: usize,
    revive_failed: usize,
    #[serde(default)]
    requested_modules: usize,
    proxies_fulfilled: usize,
    proxies_remaining: usize,
    drain_chests_hooked: usize,
    #[serde(default, deserialize_with = "de_lua_vec")]
    drains: Vec<DrainMeasurement>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    receiver_checks: Vec<receivers::Reading>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    seeds: Vec<SeedMeasurement>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    diagnostics: Vec<MachineSample>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    inputs: Vec<InputSample>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    sources: Vec<SupplySample>,
    #[serde(default, deserialize_with = "de_lua_vec")]
    sustain_samples: Vec<DeliverySample>,
    #[serde(
        default,
        deserialize_with = "de_lua_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    intermediate_counts: Vec<intermediates::Sample>,
    #[serde(
        default,
        deserialize_with = "de_lua_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    flow_samples: Vec<dynamics::Frame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    flow_error: Option<String>,
    #[serde(
        default,
        deserialize_with = "de_lua_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    storage_samples: Vec<StorageSample>,
    #[serde(
        default,
        deserialize_with = "de_lua_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    belt_samples: Vec<BeltSample>,
    #[serde(default, deserialize_with = "de_lua_map")]
    perishables: BTreeMap<String, PerishableSample>,
    peak_unexpected_units: usize,
    first_unexpected_unit_tick: Option<u32>,
    no_power_count: usize,
    unpaired_undergrounds: usize,
    fluid_mixed_or_error: usize,
    #[serde(default)]
    fluid_port_errors: usize,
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
struct BeltSample {
    tick: u32,
    #[serde(deserialize_with = "de_lua_map")]
    items: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StorageSample {
    tick: u32,
    name: String,
    x: f64,
    y: f64,
    slots: usize,
    occupied: usize,
    #[serde(deserialize_with = "de_lua_map")]
    items: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeedMeasurement {
    recipe: String,
    item: String,
    fuel: bool,
    machines: usize,
    inserted: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DrainMeasurement {
    x: i32,
    y: i32,
    name: String,
    quality: String,
    target: bool,
    w1: f64,
    w2: f64,
    #[serde(default)]
    sustain: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_temperature: Option<f64>,
    wrong_items: usize,
    #[serde(default)]
    contaminant: Option<String>,
    #[serde(default)]
    first_delivery_tick: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArmFlow {
    inputs: usize,
    outputs: usize,
    #[serde(deserialize_with = "de_lua_map")]
    in_w1: BTreeMap<String, usize>,
    #[serde(deserialize_with = "de_lua_map")]
    in_w2: BTreeMap<String, usize>,
    #[serde(deserialize_with = "de_lua_map")]
    out_w1: BTreeMap<String, usize>,
    #[serde(deserialize_with = "de_lua_map")]
    out_w2: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConstructionReading {
    stations: usize,
    checked: usize,
    uncovered: usize,
    networks: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MachineSample {
    machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blueprint_machine: Option<String>,
    recipe: String,
    x: f64,
    y: f64,
    #[serde(default)]
    blueprint_x: f64,
    #[serde(default)]
    blueprint_y: f64,
    #[serde(default)]
    branch_index: Option<usize>,
    /// Standby reclamation furnaces have no fixed recipe or LP branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_loop_index: Option<usize>,
    #[serde(default)]
    first_craft_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_fuel_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_fuel: Option<String>,
    #[serde(default)]
    start_products: u64,
    observed: u64,
    crafted: u64,
    #[serde(default)]
    crafted_w1: u64,
    #[serde(default)]
    crafted_w2: u64,
    #[serde(default)]
    crafted_sustain: u64,
    #[serde(default)]
    arm_flow: Option<ArmFlow>,
    #[serde(default, deserialize_with = "de_lua_map")]
    input_inventory: BTreeMap<String, usize>,
    #[serde(deserialize_with = "de_lua_map")]
    statuses: BTreeMap<String, usize>,
    /// First and last active tick observed in each status. There can be
    /// gaps between observations, including several independent stalls.
    #[serde(default, deserialize_with = "de_lua_map")]
    status_ticks: BTreeMap<String, [u32; 2]>,
    #[serde(deserialize_with = "de_lua_map")]
    shortages: BTreeMap<String, usize>,
}

// A fixed three-second cadence aliases inserter and crafting cycles. Emit
// the phase table to Lua from this same rule. Each block contributes one
// observation, and every offset is visited once per period (gcd(73,180)=1).
const STATUS_PERIOD: u32 = 180;

fn status_phase(block: u32) -> u32 {
    (block % STATUS_PERIOD * 73 + 89) % STATUS_PERIOD
}

fn regular_status_tick(elapsed: u32) -> bool {
    elapsed
        .checked_sub(1)
        .is_some_and(|offset| offset % STATUS_PERIOD == status_phase(offset / STATUS_PERIOD))
}

impl MachineSample {
    fn valid_statuses(&self, opt: &SuiteOptions) -> bool {
        let start = opt.warmup_ticks;
        let window = opt.window_ticks;
        let duration = 2 * window + opt.sustain_ticks;
        let sampled = |tick: u32| {
            tick.checked_sub(start).is_some_and(|t| {
                t > 0
                    && t <= duration
                    && (regular_status_tick(t) || t == window || t == 2 * window || t == duration)
            })
        };
        let blocks = duration / STATUS_PERIOD;
        let mut expected = blocks + u32::from(duration % STATUS_PERIOD > status_phase(blocks));
        // The gate and final counters share a sample when their ticks coincide.
        for t in [window, 2 * window] {
            expected += u32::from(!regular_status_tick(t));
        }
        if opt.sustain_ticks > 0 && !regular_status_tick(duration) {
            expected += 1;
        }
        self.observed == u64::from(expected)
            && self.statuses.values().sum::<usize>() as u64 == self.observed
            && self.statuses.len() == self.status_ticks.len()
            && self.statuses.iter().all(|(k, &n)| {
                self.status_ticks.get(k).is_some_and(|&[first, last]| {
                    sampled(first)
                        && sampled(last)
                        && n > 0
                        && first <= last
                        && (n == 1) == (first == last)
                })
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SupplySample {
    x: i32,
    y: i32,
    resource: String,
    rate_limit: f64,
    supplied: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InputSample {
    resource: String,
    expected_rate: f64,
    net_use_warmup: f64,
    net_use_w1_rate: f64,
    net_use_w2_rate: f64,
    net_use_sustain_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeliverySample {
    ticks: u32,
    cumulative: BTreeMap<String, f64>,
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
    #[serde(default)]
    delivered_sustain_rate: Option<f64>,
    #[serde(default)]
    ratio_sustain: Option<f64>,
    /// Computed from cumulative outlet counts in Rust. Lua does not
    /// supply these diagnostics. A short tail counts towards the mean
    /// but is not compared directly to a full window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sustained_windows: Option<SustainedWindows>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SustainedWindows {
    full_windows: u32,
    windows_below_min: u32,
    longest_shortfall_windows: u32,
    worst_ratio: f64,
    worst_end_tick: u32,
    /// Measured from the start of sustain, as for worst_end_tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_shortfall_end_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_shortfall_end_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    periods: Vec<DeliveryPeriod>,
}

/// Bucket by operating hour, using only measured endpoints. Never split
/// a delivery count across an unobserved boundary. The first and last
/// periods may be short. Ticks here are relative to release, not placement.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeliveryPeriod {
    start_active_tick: u32,
    end_active_tick: u32,
    delivered: f64,
    delivered_rate: f64,
    ratio: f64,
    full_windows: u32,
    windows_below_min: u32,
}

fn sustained_windows(
    key: &str,
    expected_rate: f64,
    samples: &[DeliverySample],
    total: f64,
    opt: &SuiteOptions,
) -> Result<Option<SustainedWindows>, &'static str> {
    if opt.sustain_ticks == 0 {
        return Ok(None);
    }
    if !expected_rate.is_finite() || expected_rate <= 0. {
        return Err("invalid target rate");
    }
    if samples.len() != opt.sustain_ticks.div_ceil(opt.window_ticks) as usize {
        return Err("incomplete sustained samples");
    }
    const HOUR: u32 = 60 * 60 * 60;
    let active_start = opt.warmup_ticks + 2 * opt.window_ticks;
    let (mut period_start, mut period_count) = (active_start, 0.);
    let (mut prior_windows, mut prior_lows) = (0, 0);
    let (mut last, mut count) = (0_u32, 0.);
    let mut streak = 0;
    let mut stats = SustainedWindows {
        full_windows: 0,
        windows_below_min: 0,
        longest_shortfall_windows: 0,
        worst_ratio: f64::INFINITY,
        worst_end_tick: 0,
        first_shortfall_end_tick: None,
        last_shortfall_end_tick: None,
        periods: Vec::new(),
    };
    for sample in samples {
        let new = *sample
            .cumulative
            .get(key)
            .ok_or("missing sustained sample")?;
        let duration = opt.window_ticks.min(opt.sustain_ticks - last);
        if !new.is_finite() || new < count || sample.ticks != last + duration {
            return Err("invalid sustained sample");
        }
        if duration == opt.window_ticks {
            let rate = (new - count) * 60. / f64::from(duration);
            let ratio = rate / expected_rate;
            if !ratio.is_finite() {
                return Err("invalid delivery ratio");
            }
            stats.full_windows += 1;
            if ratio < stats.worst_ratio {
                stats.worst_ratio = ratio;
                stats.worst_end_tick = sample.ticks;
            }
            if rate + 1e-9 < opt.min_ratio * expected_rate {
                stats.windows_below_min += 1;
                stats.first_shortfall_end_tick.get_or_insert(sample.ticks);
                stats.last_shortfall_end_tick = Some(sample.ticks);
                streak += 1;
                stats.longest_shortfall_windows = stats.longest_shortfall_windows.max(streak);
            } else {
                streak = 0;
            }
        }
        let now = active_start + sample.ticks;
        if now / HOUR != period_start / HOUR || sample.ticks == opt.sustain_ticks {
            let delivered = new - period_count;
            let delivered_rate = delivered * 60. / f64::from(now - period_start);
            let ratio = delivered_rate / expected_rate;
            if !ratio.is_finite() {
                return Err("invalid delivery ratio");
            }
            stats.periods.push(DeliveryPeriod {
                start_active_tick: period_start,
                end_active_tick: now,
                delivered,
                delivered_rate,
                ratio,
                full_windows: stats.full_windows - prior_windows,
                windows_below_min: stats.windows_below_min - prior_lows,
            });
            (period_start, period_count) = (now, new);
            (prior_windows, prior_lows) = (stats.full_windows, stats.windows_below_min);
        }
        last = sample.ticks;
        count = new;
    }
    if !total.is_finite() || (count - total).abs() > 1e-7 {
        return Err("sustained delivery totals disagree");
    }
    Ok((stats.full_windows > 0).then_some(stats))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SuiteReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matrix: Option<matrix::Provenance>,
    scenarios: Vec<ScenarioMetrics>,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    options: Option<SuiteOptions>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SuiteOptions {
    // Reports predating this option always started with empty belts.
    #[serde(default)]
    prefill_timeout_ticks: u32,
    warmup_ticks: u32,
    window_ticks: u32,
    min_ratio: f64,
    skip_factorio: bool,
    #[serde(default)]
    skip_cold_start: bool,
    #[serde(default)]
    search: metatorio_blueprint::SearchLimits,
    #[serde(default)]
    input_side: metatorio_blueprint::InputSide,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    boxed_outputs: std::collections::BTreeSet<String>,
    #[serde(default)]
    output_side: metatorio_blueprint::InputSide,
    #[serde(default)]
    roboport: Option<String>,
    #[serde(default)]
    free_output: bool,
    #[serde(default)]
    high_throughput: bool,
    #[serde(default)]
    recovery: bool,
    #[serde(default)]
    renewal: bool,
    #[serde(default = "unit_scale")]
    rate_scale: f64,
    #[serde(default)]
    input_scale: Option<f64>,
    #[serde(default)]
    sustain_ticks: u32,
    #[serde(default)]
    diagnose: bool,
    #[serde(default)]
    trace_inserters: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    flow_audit: Vec<String>,
    #[serde(default = "default_seed")]
    map_gen_seed: u32,
    // Keep default reports compatible with pre-lab-surface comparisons.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    lab_surface: bool,
}

fn default_seed() -> u32 {
    42
}
fn unit_scale() -> f64 {
    1.
}

fn scale_scenario(mut cfg: ScenarioConfig, factor: f64) -> ScenarioConfig {
    for (_, rate) in &mut cfg.targets {
        *rate *= factor;
    }
    cfg
}

impl SuiteOptions {
    fn validate(&self) -> Result<(), &'static str> {
        if !self.rate_scale.is_finite() || self.rate_scale <= 0. {
            return Err("--rate-scale must be finite and positive");
        }
        if self
            .input_scale
            .is_some_and(|factor| !factor.is_finite() || factor <= 0.)
        {
            return Err("--input-scale must be finite and positive");
        }
        if self.input_scale.is_some() && self.skip_factorio {
            return Err("--input-scale requires a Factorio run");
        }
        if self.lab_surface && self.skip_factorio {
            return Err("--lab-surface requires a Factorio run");
        }
        if !self.min_ratio.is_finite() || self.min_ratio <= 0.0 {
            return Err("--min-ratio must be finite and positive");
        }
        if !self.flow_audit.is_empty() && self.min_ratio > 1. {
            return Err(
                "--flow-audit uses planned loads as ceilings and requires --min-ratio <= 1",
            );
        }
        if self.window_ticks == 0
            || self.warmup_ticks == 0
            || u64::from(self.prefill_timeout_ticks)
                + u64::from(self.warmup_ticks)
                + 2 * u64::from(self.window_ticks)
                + u64::from(self.sustain_ticks)
                + 10
                > u64::from(u32::MAX)
        {
            return Err("warmup and measurement windows must be positive and fit in a game run");
        }
        Ok(())
    }
}

fn verification_issues(result: &metatorio_blueprint::VerificationReport) -> Vec<String> {
    let mut static_errs = result.unverified.clone();
    if !result.tile_collisions.is_empty() {
        static_errs.push(format!("collisions={}", result.tile_collisions.len()));
    }
    static_errs.extend(result.site_errors.iter().cloned());
    if !result.unpowered_entities.is_empty() {
        static_errs.push(format!("unpowered={}", result.unpowered_entities.len()));
    }
    if result.power_grid_components > 1 {
        static_errs.push(format!("grid_comp={}", result.power_grid_components));
    }
    if !result.invalid_wires.is_empty() {
        static_errs.extend(result.invalid_wires.iter().cloned());
    }
    if !result.invalid_inserters.is_empty() {
        static_errs.push(format!("bad_ins={}", result.invalid_inserters.len()));
    }
    if !result.unpaired_undergrounds.is_empty() {
        static_errs.push(format!("bad_ug={}", result.unpaired_undergrounds.len()));
    }
    static_errs.extend(result.item_transport_errors.iter().cloned());
    static_errs.extend(result.fluid_transport_errors.iter().cloned());
    if !result.roundtrip_ok {
        static_errs.push("blueprint roundtrip mismatch".into());
    }
    if !result.uncovered_beacons.is_empty() {
        static_errs.push(format!("unused_beacons={}", result.uncovered_beacons.len()));
    }
    static_errs.extend(result.beacon_count_mismatches.iter().cloned());
    if let Some(ref pe) = result.pipeline_extent_exceeded {
        static_errs.push(pe.clone());
    }

    static_errs
}

/// A process can exit cleanly while a test fails. Check the planned cases,
/// not just the (possibly incomplete) subset returned by the game.
fn suite_errors(metrics: &[ScenarioMetrics], skip_factorio: bool) -> Vec<String> {
    let mut errors = Vec::new();
    let mut active = 0;
    for m in metrics.iter().filter(|m| !m.skipped_cold_start) {
        active += 1;
        let failure = if let Some(error) = &m.build_error {
            Some(error.as_str())
        } else if !m.static_verify_passed {
            Some("static verification failed")
        } else if !skip_factorio {
            match &m.factorio {
                None => Some("missing Factorio result"),
                Some(f) if !f.passed || !f.failure_reasons.is_empty() => {
                    Some("Factorio verification failed")
                }
                Some(f) if f.targets.is_empty() => Some("no measured targets"),
                Some(_) => None,
            }
        } else {
            None
        };
        if let Some(msg) = failure {
            errors.push(format!("{}: {msg}", m.slug));
        }
    }
    if active == 0 {
        errors.push("no active scenarios".to_owned());
    }
    errors
}

struct PreparedCase {
    slug: String,
    construction: Option<(String, usize, Vec<(i32, i32, i32, i32)>)>,
    ignore_productivity: bool,
    planet: String,
    lab_properties: Option<std::collections::BTreeMap<String, f64>>,
    blueprint_string: String,
    expected_entities: usize,
    bp_width: i32,
    bp_height: i32,
    inputs: Vec<(String, f64)>,
    sources: Vec<sandbox_io::SandboxSource>,
    inlets: Vec<prefill::Inlet>,
    intermediates: Vec<String>,
    flow: Option<dynamics::Audit>,
    sandbox_tiles: Vec<(i32, i32)>,
    targets: Vec<TargetExpectation>,
    seeds: Vec<ColdStartSeed>,
    perishables: std::collections::BTreeSet<String>,
    branches: Vec<metatorio_blueprint::layout::BranchLayoutSummary>,
    furnace_recipes: Vec<String>,
    recovery_units: Vec<(usize, String, f64, f64)>,
    crafting_machines: usize,
    drains: Vec<sandbox_io::SandboxDrain>,
    requested_modules: u64,
    receivers: Vec<receivers::Target>,
    underground_terminals: Vec<(i32, i32, u8)>,
}

impl PreparedCase {
    fn se_orbit(&self, matrix: Option<&matrix::Matrix>) -> bool {
        matrix
            .and_then(|m| m.auto_plan.as_ref())
            .is_some_and(|s| s.se_orbit(&self.slug))
    }
}

fn lab_map_settings(orbit: bool) -> serde_json::Value {
    // SE recognises a test game by these default dimensions. Actual
    // factories get their own surfaces with full-size test pads.
    let mut settings = serde_json::json!({"width": 50, "height": 50});
    if orbit {
        // Factorio omits an empty dictionary from default map settings.
        // SE copies that table and writes controls into it on first orbit
        // creation. Keep a single neutral control on the unused home map.
        settings["autoplace_controls"] = serde_json::json!({
            "iron-ore": {"frequency": 1, "size": 1, "richness": 1}
        });
    }
    settings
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
    options: &SuiteOptions,
    matrix: Option<&matrix::Matrix>,
) -> Result<(), Box<dyn std::error::Error>> {
    let pkg_dir = mod_dir.join("metatorio-verify_0.1.0");
    std::fs::create_dir_all(&pkg_dir)?;

    let path = mod_dir.join("mod-list.json");
    // A matrix can also run in the isolated default game. Only a snapshot
    // copied from --mod-directory already contains a mod list.
    let modded = matrix.is_some() && path.is_file();
    let mut list = if modded {
        environment::read_json(&path)?
    } else {
        serde_json::json!({"mods": [
            {"name": "base", "enabled": true},
            {"name": "elevated-rails", "enabled": true},
            {"name": "quality", "enabled": true},
            {"name": "recycler", "enabled": true},
            {"name": "space-age", "enabled": true}
        ]})
    };
    list["mods"]
        .as_array_mut()
        .ok_or("invalid mod list")?
        .push(serde_json::json!({"name": "metatorio-verify", "enabled": true}));
    std::fs::write(path, serde_json::to_vec_pretty(&list)?)?;
    let dependencies = if modded {
        vec!["base"]
    } else {
        vec!["base", "space-age", "quality", "recycler"]
    };

    std::fs::write(
        pkg_dir.join("info.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "name": "metatorio-verify",
            "version": "0.1.0",
            "title": "Metatorio Blueprint Verifier",
            "author": "metatorio",
            "factorio_version": "2.1",
            "dependencies": dependencies
        }))?,
    )?;

    // Generate blueprints_data.lua
    let mut data_lua = String::new();
    data_lua.push_str("return {\n");
    if options.diagnose {
        let phases = (0..STATUS_PERIOD)
            .map(|b| status_phase(b).to_string())
            .collect::<Vec<_>>();
        data_lua.push_str(&format!("  status_phases = {{{}}},\n", phases.join(",")));
    }
    if options.lab_surface {
        data_lua.push_str("  lab_surface = true,\n");
    }
    if let Some(matrix) = matrix {
        data_lua.push_str(&format!("  modded = {modded},\n"));
        data_lua.push_str(&format!("  enable_recipes = {},\n", matrix.enable_recipes));
        if matrix.no_research_bonuses() {
            data_lua.push_str("  no_research_bonuses = true,\n");
        }
        if let Some(bonuses) = matrix
            .auto_plan
            .as_ref()
            .and_then(|p| p.recipe_productivity.as_ref())
        {
            data_lua.push_str("  recipe_productivity = {\n");
            for (recipe, value) in bonuses {
                data_lua.push_str(&format!("    [{recipe:?}] = {value:?},\n"));
            }
            data_lua.push_str("  },\n");
        }
        if let Some(tile) = &matrix.platform_tile {
            data_lua.push_str(&format!("  platform_tile = {tile:?},\n"));
        }
    }
    data_lua.push_str(&format!(
        "  prefill_timeout_ticks = {},\n  prefill_stable_ticks = {},\n",
        options.prefill_timeout_ticks,
        prefill::STABLE_TICKS
    ));
    data_lua.push_str(&format!("  warmup_ticks = {},\n", options.warmup_ticks));
    data_lua.push_str(&format!("  window_ticks = {},\n", options.window_ticks));
    data_lua.push_str(&format!("  sustain_ticks = {},\n", options.sustain_ticks));
    data_lua.push_str(&format!("  diagnose = {},\n", options.diagnose));
    data_lua.push_str(&format!(
        "  trace_inserters = {},\n",
        options.trace_inserters
    ));
    data_lua.push_str(&format!("  min_ratio = {:?},\n", options.min_ratio));
    data_lua.push_str("  cases = {\n");
    for c in cases {
        data_lua.push_str("    {\n");
        data_lua.push_str(&format!("      slug = {:?},\n", c.slug));
        data_lua.push_str(&format!(
            "      ignore_productivity = {},\n",
            c.ignore_productivity
        ));
        if c.se_orbit(matrix) {
            data_lua.push_str("      se_orbit = true,\n");
        }
        if matrix.is_some_and(|m| m.enable_recipes) {
            let recipes: std::collections::BTreeSet<_> = c
                .branches
                .iter()
                .map(|branch| branch.recipe.as_str())
                .chain(c.furnace_recipes.iter().map(String::as_str))
                .collect();
            data_lua.push_str("      recipes = {");
            for recipe in recipes {
                data_lua.push_str(&format!("{recipe:?},"));
            }
            data_lua.push_str("},\n");
        }
        data_lua.push_str(&format!("      planet = {:?},\n", c.planet));
        if let Some(props) = &c.lab_properties {
            data_lua.push_str("      lab_properties = {");
            for (key, value) in props {
                data_lua.push_str(&format!("[{key:?}]={value},"));
            }
            data_lua.push_str("},\n");
        }
        data_lua.push_str(&format!(
            "      expected_entities = {},\n",
            c.expected_entities
        ));
        if let Some((name, _, rects)) = &c.construction {
            data_lua.push_str(&format!(
                "      construction = {{ name = {name:?}, rects = {{\n"
            ));
            for (x, y, w, h) in rects {
                data_lua.push_str(&format!("{{{x},{y},{w},{h}}},"));
            }
            data_lua.push_str("}},\n");
        }
        if !c.underground_terminals.is_empty() {
            data_lua.push_str("      underground_terminals = {");
            for (x, y, d) in &c.underground_terminals {
                data_lua.push_str(&format!("[\"{x},{y}\"]={d},"));
            }
            data_lua.push_str("},\n");
        }
        data_lua.push_str(&format!("      bp_width = {},\n", c.bp_width));
        data_lua.push_str(&format!("      bp_height = {},\n", c.bp_height));
        data_lua.push_str(&format!(
            "      blueprint_string = {},\n",
            lua_escape_long_string(&c.blueprint_string)
        ));
        data_lua.push_str(&format!(
            "      requested_modules = {},\n",
            c.requested_modules
        ));
        if (options.diagnose || options.prefill_timeout_ticks > 0) && !c.perishables.is_empty() {
            data_lua.push_str("      watch_items = {\n");
            for name in &c.perishables {
                data_lua.push_str(&format!("        [{name:?}] = true,\n"));
            }
            data_lua.push_str("      },\n");
        }
        receivers::write_lua(&mut data_lua, &c.receivers);
        data_lua.push_str("      inputs = {\n");
        for (resource, rate) in &c.inputs {
            let fluid = resource.starts_with("fluid:");
            let key = resource.split_once(':').unwrap().1;
            let (name, quality) = if fluid {
                (key, "normal")
            } else {
                key.split_once('@').unwrap_or((key, "normal"))
            };
            data_lua.push_str(&format!(
                "        {{ resource = {resource:?}, fluid = {fluid}, name = {name:?}, quality = {quality:?}, rate = {rate:?} }},\n"
            ));
        }
        data_lua.push_str("      },\n");
        if let Some(audit) = &c.flow {
            audit.configure(&mut data_lua);
        }
        if !c.intermediates.is_empty() {
            data_lua.push_str("      intermediates = {\n");
            for key in &c.intermediates {
                let (name, quality) = key.split_once('@').expect("normalized signal");
                data_lua.push_str(&format!(
                    "        {{ name = {name:?}, quality = {quality:?}, key = {key:?} }},\n"
                ));
            }
            data_lua.push_str("      },\n");
        }
        data_lua.push_str("      sandbox_tiles = {\n");
        if options.prefill_timeout_ticks > 0 && !c.inlets.is_empty() {
            for (x, y) in &c.sandbox_tiles {
                data_lua.push_str(&format!("        [\"{x},{y}\"] = true,\n"));
            }
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("      inlets = {\n");
        for inlet in &c.inlets {
            let (name, quality) = inlet
                .item
                .split_once('@')
                .unwrap_or((&inlet.item, "normal"));
            data_lua.push_str(&format!(
                "        {{ x = {}, y = {}, name = {name:?}, quality = {quality:?} }},\n",
                inlet.x, inlet.y
            ));
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("      sources = {\n");
        if let Some(scale) = options.input_scale {
            for src in &c.sources {
                let temperature = src
                    .temperature
                    .map_or_else(|| "nil".into(), |t| format!("{t:?}"));
                let key = src.resource.split_once(':').unwrap().1;
                let (name, quality) = if src.temperature.is_some() {
                    (key, "normal")
                } else {
                    key.split_once('@').unwrap_or((key, "normal"))
                };
                data_lua.push_str(&format!(
                    "        {{ x = {}, y = {}, resource = {:?}, rate_limit = {:?}, temperature = {temperature}, name = {name:?}, quality = {quality:?} }},\n",
                    src.x, src.y, src.resource, src.rate*scale
                ));
            }
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("      seeds = {\n");
        for seed in &c.seeds {
            let (name, quality) = seed.item.split_once('@').unwrap_or((&seed.item, "normal"));
            data_lua.push_str(&format!(
                "        {{ recipe = {:?}, recipe_quality = {:?}, machine = {:?}, machine_quality = {:?}, item = {:?}, name = {:?}, quality = {:?}, fuel = {}, per_machine = {}, machines = {} }},\n",
                seed.recipe, seed.recipe_quality, seed.machine, seed.machine_quality, seed.item,
                name, quality, seed.fuel, seed.per_machine, seed.machines,
            ));
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("      drains = {\n");
        for d in &c.drains {
            let storage = d
                .storage
                .as_ref()
                .map(|(name, x, y)| format!(", storage = {name:?}, left = {x}, top = {y}"))
                .unwrap_or_default();
            data_lua.push_str(&format!(
                "        {{ x = {}, y = {}, name = {:?}, quality = {:?}, target = {}{storage} }},\n",
                d.x, d.y, d.resource, d.quality, d.target
            ));
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("      targets = {\n");
        for t in &c.targets {
            data_lua.push_str(&format!(
                "        {{ name = {:?}, quality = {:?}, rate = {:?} }},\n",
                t.name, t.quality, t.rate
            ));
        }
        data_lua.push_str("      },\n");
        data_lua.push_str("    },\n");
    }
    data_lua.push_str("  },\n");
    data_lua.push_str("}\n");
    std::fs::write(pkg_dir.join("blueprints_data.lua"), data_lua)?;

    std::fs::write(
        pkg_dir.join("prefill.lua"),
        include_str!("factorio_verify/prefill.lua"),
    )?;
    std::fs::write(
        pkg_dir.join("dynamics.lua"),
        include_str!("factorio_verify/dynamics.lua"),
    )?;
    let control_lua = include_str!("factorio_verify/control.lua");

    std::fs::write(pkg_dir.join("control.lua"), control_lua)?;
    Ok(())
}

// Never delete an existing mod directory and never reuse a prior
// script-output. An interrupted run must not be able to pass by reading
// stale measurements from an older game.
fn fresh_environment(out_dir: &Path) -> std::io::Result<PathBuf> {
    for i in 0u64.. {
        let path = if i == 0 {
            out_dir.join("factorio-env")
        } else {
            out_dir.join(format!("factorio-env-{i}"))
        };
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn run_factorio_batch(
    env: &environment::Environment,
    matrix: Option<&matrix::Matrix>,
    cases: &[PreparedCase],
    options: &SuiteOptions,
) -> Result<Vec<FactorioCaseResult>, Box<dyn std::error::Error>> {
    if cases.is_empty() {
        return Ok(Vec::new());
    }
    let write_data = env.dir.join("write-data");
    write_factorio_mod(&env.dir.join("mods"), cases, options, matrix)?;
    let save_path = env.dir.join("verify_blank.zip");
    println!(
        "\n[Factorio] Creating blank map ({} scenarios queued)...",
        cases.len()
    );
    let t0 = Instant::now();
    let mut create = env.command();
    create
        .arg("--create")
        .arg(&save_path)
        .arg("--map-gen-seed")
        .arg(options.map_gen_seed.to_string());
    if options.lab_surface {
        let settings = env.dir.join("lab-map-gen.json");
        let orbit = cases.iter().any(|c| c.se_orbit(matrix));
        std::fs::write(&settings, serde_json::to_vec(&lab_map_settings(orbit))?)?;
        create.arg("--map-gen-settings").arg(settings);
    }
    let create_out = create
        .output()
        .map_err(|e| format!("could not start factorio --create: {e}"))?;
    if !create_out.status.success() {
        eprintln!(
            "factorio --create failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&create_out.stdout),
            String::from_utf8_lossy(&create_out.stderr)
        );
        return Err("factorio --create failed".into());
    }

    let SuiteOptions {
        prefill_timeout_ticks,
        warmup_ticks,
        window_ticks,
        sustain_ticks,
        ..
    } = *options;
    let total_ticks = prefill_timeout_ticks + warmup_ticks + 2 * window_ticks + sustain_ticks + 10;
    println!(
        "[Factorio] Running --benchmark ({total_ticks} ticks: prefill limit={prefill_timeout_ticks}, warmup={warmup_ticks}, 2x window={window_ticks}, sustain={sustain_ticks})..."
    );
    let bench_out = env
        .command()
        .arg("--benchmark")
        .arg(&save_path)
        .arg("--benchmark-ticks")
        .arg(total_ticks.to_string())
        .arg("--benchmark-runs")
        .arg("1")
        .output()
        .map_err(|e| format!("could not start factorio --benchmark: {e}"))?;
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
        return Err("factorio --benchmark failed".into());
    }

    let report_path = write_data
        .join("script-output")
        .join("metatorio-verify-report.json");
    let raw = std::fs::read_to_string(&report_path).map_err(|e| {
        eprintln!(
            "STDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&bench_out.stdout),
            String::from_utf8_lossy(&bench_out.stderr)
        );
        format!("failed to read {}: {e}", report_path.display())
    })?;
    Ok(serde_json::from_str(&raw)
        .map_err(|e| format!("invalid report {}: {e}", report_path.display()))?)
}

/// Reconstruct the measured rate from physical counters. A successful Lua
/// exit or a rounded ratio must not hide a missing or misattributed drain.
fn supply_matches(
    planned: &[(String, f64)],
    sources: &[sandbox_io::SandboxSource],
    measured: &[SupplySample],
    scale: f64,
    seconds: f64,
) -> bool {
    if sources.len() != measured.len() {
        return false;
    }
    let mut totals = BTreeMap::<&str, f64>::new();
    let mut tiles = std::collections::BTreeSet::new();
    for (port, sample) in sources.iter().zip(measured) {
        let rate = port.rate * scale;
        if !tiles.insert((port.x,port.y)) || port.resource!=sample.resource ||
            (port.x,port.y)!=(sample.x,sample.y) || !(rate.is_finite() && rate>0.) ||
            (rate-sample.rate_limit).abs()>1e-7*rate.max(1.) ||
            // Each fluid write returns the actual amount as a game float.
            !(0.0..=rate*seconds*(1.+1e-7)+1e-6).contains(&sample.supplied)
        {
            return false;
        }
        *totals.entry(&port.resource).or_default() += port.rate;
    }
    planned.len() == totals.len()
        && planned.iter().all(|(k, r)| {
            totals
                .get(k.as_str())
                .is_some_and(|sum| (sum - r).abs() <= 1e-7 * r.max(1.))
        })
}

fn check_measurements(
    case: &PreparedCase,
    options: &SuiteOptions,
    result: &mut FactorioCaseResult,
) {
    let reasons = &mut result.failure_reasons;
    if let Err(reason) = prefill::validate(
        options.prefill_timeout_ticks,
        case.inlets.len(),
        case.crafting_machines,
        result.prefill.as_ref(),
    ) {
        if !reasons
            .iter()
            .any(|r| r.starts_with("input belt prefill timed out:"))
        {
            reasons.push(reason.into());
        }
    }
    if result.prefill.as_ref().is_some_and(|f| f.timed_out) {
        // No production window was opened. The failure above is definitive.
        return;
    }
    if let Err(reason) =
        intermediates::validate(&case.intermediates, &result.intermediate_counts, options)
    {
        reasons.push(reason.into());
    }
    if result.fluid_port_errors > 0
        && !reasons
            .iter()
            .any(|r| r.contains("invalid_machine_fluid_ports"))
    {
        reasons.push(format!(
            "invalid_machine_fluid_ports={}",
            result.fluid_port_errors
        ));
    }
    if result.peak_unexpected_units > 0 && !reasons.iter().any(|r| r.contains("unexpected units")) {
        reasons.push(format!(
            "unexpected units on blank surface at tick {:?}",
            result.first_unexpected_unit_tick
        ));
    }
    if let Some(scale) = options.input_scale {
        let seconds =
            f64::from(options.warmup_ticks + 2 * options.window_ticks + options.sustain_ticks)
                / 60.;
        if !supply_matches(&case.inputs, &case.sources, &result.sources, scale, seconds) {
            reasons.push(
                "capped physical supplies differ from solved boundary or exceed budget".into(),
            );
        }
    }
    if result.seeds.len() != case.seeds.len()
        || !case.seeds.iter().zip(&result.seeds).all(|(s, m)| {
            m.recipe == s.recipe
                && m.item == s.item
                && m.fuel == s.fuel
                && m.machines == s.machines
                && m.inserted == s.machines as u64 * u64::from(s.per_machine)
        })
    {
        reasons.push("startup stock differs from declared plan".into());
    }
    if result.drains.len() != case.drains.len()
        || result.drain_chests_hooked != case.drains.len()
        || !case.drains.iter().all(|d| {
            result
                .drains
                .iter()
                .filter(|m| {
                    d.x == m.x
                        && d.y == m.y
                        && d.resource == m.name
                        && d.quality == m.quality
                        && d.target == m.target
                        && m.wrong_items == 0
                        && match (m.min_temperature, m.max_temperature) {
                            (Some(lo), Some(hi)) => {
                                m.name.starts_with("fluid:")
                                    && lo.is_finite()
                                    && hi.is_finite()
                                    && lo <= hi
                                    && d.temperature.is_none_or(|[min, max]| {
                                        lo >= f64::from(min) - 1e-3 && hi <= f64::from(max) + 1e-3
                                    })
                            }
                            (None, None) => {
                                !m.name.starts_with("fluid:") || m.first_delivery_tick.is_none()
                            }
                            _ => false,
                        }
                        && [m.w1, m.w2, m.sustain].into_iter().all(|n| {
                            n.is_finite()
                                && n >= 0.
                                && (m.name.starts_with("fluid:") || n.fract() == 0.)
                        })
                })
                .count()
                == 1
        })
    {
        reasons
            .push("drain identity, temperature, contents or count differs from blueprint".into());
    }
    if options.diagnose {
        if case.inputs.len() != result.inputs.len()
            || case.inputs.iter().zip(&result.inputs).any(|((key, r), m)| {
                key != &m.resource
                    || (r - m.expected_rate).abs() > 1e-7
                    || m.net_use_sustain_rate.is_some() != (options.sustain_ticks > 0)
            })
        {
            reasons.push("external resource samples differ from declared inputs".into());
        }
        if result.diagnostics.len() != case.crafting_machines {
            reasons.push(format!(
                "machine samples {} / {}",
                result.diagnostics.len(),
                case.crafting_machines
            ));
        }
        let mut standby = case.recovery_units.clone();
        for d in &mut result.diagnostics {
            d.branch_index = case.branches.iter().position(|b| {
                b.machine == d.blueprint_machine.as_ref().unwrap_or(&d.machine).as_str()
                    && b.contains_machine(d.blueprint_x, d.blueprint_y)
            });
            d.recovery_loop_index = None;
            if d.branch_index.is_none()
                && let Some(i) = standby.iter().position(|(_, name, x, y)| {
                    name == d.blueprint_machine.as_ref().unwrap_or(&d.machine)
                        && (*x - d.blueprint_x).abs() < 1e-6
                        && (*y - d.blueprint_y).abs() < 1e-6
                })
            {
                d.recovery_loop_index = Some(standby.swap_remove(i).0);
            }
            if (d.branch_index.is_none() && d.recovery_loop_index.is_none())
                || !d.valid_statuses(options)
                || d.crafted_w1 + d.crafted_w2 + d.crafted_sustain != d.crafted
            {
                reasons.push(format!(
                    "invalid machine diagnostics at ({}, {})",
                    d.blueprint_x, d.blueprint_y
                ));
            }
        }
        if !standby.is_empty() {
            reasons.push(format!(
                "missing {} recovery furnace samples",
                standby.len()
            ));
        }
        if options.trace_inserters && !result.diagnostics.iter().any(|d| d.arm_flow.is_some()) {
            reasons.push("missing inserter trace".into());
        }
    }
    let sustain = options.sustain_ticks;
    for t in &mut result.targets {
        let mut counts = [0.; 3];
        for d in result
            .drains
            .iter()
            .filter(|d| d.target && d.name == t.name && d.quality == t.quality)
        {
            counts[0] += d.w1;
            counts[1] += d.w2;
            counts[2] += d.sustain;
        }
        let agrees = |count: f64, ticks: u32, rate: f64, ratio: f64| {
            let actual = count * 60.0 / f64::from(ticks);
            (actual - rate).abs() <= 1e-6
                && (ratio - actual / t.expected_rate).abs() <= 1e-6
                && actual + 1e-9 >= t.expected_rate * options.min_ratio
        };
        if !(t.expected_rate > 0.0
            && agrees(
                counts[0],
                options.window_ticks,
                t.delivered_w1_rate,
                t.ratio_w1,
            )
            && agrees(
                counts[1],
                options.window_ticks,
                t.delivered_w2_rate,
                t.ratio_w2,
            )
            && (sustain == 0
                || t.delivered_sustain_rate
                    .zip(t.ratio_sustain)
                    .is_some_and(|(rate, ratio)| agrees(counts[2], sustain, rate, ratio))))
        {
            reasons.push(format!(
                "{}@{} physical deliveries below threshold or inconsistent with rates",
                t.name, t.quality
            ));
        }
        let key = format!("{}@{}", t.name, t.quality);
        t.sustained_windows = match sustained_windows(
            &key,
            t.expected_rate,
            &result.sustain_samples,
            counts[2],
            options,
        ) {
            Ok(stats) => stats,
            Err(why) => {
                reasons.push(format!("{key} {why}"));
                None
            }
        };
    }
}

/// Repeatability key over the exact production string, before sandbox I/O.
/// FNV-1a is a comparison aid only.
fn layout_hash(blueprint: &str) -> String {
    let hash = blueprint.bytes().fold(0xcbf29ce484222325_u64, |state, b| {
        (state ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("fnv1a64-{hash:016x}")
}

#[path = "factorio_verify/autoplanning.rs"]
mod autoplanning;
#[path = "factorio_verify/cli.rs"]
mod cli;
#[path = "factorio_verify/comparison.rs"]
mod comparison;
#[path = "factorio_verify/dynamics.rs"]
mod dynamics;
#[path = "factorio_verify/environment.rs"]
mod environment;
#[path = "factorio_verify/intermediates.rs"]
mod intermediates;
#[path = "factorio_verify/matrix.rs"]
mod matrix;
#[path = "factorio_verify/prefill.rs"]
mod prefill;
#[path = "factorio_verify/receivers.rs"]
mod receivers;
#[path = "factorio_verify/recovery.rs"]
mod recovery;
#[path = "factorio_verify/throughput.rs"]
mod throughput;

impl ScenarioMetrics {
    fn failed(cfg: &ScenarioConfig, duration: u128, reason: String) -> Self {
        eprintln!("  [BUILD ERR] {:38} | {duration:5}ms | {reason}", cfg.slug);
        Self {
            slug: cfg.slug.into(),
            name: cfg.name.into(),
            planet: cfg.planet.into(),
            build_time_ms: duration,
            build_error: Some(reason.clone()),
            static_verify_errors: vec![reason],
            ..Default::default()
        }
    }
}

fn main() -> ExitCode {
    let cmd = match cli::parse(std::env::args().skip(1)) {
        Ok(Some(cmd)) => cmd,
        Ok(None) => {
            println!("{}", cli::HELP);
            return ExitCode::SUCCESS;
        }
        Err(reason) => {
            eprintln!("{reason}\nUse --help for usage.");
            return ExitCode::FAILURE;
        }
    };
    match run(cmd) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("factorio_verify failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: cli::Args) -> Result<bool, Box<dyn std::error::Error>> {
    let cli::Args {
        factorio_exe,
        out_dir,
        filter,
        compare,
        matrix,
        mod_directory,
        dump,
        options: suite_options,
    } = cmd;
    let SuiteOptions {
        rate_scale,
        skip_cold_start,
        skip_factorio,
        diagnose,
        ..
    } = suite_options;
    let out_dir = std::path::absolute(&out_dir)?;
    let report_path = out_dir.join("suite_report.json");
    let baseline = compare
        .as_deref()
        .map(|p| cli::baseline(p, &report_path, &suite_options))
        .transpose()?;
    let spec = matrix.as_deref().map(matrix::Matrix::load).transpose()?;
    if let Some(source) = &mod_directory {
        environment::check_output(source, &out_dir)?;
    }
    std::fs::create_dir_all(&out_dir)?;
    let env = mod_directory
        .as_ref()
        .map(|mods| environment::Environment::new(&factorio_exe, &out_dir, Some(mods)))
        .transpose()?;
    let path = match (dump, &env) {
        (Some(path), _) => path,
        (None, Some(env)) => env.dump()?,
        (None, None) => DEFAULT_DUMP.into(),
    };
    println!("Loading Factorio 2.1 PrototypeStore + FluidPortRegistry...");
    let raw = std::fs::read_to_string(path)?;
    let matrix = spec.map(|spec| matrix::Provenance {
        spec,
        dump_hash: layout_hash(&raw),
    });
    if baseline.as_ref().is_some_and(|b| b.matrix != matrix) {
        return Err("cannot compare different matrices or prototype dumps".into());
    }
    let dump = serde_json::from_str(&raw)?;
    drop(raw);
    let store = PrototypeStore::load(&dump)?;
    let fluid_ports = FluidPortRegistry::from_raw_dump(&dump);
    let catalog = LogisticsCatalog::from_store(&store, &fluid_ports, None);
    let roboport = suite_options
        .roboport
        .as_deref()
        .map(|name| {
            catalog
                .roboports
                .iter()
                .find(|r| name == "auto" || r.name == name)
                .cloned()
                .ok_or_else(|| format!("no available construction roboport: {name}"))
        })
        .transpose()?;

    let mut fixed_cases = Vec::new();
    let overrides;
    let suite = if let Some(m) = &matrix {
        overrides = Some(m.spec.logistics(&catalog)?);
        m.spec.scenarios(&dump, &store, &mut fixed_cases)?
    } else {
        overrides = None;
        if suite_options.high_throughput {
            throughput::scenarios()
        } else if suite_options.renewal {
            recovery::renewal()
        } else if suite_options.recovery {
            recovery::scenarios()
        } else {
            build_scenarios()
        }
    };
    drop(dump);
    let scenarios: Vec<ScenarioConfig> = suite
        .into_iter()
        .filter(|s| {
            filter
                .as_deref()
                .is_none_or(|f| f.split(',').any(|tok| cli::matches_filter(s.slug, tok)))
        })
        .map(|cfg| scale_scenario(cfg, rate_scale))
        .collect();

    let mut errors = Vec::new();
    if let Some(filter) = &filter {
        for token in filter.split(',') {
            if !scenarios
                .iter()
                .any(|cfg| cli::matches_filter(cfg.slug, token))
            {
                errors.push(format!("unmatched scenario filter: {token:?}"));
            }
        }
    }
    // A typo in one of several filters must not launch a partial run.
    // Still write an error report so scripts see the failure.
    let scenarios = if errors.is_empty() {
        scenarios
    } else {
        Vec::new()
    };
    let mut metrics: Vec<ScenarioMetrics> = Vec::new();
    let mut prepared: Vec<PreparedCase> = Vec::new();

    for cfg in &scenarios {
        if cfg.probe.is_some_and(|case| case.site.is_none()) {
            metrics.push(ScenarioMetrics::failed(
                cfg,
                0,
                "no matching planet or surface for recipe and machine".to_owned(),
            ));
            continue;
        }
        let doc = build_doc(cfg);
        let mut rt = Runtime::from_document(doc)?;
        rt.install_context("demo".to_string(), store.clone())?;
        let solved = match solve_case(&mut rt, cfg) {
            Ok(result) => result,
            Err(e) => {
                metrics.push(ScenarioMetrics::failed(
                    cfg,
                    0,
                    format!("solve failed: {e:?}"),
                ));
                continue;
            }
        };

        let factory = solved.snapshot.frame();
        let game = &solved.game;

        let mut options = overrides
            .clone()
            .unwrap_or_else(|| layout_options(cfg, &catalog));
        options.search = suite_options.search.clone();
        options.input_side = suite_options.input_side;
        options
            .boxed_outputs
            .clone_from(&suite_options.boxed_outputs);
        options.output_side = suite_options.output_side;
        options.roboport = roboport.clone();
        options.pace_recovery = !suite_options.free_output;
        let t0 = Instant::now();
        let build_res = solved.build(&fluid_ports, &options);
        let build_time_ms = t0.elapsed().as_millis();

        // Preserve what the planner chose even if synthesis failed.
        let auto_plan = cfg
            .free_imports
            .then(|| autoplanning::Report::new(cfg, factory, &solved.result));
        match build_res {
            Err(e) => metrics.push(ScenarioMetrics {
                auto_plan,
                ..ScenarioMetrics::failed(cfg, build_time_ms, e.to_string())
            }),
            Ok(mut generated) => {
                let cold_loops = generated.plan.cold_start_loops.len();
                let bb = generated.layout_report.bounding_box;
                let clean_w = bb.2 - bb.0 + 1;
                let clean_h = bb.3 - bb.1 + 1;
                let clean_area = i64::from(clean_w) * i64::from(clean_h);
                let port_budget = metatorio_blueprint::boundary::measure(
                    &generated.plan,
                    &generated.layout_report,
                    &options,
                );
                let clean_entities = generated.blueprint.entities.len();
                let clean_poles = generated.layout_report.total_poles;
                let clean_wires = generated.blueprint.wires.len();
                let branches_total = generated.layout_report.branch_layouts.len();
                let branches_free_routed = generated
                    .layout_report
                    .branch_layouts
                    .iter()
                    .filter(|b| b.used_free_routing)
                    .count();

                let mut static_errs = verification_issues(&generated.verification);
                let mut static_ok = generated.verification.passed;
                let arm_rate_gaps = generated.verification.arm_rate_gaps.clone();
                if let Some(g) = arm_rate_gaps.first() {
                    eprintln!(
                        "  [ARM EST] {} | {} rate warnings, first at branch {} {} {} {:?}: {:.2}/s estimated vs {:.2}/s planned across {} arms",
                        cfg.slug,
                        arm_rate_gaps.len(),
                        g.branch_index,
                        g.recipe,
                        if g.output { "output" } else { "input" },
                        g.items,
                        g.estimated_per_sec,
                        g.required_per_sec,
                        g.arms,
                    );
                }

                let skipped_cold_start = skip_cold_start && cold_loops > 0;
                println!(
                    "  [{}] {:38} | {:3}x{:<3} ({:6}) | {:5}ms | free {}/{} | belts {}/{} min (+{}){} | static={}{}",
                    if skipped_cold_start {
                        "SKIP-CS"
                    } else if generated.verification.passed {
                        "GEN OK "
                    } else {
                        "GEN ERR"
                    },
                    cfg.slug,
                    clean_w,
                    clean_h,
                    clean_area,
                    build_time_ms,
                    branches_free_routed,
                    branches_total,
                    port_budget.actual_belts,
                    port_budget.minimum_belts,
                    port_budget.extra_belts,
                    if port_budget.complete {
                        ""
                    } else {
                        " incomplete"
                    },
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
                    if diagnose {
                        std::fs::write(
                            out_dir.join(format!("{}.clean.bp.txt", cfg.slug)),
                            &generated.blueprint_string,
                        )?;
                        std::fs::write(
                            out_dir.join(format!("{}.plan.json", cfg.slug)),
                            serde_json::to_vec_pretty(&generated.plan)?,
                        )?;
                        std::fs::write(
                            out_dir.join(format!("{}.layout.json", cfg.slug)),
                            serde_json::to_vec_pretty(&generated.layout_report)?,
                        )?;
                    }
                    let flow =
                        dynamics::Audit::new(&generated, &fluid_ports, &suite_options, |recipe| {
                            game.recipe_productivity.get(recipe).copied().unwrap_or(0.)
                        })?;
                    if let Some(audit) = &flow {
                        audit.offline(&out_dir, cfg.slug)?;
                    }
                    let mut seeds = Vec::new();
                    for component in &generated.plan.cold_start_loops {
                        if component.seeds.is_empty() {
                            errors.push(format!(
                                "{}: no automatic startup for {:?}",
                                cfg.slug, component.recipes
                            ));
                        }
                        for seed in &component.seeds {
                            if cfg.targets.iter().any(|&(name, _)| seed.item == name)
                                && !recovery::internal_seed(seed, &generated.plan)
                            {
                                errors.push(format!(
                                    "{}: refusing to seed a measured product {}",
                                    cfg.slug, seed.item
                                ));
                                continue;
                            }
                            seeds.push(seed.clone());
                        }
                    }
                    let mut io_opts = options.clone();
                    io_opts.include_sandbox_io = true;
                    io_opts.include_port_labels = false;
                    let (drains, sources) = sandbox_io::attach_with_sources(
                        &mut generated.blueprint,
                        &mut generated.layout_report,
                        &generated.plan,
                        &store,
                        Some(&catalog),
                        &io_opts,
                    );
                    // Test the exact artifact we launch as well as the production
                    // design. In particular, a feeder can be severed by a fold
                    // even if the clean input belt is perfectly reachable.
                    let attached = metatorio_blueprint::verify_generated(
                        &generated.blueprint,
                        &io_opts,
                        &generated.plan,
                        &generated.layout_report,
                        &store,
                        &fluid_ports,
                    );
                    if !attached.passed {
                        static_ok = false;
                        let issues = verification_issues(&attached);
                        eprintln!("  [SANDBOX ERR] {} {:?}", cfg.slug, issues);
                        static_errs.extend(issues.into_iter().map(|s| format!("sandbox: {s}")));
                    }
                    let io_bp_str = encode_blueprint_string(&generated.blueprint)?;
                    let io_bb = generated.layout_report.bounding_box;
                    std::fs::write(
                        out_dir.join(format!("{}.sandbox.bp.txt", cfg.slug)),
                        &io_bp_str,
                    )?;
                    let targets = cfg
                        .targets
                        .iter()
                        .map(|(name, rate)| TargetExpectation {
                            name: (*name).to_string(),
                            quality: "normal".to_string(),
                            rate: *rate,
                        })
                        .collect();
                    let mut recovery_units = Vec::new();
                    for (i, q) in generated.layout_report.recovery_loops.iter().enumerate() {
                        for id in q.units {
                            let e = generated
                                .blueprint
                                .entities
                                .iter()
                                .find(|e| e.entity_number == id)
                                .ok_or("missing recovery furnace in sandbox")?;
                            recovery_units.push((i, e.name.clone(), e.position.x, e.position.y));
                        }
                    }
                    prepared.push(PreparedCase {
                        construction: options.roboport.as_ref().map(|r| {
                            (
                                r.name.clone(),
                                generated.layout_report.total_roboports,
                                generated
                                    .production_entities(&options)
                                    .map(|(_, rect)| rect)
                                    .collect(),
                            )
                        }),
                        ignore_productivity: solved.snapshot.selected.settings.ignore_productivity,
                        slug: cfg.slug.to_string(),
                        planet: cfg.planet.to_string(),
                        lab_properties: cfg.probe.and_then(|_| {
                            metatorio_core::planet::surface_properties_of(
                                &solved.snapshot.store,
                                factory.environment.planet.as_deref(),
                                factory.environment.surface.as_deref(),
                            )
                        }),
                        blueprint_string: io_bp_str,
                        seeds,
                        sources,
                        inlets: prefill::inlets(&generated)?,
                        flow,
                        intermediates: if suite_options.diagnose {
                            intermediates::watched(&generated.plan, &fluid_ports)
                        } else {
                            Vec::new()
                        },
                        // attach_with_sources appends the sandbox to the production entities.
                        sandbox_tiles: generated.blueprint.entities[clean_entities..]
                            .iter()
                            .map(|e| (e.position.x.floor() as i32, e.position.y.floor() as i32))
                            .collect(),
                        perishables: generated
                            .plan
                            .branches
                            .iter()
                            .flat_map(|b| b.item_inputs.iter().chain(&b.item_outputs))
                            .filter(|(item, _)| fluid_ports.spoil_ticks(item).is_some())
                            .map(|(item, _)| item.split('@').next().unwrap_or(item).to_owned())
                            .collect(),
                        inputs: generated
                            .plan
                            .external_items
                            .iter()
                            .map(|(k, r)| (format!("item:{k}"), *r))
                            .chain(
                                generated
                                    .plan
                                    .external_fluids
                                    .iter()
                                    .map(|(k, r)| (format!("fluid:{k}"), *r)),
                            )
                            .collect(),
                        branches: generated.layout_report.branch_layouts.clone(),
                        furnace_recipes: generated
                            .plan
                            .branches
                            .iter()
                            .flat_map(|b| b.furnace_modes.iter().map(|m| m.recipe.clone()))
                            .collect(),
                        crafting_machines: generated
                            .plan
                            .branches
                            .iter()
                            .map(|b| b.machine_count)
                            .sum::<usize>()
                            + recovery_units.len(),
                        recovery_units,
                        expected_entities: generated.blueprint.entities.len(),
                        drains,
                        receivers: receivers::targets(&generated)?,
                        underground_terminals: generated
                            .layout_report
                            .underground_terminals
                            .iter()
                            .map(|id| {
                                let e = generated
                                    .blueprint
                                    .entities
                                    .iter()
                                    .find(|e| e.entity_number == *id)
                                    .ok_or("缺少地下带取料端点")?;
                                Ok::<_, &'static str>((
                                    e.position.x.floor() as i32,
                                    e.position.y.floor() as i32,
                                    e.direction.unwrap_or_default(),
                                ))
                            })
                            .collect::<Result<Vec<_>, _>>()?,
                        requested_modules: generated
                            .blueprint
                            .entities
                            .iter()
                            .flat_map(|e| &e.items)
                            .flat_map(|p| &p.items.in_inventory)
                            .map(|slot| u64::from(slot.count.unwrap_or(1)))
                            .sum(),
                        bp_width: io_bb.2 - io_bb.0 + 1,
                        bp_height: io_bb.3 - io_bb.1 + 1,
                        targets,
                    });
                }

                metrics.push(ScenarioMetrics {
                    slug: cfg.slug.to_string(),
                    topology: None,
                    auto_plan,
                    name: cfg.name.to_string(),
                    planet: cfg.planet.to_string(),
                    skipped_cold_start,
                    cold_start_loops: cold_loops,
                    routed_candidates: generated.layout_report.routed_candidates,
                    rejected_by_limits: generated.layout_report.rejected_by_limits,
                    input_ports: port_budget.input_ports,
                    output_ports: port_budget.output_ports,
                    port_budget: Some(port_budget),
                    recovery_inputs: generated.plan.recovery_inputs(&fluid_ports),
                    layout_hash: Some(layout_hash(&generated.blueprint_string)),
                    total_machines: generated.layout_report.total_machines,
                    additional_machines: generated.layout_report.additional_machines,
                    build_error: None,
                    build_time_ms,
                    clean_width: clean_w,
                    clean_height: clean_h,
                    clean_area,
                    clean_entities,
                    arm_rate_gaps,
                    clean_poles,
                    clean_wires,
                    branches_total,
                    branches_free_routed,
                    static_verify_passed: static_ok,
                    static_verify_errors: static_errs,
                    factorio: None,
                });
            }
        }
    }

    if let Some(options) = &overrides {
        let speed = options.effective_belt_spec().items_per_sec;
        for (cfg, m) in scenarios.iter().zip(&mut metrics) {
            debug_assert_eq!(cfg.slug, m.slug);
            m.topology = cfg
                .probe
                .map(|case| case.topology(&store, rate_scale, speed));
        }
    }

    if !skip_factorio && !prepared.is_empty() {
        let env = match env {
            Some(env) => env,
            None => environment::Environment::new(&factorio_exe, &out_dir, None)?,
        };
        let factorio_results = run_factorio_batch(
            &env,
            matrix.as_ref().map(|m| &m.spec),
            &prepared,
            &suite_options,
        )
        .unwrap_or_else(|e| {
            errors.push(format!("Factorio failed: {e}"));
            Vec::new()
        });
        let mut by_slug = BTreeMap::new();
        for res in factorio_results {
            let slug = res.slug.clone();
            if by_slug.insert(slug.clone(), res).is_some() {
                errors.push(format!("duplicate Factorio result: {slug}"));
            }
        }
        println!("\n==================== FACTORIO 2.1 REAL-MACHINE RESULTS ====================");
        for m in &mut metrics {
            if let Some(mut res) = by_slug.remove(&m.slug) {
                if let Some(case) = prepared.iter().find(|c| c.slug == m.slug) {
                    let timed_out = res.prefill.as_ref().is_some_and(|f| f.timed_out);
                    if !timed_out
                        && (res.targets.len() != case.targets.len()
                            || !case.targets.iter().all(|expected| {
                                res.targets.iter().any(|got| {
                                    got.name == expected.name
                                        && got.quality == expected.quality
                                        && (got.expected_rate - expected.rate).abs() < 1e-6
                                })
                            }))
                    {
                        res.failure_reasons
                            .push("measurement targets differ from requested targets".into());
                    }
                    if res.revived_entities != case.expected_entities
                        || res.proxies_fulfilled as u64 != case.requested_modules
                        || res.drains.len() != case.drains.len()
                    {
                        res.failure_reasons
                            .push("physical setup differs from blueprint".into());
                    }
                    if !timed_out {
                        if let Some((_, n, rects)) = &case.construction {
                            let tiles = rects.iter().map(|r| (r.2 * r.3) as usize).sum::<usize>();
                            if !res.construction.as_ref().is_some_and(|v| {
                                v.stations == *n
                                    && v.networks == 1
                                    && v.checked == tiles
                                    && v.uncovered == 0
                            }) {
                                res.failure_reasons.push(format!("construction check failed, expected {n} connected stations covering {tiles} tiles, got {:?}",res.construction));
                            }
                        }
                        receivers::check(
                            &case.receivers,
                            &res.receiver_checks,
                            3 + usize::from(suite_options.sustain_ticks > 0),
                            &mut res.failure_reasons,
                        );
                    }
                    check_measurements(case, &suite_options, &mut res);
                    if !timed_out
                        && let Some(audit) = &case.flow
                        && let Err(e) = match &res.flow_error {
                            Some(reason) => Err(reason.clone()),
                            None => audit.analyse(
                                &res.flow_samples,
                                &suite_options,
                                &out_dir,
                                &case.slug,
                            ),
                        }
                    {
                        errors.push(format!("{}: {e}", case.slug));
                    }
                    res.passed &= res.failure_reasons.is_empty();
                } else {
                    errors.push(format!("unexpected Factorio result: {}", m.slug));
                }
                let rates: Vec<String> = res
                    .targets
                    .iter()
                    .map(|t| {
                        format!(
                            "{}:{:.2}%/{:.2}%{}{}",
                            t.name,
                            t.ratio_w1 * 100.0,
                            t.ratio_w2 * 100.0,
                            t.ratio_sustain
                                .map(|r| format!("/sustained {:.2}%", r * 100.))
                                .unwrap_or_default(),
                            t.sustained_windows
                                .as_ref()
                                .filter(|w| w.windows_below_min > 0)
                                .map(|w| format!(
                                    " (min {:.2}%, {}/{} low)",
                                    w.worst_ratio * 100.,
                                    w.windows_below_min,
                                    w.full_windows
                                ))
                                .unwrap_or_default()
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
                if let Some(f) = &res.prefill {
                    println!(
                        "      prefill {:.2}s | {}/{} belts blocked | {} items on production belts | {}/{} machines resumed | {} early crafts",
                        f.ticks as f64 / 60.,
                        f.blocked,
                        f.inlets,
                        f.stock(),
                        f.resumed,
                        f.machines,
                        f.completed,
                    );
                }
                if suite_options.diagnose {
                    for t in &res.targets {
                        let Some(w) = &t.sustained_windows else {
                            continue;
                        };
                        if w.periods.len() < 2 || w.windows_below_min == 0 {
                            continue;
                        }
                        let periods = w
                            .periods
                            .iter()
                            .map(|p| {
                                format!(
                                    "{:.1}-{:.1}m {:.2}/min ({}/{} low)",
                                    f64::from(p.start_active_tick) / 3600.,
                                    f64::from(p.end_active_tick) / 3600.,
                                    p.delivered_rate * 60.,
                                    p.windows_below_min,
                                    p.full_windows
                                )
                            })
                            .collect::<Vec<_>>();
                        println!(
                            "      {}@{} after release | {}",
                            t.name,
                            t.quality,
                            periods.join(" | ")
                        );
                    }
                }
                if !res.passed {
                    for r in &res.failure_reasons {
                        println!("      -> {r}");
                    }
                }
                m.factorio = Some(res);
            }
        }
        for slug in by_slug.keys() {
            errors.push(format!("unknown Factorio result: {slug}"));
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
    if !skip_factorio {
        println!(
            "  Factorio 2.1 OK:  {}/{} (reported: {})",
            factorio_pass,
            active.len(),
            factorio_ran
        );
    }

    errors.extend(suite_errors(&metrics, skip_factorio));
    if let Some(base) = baseline
        && let Err(reason) = comparison::print(&base.scenarios, &metrics)
    {
        errors.push(reason.to_string());
    }
    for error in &errors {
        eprintln!("  [FAIL] {error}");
    }
    let report = SuiteReport {
        matrix,
        scenarios: metrics,
        errors,
        options: Some(suite_options),
    };
    std::fs::write(&report_path, serde_json::to_vec_pretty(&report)?)?;
    println!("  Report written:   {}", report_path.display());

    Ok(report.errors.is_empty())
}

#[cfg(test)]
#[path = "factorio_verify/tests.rs"]
mod tests;
