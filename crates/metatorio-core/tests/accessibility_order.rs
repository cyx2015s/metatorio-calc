//! Golden observable order and an independent small-graph differential test.
//! IndexSet equality alone cannot distinguish two different propagation orders.
use metatorio_core::{
    Accessibility, AccessibilityOptions, Accessible, build_graph, compute_accessibility,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use serde_json::json;

fn tech(name: &str) -> Accessible {
    Accessible::technology(name.into())
}

fn trace(result: &Accessibility) -> Vec<Accessible> {
    result.addresses().collect()
}

#[test]
fn cached_graph_matches_a_declarative_scan_including_enqueue_order() {
    // a and b are roots. c must not wait for b to *leave* the queue, and
    // e must see c even within the event for a. Repeated leaves are legal.
    let rules: &[(&str, &[&str])] = &[
        ("a", &[]),
        ("b", &[]),
        ("c", &["a", "a", "b"]),
        ("d", &["a"]),
        ("e", &["a", "c"]),
        ("f", &["missing"]),
        ("g", &["h"]),
        ("h", &["g"]),
        ("i", &["i"]),
    ];
    let mut dump = json!({"technology":{}});
    for &(name, deps) in rules {
        dump["technology"][name] = json!({"prerequisites":deps});
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let graph = build_graph(&store);
    let force = [tech("h"), tech("missing"), tech("a"), tech("i")];
    let lock = [tech("h"), tech("missing"), tech("b"), Accessible::heat()];
    for mask in 0..256 {
        let mut options = AccessibilityOptions::default();
        for bit in 0..4 {
            if mask & (1 << bit) != 0 {
                options.forced_accessible.insert(force[bit].clone());
            }
            if mask & (16 << bit) != 0 {
                options.forced_inaccessible.insert(lock[bit].clone());
            }
        }
        // Use the authored declarations directly. No compiled requirements,
        // graph identifiers, inverted index, indegrees or hash-based ordering.
        let mut expected = Vec::new();
        let allowed = |n: &Accessible| !options.forced_inaccessible.contains(n);
        for n in options.forced_accessible.iter().cloned().chain([
            Accessible::electricity(),
            Accessible::heat(),
            tech("a"),
            tech("b"),
        ]) {
            if allowed(&n) && !expected.contains(&n) {
                expected.push(n);
            }
        }
        let mut cursor = 0;
        while cursor < expected.len() {
            for &(name, deps) in rules {
                let n = tech(name);
                if allowed(&n)
                    && !expected.contains(&n)
                    && deps.iter().any(|d| tech(d) == expected[cursor])
                    && deps.iter().all(|d| expected.contains(&tech(d)))
                {
                    expected.push(n);
                }
            }
            cursor += 1;
        }
        let actual = graph.compute(&options);
        assert_eq!(trace(&actual), expected, "mask={mask}");
    }
    let all = AccessibilityOptions {
        forced_accessible: force.into_iter().collect(),
        forced_inaccessible: lock.into_iter().collect(),
        all_accessible: true,
        ..Default::default()
    };
    // In all mode only catalog nodes are listed, even with forced overrides.
    let actual = graph.compute(&all);
    assert_eq!(
        trace(&actual),
        rules
            .iter()
            .map(|(name, _)| tech(name))
            .chain([Accessible::electricity(), Accessible::heat()])
            .collect::<Vec<_>>()
    );
}

#[test]
fn milestone_distance_can_cross_the_catalog_boundary() {
    let store = PrototypeStore::load(&json!({
        "item": {"fresh":{"spoil_ticks":60,"spoil_result":"waste"}},
        "technology": {
            "x":{"prerequisites":["y"]},
            "y":{"prerequisites":["z"]},
            "z":{"prerequisites":["x"]},
            "left":{"prerequisites":["right"]},
            "right":{"prerequisites":["left"]}
        }
    }))
    .unwrap();
    let graph = build_graph(&store);
    let fresh = Accessible::item("fresh".into());
    let waste = Accessible::item("waste".into());
    let imported = Accessible::item("imported".into());
    let mut options = AccessibilityOptions::default();
    options
        .forced_accessible
        .extend([fresh.clone(), imported.clone()]);
    for all in [false, true] {
        options.all_accessible = all;
        let actual = graph.compute(&options);
        assert!(actual.is_accessible(&fresh));
        assert!(!actual.is_accessible(&waste));
        assert_eq!(actual.is_accessible(&imported), !all);
        // Neither the forced input nor the dangling spoilage edge adds a catalog row.
        assert_eq!(
            actual
                .declared_prototypes()
                .filter(|(_, group, _)| *group == PrototypeGroup::Item)
                .collect::<Vec<_>>(),
            [(
                store.item("fresh").unwrap().id(),
                PrototypeGroup::Item,
                "fresh"
            )]
        );
    }
    // Spoilage without a corresponding prototype contributes an edge to
    // milestone ordering, but does not create a propagating catalog node.
    let sort = |items: &[Accessible]| graph.milestone_order(items);
    assert_eq!(sort(&[waste.clone(), fresh.clone()]), [fresh, waste]);
    // One hop beats two, equal distance preserves input, cycles come last.
    assert_eq!(sort(&[tech("x"), tech("y")]), [tech("y"), tech("x")]);
    for names in [["right", "left"], ["left", "right"], ["unknown", "unknown"]] {
        let input = names.map(tech);
        assert_eq!(sort(&input), input);
    }
    assert_eq!(
        sort(&["z", "y", "x", "other"].map(tech)),
        ["other", "z", "y", "x"].map(tech)
    );
}

#[test]
fn surface_seeds_propagate_only_for_this_query_and_respect_locks() {
    let store = PrototypeStore::load(&json!({
        "tile":{"lake":{"fluid":"water"},"ocean":{"fluid":"water"}},
        "fluid":{"water":{}},
        "offshore-pump":{"pump":{"pumping_speed":1,"energy_source":{"type":"void"}}},
        "plant":{"tree":{}},
        "item":{"pack":{}, "seed":{"plant_result":"tree"},"bad-seed":{"plant_result":"missing"}},
        "module":{"speed":{}},
        "recipe":{"wet":{"enabled":true,
            "ingredients":[{"type":"fluid","name":"water","amount":1}],
            "results":[{"type":"item","name":"pack","amount":1},{"type":"fluid","name":"steam","amount":1}]
        }},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1,"next":"wild"},"wild":{"level":2}},
        "technology":{"field":{"unit":{"count":1,"time":1,"ingredients":[["pack",1]]},
            "effects":[{"type":"unlock-quality","quality":"rare"}]}}
    })).unwrap();
    let graph = build_graph(&store);
    let water = Accessible::fluid("water".into());
    let tree = Accessible::entity("tree".into());
    for (ignore, lock) in [
        (false, false),
        (true, false),
        (true, true),
        (false, true),
        (false, false),
    ] {
        let mut options = AccessibilityOptions {
            ignore_surface_conditions: ignore,
            ..Default::default()
        };
        let pump = Accessible::entity("pump".into());
        options.forced_accessible.insert(pump.clone());
        if lock {
            options.forced_inaccessible.extend([
                water.clone(),
                tree.clone(),
                Accessible::item("speed".into()),
                Accessible::quality("wild".into()),
            ]);
        }
        let mut expected = vec![pump, Accessible::electricity(), Accessible::heat()];
        if ignore && !lock {
            expected.push(tree.clone());
        }
        expected.extend([
            Accessible::recipe("wet".into()),
            Accessible::quality("normal".into()),
        ]);
        // The device and its grade precede water. Both products require
        // their common reagent, whatever the output namespace.
        if ignore && !lock {
            expected.extend([
                water.clone(),
                Accessible::item("pack".into()),
                Accessible::fluid("steam".into()),
                tech("field"),
                Accessible::quality("rare".into()),
            ]);
        }
        for result in [
            graph.compute(&options),
            compute_accessibility(&store, &options),
        ] {
            assert_eq!(trace(&result), expected);
            assert_eq!(result.module_locked("speed"), lock);
            assert_eq!(result.allows_preferred_quality("rare"), ignore && !lock);
            assert_eq!(result.allows_preferred_quality("wild"), !lock);
        }
    }
}

#[test]
fn even_a_blocked_branch_can_trigger_a_satisfied_alternative() {
    let store = PrototypeStore::load(&json!({
        "recipe":{
            "a":{"enabled":true,"ingredients":[{"type":"item","name":"missing","amount":1}],
                "results":[{"type":"item","name":"shared","amount":1}]},
            "b":{"enabled":true,"results":[{"type":"item","name":"b","amount":1}]},
            "c":{"enabled":true,"results":[{"type":"item","name":"shared","amount":1}]}
        }
    }))
    .unwrap();
    let graph = build_graph(&store);
    let a = Accessible::recipe("a".into());
    let b = Accessible::recipe("b".into());
    let c = Accessible::recipe("c".into());
    let product = Accessible::item("b".into());
    let shared = Accessible::item("shared".into());
    // The event for a sees c already unlocked. Its own missing input does
    // not block the alternative route, and shared comes before b's product.
    for (blocked, expected) in [
        (
            None,
            vec![
                a.clone(),
                b.clone(),
                c.clone(),
                shared.clone(),
                product.clone(),
            ],
        ),
        (
            Some(a.clone()),
            vec![b.clone(), c.clone(), product.clone(), shared.clone()],
        ),
        (Some(c), vec![a, b, product]),
    ] {
        let options = AccessibilityOptions {
            forced_inaccessible: blocked.into_iter().collect(),
            ..Default::default()
        };
        let result = graph.compute(&options);
        assert_eq!(
            trace(&result),
            [Accessible::electricity(), Accessible::heat()]
                .into_iter()
                .chain(expected)
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(
        graph.milestone_order(&[shared.clone(), Accessible::item("missing".into())]),
        [Accessible::item("missing".into()), shared]
    );
}

#[test]
fn concurrent_scope_queries_only_share_the_definition() {
    let store = PrototypeStore::load(&json!({
        "technology":{
            "start":{},
            "finish":{"prerequisites":["start"]}
        }
    }))
    .unwrap();
    let graph = build_graph(&store);
    let start = tech("start");
    let finish = tech("finish");
    let barrier = std::sync::Barrier::new(8);
    assert!(!graph.is_initialized());
    std::thread::scope(|s| {
        for i in 0..8 {
            let run = |i: usize| {
                let mut options = AccessibilityOptions {
                    all_accessible: i & 1 != 0,
                    ..Default::default()
                };
                if i & 2 != 0 {
                    options.forced_inaccessible.insert(start.clone());
                }
                if i & 4 != 0 {
                    options.forced_accessible.insert(finish.clone());
                }
                barrier.wait();
                for _ in 0..16 {
                    let result = graph.compute(&options);
                    assert_eq!(
                        result.is_accessible(&start),
                        options.all_accessible || i & 2 == 0
                    );
                    assert_eq!(
                        result.is_accessible(&finish),
                        options.all_accessible || i & 2 == 0 || i & 4 != 0
                    );
                    assert_eq!(
                        graph.milestone_order(&[finish.clone(), start.clone()]),
                        [start.clone(), finish.clone()]
                    );
                }
            };
            s.spawn(move || run(i));
        }
    });
    assert!(graph.is_initialized());
}
