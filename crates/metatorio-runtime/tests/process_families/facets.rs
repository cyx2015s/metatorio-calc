//! Prove typed and batch compilers bind the same real operating points.
//! Presentation changes must not alter saved identities or solver inputs.
use super::*;
use processes::{Declaration, Facet};

#[path = "filters.rs"]
mod filters;

fn attr(key: &str, label: &str, value: &str, text: &str) -> Facet {
    Facet {
        key: key.into(),
        label: label.into(),
        value: value.into(),
        text: text.into(),
    }
}

fn batch(calls: Arc<AtomicUsize>, fault: &'static str) -> Games {
    let mut app = App::new().add(factorio::install);
    if fault == "peer" {
        app.provide::<Provider>(processes::provider(
            "peer",
            3,
            "Sorting",
            "Batch",
            Sorter::default(),
        ));
    }
    app.provide::<Provider>(processes::compiled_provider(
        "sorter",
        3,
        "Sorting",
        "Batch",
        move |catalog| {
            calls.fetch_add(1, Ordering::Relaxed);
            assert!(catalog.entity("sorter").is_some());
            let mut rows = Vec::new();
            for (id, text, rate, watts) in [("fast", "高速", 3., 3e6), ("quiet", "静音", 1., 0.5e6)]
            {
                rows.push(Declaration {
                    id: id.into(),
                    title: "分拣".into(),
                    facets: vec![
                        attr("drive", "驱动", id, text),
                        attr("screen", "筛网", "coarse", "粗筛"),
                    ],
                    process: Process {
                        required_tile: None,
                        machine: "sorter".into(),
                        watts,
                        ports: vec![
                            (item("ore"), -rate),
                            (item("plate"), rate),
                            (item("die"), -2. * rate),
                            (item("die"), 2. * rate),
                        ],
                    },
                });
            }
            let second = &mut rows[1];
            match fault {
                "power" => second.process.watts = f64::NAN,
                "duplicate" => second.id = "fast".into(),
                "empty" => second.facets[1].key.clear(),
                "alias" => second.facets[1].text = "细筛".into(),
                "label" => second.facets[0].label = "供能".into(),
                "repeat" => second.facets.push(attr("screen", "筛网", "fine", "细筛")),
                "whitespace" => second.facets[0].value = " quiet".into(),
                "title" => second.title = " ".into(),
                "sparse" => second.facets[1] = attr("screen", "筛网", "fine", "细筛"),
                "steam" => second.process = Heater.expand(catalog, &"vapor".into())?,
                "" | "peer" => (),
                _ => unreachable!(),
            }
            Ok(rows)
        },
    ));
    app.try_finish(Games::assemble).unwrap()
}

#[test]
fn compiled_modes_and_typed_choices_share_identity_physics_and_effective_plans() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut rt = setup(document(), batch(calls.clone(), ""), raw());
    let other = setup(document(), installed(Default::default(), 3), raw());
    let source = other.context_store_by_id("book").unwrap();
    let store = rt.context_store_by_id("book").unwrap();
    let mut captions = Vec::new();
    for option in Processes::options(store) {
        let key = &option.process;
        let mode = key.get(store).unwrap();
        let typed = key.get(source).unwrap();
        assert_eq!(mode.net(), typed.net());
        assert_eq!(mode.returns(), typed.returns());
        assert_eq!(option.facets, mode.facets());
        assert_eq!(option.facets[0].value, key.id);
        assert_eq!(option.machine, *mode.machine());
        captions.push(mode.caption());
    }
    assert_eq!(
        captions,
        [
            "分拣 · 驱动 高速 · 筛网 粗筛",
            "分拣 · 驱动 静音 · 筛网 粗筛"
        ]
    );
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        mode.install(&mut rt);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan_universe(P, U).unwrap();
        check_replay(&mut rt);
    }
    let saved = serde_json::to_string(&rt.document_for_save(P).unwrap()).unwrap();
    for presentation in ["facets", "分拣", "screen", "筛网"] {
        assert!(!saved.contains(presentation));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn a_bad_second_mode_never_installs_a_partial_family() {
    for fault in [
        "power",
        "duplicate",
        "empty",
        "alias",
        "label",
        "repeat",
        "whitespace",
        "title",
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let rt = Runtime::with_games(batch(calls.clone(), fault)).unwrap();
        let error = PrototypeStore::load_with(&raw(), |b| rt.catalog_passes().attach(b))
            .unwrap_err()
            .to_string();
        assert!(error.contains("sorter"), "{fault} {error}");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
