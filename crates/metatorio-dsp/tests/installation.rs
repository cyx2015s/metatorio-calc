#![cfg(feature = "installation")]
use metatorio_dsp::{
    catalog::*,
    installation::{DIRECTORY, IconKind as Kind, Icons},
};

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
            }),
            "device {item}"
        );
        assert_eq!(
            c.item_component::<Station>(item).is_some(),
            station,
            "station {item}"
        );
    }
    check_facilities(&c);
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

    let path = std::path::Path::new(&path);
    let mut icons = Icons::open(&metatorio_games::DataRoot::new(path).unwrap()).unwrap();
    check_local_icons(&mut icons, &c);
    check_sessions(path, &bytes, &mut icons);
}

fn check_facilities(c: &Catalog) {
    // An entity, a buildable tile and a placeable building are not interchangeable.
    for item in [5001, 5111, 1131] {
        assert!(c.item(item).is_ok());
        assert!(c.item_component::<BuiltBy>(item).is_none());
    }
    assert!(c.item_component::<Placement>(2207).is_some());
    assert!(c.item_component::<BuiltBy>(2207).unwrap().0.is_empty());
    assert_eq!(c.item_component::<BuiltBy>(2040).unwrap().0, [120]);
    assert!(c.item_component::<Piler>(2040).is_some());
    for item in [2020, 2106] {
        assert_eq!(c.item_component::<Connections>(item).unwrap().direct, 4);
    }
    assert!(c.item_component::<Splitter>(2020).is_some());
    assert!(c.item_component::<Splitter>(2106).is_none());
    assert!(c.item_component::<Tank>(2106).unwrap().fluid_storage_count > 0);
    assert!(c.item_component::<Station>(2316).unwrap().vein_collector);
    assert!(c.item_component::<Placement>(2105).unwrap().build_in_gas);
    let orbital = c.item_component::<Station>(2105).unwrap();
    assert!(orbital.collector && orbital.stellar && !orbital.vein_collector);
    assert_eq!(orbital.collect_speed, 8);
    let power = |id| c.item_component::<Power>(id).unwrap();
    assert_eq!(power(2040).grid_kw(), Some((144., 9.)));
    assert_eq!(power(2105).work_j_per_tick, 500000);
    assert_eq!(power(2105).grid_kw(), None);
    assert!(power(2202).charger);
    assert_eq!(power(2202).grid_kw(), None);
    for (item, work, stack) in [
        (2011, 18., false),
        (2012, 36., false),
        (2013, 72., true),
        (2014, 144., true),
    ] {
        let inserter = c.item_component::<Inserter>(item).unwrap();
        assert_eq!(inserter.can_stack, stack);
        assert_eq!(power(item).grid_kw(), Some((work, 9.)));
        assert_eq!(c.item_component::<Connections>(item).unwrap().inserters, 0);
    }
}

#[cfg(any(feature = "editors", feature = "browser", feature = "highs"))]
fn check_png(
    session: &metatorio_games::Session,
    key: &metatorio_games::AssetKey,
    icons: &mut Icons,
    kind: Kind,
    id: i32,
) {
    let bytes = session.assets().unwrap().png(key).unwrap().unwrap();
    let mut image = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; 80 * 80 * 4];
    let frame = image.next_frame(&mut pixels).unwrap();
    assert_eq!(
        (frame.width, frame.height, frame.color_type),
        (80, 80, png::ColorType::Rgba)
    );
    assert!(
        pixels == icons.rgba80(kind, id).unwrap().unwrap(),
        "wrong texture for {kind:?} {id}"
    );
}

fn check_sessions(path: &std::path::Path, bytes: &[u8], icons: &mut Icons) {
    use metatorio_games::{AssetKey, Games, Source};
    let games = ecs_app::App::new()
        .add(metatorio_dsp::install)
        .try_finish(Games::assemble)
        .unwrap();
    let document = include_str!("../examples/iron.json");
    let portable = games
        .open(
            "dsp",
            Source {
                document,
                data: Some(bytes),
            },
            "{}",
        )
        .unwrap();
    let local = games.open_directory("dsp", document, path, "{}").unwrap();
    assert_eq!(
        local.save().unwrap().document,
        portable.save().unwrap().document
    );
    assert!(portable.assets().is_none());
    assert!(
        local
            .assets()
            .unwrap()
            .png(&AssetKey::new("item", 1))
            .unwrap()
            .is_none()
    );

    #[cfg(feature = "editors")]
    {
        let sheet = |s: &metatorio_games::Session| {
            s.query(Some("worksheet"), None, "{}")
                .unwrap()
                .worksheet
                .unwrap()
        };
        assert!(
            sheet(&portable)
                .lists
                .values()
                .flatten()
                .all(|choice| choice.icon.is_none())
        );
        // Expose the optional equipment and progress lists through real edits.
        // Recipe 1 and vein 1 have distinct textures in the same installation.
        let edited = local
            .edited(
                "worksheet",
                None,
                r#"[
            {"kind":"set","group":"access","row":"machines","values":{"mode":"catalog"}},
            {"kind":"set","group":"access","row":"researched","values":{"mode":"catalog"}}
        ]"#,
            )
            .unwrap()
            .unwrap();
        let sheet = sheet(&edited);
        for (list, kind, id) in [
            ("items", Kind::Item, 1101),
            ("machines", Kind::Item, 2302),
            ("veins", Kind::Vein, 1),
            ("oceans", Kind::Item, 1000),
            ("exclude", Kind::Recipe, 1),
            ("researched", Kind::Technology, 1105),
        ] {
            let value = id.to_string();
            let choice = sheet.lists[list].iter().find(|c| c.value == value).unwrap();
            check_png(&edited, choice.icon.as_ref().unwrap(), icons, kind, id);
        }
    }

    #[cfg(feature = "browser")]
    {
        let hits = local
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
        for (kind, table, id) in [
            (Kind::Item, "item", 1101),
            (Kind::Item, "item", 2040),
            (Kind::Item, "item", 2105),
            (Kind::Recipe, "recipe", 1),
            (Kind::Vein, "vein", 1),
            (Kind::Technology, "technology", 1),
            (Kind::Recipe, "fractionation", 115),
        ] {
            let input = serde_json::json!({"kind":table,"query":id.to_string(),"exact_id":true,"direct_only":true}).to_string();
            let illustrated = local.query(Some("catalog"), None, &input).unwrap();
            let plain = portable.query(Some("catalog"), None, &input).unwrap();
            assert_eq!(illustrated.raw, plain.raw);
            assert!(plain.view.unwrap().tables[0].rows[0].icon.is_none());
            let view = illustrated.view.unwrap();
            let key = view.tables[0].rows[0].icon.as_ref().unwrap();
            check_png(&local, key, icons, kind, id);
        }
    }

    #[cfg(feature = "highs")]
    {
        let illustrated = local.query(None, None, "{}").unwrap();
        let plain = portable.query(None, None, "{}").unwrap();
        assert_eq!(illustrated.raw, plain.raw);
        let preview = illustrated.view.unwrap();
        for id in [2301, 2302, 1001, 1101] {
            let expected = AssetKey::new("item", id);
            let key = preview
                .tables
                .iter()
                .flat_map(|t| &t.rows)
                .filter_map(|r| r.icon.as_ref())
                .find(|&key| *key == expected)
                .unwrap_or_else(|| panic!("missing image for {id}"));
            check_png(&local, key, icons, Kind::Item, id);
        }
        #[cfg(feature = "editors")]
        {
            use metatorio_dsp::Document;
            let edited = local
                .edited(
                    "trade",
                    None,
                    r#"{"action":"deliver","item":"1101","per_second":2}"#,
                )
                .unwrap()
                .unwrap();
            let next = edited.read::<Document>().unwrap();
            let plan = next.evaluate(Default::default()).unwrap();
            assert!(next.view(&plan).tables[0].rows[0].icon.is_some());
            // A different snapshot cannot lend its own images to this answer.
            let other = local.read::<Document>().unwrap();
            assert!(other.view(&plan).tables[0].rows[0].icon.is_none());
        }
    }
    #[cfg(not(any(feature = "editors", feature = "browser", feature = "highs")))]
    let _ = icons;
}

fn check_local_icons(icons: &mut Icons, catalog: &Catalog) {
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
