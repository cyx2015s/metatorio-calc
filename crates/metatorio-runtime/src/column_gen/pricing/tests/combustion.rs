use super::*;
use metatorio_core::mechanic::MechanicKind;
use metatorio_factorio_model::{FactoryFrame, MechanicId, ProductionEntry};

#[test]
fn metered_seed_covers_burner_loadouts_without_deferring_the_empty_recipe() {
    let (store, game, mut options) = fixture_with(|data| {
        data["item"]["dirty"] = json!({
            "fuel_categories":["chemical"], "fuel_value":"1MJ", "fuel_emissions_multiplier":2.
        });
        // This drill competes for the same fuel despite emitting nothing.
        data["mining-drill"]["drill"]["energy_source"] =
            json!({"type":"burner","fuel_categories":["chemical"],"effectivity":1.});
    });
    options.enumerate_modules = vec!["efficiency".into()];
    let ctx = Context::new(&store, &game);
    let relevant = |m: &LocalActivity| {
        let row = m.components();
        row.machine.is_some_and(|machine| {
            matches!(
                (row.kind, machine.id.as_str()),
                (MechanicKind::Recipe, "burner") | (MechanicKind::Mining, "drill")
            )
        })
    };
    let full = metatorio_factorio_candidates::enumerate_all(&store, &ctx, &options);
    let mut doc = FactoryFrame::default();
    let make = |doc: &FactoryFrame, priced| {
        enumerate_cached(
            &store,
            &ctx,
            &options,
            Source::standalone(LocalInputs::at(&store, doc, None, true)),
            &mut EffectCache(0),
            Site {
                price_emissions: priced,
                ..Site::default()
            },
        )
        .unwrap()
    };
    let priced = make(&doc, true);
    assert!(priced.unavailable.is_none());
    assert!(
        priced
            .groups
            .iter()
            .any(|g| g.machine().is_some_and(|m| m.id == "grid"))
    );
    assert!(!priced.groups.iter().any(|g| relevant(&g.materialize(0))));
    assert!(
        priced
            .recipe_seed_links
            .iter()
            .all(|&(i, _)| !relevant(&priced.seeds[i]))
    );
    for row in full.iter().filter(|m| relevant(m)) {
        assert!(priced.seeds.contains(row), "missing {row:?}");
    }
    for quality in ["normal", "rare", "epic"] {
        let plans: Vec<_> = priced
            .seeds
            .iter()
            .filter(|m| relevant(m))
            .map(LocalActivity::components)
            .filter(|row| row.recipe.is_some_and(|r| r.quality == quality))
            .map(|row| row.modules.unwrap())
            .collect();
        assert!(
            plans
                .iter()
                .any(|p| p.modules.is_empty() && p.beacons.is_empty())
        );
        assert!(
            plans
                .iter()
                .any(|p| !p.modules.is_empty() && !p.beacons.is_empty())
        );
    }
    assert!(priced.seeds.iter().any(|m| relevant(m)
        && m.kind() == MechanicKind::Mining
        && !m.components().modules.unwrap().modules.is_empty()));

    // No pollution target, or no admissible converter: ordinary delayed pricing.
    let delayed = |set: SeedSet| {
        set.groups
            .iter()
            .any(|g| g.machine().is_some_and(|m| m.id == "burner"))
    };
    assert!(delayed(make(&doc, false)));
    for (i, m) in full
        .iter()
        .filter(|m| m.kind() == MechanicKind::ItemFuel)
        .enumerate()
    {
        doc.mechanics.push(ProductionEntry {
            id: MechanicId(i as u64 + 1),
            enabled: false,
            mechanic: m.clone().into(),
        });
    }
    assert!(delayed(make(&doc, true)));
    // A retained physical row can be the only remaining converter.
    let retained = doc.mechanics[0].mechanic.clone();
    doc.mechanics.push(ProductionEntry {
        id: MechanicId(100),
        enabled: true,
        mechanic: retained,
    });
    assert!(!delayed(make(&doc, true)));
}
