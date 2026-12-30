//! Keep the mechanisms from S06 and S07, but isolate their physical interfaces
//! so a problem can be reproduced without the rest of the science factory.
use super::{BeltTier, ColdStartSeed, ScenarioConfig};

/// Rounding boundaries, an optional outlet and more than a lane of
/// perishable fuel. Each demand is independently auto-planned.
pub(super) fn renewal() -> Vec<ScenarioConfig<'static>> {
    [
        ("g01_small", 0.5, 1.0),
        ("g02_partial", 0.9, 1.8),
        ("g03_margin", 0.925, 1.85),
        ("g04_standard", 1., 2.),
        ("g05_twin", 1.5, 3.),
        ("g06_busy", 1.85, 3.7),
        ("g07_single", 1., 0.),
        ("g08_small_drain", 1.5, 0.5),
        ("g09_yellow", 0.5, 1.),
        ("g10_blue", 1.5, 3.),
        ("g11_full", 2., 4.),
        ("g12_turbo", 2.5, 5.),
        ("g13_pressure", 1.91, 3.82),
        ("g14_limit", 2.03, 4.06),
        ("g15_new_bank", 2.055, 4.11),
        ("g16_yellow_limit", 0.99, 1.98),
        ("g17_no_drain", 2., 0.),
        ("g18_blue_limit", 3., 6.),
        ("g19_blue_threshold", 2.055, 4.11),
        ("g20_blue_third", 2.2, 4.4),
        ("g21_blue_twin", 2.5, 5.),
        ("g22_blue_four", 2.75, 5.5),
        ("g23_blue_busy", 2.9, 5.8),
        ("g24_red_edge", 2.04, 4.08),
        ("g25_red_twin", 1.3, 2.6),
        ("g26_turbo_edge", 3., 6.),
    ]
    .into_iter()
    .map(|(slug, rate, drain)| {
        let mut c = ScenarioConfig::default_nauvis(slug, "Renewable fuel and catalyst");
        c.planet = "gleba";
        c.targets.push(("agricultural-science-pack", rate));
        if drain > 0. {
            c.targets.push(("spoilage", drain));
        }
        c.belt_tier = match slug {
            "g09_yellow" | "g16_yellow_limit" => BeltTier::Yellow,
            "g10_blue" | "g18_blue_limit" | "g19_blue_threshold" | "g20_blue_third"
            | "g21_blue_twin" | "g22_blue_four" | "g23_blue_busy" => BeltTier::Blue,
            "g12_turbo" | "g26_turbo_edge" => BeltTier::Turbo,
            _ => BeltTier::Red,
        };
        c
    })
    .collect()
}

pub(super) fn scenarios() -> Vec<ScenarioConfig<'static>> {
    let mut cases = Vec::new();
    for (slug, item, recipe, target, rate) in [
        (
            "x01_scrap",
            "scrap",
            "scrap-recycling",
            "iron-gear-wheel",
            0.35,
        ),
        (
            "x02_scrap_bank",
            "scrap",
            "scrap-recycling",
            "iron-gear-wheel",
            5.6,
        ),
        (
            "x03_recycle_gears",
            "iron-gear-wheel",
            "iron-gear-wheel-recycling",
            "iron-plate",
            5.,
        ),
        (
            "x04_recycle_circuits",
            "electronic-circuit",
            "electronic-circuit-recycling",
            "copper-cable",
            8.,
        ),
        (
            "x05_recycle_frames",
            "low-density-structure",
            "low-density-structure-recycling",
            "copper-plate",
            0.8,
        ),
        (
            "x06_recycle_processors",
            "processing-unit",
            "processing-unit-recycling",
            "electronic-circuit",
            3.,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.planet = "fulgora";
        c.fixed_recipes = vec![(recipe, "recycler")];
        c.targets = vec![(target, rate)];
        c.external_items = vec![item];
        c.belt_tier = BeltTier::Blue;
        cases.push(c);
    }
    for (slug, rate, science) in [
        ("x07_eggs", 0.2, false),
        ("x08_eggs_parallel", 0.8, false),
        ("x09_agriculture", 0.3, true),
        ("x10_agriculture_parallel", 1., true),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, slug);
        c.planet = "gleba";
        c.fixed_recipes = vec![("pentapod-egg", "biochamber")];
        c.external_items = vec!["nutrients"];
        c.external_fluids = vec![("water", metatorio_core::Temperature::from(15).point())];
        c.fuel = Some("nutrients");
        if science {
            c.external_items.push("bioflux");
            c.fixed_recipes
                .push(("agricultural-science-pack", "biochamber"));
        }
        c.targets = vec![(
            if science {
                "agricultural-science-pack"
            } else {
                "pentapod-egg"
            },
            rate,
        )];
        cases.push(c);
    }
    let mut c =
        ScenarioConfig::default_nauvis("x11_filtered_outputs", "Two independent filtered products");
    c.fixed_recipes = vec![("uranium-processing", "centrifuge")];
    c.external_items = vec!["uranium-ore"];
    c.targets = vec![("uranium-238", 0.075)];
    cases.push(c);

    // A quality roll on one product creates several distinct signals.
    // None of their partial hands may lock up another quality's output.
    for (slug, name, rate) in [
        (
            "x12_quality_discharge",
            "Belt sorting with quality modules",
            6.,
        ),
        // Exceed a single bare discharge lane to exercise the full-hand
        // selectors when every grade is the same item prototype.
        (
            "x13_quality_buffer",
            "Buffered recycling with quality modules",
            66.,
        ),
    ] {
        let mut c = ScenarioConfig::default_nauvis(slug, name);
        c.planet = "fulgora";
        c.fixed_recipes = vec![("iron-gear-wheel-recycling", "recycler")];
        c.external_items = vec!["iron-gear-wheel"];
        c.targets = vec![("iron-plate", rate)];
        c.equipment_quality = "legendary";
        c.modules = vec!["quality-module-3"; 4];
        c.belt_tier = BeltTier::Turbo;
        c.stack_size = 4;
        c.pole_override = Some("substation");
        cases.push(c);
    }
    // A manually assembled plan can buy burner watts implicitly while
    // also importing the same fuel as an ordinary recipe ingredient.
    for (slug, implicit) in [("x14_shared_coal", true), ("x15_burn_coal", false)] {
        let mut c = ScenarioConfig::default_nauvis(slug, "Shared fuel and ingredient");
        c.fixed_recipes = vec![
            ("iron-plate", "stone-furnace"),
            ("copper-plate", "stone-furnace"),
            ("grenade", "assembling-machine-1"),
        ];
        c.implicit_sources = implicit;
        c.fuel = (!implicit).then_some("coal");
        c.external_items = vec!["iron-ore", "copper-ore", "coal"];
        c.targets = vec![("grenade", 0.25), ("copper-plate", 1.25)];
        c.belt_tier = BeltTier::Yellow;
        cases.push(c);
    }
    cases
}

/// A single startup batch is allowed only in its own producer's input
/// inventory. The game also requires it to be consumed before measurement.
pub(super) fn internal_seed(seed: &ColdStartSeed, plan: &metatorio_blueprint::FactoryPlan) -> bool {
    let fluid = seed.item.strip_prefix("fluid:");
    let key = fluid.unwrap_or(&seed.item);
    let external = if fluid.is_some() {
        &plan.external_fluids
    } else {
        &plan.external_items
    };
    !seed.fuel
        && !external.iter().any(|(k, _)| k == key)
        && plan.branches.iter().any(|b| {
            let (inputs, outputs) = if fluid.is_some() {
                (&b.fluid_inputs, &b.fluid_outputs)
            } else {
                (&b.item_inputs, &b.item_outputs)
            };
            b.recipe == seed.recipe
                && b.recipe_quality == seed.recipe_quality
                && b.machine == seed.machine
                && b.machine_quality == seed.machine_quality
                && inputs.iter().any(|(k, _)| k == key)
                && outputs.iter().any(|(k, _)| k == key)
        })
}
