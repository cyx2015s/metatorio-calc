//! Optional PyAlienLife 3.1.9 physical oracle. METATORIO_TURD_DUMPS points to
//! the six *derived dumps* compiled from tests/factorio/turd/control.lua's forces.
//! cargo test -p metatorio-runtime --no-default-features --features highs --test real_turd -- --ignored --nocapture
//! Each line runs through both the optimized and physical providers.
//! No game install, adapter, mod files or scripts are opened here.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

use metatorio_core::{
    Context, DualVar, Flow, GameState, GeneratorMechanic, IdWithQuality, ItemFuelMechanic,
    LocalActivity, RecipeMechanic,
    expand::{expand, recipe_port_flows},
};
use metatorio_data::{ItemComponent, profile, store::PrototypeStore};
use std::{fs, path::PathBuf};

#[path = "real_turd/bench.rs"]
mod bench;
#[path = "real_turd/plan.rs"]
mod plan;

fn item(id: &str) -> DualVar {
    DualVar::Item(IdWithQuality::from(id))
}

fn fluid(id: &str, temperature: [i32; 2]) -> DualVar {
    DualVar::Fluid {
        name: id.into(),
        temperature: temperature.map(Into::into),
    }
}

fn recipe(machine: &str, id: &str) -> RecipeMechanic {
    RecipeMechanic {
        machine: machine.into(),
        recipe: id.into(),
        module_config: Default::default(),
        fuel: None,
    }
}

fn flow(ctx: &Context, mechanic: LocalActivity) -> Flow {
    let columns = expand([((), &mechanic)], ctx);
    columns
        .variables
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("missing {mechanic:?}"))
        .flow
}

fn close(value: f64, expected: f64) {
    assert!(
        (value - expected).abs() <= 1e-10 * expected.abs().max(1e-4),
        "{value} vs {expected}"
    );
}

fn replaced(store: &PrototypeStore, from: &str, to: &str) {
    assert_eq!(store.recipe_replacement(from), Some(to), "{from}");
    assert!(store.recipe_retired(from) && !store.recipe_retired(to));
}

const INCUBATOR: &str = "incubator-mk01";
const SLAUGHTER: &str = "slaughterhouse-mk01";
const SAMPLE: &str = "earth-bear-sample";

/// Rates for one normal-quality Mk01. Each branch changes a different
/// recipe. Also test the reciprocal exclusions in the unselected force.
fn incubator(ctx: &Context, choice: &str) {
    let run = |old: &str, alternate: &str, selected: bool| {
        let (retired, active) = if selected {
            (old, alternate)
        } else {
            (alternate, old)
        };
        replaced(ctx.prototype, retired, active);
        let absent = LocalActivity::recipe(recipe(INCUBATOR, retired));
        assert!(expand([((), &absent)], ctx).variables.is_empty());
        let output = flow(ctx, LocalActivity::recipe(recipe(INCUBATOR, active)));
        close(output[&DualVar::Electricity], -620_000.);
        output
    };
    let fish = choice == "gs";
    let manure = run("manure-bacteria", "manure-bacteria-fish", fish);
    close(manure[&item("manure")], -3. / 8.);
    close(
        manure[&fluid("manure-bacteria", [10; 2])],
        if fish { 150. / 8. } else { 100. / 8. },
    );
    assert_eq!(
        manure.get(&fluid("fish-hydrolysate", [10, 100])).copied(),
        fish.then_some(-5. / 8.)
    );

    let dark = choice == "zero";
    let zogna = run("zogna-bacteria", "zogna-bacteria-darkness", dark);
    let secs = if dark { 8. } else { 5. };
    close(zogna[&fluid("zogna-bacteria", [10; 2])], 20. / secs);
    close(zogna[&fluid("pressured-air", [15, 100])], -50. / secs);
    assert_eq!(
        zogna.get(&item("small-lamp")).copied(),
        (!dark).then_some(-1. / 5.)
    );

    let icd = choice == "icd";
    let bio = run("bio-sample", "bio-sample-icd", icd);
    // The improved output is an inclusive uniform roll from one to two.
    close(
        bio[&item("bio-sample")],
        if icd { 1.5 / 10. } else { 1. / 10. },
    );
    for key in [
        fluid("pressured-air", [15, 100]),
        fluid("pressured-water", [10, 100]),
    ] {
        assert_eq!(bio.get(&key).copied(), icd.then_some(-5.));
    }
}

fn script_towers(ctx: &Context, case: &str) {
    let store = ctx.prototype;
    for name in ["booster-module", "acidosis-module-mk02", "solar-p-module"] {
        assert!(
            store.item(name).is_none(),
            "{name} must not occupy player sockets"
        );
    }
    assert!(store.entity("hidden-beacon-turd").is_none());
    let array = flow(ctx, LocalActivity::recipe(recipe("data-array", SAMPLE)));
    // 1.2 MW operating power and 40 kW idle drain. Booster's +20 means
    // +2000%, not +20%. Solar-p changes speed as well as consumption.
    let (speed, yield_per_craft, watts) = match case {
        "path1" => (1., 1.1, 25_240_000.),
        "path3" => (1.3, 1., 880_000.),
        _ => (1., 1., 1_240_000.),
    };
    close(array[&item("earth-generic-sample")], -speed / 300.);
    close(array[&item(SAMPLE)], speed * yield_per_craft / 300.);
    close(array[&DualVar::Electricity], -watts);
    if case == "path2" {
        // dbwt grants a recipe; the returned sample is not new production.
        let row = recipe("data-array", "earth-generic-sample-duplication");
        let output = flow(ctx, LocalActivity::recipe(row));
        close(output[&item("earth-generic-sample")], 1. / 40.);
    } else {
        assert!(store.recipe_retired("earth-generic-sample-duplication"));
    }
    if matches!(case, "unselected" | "path1") {
        // Same placement as the game probe. This machine's base effect
        // is -1. One seed module contributes +1, tier 2 acidosis adds +4.
        let mut farm = recipe("fawogae-plantation-mk02", "fawogae-1");
        farm.module_config.modules.push("fawogae".into());
        let speed = if case == "path1" { 0.25 } else { 0.05 };
        let farm = flow(ctx, LocalActivity::recipe(farm));
        close(farm[&item("fawogae-spore")], -3. * speed / 100.);
        close(farm[&item("fawogae")], 7. * speed / 100.);
    }
}

fn generator(ctx: &Context, upgraded: bool) {
    let (active, retired, power, demand) = if upgraded {
        ("generator-1-turd", "generator-1", 111_000_000., 55_500_000.)
    } else {
        ("generator-1", "generator-1-turd", 22_000_000., 22_000_000.)
    };
    let store = ctx.prototype;
    assert!(store.entity(retired).is_none());
    let placement = store
        .item("generator-1")
        .unwrap()
        .component::<ItemComponent>()
        .unwrap();
    assert_eq!(placement.place_result, active);
    let unit = flow(
        ctx,
        LocalActivity::generator(GeneratorMechanic {
            generator: active.into(),
            ..Default::default()
        }),
    );
    let fuel = flow(
        ctx,
        LocalActivity::item_fuel(ItemFuelMechanic {
            item: "charged-auog".into(),
        }),
    );
    let categories = vec!["auog".to_owned()];
    close(unit[&DualVar::Electricity], power);
    close(
        unit[&DualVar::ItemFuel {
            category: categories.clone(),
            has_burnt_result: true,
        }],
        -demand,
    );
    close(
        fuel[&DualVar::ItemFuelSupply {
            category: categories,
            has_burnt_result: true,
        }],
        800_000_000.,
    );
    close(fuel[&item("charged-auog")], -1.);
    close(fuel[&item("used-auog")], 1.);
}

fn laser(ctx: &Context) {
    replaced(ctx.prototype, "full-render-fish", "full-render-fish-laser");
    let row = recipe(SLAUGHTER, "full-render-fish-laser");
    let (inputs, outputs) = recipe_port_flows(&row, ctx).unwrap();
    let net = flow(ctx, LocalActivity::recipe(row));
    let turret = item("laser-turret");
    close(inputs[&turret] * 30., -1.);
    close(outputs[&turret] * 30., 0.999);
    close(net[&turret] * 30., -0.001);
    close(net[&item("fish")] * 30., -8.);
    close(net[&item("bones")] * 30., 4.);
}

#[test]
#[ignore = "requires METATORIO_TURD_DUMPS from the six private Py force exports"]
fn force_exports_have_the_expected_physical_columns_and_plans() {
    let directory =
        PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").expect("METATORIO_TURD_DUMPS"));
    // Keep only one full dump live at a time, even on parallel test runners.
    for (case, incubation, array) in [
        ("unselected", "@none", "@none"),
        ("path1", "gs", "booster"),
        ("path2", "icd", "dbwt"),
        ("path3", "zero", "solar-p"),
        ("path4", "@none", "@none"),
        ("latent", "@none", "@none"),
    ] {
        eprintln!("checking {case}");
        let raw = fs::read(directory.join(format!("{case}.json"))).unwrap();
        let dump = serde_json::from_slice(&raw).unwrap();
        drop(raw);
        let rules = profile::provenance(&dump).unwrap().unwrap();
        assert_eq!(rules.version, 2);
        assert_eq!(rules.force, case);
        let choices = rules.authoring.unwrap().values;
        let choice = |id: &str| choices[&format!("metatorio-py-turd/{id}")].as_str();
        assert_eq!(choice("@scope"), "force");
        assert_eq!(choice("incubator-upgrade"), incubation);
        assert_eq!(choice("data-array-upgrade"), array);
        let store = PrototypeStore::load(&dump).unwrap();
        drop(dump);
        assert_eq!(store.quality_order(), ["normal"]);
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        generator(&ctx, case == "path1");
        script_towers(&ctx, case);
        if case == "latent" {
            // One researched origin and one locked family share the same
            // TURD selection; it does not entitle the player to both.
            assert_eq!(choice("slaughterhouse-upgrade"), "lard-machine");
            replaced(&store, "full-render-vrauks", "full-render-vrauks-lard");
            let row = flow(
                &ctx,
                LocalActivity::recipe(recipe(SLAUGHTER, "full-render-vrauks-lard")),
            );
            close(row[&item("meat")], 4. / 10.);
            close(row[&fluid("grease", [10, 100])], -3. / 10.);
            for id in [
                "full-render-fish",
                "full-render-fish-lard",
                "full-render-fish-laser",
            ] {
                assert!(store.recipe_retired(id));
                assert!(store.recipe_replacement(id).is_none());
            }
            continue;
        }
        incubator(&ctx, incubation);
        if case == "path2" {
            assert_eq!(choice("slaughterhouse-upgrade"), "laser-cutting");
            laser(&ctx);
        }
        if case == "path4" {
            assert_eq!(choice("research-upgrade"), "unstable");
            replaced(&store, "py-science-pack-1", "py-science-pack-1-turd");
            let row = flow(
                &ctx,
                LocalActivity::recipe(recipe("research-center-mk01", "py-science-pack-1-turd")),
            );
            close(row[&item("chitin")], -5. / 15.);
            close(row[&item("py-science-pack-1")], 5. / 15.);
        } else {
            plan::check(store, case);
        }
    }
}
