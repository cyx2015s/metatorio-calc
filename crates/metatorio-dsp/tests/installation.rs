#![cfg(feature = "installation")]
use metatorio_dsp::{catalog::*, installation::DIRECTORY};

/// Reads the user's installation without shipping or modifying any game data.
#[test]
#[ignore = "requires a local unmodified Windows installation in METATORIO_DSP_ROOT"]
fn local_vanilla_archive() {
    let path = std::env::var_os("METATORIO_DSP_ROOT").expect("METATORIO_DSP_ROOT");
    let start = std::time::Instant::now();
    let bytes = DIRECTORY.import(std::path::Path::new(&path)).unwrap();
    let elapsed = start.elapsed();
    let c = Catalog::read(&bytes).unwrap();
    let w = c.world();
    eprintln!(
        "read in {elapsed:?}, {} bytes, {} items, {} recipes, {} veins, {} assemblers, {} miners",
        bytes.len(),
        w.iter::<Item>().count(),
        w.iter::<Recipe>().count(),
        w.iter::<Vein>().count(),
        w.iter::<Assembler>().count(),
        w.iter::<Miner>().count()
    );
    assert_eq!(c.process::<UnlockedBy>(40).unwrap().0, [1142]);
    assert_eq!(c.process::<UnlockedBy>(115).unwrap().0, [1134]);
    assert!(c.process::<UnlockedBy>(1).is_none());
    assert_eq!(c.technology(3606).unwrap().max_level, 10000);
    assert_eq!(c.technology(1901).unwrap().discovery_items, [5202]);
    assert_eq!(c.item_component::<BuiltBy>(2302).unwrap().0, [56]);
    assert_eq!(c.process::<Recipe>(1).unwrap().ticks, 60);
    assert!(c.process::<Recipe>(115).is_none());
    let fraction = c.process::<Fractionation>(115).unwrap();
    assert_eq!(
        (
            fraction.feed,
            fraction.product,
            fraction.successes,
            fraction.trials
        ),
        (1120, 1121, 1, 100)
    );
    assert_eq!(
        c.item_component::<Fractionator>(2314).unwrap().feed_buffer,
        40
    );
    assert_eq!(c.item_component::<Assembler>(2303).unwrap().speed, 0.75);
    assert_eq!(
        c.item_component::<Assembler>(2902).unwrap().department,
        Department::Matrix
    );
    for (item, period) in [(2301, 120), (2306, 72), (2307, 60), (2316, 60)] {
        assert_eq!(
            c.item_component::<Miner>(item).unwrap().period_ticks,
            period
        );
    }
    for (item, direct, inserters, attachments, station) in [
        (2301, 1, 0, 0, false),
        (2306, 1, 0, 0, false),
        (2307, 1, 0, 0, false),
        (2316, 9, 0, 0, true),
        (2302, 0, 12, 0, false),
        (2308, 0, 9, 0, false),
        (2314, 3, 0, 0, false),
        (2209, 4, 0, 0, false),
        (2313, 0, 0, 2, false),
    ] {
        assert_eq!(
            c.item_component::<Connections>(item),
            Some(&Connections {
                direct,
                inserters,
                attachments,
                station
            }),
            "device {item}"
        );
    }
    let coater = c.item_component::<Coater>(2313).unwrap();
    assert_eq!(coater.buffer, 600);
    assert_eq!(coater.agents, [1141, 1142, 1143]);
    for (item, points, charges) in [(1141, 1, 12), (1142, 2, 24), (1143, 4, 60)] {
        assert_eq!(
            c.item_component::<Proliferator>(item),
            Some(&Proliferator {
                item,
                points,
                charges
            })
        );
    }
    assert!(c.item_component::<Proliferator>(1601).is_none());
    assert_eq!(
        c.item_component::<Power>(2313).unwrap().work_j_per_tick,
        1500
    );
    assert_eq!(w.iter::<Exchanger>().count(), 1);
    assert!(c.item_component::<Exchanger>(2206).is_none());
    assert!(c.item_component::<Exchanger>(2207).is_none());
    assert_eq!(
        c.item_component::<Exchanger>(2209),
        Some(&Exchanger {
            empty: 2206,
            full: 2207,
            joules: 540_000_000,
            joules_per_tick: 900_000,
        })
    );
    assert_eq!(c.item_component::<BuiltBy>(2209).unwrap().0, [77]);
    let power = c.item_component::<Power>(2209).unwrap();
    assert_eq!((power.work_j_per_tick, power.idle_j_per_tick), (0, 0));
    assert_eq!(
        c.item_component::<Power>(2302).unwrap().work_j_per_tick,
        6000
    );
    assert_eq!(
        c.item_component::<Belt>(2003).unwrap().cargo_per_second,
        30.0
    );
    assert_eq!(c.vein(1).unwrap().product, 1001);
    assert!(c.item(1120).unwrap().fluid);

    assert_eq!(c.item(1804).unwrap().name, "奇异湮灭燃料棒");
    assert_eq!(c.process::<Recipe>(155).unwrap().name, "负熵熔炉");
    assert_eq!(c.technology(1509).unwrap().name, "黑雾引力透镜");
    // Recipe 20 uses a key on the base page. Its result has a distinct
    // prototype key. The leading nonbreaking spaces belong to the game.
    assert_eq!(c.process::<Recipe>(20).unwrap().name, "\u{a0}-\u{a0}推进器");
    assert_eq!(c.item(1405).unwrap().name, "推进器");

    check_local_icons(std::path::Path::new(&path), &c);

    #[cfg(feature = "browser")]
    {
        use metatorio_games::{Games, Source};
        let games = ecs_app::App::new()
            .add(metatorio_dsp::install)
            .try_finish(Games::assemble)
            .unwrap();
        let session = games
            .open(
                metatorio_dsp::GAME,
                Source {
                    document: include_str!("../examples/iron.json"),
                    data: Some(&bytes),
                },
                "{}",
            )
            .unwrap();
        let hits = session
            .run(
                Some("catalog"),
                None,
                r#"{"query":"全息信标","direct_only":true}"#,
            )
            .unwrap()
            .result;
        assert_eq!(hits["items"][0]["item"]["id"], 2401);
        assert_eq!(hits["recipes"][0]["id"], 161);
        assert_eq!(hits["technologies"][0]["id"], 1105);
    }
}

fn check_local_icons(path: &std::path::Path, catalog: &Catalog) {
    use metatorio_dsp::installation::{IconKind as Kind, Icons};
    use metatorio_games::DataRoot;

    let mut icons = Icons::open(&DataRoot::new(path).unwrap()).unwrap();
    let w = catalog.world();
    let records = w
        .iter::<Item>()
        .map(|(_, i)| (Kind::Item, i.id))
        .chain(w.iter::<Recipe>().map(|(_, r)| (Kind::Recipe, r.id)))
        .chain(w.iter::<Fractionation>().map(|(_, r)| (Kind::Recipe, r.id)))
        .chain(
            w.iter::<Technology>()
                .map(|(_, t)| (Kind::Technology, t.id)),
        )
        .chain(w.iter::<Vein>().map(|(_, v)| (Kind::Vein, v.id)));
    for (kind, id) in records {
        let pixels = icons
            .rgba80(kind, id)
            .unwrap()
            .unwrap_or_else(|| panic!("missing {kind:?} {id}"));
        assert_eq!(pixels.len(), 80 * 80 * 4);
        assert!(pixels.chunks_exact(4).any(|p| p[3] > 0 && p[3] < 255));
    }
    assert!(icons.rgba80(Kind::Item, 1).unwrap().is_none());
    let mut image = |kind, id| icons.rgba80(kind, id).unwrap().unwrap();
    let iron = image(Kind::Item, 1101);
    assert!(image(Kind::Recipe, 1) == iron);
    assert!(image(Kind::Vein, 1) != iron);
    assert!(image(Kind::Technology, 1) != image(Kind::Vein, 1));
    assert!(image(Kind::Recipe, 58) != image(Kind::Item, 1120));
    assert!(image(Kind::Recipe, 115) != image(Kind::Item, 1121));
}
