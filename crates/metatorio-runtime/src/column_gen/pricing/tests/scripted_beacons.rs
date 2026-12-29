use super::*;
use metatorio_data::profile;

#[test]
fn scripted_beacon_precedes_deduplication_and_prices_both_phases() {
    let (store, mut game, mut options, access) = fixture_with(|data| {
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
        let raw = serde_json::to_vec(data).unwrap();
        let rules = json!({
            "version":2,"base_context":profile::context_id(&raw),
            "save":"fixture","force":"one","revision":"1",
            "selections":[{"source":"test","choice":"upgrade",
                "reserved_modules":["bonus"],"reserved_beacons":["hidden"],
                "scripted_beacons":[{"machine":"grid","beacon":"hidden","module":"bonus"}]
            }]
        });
        let effective = profile::materialize(&raw, &rules.to_string()).unwrap();
        *data = serde_json::from_slice(&effective).unwrap();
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
    let rare = DualVar::Item(IdWithQuality::new("plate", "rare"));
    let duals = [(rare.clone(), 8.), (DualVar::Electricity, 1. / 32768.)]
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
        assert!(pricing_group_io(&group, &ctx).1.contains(&rare));
        let towers = group.template.references().modules.unwrap().beacons.len();
        visited[towers] = true;
        // +0.5 from the force and a cap of +0.75. The second physical
        // module has no effect even with an extra explicit tower.
        assert_eq!(group.combos.len(), 2);
        group.added.fill(false);
        for phase_one in [true, false] {
            let prices = Prices::new(
                &ctx,
                &costs,
                &duals,
                crate::column_gen::limits::Objective::uncapped(phase_one),
            );
            let mut fast = Vec::new();
            let mut expanded = Vec::new();
            scan_prices(&group, &prices, 0., |i, rc, _, _| fast.push((i, rc)));
            scan_expanded_prices(&group, &prices, 0., |i, rc, _, _| expanded.push((i, rc)));
            let physical_cost = if phase_one { 0. } else { 1. + towers as f64 };
            let watts = 154000. + 10000. * towers as f64;
            // Half the 1.25 output per craft is rare. The player tower
            // contributes 0.25 * 0.5 thanks to the scripted second hit.
            let quote = |speed: f64| physical_cost + watts / 32768. - speed * 5.;
            let expected = [(0, quote(1.5 + 0.125 * towers as f64)), (1, quote(1.75))];
            for quotes in [&expanded, &fast] {
                assert_eq!(quotes.len(), expected.len());
                for (&(i, price), (j, reference)) in quotes.iter().zip(expected) {
                    assert_eq!(i, j);
                    // Account for the default drain's 1/30 fraction before
                    // subtracting the product credit from the electricity cost.
                    let scale = physical_cost + watts / 32768. + 1.75 * 5.;
                    assert!(
                        (price - reference).abs() <= 4. * f64::EPSILON * scale,
                        "combo {i}: {price} vs {reference}"
                    );
                }
            }
        }
    }
    assert_eq!(visited, [true, true]);
}
