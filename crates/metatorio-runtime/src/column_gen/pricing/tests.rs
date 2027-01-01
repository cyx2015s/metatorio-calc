use super::*;
use metatorio_core::{BeaconConfig, Fuel};

mod combustion;
mod replay;
mod scripted_beacons;

fn enumerate_seed_and_groups<'s>(
    store: &'s PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: &Accessibility,
    inputs: LocalInputs<'_>,
) -> SeedSet<'s> {
    enumerate_cached(
        store,
        ctx,
        options,
        accessibility,
        Source::standalone(inputs),
        &mut EffectCache::default(),
        Site::default(),
    )
    .unwrap()
}

fn item_var(name: &str) -> DualVar {
    DualVar::item(IdWithQuality::new(name, "normal"))
}

#[test]
fn penalties_require_netting_even_for_one_overlapping_quality() {
    let inputs = [(item_var("catalyst"), 1.0)];
    let mut outputs = [RecipeItemOut {
        dual_vars: vec![item_var("product")],
        base: 1.0,
        prod: 0.0,
        affected_by_quality: true,
    }];
    assert!(separate_item_flows(&inputs, &outputs));
    outputs[0].dual_vars.push(item_var("catalyst"));
    assert!(!separate_item_flows(&inputs, &outputs));
}

use metatorio_core::{AccessibilityOptions, GameState, compute_accessibility, expand::expand};
use metatorio_factorio_project::document::{AutoBeaconPlan, OrbitalTransportCosts};
use serde_json::json;

fn fixture() -> (PrototypeStore, GameState, EnumerateOptions, Accessibility) {
    fixture_with(|_| {})
}

#[test]
fn ranged_catalyst_gross_ports_net_column_and_pricing_match_hand_calculation() {
    // Reduced se-vitamelange-extract + kr-advanced-chemical-plant. Keep the
    // returned ingredients, recipe time, speed and receiver bonus. One speed
    // module creates a delayed column without changing the per-craft yields.
    let (store, mut game, mut options, access) = fixture_with(|data| {
        data["item"]["extract"] = json!({});
        data["item"]["spice"] = json!({});
        data["module"]["fast"] = json!({"category":"fast","tier":1,"effect":{"speed":1.}});
        data["assembling-machine"]["plant"] = json!({
            "crafting_categories":["chemistry"], "crafting_speed":8., "module_slots":1,
            "energy_source":{"type":"void"}, "allowed_effects":["speed","productivity"],
            "effect_receiver":{"base_effect":{"productivity":0.25}},
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        });
        data["recipe"]["extract"] = json!({
            "categories":["chemistry"], "enabled":true, "energy_required":15.,
            "allow_speed":true, "allow_productivity":true,
            "ingredients":[
                {"type":"item","name":"spice","amount":30,"ignored_by_stats":20},
                {"type":"item","name":"extract","amount":1,"ignored_by_stats":1}
            ],
            "results":[
                {"type":"item","name":"spice","amount":20,"ignored_by_productivity":20},
                {"type":"item","name":"extract","amount_min":4,"amount_max":8,"ignored_by_productivity":1}
            ]
        });
        // Eliminate both returns without changing the ranged product.
        let mut distinct = data["recipe"]["extract"].clone();
        distinct["ingredients"] = json!([{"type":"item","name":"ore","amount":1}]);
        data["recipe"]["distinct"] = distinct;
    });
    game.entities_require_heating = false;
    options.enumerate_modules = vec![IdWithQuality::new("fast", "normal")];
    options.enumerate_beacons.clear();
    options.major_quality = 0;
    let ctx = Context::new(&store, &game);
    let seed = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default());
    for (id, returned) in [("extract", true), ("distinct", false)] {
        let group = seed
            .groups
            .iter()
            .find(|g| {
                g.machine().is_some_and(|m| m.id == "plant")
                    && g.recipe()
                        .is_some_and(|r| r.id == id && r.quality == "normal")
            })
            .unwrap();
        assert_eq!(&group.added, &[true, false]);
        let extract = item_var("extract");
        // A returned item needs the net matrix column. Only a disjoint
        // variant may use the scalar kernel, in either phase.
        let PricingKernel::Scalable(terms, _) = &group.kernel else {
            panic!("missing compiled terms for {id}")
        };
        assert_eq!(terms.returned_items, returned);
        assert_eq!(group.scalable_recipe().is_none(), returned);
        let output = terms
            .item_outputs
            .iter()
            .find(|o| o.dual_vars.contains(&extract))
            .unwrap();
        // Gross 6 on average. The eligible yields 3,4,5,6,7 average to 5.
        assert_eq!((output.base, output.prod), (6., 5.));
        let close = |actual: f64, expected: f64| {
            assert!(
                (actual - expected).abs() <= 8. * f64::EPSILON * expected.abs().max(1.),
                "{actual} != {expected}"
            );
        };
        for (index, speed) in [(0, 8.), (1, 16.)] {
            let row = group.materialize(index);
            let fields = row.components();
            assert_eq!(fields.recipe.unwrap().id, id);
            let (inputs, products) =
                metatorio_core::expand::recipe_port_flows_components(fields, &ctx).unwrap();
            if returned {
                close(inputs[&extract], -speed / 15.);
            } else {
                assert!(!inputs.contains_key(&extract));
            }
            close(products[&extract], 7.25 * speed / 15.);
            let column = metatorio_core::expand::expand_one(0, fields, &ctx).unwrap();
            close(
                column.flow[&extract],
                if returned { 6.25 } else { 7.25 } * speed / 15.,
            );
            close(
                column.flow[&item_var("spice")],
                if returned { -10. } else { 20. } * speed / 15.,
            );
        }
        let costs = OrbitalTransportCosts::default();
        let duals = [(extract, 1.)].into_iter().collect();
        let bids = unmetered(&duals);
        let prices = Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(true),
        );
        let mut quotes = vec![];
        scan_prices(group, &prices, 0., |i, rc, _, _| quotes.push((i, rc)));
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].0, 1);
        close(quotes[0].1, if returned { -100. } else { -116. } / 15.);
    }
}

#[test]
fn cancellations_must_not_hide_the_only_improving_column() {
    // All input coefficients and duals have exact binary representations.
    // In source order the scalar dot product used to round
    // 2^54 - 1 - 2^54 to 0 and reject the whole group.
    let (store, mut game, mut options, access) = fixture_with(|data| {
        data["item"]["wire"] = json!({});
        data["module"]["fast"] = json!({"category":"fast", "tier":1, "effect":{"speed":1.}});
        data["assembling-machine"]["grid"] = json!({
            "crafting_categories":["grid"], "crafting_speed":1., "module_slots":1,
            "energy_source":{"type":"void"}, "allowed_effects":["speed"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        });
        data["recipe"]["grid"] = json!({
            "category":"grid", "enabled":true, "energy_required":1., "allow_speed":true,
            "ingredients":[
                {"type":"item","name":"ore","amount":1024},
                {"type":"item","name":"plate","amount":1},
                {"type":"item","name":"chip","amount":1024}
            ],
            "results":[{"type":"item","name":"wire","amount":1}]
        });
    });
    game.entities_require_heating = false;
    options.enumerate_modules = vec![IdWithQuality::new("fast", "normal")];
    options.enumerate_beacons.clear();
    options.major_quality = 0;
    let ctx = Context::new(&store, &game);
    let group = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default())
        .groups
        .into_iter()
        .find(|g| {
            g.machine().is_some_and(|m| m.id == "grid")
                && g.recipe()
                    .is_some_and(|r| r.id == "grid" && r.quality == "normal")
        })
        .unwrap();
    assert!(group.scalable_recipe().is_some());
    assert_eq!(&group.added, &[true, false]);
    let a = item_var("ore");
    let b = item_var("plate");
    let c = item_var("chip");
    let variables = expand(
        [(0, &group.materialize(0)), (1, &group.materialize(1))],
        &ctx,
    )
    .variables;
    for (var, scale) in variables.iter().zip([1., 2.]) {
        assert_eq!(var.cost, 1.);
        assert_eq!(
            [var.flow[&a], var.flow[&b], var.flow[&c]],
            [-1024. * scale, -scale, -1024. * scale]
        );
    }
    let big = 2f64.powi(44);
    let costs = OrbitalTransportCosts::default();
    for sign in [1., -1.] {
        let duals = [
            (a.clone(), sign * big),
            (b.clone(), -1.),
            (c.clone(), -sign * big),
        ]
        .into_iter()
        .collect();
        for phase_one in [false, true] {
            let bids = unmetered(&duals);
            let prices = Prices::new(
                &ctx,
                &costs,
                &bids,
                crate::column_gen::limits::Objective::uncapped(phase_one),
            );
            let expected = if phase_one { -2. } else { -1. };
            let mut oracle = vec![];
            scan_expanded_prices(&group, &prices, 0., |i, rc, _, _| oracle.push((i, rc)));
            assert_eq!(oracle, [(1, expected)]);
            let mut quotes = vec![];
            scan_prices(&group, &prices, 0., |i, rc, _, _| quotes.push((i, rc)));
            assert_eq!(quotes, oracle);
            let winners = price_all_groups(
                std::slice::from_ref(&group),
                &ctx,
                &costs,
                &duals,
                phase_one,
                &[],
            )
            .unwrap();
            assert_eq!(winners.len(), 1);
            assert_eq!(winners[0].1, 1);
            assert!(winners[0].2 < 0.);
        }
    }
    // The small fixed cost must also survive cancellation between a
    // side-row credit and an input price. Check both signs near the optimum.
    let credit = -2048. * big;
    for (price, expected) in [(-0.75, -0.5), (-0.25, 0.5)] {
        let duals = [(a.clone(), big), (b.clone(), price)].into_iter().collect();
        let bids = unmetered(&duals);
        let prices = Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(false),
        );
        let mut quotes = vec![];
        scan_prices(&group, &prices, credit, |i, rc, _, _| quotes.push((i, rc)));
        assert_eq!(quotes, [(1, expected)]);
        let winners = price_all_groups(
            std::slice::from_ref(&group),
            &ctx,
            &costs,
            &duals,
            false,
            &[credit],
        )
        .unwrap();
        assert_eq!(winners.len(), usize::from(expected < 0.));
    }
}

fn fixture_with(
    configure: impl FnOnce(&mut serde_json::Value),
) -> (PrototypeStore, GameState, EnumerateOptions, Accessibility) {
    let mut data = json!({
        "quality":{
            "normal":{"order":"a", "level":0, "next":"rare", "next_probability":1., "chain_probability":0.17},
            "rare":{"order":"b", "level":2, "next":"epic", "next_probability":0.6, "crafting_machine_energy_usage_multiplier":0.8},
            "epic":{"order":"c", "level":3}
        },
        "item":{"ore":{}, "plate":{}, "chip":{}},
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":500},
            "crude":{"default_temperature":15,"fuel_value":"100kJ","emissions_multiplier":2.0},
            "dense":{"default_temperature":15,"fuel_value":"1MJ","emissions_multiplier":0.5},
            "spent":{"default_temperature":15,"max_temperature":80}
        },
        "module":{
            "productivity":{"category":"a","tier":1,"effect":{"productivity":0.6,"speed":-0.21,"pollution":0.1}},
            "efficiency":{"category":"b","tier":1,"effect":{"consumption":-0.3,"speed":0.17,"pollution":-0.12}},
            "purity":{"category":"c","tier":1,"effect":{"quality":0.8,"consumption":0.19}}
        },
        "beacon":{"tower":{"module_slots":2,"allowed_effects":["speed","consumption","pollution"],
            "distribution_effectivity":0.7,"energy_source":{"type":"electric"},"energy_usage":"480kW"}},
        "resource":{"rock":{"category":"basic-solid","minable":{"mining_time":2, "result":"ore",
            "required_fluid":"water", "fluid_amount":3}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"input_fluid_box":{},"mining_speed":1,"module_slots":2,
            "uses_force_mining_productivity_bonus":true, "energy_source":{"type":"electric"},"energy_usage":"120kW",
            "allowed_effects":["speed","quality","consumption","pollution","productivity"]}}
    });
    for (name, source) in [
        ("grid", json!({"type":"electric","drain":"8kW"})),
        (
            "burner",
            json!({"type":"burner","fuel_categories":["chemical"],"effectivity":0.6}),
        ),
        (
            "liquid",
            json!({"type":"fluid","fluid_box":{},"burns_fluid":true,
                "fluid_usage_per_tick":0.01,"scale_fluid_usage":true,
                "output_fluid_box":{"filter":"spent"},"spent_fluid":{"name":"spent","amount":0.5,"temperature":45}}),
        ),
        (
            "steam",
            json!({"type":"fluid","fluid_box":{"filter":"water"}}),
        ),
        (
            "thermic",
            json!({"type":"heat","min_working_temperature":500,"max_temperature":1000,
                         "specific_heat":"2kJ","max_transfer":"80kW"}),
        ),
        ("weight", json!({"type":"electric"})),
        ("slots", json!({"type":"void"})),
    ] {
        let kind = if matches!(name, "weight" | "slots") {
            "rocket-silo"
        } else {
            "assembling-machine"
        };
        let mut machine = json!({
            "crafting_categories":[name], "crafting_speed":1.5,"module_slots":3,
            "allowed_effects":["speed","quality","consumption","pollution","productivity"],
            "energy_source":source,"energy_usage":"120kW","quality_affects_energy_usage":true,
            "heating_energy":"14kW",
            "fluid_boxes":[{"production_type":"input"},{"production_type":"output"}],
            "collision_box":[[-1.5,-1.5],[1.5,1.5]], "launch_to_space_platforms":name=="weight",
            "lift_weight":1200,"rocket_parts_required":5,"to_be_inserted_to_rocket_inventory_size":3
        });
        if name != "slots" {
            machine["energy_source"]["emissions_per_minute"] = json!({"mist": 6,"smog":-3});
        }
        data[kind][name] = machine;
        data["recipe"][name] = json!({
            "category":name, "enabled":true,"energy_required":0.7,"emissions_multiplier":1.3,
            "allow_productivity":true,"maximum_productivity":0.85,"allow_quality":true,
            "allow_consumption":true,"allow_pollution":true,"allow_speed":true,
            "ingredients":[
                {"type":"item","name":"ore","amount":3,"quality_change":-1},
                {"type":"fluid","name":"water","amount":2,"minimum_temperature":50,"maximum_temperature":230}
            ],
            "results":[
                {"type":"item","name":"plate","amount":4,"ignored_by_productivity":2,"quality_max":"rare"},
                {"type":"item","name":"chip","amount":1,"affected_by_quality":false,"quality_change":1},
                {"type":"fluid","name":"water","amount":1,"temperature":150}
            ]
        });
    }
    let mut recycling = data["recipe"]["grid"].clone();
    recycling["results"][0]["name"] = json!("ore");
    recycling["ingredients"][1] =
        json!({"type":"fluid","name":"water","amount":1,"temperature":150});
    data["recipe"]["recycling"] = recycling;
    configure(&mut data);
    let store = PrototypeStore::load(&data).unwrap();
    let game = GameState {
        qualities: vec!["normal".into(), "rare".into(), "epic".into()],
        max_quality: 2,
        entities_require_heating: true,
        mining_productivity: 0.4,
        recipe_productivity: [("burner".into(), 0.4)].into_iter().collect(),
        ..Default::default()
    };
    let access = compute_accessibility(
        &store,
        &AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    let options = EnumerateOptions {
        alternative_count: Some(3),
        machine_preferences: vec![],
        major_quality: 1,
        quality_limit: game.max_quality,
        enumerate_modules: ["productivity", "efficiency", "purity"]
            .map(|name| IdWithQuality::new(name, "rare"))
            .into(),
        enumerate_beacons: vec![AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: vec![],
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new("tower", "normal"),
                    modules: vec![(IdWithQuality::new("efficiency", "rare"), 4)],
                    count: 2,
                    share: 2.5,
                }],
            },
        }],
        planet: None,
        surface: None,
        heat_temperatures: vec![],
        ignore_surface_conditions: true,
        accessibility: Some(access.clone()),
    };
    (store, game, options, access)
}

#[test]
fn a_downgraded_output_can_be_the_only_priced_provider() {
    let (store, game, options, access) = fixture_with(|data| {
        data["quality"]["rare"]["previous_probability"] = json!(1.);
        data["recipe"]["grid"]["results"][0]
            .as_object_mut()
            .unwrap()
            .remove("quality_max");
        data["assembling-machine"]["grid"]["effect_receiver"] = json!({
            "base_effect":{"quality":-0.5,"consumption":-1.,"speed":-1.},
            "quality_limits":{"low":-0.25},"speed_limits":{"low":-0.9999},
            "consumption_limits":{"low":-0.95},"productivity_limits":{"high":0.2}
        });
    });
    let ctx = Context::new(&store, &game);
    let mut group = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default())
        .groups
        .into_iter()
        .find(|g| {
            g.recipe()
                .is_some_and(|r| r.id == "grid" && r.quality == "rare")
        })
        .unwrap();
    assert!(group.scalable_recipe().is_some());
    group.added.fill(false);
    let target = item_var("plate");
    let upper = DualVar::item(IdWithQuality::new("plate", "epic"));
    let costs = OrbitalTransportCosts::default();
    let duals = [(target.clone(), 1000.)].into_iter().collect();
    let bids = unmetered(&duals);
    let prices = Prices::new(
        &ctx,
        &costs,
        &bids,
        crate::column_gen::limits::Objective::uncapped(true),
    );
    let mut quoted = vec![None; group.added.len()];
    scan_prices(&group, &prices, 0., |i, rc, _, _| quoted[i] = Some(rc));
    let mut downgrades = false;
    let mut upgrades = false;
    for (i, quote) in quoted.into_iter().enumerate() {
        let expanded = expand([(0, &group.materialize(i))], &ctx);
        let flow = &expanded.variables[0].flow;
        let rate = flow.get(&target).copied().unwrap_or_default();
        assert!((quote.unwrap() + rate * 1000.).abs() < 1e-10);
        downgrades |= rate > 0.;
        upgrades |= flow.get(&upper).is_some_and(|&r| r > 0.);
    }
    assert!(downgrades && upgrades, "fixture needs both directions");
    let (_, outputs) = pricing_group_io(&group, &ctx, None);
    assert!(outputs.contains(&Resource::from(upper.clone())));
    assert!(
        outputs.contains(&Resource::from(target.clone())),
        "the cone would remove a valid provider"
    );
}

#[test]
fn fuels_share_module_templates_but_never_column_identity_or_prices() {
    let (store, game, options, access) = fixture();
    let ctx = Context::new(&store, &game);
    let set = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default());
    let mut groups: Vec<_> = set
        .groups
        .into_iter()
        .filter(|group| {
            group.machine().is_some_and(|m| m.id == "liquid")
                && group
                    .template
                    .references()
                    .modules
                    .unwrap()
                    .beacons
                    .is_empty()
                && group.recipe().is_some_and(|r| r.quality == "normal")
        })
        .collect();
    assert_eq!(groups.len(), 2, "two fuels, no water or anonymous inlet");
    assert!(Arc::ptr_eq(
        &groups[0].loadouts().unwrap().combos,
        &groups[1].loadouts().unwrap().combos
    ));
    let spent = DualVar::fluid("spent".into(), [45.into(); 2]);
    let mist = DualVar::pollution("mist".into());
    let costs = OrbitalTransportCosts::default();
    for group in &mut groups {
        assert!(group.scalable_recipe().is_none());
        assert!(group.added[0], "each fuel needs its own master column");
        group.added.fill(false);
        let Some(Fuel::Fluid {
            fluid,
            temperature: None,
        }) = group.template.references().fuel
        else {
            panic!()
        };
        // 120 kW * 0.8 rare machine. The weaker fuel hits 0.6 unit/s.
        let (draw, pollution) = match fluid.as_str() {
            "crude" => (0.6, 2.0),
            "dense" => (0.096, 0.5),
            _ => panic!("unexpected fuel {fluid}"),
        };
        let fuel = DualVar::fluid(fluid.clone(), [15.into(); 2]);
        let (inputs, outputs) = pricing_group_io(group, &ctx, None);
        assert!(inputs.contains(&Resource::from(fuel.clone())));
        assert!(
            outputs.contains(&Resource::from(spent.clone()))
                && outputs.contains(&Resource::from(mist.clone()))
        );
        let duals = [(spent.clone(), 13.), (mist.clone(), 4.), (fuel, -1.)]
            .into_iter()
            .collect();
        let bids = unmetered(&duals);
        let prices = Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(true),
        );
        let mut empty = None;
        scan_prices(group, &prices, 0., |i, rc, _, _| {
            if i == 0 {
                empty = Some(rc)
            }
        });
        let expected = -13. * 0.5 * draw - 4. * (6. / 60.) * 1.3 * pollution - draw;
        assert!(
            (empty.unwrap() - expected).abs() < 1e-10,
            "{empty:?} vs {expected}"
        );
    }
}

#[test]
fn all_columns_and_signed_dependencies_cover_full_expansion() {
    let (store, game, options, access) = fixture();
    let ctx = Context::new(&store, &game);
    let SeedSet {
        seeds,
        groups,
        raw_full_candidates: raw,
        total_unique_candidates: unique,
        ..
    } = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default());
    let full = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options);
    assert_eq!(raw, full.len());
    let seeded: HashSet<_> = expand(seeds.iter().enumerate(), &ctx)
        .variables
        .into_iter()
        .flat_map(|var| var.flow.into_keys())
        .collect();
    let mut delayed = seeds;
    let mut covered = HashSet::new();
    for group in &groups {
        let (inputs, outputs) = pricing_group_io(group, &ctx, None);
        covered.extend(group.machine().map(|m| m.id.as_str()));
        for (idx, &added) in group.added.iter().enumerate() {
            let mech = group.materialize(idx);
            for var in expand([(0, &mech)], &ctx).variables {
                for (key, rate) in var.flow {
                    let deps = if rate < 0.0 { &inputs } else { &outputs };
                    assert!(
                        rate == 0.0 || deps.contains(&Resource::from(key.clone())),
                        "missing {rate} {key:?} in {mech:?}"
                    );
                    if key.is::<port::Heat>() || key.is::<port::HeatAt>() || key.is::<port::Fluid>()
                    {
                        assert!(seeded.contains(&key), "missing conversion key {key:?}");
                    }
                }
            }
            if !added {
                delayed.push(mech);
            }
        }
    }
    assert_eq!(covered.len(), 8, "missing fixture coverage: {covered:?}");
    assert!(
        groups
            .iter()
            .any(|g| !g.template.references().modules.unwrap().beacons.is_empty())
    );
    assert_eq!(unique, delayed.len());

    // A class may lose duplicate configurations but must retain every distinct
    // column. Compare actual row IDs and exact floating point bits, including cost.
    let signatures = |candidates: &[LocalActivity]| {
        expand(candidates.iter().enumerate(), &ctx)
            .variables
            .into_iter()
            .map(|var| {
                (
                    var.cost.to_bits(),
                    var.flow
                        .into_iter()
                        .map(|(key, v)| (key, v.to_bits()))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<HashSet<_>>()
    };
    let reference = signatures(&full);
    let actual = signatures(&delayed);
    assert!(
        reference == actual,
        "missing {:?}, extra {:?}",
        reference.difference(&actual).next(),
        actual.difference(&reference).next()
    );
}

#[test]
fn worker_observes_cancellation_and_no_partial_scan_is_accepted() {
    let (store, game, options, access) = fixture();
    let ctx = Context::new(&store, &game);
    let mut groups =
        enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default()).groups;
    let costs = OrbitalTransportCosts::default();
    let duals = [(item_var("plate"), 1e6)].into_iter().collect();
    let token = control::CancellationToken::default();
    let bids = unmetered(&duals);
    let prices = token.scope(|| {
        Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(false),
        )
    });
    let group = groups
        .iter_mut()
        .find(|g| g.machine().is_some_and(|m| m.id == "grid"))
        .unwrap();
    let data = group.loadouts_mut().unwrap();
    data.combos = vec![data.combos[0].clone(); 4096].into();
    group.added = vec![false; data.combos.len()];
    let worker = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let visited = worker.install(|| {
        assert!(control::current_token().is_none());
        let mut count = 0;
        scan_prices(group, &prices, 0., |_, _, _, _| {
            count += 1;
            token.cancel();
        });
        count
    });
    assert!(visited > 0 && visited <= 256, "visited {visited}");
    let result = token.scope(|| price_all_groups(&groups, &ctx, &costs, &duals, false, &[]));
    assert!(result.is_err());
}

#[test]
fn reduced_costs_match_direct_matrix_products_in_both_phases() {
    let (store, game, options, access) = fixture();
    let ctx = Context::new(&store, &game);
    for penalty in [0., 0.57] {
        let costs = OrbitalTransportCosts {
            item_flow_penalty_per_sec: penalty,
            ..Default::default()
        };
        let mut groups =
            enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default()).groups;
        reserve_pricing_slots(groups.iter_mut());
        let mut scalar = 0;
        let mut expanded = 0;
        for group in &mut groups {
            // Quote even seed configurations, and exercise both cached and
            // uncached fallback on the same prototype and shadow prices.
            group.added.fill(false);
            if let Some(data) = group.loadouts_mut() {
                data.expanded.truncate(2);
            }
            let mechanics: Vec<_> = (0..group.added.len())
                .map(|i| group.materialize(i))
                .collect();
            let vars = expand(mechanics.iter().enumerate(), &ctx).variables;
            assert_eq!(vars.len(), group.added.len());
            // Independent oracle: sum physical item ports, including returns
            // and non-recipe activities. Never infer gross rates from net rows.
            let handling: Vec<f64> = mechanics
                .iter()
                .zip(&vars)
                .map(|(row, v)| {
                    let items: f64 = metatorio_core::expand::port_flows(row, &ctx)
                        .unwrap()
                        .iter()
                        .flatten()
                        .filter_map(|(k, r)| k.is::<port::Item>().then_some(r.abs()))
                        .sum();
                    assert!((v.items_per_second - items).abs() <= 1e-12 * (1. + items));
                    items * penalty
                })
                .collect();
            let mut duals: AIndexMap<DualVar, f64> = vars
                .iter()
                .flat_map(|var| var.flow.keys().cloned().map(|key| (key, 0.)))
                .collect();
            for sample in 0..6 {
                for (index, (key, value)) in duals.iter_mut().enumerate() {
                    let scale = if key.is::<port::Item>() || key.is::<port::Pollution>() {
                        11.
                    } else {
                        0.00014
                    };
                    *value = scale
                        * match sample {
                            0 => 0.,
                            1 => 1.,
                            2 => -1.,
                            3 if key.is::<port::Pollution>() => 7.,
                            3 => 0.,
                            _ => ((index * 43 + sample * 7) % 17) as f64 - 8.,
                        };
                }
                for (phase_one, shadow, adjustment) in [
                    (true, 0.),
                    (false, 0.),
                    (true, 1.75),
                    (false, 0.25),
                    (true, -0.75),
                    (false, -1.75),
                ]
                .into_iter()
                .flat_map(|(phase, shadow)| [0., -7., 3.].map(|delta| (phase, shadow, delta)))
                {
                    let mut quotes = vec![None; vars.len()];
                    let mut objective = Objective::uncapped(phase_one);
                    objective.factor += shadow;
                    let bids = unmetered(&duals);
                    let prices = Prices::new(&ctx, &costs, &bids, objective);
                    scan_prices(group, &prices, adjustment, |i, rc, _, _| {
                        assert!(quotes[i].replace(rc).is_none());
                        if group.scalable_recipe().is_some() {
                            scalar += 1;
                        } else {
                            expanded += 1;
                        }
                    });
                    for (i, var) in vars.iter().enumerate() {
                        let mut expected =
                            if phase_one { 0. } else { var.cost } + adjustment + shadow * var.cost;
                        let mut scale = 1. + expected.abs();
                        for (key, &rate) in &var.flow {
                            let pi = duals[key];
                            expected -= pi * rate;
                            scale += (pi * rate).abs();
                        }
                        let charge =
                            if phase_one { 0. } else { handling[i] } + shadow * handling[i];
                        expected += charge;
                        scale += charge.abs();
                        let close = quotes[i].map_or(expected >= -1e-11 * scale, |rc| {
                            (rc - expected).abs() < 1e-11 * scale
                        });
                        assert!(
                            close,
                            "phase_one {phase_one} shadow {shadow} adjustment {adjustment} expected {expected}, quote {:?}, mechanic {:?}",
                            quotes[i], mechanics[i]
                        );
                    }
                }
            }
        }
        assert!(
            scalar > 1000 && expanded > 100,
            "tested {scalar} scalar, {expanded} fallback"
        );
    }
}
