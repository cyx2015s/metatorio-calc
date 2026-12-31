//! The same machine can produce several products and accept alternative first
//! charges. Only the startup rules may be shared between its operating points.
use metatorio_core::{
    AccessibilityOptions, Accessible, DualVar, Process, ProcessKey, Processes, build_graph,
    process::{Declaration, Family, WithTechnology},
};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn sorter(speeds: u32, extra_tools: usize) -> PrototypeStore {
    let mut data: Value =
        serde_json::from_str(include_str!("../../../example/extensions/sorter/dump.json")).unwrap();
    for name in ["scrap", "stencil", "washed", "polished", "soap"] {
        data["item"][name] = json!({"stack_size":20});
    }
    let tools: Vec<_> = (0..extra_tools).map(|i| format!("tool-{i}")).collect();
    for name in &tools {
        data["item"][name] = json!({"stack_size": 1});
    }
    data["technology"] = json!({
        "polishing":{},
        "rinsing":{"research_trigger":{"type":"craft-item","item":{"name":"washed","quality":"normal"}}}
    });
    data["recipe"]["wash"] = json!({"enabled":true,
        "ingredients":[{"type":"item","name":"soap","amount":1}],
        "results":[{"type":"item","name":"washed","amount":1}]
    });
    data["tile"] = json!({"lake":{}});
    data["planet"]["remote"] = json!({
        "surface_properties":{"pressure":1},
        "map_gen_settings":{"autoplace_settings":{"tile":{"settings":{"lake":{}}}}}
    });
    let family = Family::compiled("sorter", 1, "Sorter", "Die and screen", move |_| {
        let item = |name: &str, rate| (DualVar::item(name.into()), rate);
        let cycle = |id: &str, speed: u32, tool: &str, returned: f64| {
            let rate = f64::from(speed);
            Declaration {
                id: id.into(),
                title: "Sorting".into(),
                facets: vec![],
                process: WithTechnology {
                    required_technology: None,
                    physical: Process {
                        machine: Some("sorter".into()),
                        required_tile: None,
                        watts: rate * 500_000.,
                        ports: vec![
                            item("ore", -rate),
                            item("plate", rate),
                            item(tool, -2. * rate),
                            item(tool, returned * rate),
                        ],
                        ..Default::default()
                    },
                },
            }
        };
        let mut modes = Vec::new();
        for speed in 1..=speeds {
            let mut mode = cycle(&format!("drive-{speed}"), speed, "die", 2.);
            let ports = &mut mode.process.physical.ports;
            if speed == speeds {
                ports.push(item("scrap", 1.));
            }
            // Twelve independent tools yield 4096 distinct startup sets
            // while leaving the net production of each mode unchanged.
            for (bit, name) in tools.iter().enumerate() {
                if speed & (1 << bit) != 0 {
                    ports.extend([item(name, -1.), item(name, 1.)]);
                }
            }
            if speed % 2 == 0 {
                ports.reverse();
            }
            modes.push(mode);
        }
        let mut fine = cycle("fine", 1, "stencil", 3.);
        fine.process.physical.ports.push(item("fine-plate", 1.));
        let mut wet = cycle("wet", 1, "die", 2.);
        wet.process.physical.required_tile = Some("lake".into());
        wet.process.physical.ports.push(item("washed", 1.));
        let mut polish = cycle("polish", 1, "die", 2.);
        polish.process.required_technology = Some("polishing".into());
        polish.process.physical.ports.push(item("polished", 1.));
        modes.extend([fine, wet, polish]);
        Ok(modes)
    });
    PrototypeStore::load_with(&data, |builder| {
        family
            .bind(builder.catalog(), Processes::default(), || Ok(()))?
            .publish(builder)
    })
    .unwrap()
}

#[test]
fn a_recipe_or_a_declared_device_can_start_research_with_its_own_inputs() {
    let store = sorter(1, 0);
    let graph = build_graph(&store);
    let mut options = AccessibilityOptions::default();
    options.forced_accessible.extend([
        Accessible::entity("sorter".into()),
        Accessible::planet("remote".into()),
        Accessible::item("ore".into()),
        Accessible::item("washed".into()),
    ]);
    let rinse = Accessible::technology("rinsing".into());
    assert!(!graph.compute(&options).is_accessible(&rinse));
    for input in ["soap", "die"] {
        let mut supplied = options.clone();
        supplied
            .forced_accessible
            .insert(Accessible::item(input.into()));
        assert!(graph.compute(&supplied).is_accessible(&rinse), "{input}");
    }
}

#[test]
fn shared_startup_preserves_alternative_tools_coproducts_and_independent_gates() {
    const SPEEDS: u32 = 64;
    let store = sorter(SPEEDS, 0);
    let graph = build_graph(&store);
    for mask in 0..64 {
        let die = mask & 1 != 0;
        let stencil = mask & 2 != 0;
        let remote = mask & 4 != 0;
        let technology = mask & 8 != 0;
        let power = mask & 16 != 0;
        let mut options = AccessibilityOptions {
            ignore_surface_conditions: mask & 32 != 0,
            ..Default::default()
        };
        for (available, node) in [
            (true, Accessible::entity("sorter".into())),
            (true, Accessible::item("ore".into())),
            (die, Accessible::item("die".into())),
            (stencil, Accessible::item("stencil".into())),
            (remote, Accessible::planet("remote".into())),
        ] {
            if available {
                options.forced_accessible.insert(node);
            }
        }
        if !technology {
            options
                .forced_inaccessible
                .insert(Accessible::technology("polishing".into()));
        }
        if !power {
            options
                .forced_inaccessible
                .insert(Accessible::electricity());
        }
        let facts = graph.compute(&options);
        for (item, expected) in [
            ("die", die),
            ("stencil", stencil),
            ("plate", power && (die || stencil)),
            ("gear", power && (die || stencil)),
            ("scrap", power && die),
            ("fine-plate", power && stencil),
            (
                "washed",
                power && die && (remote || options.ignore_surface_conditions),
            ),
            ("polished", power && die && technology),
        ] {
            assert_eq!(
                facts.is_item_accessible(item),
                expected,
                "{item}, {options:?}"
            );
        }
    }

    let plate = DualVar::item("plate".into());
    assert_eq!(Processes::modes(&store).len(), SPEEDS as usize + 3);
    for speed in 1..=SPEEDS {
        let key = ProcessKey::new("sorter", 1, &format!("drive-{speed}")).unwrap();
        assert_eq!(key.get(&store).unwrap().net()[&plate], f64::from(speed));
    }
}

#[path = "../../../tests/support/heap.rs"]
mod heap;

#[test]
#[ignore = "isolated startup graph measurement: run with --ignored --nocapture --test-threads=1"]
fn repeated_startup_routes() {
    for (count, extra_tools) in [(64, 0), (4096, 0), (4096, 12), (65_536, 0)] {
        let store = sorter(count, extra_tools);
        let graph = build_graph(&store);
        let mut inputs = AccessibilityOptions::default();
        inputs.forced_accessible.extend([
            Accessible::entity("sorter".into()),
            Accessible::item("ore".into()),
            Accessible::item("die".into()),
        ]);
        // Compiler installation and physical columns are outside this window.
        heap::enable(true);
        let (first, elapsed, heap) = heap::measure(|| graph.compute(&inputs));
        heap::enable(false);
        assert!(first.is_item_accessible("gear") && first.is_item_accessible("scrap"));
        let start = std::time::Instant::now();
        let power = Accessible::electricity();
        for i in 0..64 {
            if i % 2 == 0 {
                inputs.forced_inaccessible.insert(power.clone());
            } else {
                inputs.forced_inaccessible.shift_remove(&power);
            }
            assert_eq!(
                graph.compute(&inputs).is_item_accessible("gear"),
                i % 2 == 1
            );
        }
        let replay = start.elapsed();
        println!(
            "{count} modes, {extra_tools} extra tools: initial {elapsed:?}, {:?}, 64 changes {replay:?}",
            heap.unwrap()
        );
    }
}
