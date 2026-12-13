//! Keep the mechanisms from S06 and S07, but isolate their physical interfaces
//! so a problem can be reproduced without the rest of the science factory.
use super::{BeltTier, ColdStartSeed, ScenarioConfig};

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
        c.external_fluids = vec![("water", [15, 15])];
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
    cases
}

/// A single startup batch is allowed only in its own producer's input
/// inventory. The game also requires it to be consumed before measurement.
pub(super) fn internal_seed(seed: &ColdStartSeed, plan: &metatorio_blueprint::BusPlan) -> bool {
    !seed.fuel
        && !plan.external_items.iter().any(|(k, _)| k == &seed.item)
        && plan.branches.iter().any(|b| {
            b.recipe == seed.recipe
                && b.recipe_quality == seed.recipe_quality
                && b.machine == seed.machine
                && b.machine_quality == seed.machine_quality
                && b.item_inputs.iter().any(|(k, _)| k == &seed.item)
                && b.item_outputs.iter().any(|(k, _)| k == &seed.item)
        })
}
