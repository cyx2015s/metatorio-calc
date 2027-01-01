use super::*;
use metatorio_data::profile;

#[test]
fn scripted_beacon_precedes_deduplication_and_prices_both_phases() {
    check_scripted_beacon(None);
}

#[test]
fn rejected_scripted_module_still_attenuates_the_player_beacon_in_both_phases() {
    for receiver in ["recipe", "assembling-machine"] {
        check_scripted_beacon(Some(receiver));
    }
}

fn with_scripted_beacon(
    machine: &str,
    configure: impl FnOnce(&mut serde_json::Value),
) -> (PrototypeStore, GameState, EnumerateOptions, Accessibility) {
    fixture_with(|data| {
        data["module"]["boost"] = json!({"category":"speed","tier":1,"effect":{"speed":0.25}});
        data["module"]["bonus"] = json!({
            "category":"special","tier":1,"hidden":true,
            "effect":{"speed":0.5,"consumption":0.25,"productivity":0.25,"quality":0.5}
        });
        data["beacon"]["hidden"] = json!({
            "hidden":true,"distribution_effectivity":1,"module_slots":1,
            "allowed_effects":["speed","quality","productivity","consumption"],
            "energy_source":{"type":"void"},"energy_usage":"1W"
        });
        configure(data);
        let raw = serde_json::to_vec(data).unwrap();
        let rules = json!({
            "version":2,"base_context":profile::context_id(&raw),
            "save":"fixture","force":"one","revision":"1",
            "selections":[{"source":"test","choice":"upgrade",
                "reserved_modules":["bonus"],"reserved_beacons":["hidden"],
                "scripted_beacons":[{"machine":machine,"beacon":"hidden","module":"bonus"}]
            }]
        });
        let effective = profile::materialize(&raw, &rules.to_string()).unwrap();
        *data = serde_json::from_slice(&effective).unwrap();
    })
}

fn check_scripted_beacon(restrict: Option<&str>) {
    let (store, mut game, mut options, access) = with_scripted_beacon("grid", |data| {
        data["beacon"]["tower"] = json!({
            "distribution_effectivity":1,"module_slots":1,"allowed_effects":["speed"],
            "beacon_counter":"total","profile":[1,0.5],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "energy_source":{"type":"electric"},"energy_usage":"10kW"
        });
        data["assembling-machine"]["grid"] = json!({
            "crafting_categories":["grid"],"crafting_speed":1,"module_slots":2,
            "allowed_effects":["speed","quality","productivity","consumption"],
            "energy_usage":"120kW","energy_source":{"type":"electric"},
            "effect_receiver":{"speed_limits":{"high":0.75}},
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        });
        data["recipe"]["grid"] = json!({
            "categories":["grid"], "enabled":true,"energy_required":1,
            "allow_productivity":true,"allow_quality":true,
            "results":[{"type":"item","name":"plate","amount":1}]
        });
        if let Some(kind) = restrict {
            data[kind]["grid"]["allowed_module_categories"] = json!(["speed"]);
        }
    });
    game.entities_require_heating = false;
    game.max_quality = 1;
    options.quality_limit = 1;
    options.major_quality = 0;
    options.enumerate_modules = vec!["boost".into()];
    options.enumerate_beacons = vec![AutoBeaconPlan {
        module_config: ModuleConfig {
            beacons: vec![BeaconConfig {
                beacon: "tower".into(),
                modules: vec![("boost".into(), 1)],
                count: 1,
                share: 1.,
            }],
            ..Default::default()
        },
        ..Default::default()
    }];
    let ctx = Context::new(&store, &game);
    let set = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default());
    let rare = DualVar::item(IdWithQuality::new("plate", "rare"));
    // Half of 1.25 plates per craft are rare when the module is admitted.
    // Rejection also removes the +25% consumption penalty. Both machines
    // draw 120 kW before effects plus the default 1/30 drain.
    let (product, yield_per_craft, machine_watts) = if restrict.is_some() {
        (item_var("plate"), 1., 124_000.)
    } else {
        (rare.clone(), 0.625, 154_000.)
    };
    let duals = [(product.clone(), 8.), (DualVar::electricity(), 1. / 32768.)]
        .into_iter()
        .collect();
    let costs = OrbitalTransportCosts {
        item_flow_penalty_per_sec: 0.,
        ..Default::default()
    };
    let mut visited = [false; 2];
    for mut group in set.groups.into_iter().filter(|g| {
        g.recipe()
            .is_some_and(|r| r.id == "grid" && r.quality == "normal")
    }) {
        assert!(group.scalable_recipe().is_some());
        assert!(
            pricing_group_io(&group, &ctx, None)
                .1
                .contains(&Resource::from(product.clone()))
        );
        let towers = group.template.references().modules.unwrap().beacons.len();
        visited[towers] = true;
        // Both towers count even if the scripted module was rejected.
        // Only an admitted +0.5 bonus makes the second internal module
        // redundant at the machine's +0.75 cap.
        let broadcast = 0.25 * 0.5 * towers as f64;
        let speeds = if restrict.is_some() {
            vec![1. + broadcast, 1.25 + broadcast, 1.5 + broadcast]
        } else {
            vec![1.5 + broadcast, 1.75]
        };
        let watts = machine_watts + 10_000. * towers as f64;
        assert_eq!(group.added.len(), speeds.len());
        // Price the seed too, including the powered tower with no
        // modules installed inside the machine.
        if restrict.is_some() && towers == 1 {
            let seed = group.materialize(0);
            assert!(seed.references().modules.unwrap().modules.is_empty());
            let column = metatorio_core::expand::expand_one((), seed.components(), &ctx).unwrap();
            assert_eq!(column.flow[&product], 1.125);
            assert_eq!(column.flow.get(&rare).copied().unwrap_or(0.), 0.);
            assert!(
                (column.flow[&DualVar::electricity()] + 134_000.).abs()
                    <= 4. * f64::EPSILON * watts
            );
        }
        group.added.fill(false);
        for phase_one in [true, false] {
            let bids = unmetered(&duals);
            let prices = Prices::new(
                &ctx,
                &costs,
                &bids,
                crate::column_gen::limits::Objective::uncapped(phase_one),
            );
            let mut fast = Vec::new();
            let mut expanded = Vec::new();
            scan_prices(&group, &prices, 0., |i, rc, _, _| fast.push((i, rc)));
            scan_expanded_prices(&group, &prices, 0., |i, rc, _, _| expanded.push((i, rc)));
            let physical_cost = if phase_one { 0. } else { 1. + towers as f64 };
            for quotes in [&expanded, &fast] {
                assert_eq!(quotes.len(), speeds.len());
                for (&(i, price), (j, &speed)) in quotes.iter().zip(speeds.iter().enumerate()) {
                    assert_eq!(i, j);
                    let credit = speed * yield_per_craft * 8.;
                    let reference = physical_cost + watts / 32768. - credit;
                    // Account for the default drain's 1/30 fraction before
                    // subtracting the product credit from the electricity cost.
                    let scale = physical_cost + watts / 32768. + credit;
                    assert!(
                        (price - reference).abs() <= 4. * f64::EPSILON * scale,
                        "{restrict:?} {towers} tower(s), phase_one={phase_one}, combo {i}: {price} vs {reference}"
                    );
                }
            }
        }
    }
    assert_eq!(visited, [true, true]);
}

#[test]
fn private_tower_changes_the_drill_shortlist_and_the_price_of_the_remaining_loadout() {
    // Rock takes two seconds and 0.3 water per cycle. One speed module
    // reaches the receiver limit on either winning drill. A second adds
    // nothing, so exactly one unseeded configuration should be quoted.
    for (admitted, winner, cycles, ore, watts) in [
        (true, "drill", 0.875, 1.3125, 150_000.),
        (false, "ordinary", 0.78125, 0.9765625, 120_000.),
    ] {
        let (store, mut game, mut options, access) = with_scripted_beacon("drill", |data| {
            let drill = &mut data["mining-drill"]["drill"];
            drill["collision_box"] = json!([[-0.5, -0.5], [0.5, 0.5]]);
            drill["maximum_input_temperature"] = json!(50);
            let mut ordinary = drill.clone();
            ordinary["mining_speed"] = json!(1.25);
            ordinary["effect_receiver"] = json!({"speed_limits":{"high":0.25}});
            drill["effect_receiver"] = json!({"speed_limits":{"high":0.75}});
            if !admitted {
                drill["allowed_module_categories"] = json!(["speed"]);
            }
            data["mining-drill"]["ordinary"] = ordinary;
        });
        game.max_quality = 0;
        game.mining_productivity = 0.25;
        options.major_quality = 0;
        options.quality_limit = 0;
        options.alternative_count = Some(1);
        options.enumerate_modules = vec!["boost".into()];
        options.enumerate_beacons.clear();
        let ctx = Context::new(&store, &game);
        let full = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options);
        let row = full
            .iter()
            .find(|m| {
                let fields = m.components();
                fields.resource.is_some() && fields.modules.is_some_and(|c| c.modules.len() == 1)
            })
            .unwrap();
        assert_eq!(row.components().machine.unwrap().id, winner);
        let column = metatorio_core::expand::expand_one((), row.components(), &ctx).unwrap();
        let water = DualVar::fluid(
            "water".into(),
            metatorio_data::Temperature::range([15., 50.]).unwrap(),
        );
        assert_eq!(column.flow[&water], -cycles * 3. / 10.);
        assert_eq!(column.flow[&item_var("ore")], ore);
        assert_eq!(column.flow[&DualVar::electricity()], -watts);

        let set = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default());
        let group = set
            .groups
            .iter()
            .find(|g| g.machine().is_some_and(|m| m.id == winner))
            .unwrap();
        let costs = OrbitalTransportCosts {
            item_flow_penalty_per_sec: 0.,
            ..Default::default()
        };
        let duals = [(item_var("ore"), 8.)].into_iter().collect();
        let bids = unmetered(&duals);
        let prices = Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(false),
        );
        let mut quotes = Vec::new();
        scan_prices(group, &prices, 0., |i, rc, _, _| {
            quotes.push((group.materialize(i), rc))
        });
        assert_eq!(quotes, [(row.clone(), 1. - 8. * ore)]);
    }
}
