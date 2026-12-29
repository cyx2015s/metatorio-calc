//! Repository dump and the user-facing rule example. Check both material
//! and power rates, then compare the freshly built and reopened snapshots.
use metatorio_core::{Context, DualVar, GameState, IdWithQuality, LocalActivity, expand::expand};
use metatorio_data::{profile, store::PrototypeStore};
use serde_json::json;

fn refinery(recipe: &str) -> LocalActivity {
    serde_json::from_value(json!({
        "type":"recipe", "recipe":IdWithQuality::from(recipe),
        "machine":IdWithQuality::from("oil-refinery")
    }))
    .unwrap()
}

#[test]
fn oil_profile_uses_the_actual_refinery_and_exact_context() {
    let raw = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump.json"
    ))
    .unwrap();
    let rules = include_str!("../../../example/extensions/oil-profile.json");
    let prepared = profile::prepare(&raw, rules).unwrap();
    let game = GameState::default();
    let base = PrototypeStore::load(&serde_json::from_slice(&raw).unwrap()).unwrap();
    let old = refinery("basic-oil-processing");
    let advanced = refinery("advanced-oil-processing");
    let check = |store: &PrototypeStore, speed: f64, power: f64| {
        let ctx = Context::new(store, &game);
        let result = expand([((), &advanced)], &ctx);
        let flow = &result.variables[0].flow;
        let rate = |kind: &str| {
            flow.iter()
                .filter_map(|(resource, amount)| match resource {
                    DualVar::Fluid { name, .. } if name == kind => Some(*amount),
                    _ => None,
                })
                .sum::<f64>()
        };
        // A 5-second craft consumes 100 oil and 50 water.
        for (kind, units) in [
            ("crude-oil", -100.),
            ("water", -50.),
            ("heavy-oil", 25.),
            ("light-oil", 45.),
            ("petroleum-gas", 55.),
        ] {
            assert!(
                (rate(kind) - units * speed / 5.).abs() < 1e-9,
                "{kind} {flow:?}"
            );
        }
        assert!(
            (flow[&DualVar::Electricity] + power).abs() < 1e-7,
            "{flow:?}"
        );
    };
    assert!(base.profile_id().is_none());
    check(&base, 1., 434_000.);
    assert_eq!(
        expand([((), &old)], &Context::new(&base, &game))
            .variables
            .len(),
        1
    );
    drop(base);
    let reopened = PrototypeStore::load(&serde_json::from_slice(&prepared.raw).unwrap()).unwrap();
    assert!(prepared.store.profile_id().is_some());
    assert_eq!(prepared.store.profile_id(), reopened.profile_id());
    assert_ne!(
        profile::context_id(&raw),
        profile::context_id(&prepared.raw)
    );
    for store in [&prepared.store, &reopened] {
        assert_eq!(
            store.recipe_replacement("basic-oil-processing"),
            Some("advanced-oil-processing")
        );
        assert!(
            expand([((), &old)], &Context::new(store, &game))
                .variables
                .is_empty()
        );
        // The +30% applies to 420 kW of operation, with 14 kW fixed drain.
        check(store, 1.25, 560_000.);
    }
}
