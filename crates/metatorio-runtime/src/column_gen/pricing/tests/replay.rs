use super::*;

#[test]
fn no_cache_has_the_same_physical_columns_and_prices_in_both_phases() {
    let (store, game, mut options, access) = fixture_with(|data| {
        // A quality bonus adds a fourth physical slot on this machine.
        data["quality"]["rare"]["crafting_machine_module_slots_bonus"] = json!(1);
        data["assembling-machine"]["grid"]["quality_affects_module_slots"] = json!(true);
    });
    options
        .enumerate_modules
        .push(IdWithQuality::from("purity"));
    let ctx = Context::new(&store, &game);
    let full = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options);
    let mut set = enumerate_cached(
        &store,
        &ctx,
        &options,
        &access,
        Default::default(),
        &mut EffectCache(0),
        Site::default(),
    )
    .unwrap();
    let mut remaining = set.seeds.clone();
    let thermal_keys: HashSet<_> = expand(set.seeds.iter().enumerate(), &ctx)
        .variables
        .into_iter()
        .flat_map(|var| var.flow.into_keys())
        .collect();
    let costs = OrbitalTransportCosts {
        item_flow_penalty_per_sec: 0.57,
        ..Default::default()
    };
    let mut towers = false;
    let mut scalar = false;
    let mut expanded = false;
    for group in &mut set.groups {
        let (inputs, outputs) = pricing_group_io(group, &ctx, None);
        let mut physical = Vec::new();
        group.visit_choices(
            None,
            true,
            || false,
            |idx, added, _, load| {
                let mech = group.materialize_choice(idx, load);
                assert_eq!(mech, group.materialize(idx));
                if !added {
                    remaining.push(mech.clone());
                }
                physical.push((idx, mech));
            },
        );
        if group.machine().is_some_and(|m| m.id == "grid") {
            assert_eq!(group.loadouts().unwrap().slots.capacity, 4);
            assert_eq!(physical.len(), 70); // C(4+4,4)
        }
        towers |= !group
            .template
            .references()
            .modules
            .unwrap()
            .beacons
            .is_empty();
        scalar |= group.scalable_recipe().is_some();
        expanded |= group.scalable_recipe().is_none();
        let mut duals = AIndexMap::default();
        for var in expand(physical.iter().map(|(idx, m)| (*idx, m)), &ctx).variables {
            for (key, rate) in var.flow {
                let deps = if rate < 0. { &inputs } else { &outputs };
                assert!(
                    rate == 0. || deps.contains(&Resource::from(key.clone())),
                    "{key:?}"
                );
                if key.is::<port::Heat>() || key.is::<port::HeatAt>() || key.is::<port::Fluid>() {
                    assert!(thermal_keys.contains(&key), "{key:?}");
                }
                let shadow = if key.is::<port::Item>() {
                    3.1
                } else {
                    -0.00017
                };
                duals.insert(key, shadow);
            }
        }
        // Include the first column and all thermal witnesses in this audit.
        group.added.fill(false);
        if let Some(data) = group.loadouts_mut()
            && let Some(replay) = data.replay.as_mut()
        {
            replay.added.clear();
        }
        for phase in [false, true] {
            let bids = unmetered(&duals);
            let prices = Prices::new(
                &ctx,
                &costs,
                &bids,
                crate::column_gen::limits::Objective::uncapped(phase),
            );
            let mut actual = Vec::new();
            scan_prices(group, &prices, -1., |idx, price, _, _| {
                actual.push((idx, price))
            });
            let mut expected = Vec::new();
            scan_expanded_prices(group, &prices, -1., |idx, price, scale, _| {
                expected.push((idx, price, scale))
            });
            assert_eq!(actual.len(), physical.len());
            assert_eq!(expected.len(), physical.len());
            for ((i, rc), (j, exact, scale)) in actual.into_iter().zip(expected) {
                assert_eq!(i, j);
                assert!(
                    (rc - exact).abs() < 1e-11 * scale,
                    "column {i}: {rc} vs {exact}"
                );
            }
        }
    }
    assert!(scalar && expanded && towers);
    assert_eq!(set.raw_full_candidates, full.len());
    assert_eq!(remaining.len(), full.len());
    let signatures = |items: &[LocalActivity]| {
        items
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect::<HashSet<_>>()
    };
    assert_eq!(signatures(&remaining), signatures(&full));
}

#[test]
fn exclusions_and_sparse_winners_never_confuse_raw_and_cached_ordinals() {
    use metatorio_factorio_project::{FactoryFrame, MechanicEntry, id::MechanicId};
    let (store, game, mut options, access) = fixture_with(|data| {
        data["module"]["alt"] = data["module"]["efficiency"].clone();
        data["assembling-machine"]["grid"]["module_slots"] = json!(2);
    });
    let ctx = Context::new(&store, &game);
    options.enumerate_modules = vec!["efficiency".into(), "alt".into()];
    options.enumerate_beacons.clear();
    let mut f = FactoryFrame::default();
    let grid = |m: &LocalActivity| {
        m.components()
            .recipe
            .is_some_and(|r| r.id == "grid" && r.quality == "normal")
    };
    let all: Vec<_> = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options)
        .into_iter()
        .filter(grid)
        .collect();
    assert_eq!(all.len(), 6);
    // [] / alt / alt+alt / efficiency / efficiency+alt / efficiency+efficiency
    // Ban the empty seed and the first full machine, not their effect classes.
    for i in [0, 2] {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(i as u64 + 1),
            enabled: false,
            mechanic: all[i].clone().into(),
        });
    }
    for budget in [usize::MAX, 0] {
        let mut group = enumerate_cached(
            &store,
            &ctx,
            &options,
            &access,
            Source::standalone(LocalInputs::at(&store, &f, None, true)),
            &mut EffectCache(budget),
            Site::default(),
        )
        .unwrap()
        .groups
        .into_iter()
        .find(|g| grid(&g.materialize(0)))
        .unwrap();
        assert_eq!(group.materialize(0), all[1]);
        group.defer_seed();
        let mut found = Vec::new();
        group.visit_choices(
            None,
            false,
            || false,
            |i, _, _, _| found.push((i, group.materialize(i))),
        );
        assert!(found.iter().all(|(_, m)| m != &all[0] && m != &all[2]));
        assert_eq!(found.len(), if budget == 0 { 4 } else { 2 });
        let winner = found.iter().find(|(_, m)| m == &all[4]).unwrap().0;
        group.mark_added(winner);
        let mut rest = Vec::new();
        group.visit_choices(None, false, || false, |i, _, _, _| rest.push(i));
        assert!(!rest.contains(&winner));
        assert!(rest.contains(&0));
        assert_eq!(rest.len() + 1, found.len());
    }
}

#[test]
fn million_loadouts_price_the_last_mixed_fill_and_cancel_promptly() {
    let (store, mut game, mut options, access) = fixture_with(|data| {
        data["recipe"] = json!({"grid":{
            "category":"grid","enabled":true,"energy_required":1,
            "allow_productivity":true,"maximum_productivity":1,"allow_speed":true,
            "results":[{"type":"item","name":"plate","amount":1}]
        }});
        data["assembling-machine"]["grid"] = json!({
            "crafting_categories":["grid"],"crafting_speed":1,"module_slots":30,
            "allowed_effects":["productivity","speed"],"energy_source":{"type":"void"},
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        });
        for i in 0..6 {
            let effect = match i {
                0 => json!({"speed":1}),
                1 => json!({"productivity":1}),
                _ => json!({"speed":1./(i as f64)}),
            };
            data["module"][format!("m{i}")] = json!({"category":"boost","tier":1,"effect":effect});
        }
    });
    game.entities_require_heating = false;
    options.enumerate_modules = (0..6)
        .map(|i| IdWithQuality::from(format!("m{i}")))
        .collect();
    options.enumerate_beacons.clear();
    let ctx = Context::new(&store, &game);
    let mut group = enumerate_seed_and_groups(&store, &ctx, &options, &access, Default::default())
        .groups
        .into_iter()
        .find(|g| g.machine().is_some_and(|m| m.id == "grid"))
        .unwrap();
    assert_eq!(group.added.len(), 1);
    assert!(group.replays());
    assert_eq!(group.loadouts().unwrap().slots.count(), 1_947_792);
    let costs = OrbitalTransportCosts {
        item_flow_penalty_per_sec: 0.,
        ..Default::default()
    };
    let duals = [(item_var("plate"), 2.)].into_iter().collect();
    let start = std::time::Instant::now();
    let winners = price_all_groups(
        std::slice::from_ref(&group),
        &ctx,
        &costs,
        &duals,
        false,
        &[],
    )
    .unwrap();
    eprintln!(
        "1,947,792 physical loadouts, {} cached, pricing {:?}",
        group.added.len(),
        start.elapsed()
    );
    let [(0, winner, _)] = winners.as_slice() else {
        panic!("{winners:?}")
    };
    assert_eq!(*winner, group.loadouts().unwrap().slots.count() - 2);
    let winner_config = group.materialize(*winner);
    let fields = winner_config.components();
    assert!(fields.recipe.is_some());
    let modules = &fields.modules.unwrap().modules;
    assert_eq!(modules.len(), 30);
    assert_eq!(modules[..29], vec![IdWithQuality::from("m0"); 29]);
    assert_eq!(modules[29].id, "m1");
    group.mark_added(*winner);
    let token = control::CancellationToken::default();
    let bids = unmetered(&duals);
    let prices = token.scope(|| {
        Prices::new(
            &ctx,
            &costs,
            &bids,
            crate::column_gen::limits::Objective::uncapped(true),
        )
    });
    let mut visits = 0;
    scan_prices(&group, &prices, 0., |_, _, _, _| {
        visits += 1;
        token.cancel();
    });
    assert!(visits > 0 && visits <= 256);
    assert!(
        token
            .scope(|| price_all_groups(&[group], &ctx, &costs, &duals, true, &[]))
            .is_err()
    );
}

#[test]
fn rounded_prefix_aliases_cannot_erase_an_upgrade_after_cancellation() {
    let (store, mut game, mut options, access) = fixture_with(|data| {
        data["resource"] = json!({});
        data["recipe"] = json!({"grid":{
            "category":"grid","enabled":true,"energy_required":1,"allow_quality":true,
            "results":[{"type":"item","name":"plate","amount":1}]
        }});
        let m = &mut data["assembling-machine"]["grid"];
        m["module_slots"] = json!(6);
        m["crafting_speed"] = json!(1);
        m["effect_receiver"] = json!({"quality_limits":{"high":0.04}});
        // [tiny,q] and [zero,q] have identical rounded totals and the
        // same last kind. Appending s cancels q and exposes the difference.
        for (name, quality) in [
            ("tiny", 1e-18),
            ("zero", 0.),
            ("alias", -0.),
            ("q", 0.025),
            ("s", -0.025),
        ] {
            data["module"][name] = json!({
                "category":"boost","tier":1,"effect":{"quality":quality,"pollution":0.5}
            });
        }
        data["module"]["q"]["effect"]["consumption"] = json!(0.5);
    });
    game.entities_require_heating = false;
    game.max_quality = 1;
    options.major_quality = 0;
    options.quality_limit = 0;
    options.enumerate_modules = ["tiny", "zero", "alias", "q", "s"].map(Into::into).into();
    options.enumerate_beacons.clear();
    let ctx = Context::new(&store, &game);
    let rare = DualVar::item(IdWithQuality::new("plate", "rare"));
    let costs = OrbitalTransportCosts {
        item_flow_penalty_per_sec: 0.,
        ..Default::default()
    };
    let price = 1e19;
    let duals = [(rare.clone(), price)].into_iter().collect();
    let n = Slots::new(5, 6).count();
    // Include raw aliasing, prefix pruning and uncached replay. The tiny
    // term changes the sign of a genuine reduced cost in both phases.
    for cache in [usize::MAX, n - 1, 0] {
        let mut g = enumerate_cached(
            &store,
            &ctx,
            &options,
            &access,
            Default::default(),
            &mut EffectCache(cache),
            Site::default(),
        )
        .unwrap()
        .groups
        .into_iter()
        .find(|g| g.machine().is_some_and(|m| m.id == "grid"))
        .unwrap();
        assert!(g.scalable_recipe().is_some());
        assert_eq!(g.loadouts().unwrap().slots.count(), n);
        assert_eq!(g.replays(), cache == 0);
        g.defer_seed();
        for phase_one in [true, false] {
            let bids = unmetered(&duals);
            let prices = Prices::new(
                &ctx,
                &costs,
                &bids,
                crate::column_gen::limits::Objective::uncapped(phase_one),
            );
            let mut fast = vec![];
            let mut full = vec![];
            scan_prices(&g, &prices, 0., |i, rc, _, _| fast.push((i, rc)));
            scan_expanded_prices(&g, &prices, 0., |i, rc, _, _| full.push((i, rc)));
            assert_eq!(fast, full);
            // With three installed modules, the first representative for
            // quality 1e-18 must include q and s, even after sharing.
            let mut mixed = false;
            for (i, rc) in full {
                let row = g.materialize(i);
                let fields = row.components();
                assert!(fields.recipe.is_some());
                let modules = &fields.modules.unwrap().modules;
                if modules.len() == 3
                    && ["tiny", "q", "s"]
                        .iter()
                        .all(|id| modules.iter().any(|m| m.id == *id))
                {
                    // Area is 3 x 3, output before quality is one per second.
                    let cost = if phase_one { 0. } else { 9. };
                    assert_eq!(rc, cost - 1e-18 * price);
                    assert!(rc < 0.);
                    mixed = true;
                }
            }
            assert!(mixed);
        }
    }
}

#[test]
fn equivalent_prefixes_keep_the_first_allowed_physical_representative() {
    use metatorio_factorio_project::{FactoryFrame, MechanicEntry, id::MechanicId};
    let (store, mut game, mut options, access) = fixture_with(|data| {
        data["resource"] = json!({});
        data["recipe"] = json!({"grid":data["recipe"]["grid"].clone()});
        data["assembling-machine"]["grid"]["module_slots"] = json!(12);
        // Repeated pair effects, an identical module under another name
        // and decimals whose differently ordered sums need not be equal.
        for (i, speed) in [0.1, 0.2, 0.3, 0.4, 0.1].into_iter().enumerate() {
            data["module"][format!("m{i}")] = json!({
                "category":"boost","tier":1,"effect":{"speed":speed,"pollution":1.,"quality":0.05}
            });
        }
    });
    game.entities_require_heating = false;
    options.major_quality = 0;
    options.quality_limit = 0;
    options.enumerate_beacons.clear();
    options.enumerate_modules = (0..5)
        .map(|i| IdWithQuality::from(format!("m{i}")))
        .collect();
    let ctx = Context::new(&store, &game);
    let full: Vec<_> = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options)
        .into_iter()
        .filter(|m| m.components().recipe.is_some())
        .collect();
    assert_eq!(full.len(), 6188);
    for disabled in [vec![], vec![0usize, 1, 2, 12, 23, 79, 300, 892, 1349]] {
        let mut f = FactoryFrame::default();
        for &i in &disabled {
            f.mechanics.push(MechanicEntry {
                id: MechanicId(i as u64 + 1),
                enabled: false,
                mechanic: full[i].clone().into(),
            });
        }
        let get = |bound: usize| {
            enumerate_cached(
                &store,
                &ctx,
                &options,
                &access,
                Source::standalone(LocalInputs::at(&store, &f, None, true)),
                &mut EffectCache(bound),
                Site::default(),
            )
            .unwrap()
            .groups
            .into_iter()
            .find(|g| g.machine().is_some_and(|m| m.id == "grid"))
            .unwrap()
        };
        // A budget just under the physical count activates prefix sharing.
        let reference = get(usize::MAX);
        let reduced = get(full.len() - 1);
        assert!(!reduced.replays());
        assert!(reduced.added.len() < full.len());
        assert_eq!(reference.added.len(), reduced.added.len());
        for (i, (want, actual)) in reference
            .loadouts()
            .unwrap()
            .combos
            .iter()
            .zip(&reduced.loadouts().unwrap().combos[..])
            .enumerate()
        {
            assert_eq!(want.ordinal, actual.ordinal);
            assert_eq!(effect_key(&want.effective), effect_key(&actual.effective));
            assert_eq!(reduced.materialize(i), full[actual.ordinal]);
            assert!(!disabled.contains(&actual.ordinal));
        }
        // If the memo table fills, discard it and resume physical replay.
        let fallback = get(15);
        assert!(fallback.replays());
        let mut visited = 0;
        fallback.visit_choices(
            None,
            true,
            || false,
            |i, _, _, load| {
                while disabled.contains(&visited) {
                    visited += 1
                }
                assert_eq!(fallback.materialize_choice(i, load), full[visited]);
                visited += 1;
            },
        );
        assert_eq!(visited, full.len());
    }
}
