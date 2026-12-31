//! The sign of a quality bonus changes the set of physical products. In
//! particular, testing for an epsilon here would silently delete real outputs.
use metatorio_core::{
    BeaconConfig, Context, DualVar, GameState, IdWithQuality, LocalActivity, ModuleConfig,
    expand::expand, mechanic::RecipeMechanic,
};
use metatorio_data::{profile, store::PrototypeStore};
use serde_json::json;

const TINY: f64 = 1e-18;

fn dump() -> serde_json::Value {
    let mut dump = json!({
        "quality":{
            "normal":{"level":0,"order":"a","next":"rare","next_probability":1.},
            "rare":{"level":2,"order":"b"}
        },
        "item":{"plate":{}},
        "beacon":{
            "direct":{"module_slots":4,"allowed_effects":["quality"],"distribution_effectivity":1.,"energy_source":{"type":"void"}},
            "partial":{"module_slots":1,"allowed_effects":["quality"],"distribution_effectivity":0.1234567,"energy_source":{"type":"void"}}
        },
        "assembling-machine":{
            "plant":{"crafting_speed":1.,"crafting_categories":["a"],"module_slots":12,
                "energy_source":{"type":"void"},"allowed_effects":["quality"],
                "effect_receiver":{"quality_limits":{"high":0.04}}},
            "base":{"crafting_speed":1.,"crafting_categories":["a"],"module_slots":12,
                "energy_source":{"type":"void"},"allowed_effects":["quality"],
                "effect_receiver":{"base_effect":{"quality":-0.025}}}
        },
        "recipe":{"plate":{"category":"a","energy_required":1.,"allow_quality":true,
            "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    for (id, q) in [
        ("q", 0.025),
        ("q5", 0.0625),
        ("s", -0.025),
        ("tiny", TINY),
        ("other", 0.025f64.next_up()),
        ("zero", -0.),
    ] {
        dump["module"][id] = json!({"category":"q","tier":1,"effect":{"quality":q}});
    }
    dump
}

fn game() -> GameState {
    GameState {
        qualities: vec!["normal".into(), "rare".into()],
        max_quality: 1,
        ..Default::default()
    }
}

fn output(ctx: &Context, machine: &str, modules: &[&str], towers: &[(&str, &str, usize)]) -> f64 {
    let mechanic = LocalActivity::recipe(RecipeMechanic {
        recipe: "plate".into(),
        machine: machine.into(),
        module_config: ModuleConfig {
            modules: modules.iter().map(|&m| m.into()).collect(),
            beacons: towers
                .iter()
                .map(|&(b, m, n)| BeaconConfig {
                    beacon: b.into(),
                    count: 1,
                    share: 1.,
                    modules: vec![(m.into(), n)],
                })
                .collect(),
        },
        ..Default::default()
    });
    let flow = expand([((), &mechanic)], ctx).variables.pop().unwrap().flow;
    flow.get(&DualVar::item(IdWithQuality::new("plate", "rare")))
        .copied()
        .unwrap_or(0.)
}

#[test]
fn space_age_module_cancellation_creates_no_extra_grade() {
    let (store, game) = (PrototypeStore::load(&dump()).unwrap(), game());
    let ctx = Context::new(&store, &game);
    for modules in [
        &["q", "q", "q", "s", "s", "s"][..],
        &["s", "q", "s", "q", "s", "q"],
        &["q5", "q5", "s", "s", "s", "s", "s"],
        &["s", "s", "s", "s", "s", "q5", "q5"],
    ] {
        // Check before the default zero floor as well. A receiver allowed
        // to downgrade should see neither a positive nor a negative tail.
        let raw = ModuleConfig {
            modules: modules.iter().map(|&m| m.into()).collect(),
            ..Default::default()
        };
        let host = metatorio_core::modules::machine_host(&store, "plant").unwrap();
        assert_eq!(
            raw.combined_effect(&ctx, "plant", host).total().quality,
            0.,
            "{modules:?}"
        );
        assert_eq!(output(&ctx, "plant", modules, &[]), 0., "{modules:?}");
    }
    assert_eq!(
        output(&ctx, "plant", &["q", "q", "q"], &[("direct", "s", 3)]),
        0.
    );
    assert_eq!(
        output(&ctx, "plant", &["s", "s", "s"], &[("direct", "q", 3)]),
        0.
    );
}

#[test]
fn no_threshold_on_real_small_inputs_towers_or_receiver() {
    let (store, game) = (PrototypeStore::load(&dump()).unwrap(), game());
    let ctx = Context::new(&store, &game);
    for modules in [
        ["q", "tiny", "s"],
        ["tiny", "q", "s"],
        ["s", "q", "tiny"],
        ["zero", "tiny", "zero"],
    ] {
        assert_eq!(output(&ctx, "plant", &modules, &[]), TINY, "{modules:?}");
    }
    assert_eq!(
        output(&ctx, "plant", &["other", "s"], &[]),
        0.025f64.next_up() - 0.025
    );
    assert_eq!(output(&ctx, "base", &["q", "tiny"], &[]), TINY);
    assert_eq!(
        output(&ctx, "plant", &["q", "tiny"], &[("direct", "s", 1)]),
        TINY
    );
    assert_eq!(
        output(
            &ctx,
            "plant",
            &["tiny"],
            &[("direct", "q", 3), ("direct", "s", 3)]
        ),
        TINY
    );
    assert_eq!(
        output(&ctx, "plant", &[], &[("partial", "q", 1)]),
        0.025 * 0.1234567
    );
    assert_eq!(output(&ctx, "plant", &["q", "q"], &[]), 0.04);
}

#[test]
fn scripted_tower_survives_cancellation_between_machine_and_player_tower() {
    let mut data = dump();
    data["module"]["tiny"]["hidden"] = json!(true);
    data["beacon"]["hidden"] = json!({
        "hidden":true,"module_slots":1,"distribution_effectivity":1.,
        "allowed_effects":["quality"],"energy_source":{"type":"void"}
    });
    let raw = serde_json::to_vec(&data).unwrap();
    let rules = json!({
        "version":2,"base_context":profile::context_id(&raw),
        "save":"tiny","force":"test","revision":"1",
        "selections":[{"source":"example","choice":"tiny",
            "reserved_modules":["tiny"],"reserved_beacons":["hidden"],
            "scripted_beacons":[{"machine":"plant","beacon":"hidden","module":"tiny"}]
        }]
    });
    let effective = profile::materialize(&raw, &rules.to_string()).unwrap();
    let store = PrototypeStore::load(&serde_json::from_slice(&effective).unwrap()).unwrap();
    let game = game();
    let ctx = Context::new(&store, &game);
    assert_eq!(output(&ctx, "plant", &["q"], &[("direct", "s", 1)]), TINY);
}
