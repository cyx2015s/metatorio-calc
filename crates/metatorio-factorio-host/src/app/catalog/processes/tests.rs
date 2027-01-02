use super::*;
use metatorio_core::mechanic::MechanicKind as Kind;
use metatorio_core::{LaunchChoice, Location, Resource, Temperature};
use metatorio_factorio_catalog::preset::{
    MechanicAction as Edit, NewMechanic, SelectionEdit as Select, TemperatureEdit,
};
use metatorio_factorio_catalog::processes::{
    Declaration, Facet, Manifest, Place, Process, compiled_provider,
};
use metatorio_games::{Games, Provider};
use metatorio_runtime::suggestion::Recommendations;
use serde_json::json;

fn modes(name: &str) -> Vec<Declaration> {
    let grade = if name == "survey" { "rare" } else { "normal" };
    let point = |id: &str, tile: Option<&str>, mesh: Option<&str>, ports| Declaration {
        id: id.into(),
        title: "收集".into(),
        facets: mesh
            .into_iter()
            .map(|value| Facet {
                catalog: None,
                key: "__proto__".into(),
                label: "筛网".into(),
                value: value.into(),
                text: "同名".into(),
            })
            .collect(),
        process: Process {
            machine: Some(IdWithQuality::new("platform", grade)),
            required_tile: tile.map(str::to_owned),
            ports,
            ..Default::default()
        },
    };
    let item = |name: &str| DualVar::item(name.into());
    if name == "survey" {
        // This reading shares its local ID with a stock item and a pollutant.
        let reading = DualVar::resource(ResourceId::new("海岸/测量", 2, "mist").unwrap());
        return vec![
            point(
                "E",
                None,
                Some("fine"),
                vec![(item("ore"), 1.), (reading.clone(), 1.)],
            ),
            point(
                "F",
                Some("null"),
                None,
                vec![(item("ore"), 1.), (reading, -1.)],
            ),
        ];
    }
    // A shares the brine tile with B and C. It handles only fish and a returned bait.
    let lake = Some("lake");
    let bait = DualVar::item(IdWithQuality::new("bait", "rare"));
    let fluid = |name: &str| DualVar::fluid(name.into(), [15.into(); 2]);
    let mist = DualVar::pollution("mist".into());
    let fishing = vec![(item("catch"), 1.), (bait.clone(), -1.), (bait, 1.)];
    let cooling = vec![(item("brine"), 1.), (fluid("coolant"), -1.)];
    vec![
        point("A", lake, None, fishing),
        point("B", lake, Some("fine"), vec![(fluid("brine"), 1.)]),
        point("C", lake, Some("fine"), cooling),
        point("D", lake, Some("coarse"), vec![(mist, -1.)]),
    ]
}

async fn coast(
    root: &Path,
    docked: bool,
) -> Result<(FactorioEditor, CatalogPin, ProcessDirectory), String> {
    let mut app = ecs_app::App::new().add(metatorio_bundle::bundled_games);
    for (name, revision) in [("coastal", 3), ("survey", 4)] {
        app.provide::<Provider>(compiled_provider(
            name,
            revision,
            name,
            "Shoreline",
            move |_| {
                let mut batch = Manifest::from(modes(name));
                if name == "coastal" {
                    if docked {
                        batch.modes[0].process.required_site =
                            Some(Location::custom(ResourceId::new("coastal", 1, "west")?));
                    }
                    batch.inventory.places.push(Place {
                        id: ResourceId::new("coastal", 1, "west")?,
                        class: ResourceId::new("site", 1, "landing")?,
                        title: "西港".into(),
                        requires: None,
                    });
                }
                Ok(batch)
            },
        ));
    }
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "guide",
        "Guide",
        "Typed presets",
        Arc::new(|_, _, emit| {
            for preset in [
                NewMechanic::new(Kind::FluidHeat)
                    .with(Edit::Select(Select::Fluid("brine".into())))
                    .with(Edit::SetTemperature(TemperatureEdit::Input(
                        Temperature::new(72.25),
                    ))),
                NewMechanic::new(Kind::ItemLaunch)
                    .with(Edit::Select(Select::Item("brine".into())))
                    .with(Edit::SetLaunch(LaunchChoice::Silo("pad".into()))),
            ] {
                emit.push(Suggestion {
                    host: None,
                    matched_end: None,
                    preset,
                    name: "Guide".into(),
                    role: "consumer".into(),
                    note: None,
                });
            }
            Ok(())
        }),
    ));
    // A decorator may materialize every preset. It must not change which
    // names, ordinal positions and physical references a search can see.
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "materialized",
        "Full presets",
        "Reference",
        Arc::new(|source, flow, out| {
            for row in metatorio_factorio_recommend::suggest_for_flow(source.store, flow) {
                out.push(row);
            }
            Ok(())
        }),
    ));
    let games = app.try_finish(Games::assemble)?;
    let state = FactorioEditor::with_extensions(metatorio_bundle::BUNDLED.with_games(games)?)?;
    state.contexts.lock().unwrap().dir = root.join("contexts");
    let raw = json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "airborne-pollutant":{"mist":{}},
        "container":{"platform":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}},
        "tile":{"lake":{"fluid":"brine"},"null":{}},
        "item":{"catch":{"stack_size":1},"bait":{"stack_size":2},"ore":{"stack_size":1},
                "mist":{"stack_size":1},"pad":{"stack_size":1},
                "brine":{"stack_size":1,"rocket_launch_products":[{"name":"ore","amount":1}]}},
        "rocket-silo":{"pad":{"launch_to_space_platforms":false,"to_be_inserted_to_rocket_inventory_size":1}},
        "fluid":{"brine":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1kJ"},
                 "coolant":{"default_temperature":15}}
    });
    let labels = json!({
        "entity/platform":"渔台", "quality/rare":"稀有", "tile/lake":"湖面",
        "item/catch":"鲜鱼", "item/brine":"盐晶", "fluid/brine":"卤水",
        "item/mist":"雾瓶", "airborne-pollutant/mist":"酸[color=red]雾[/color]",
        "entity/pad":"发射井", "item/pad":"垫片"
    });
    let (context, _) = register_context_files(
        &state,
        "coast".into(),
        None,
        vec![],
        raw.to_string().as_bytes(),
        Some(labels.to_string().as_bytes()),
        &IconSource::None,
    )?;
    let catalog = desktop(&state, &context.id, None).await?;
    let pin = CatalogPin {
        project: catalog.project,
        session: catalog.session,
        stamp: catalog.stamp,
        context_id: context.id,
    };
    Ok((state, pin, catalog.inventory.process_menu))
}

fn ids(page: ProcessPage) -> Vec<String> {
    page.entries.into_iter().map(|e| e.process.id).collect()
}

#[tokio::test]
async fn pages_intersect_sparse_facets_and_localized_ports() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let (state, pin, menu) = coast(dir.path(), false).await?;
    let page = |query| process_page(&state, pin.clone(), query);
    for (search, expected) in [
        ("coastal@3 湖面", vec!["A", "B", "C", "D"]),
        ("3", vec!["A", "B", "C", "D"]),
        ("渔台 - 鲜鱼 CATCH bait 稀有", vec!["A"]),
        ("rare 稀有", vec!["A", "E", "F"]),
        ("鲜鱼 卤水", vec![]),
        ("lake brine 卤水", vec!["B"]),
        ("brine 盐晶 coolant", vec!["C"]),
        ("mist 酸雾", vec!["D"]),
        ("雾瓶", vec![]),
        ("survey __proto__ fine", vec!["E"]),
    ] {
        let result = page(ProcessQuery {
            search: search.into(),
            ..Default::default()
        })
        .await?;
        assert_eq!(ids(result), expected, "{search}");
    }
    let axis = |source, key: &str| {
        menu.axes
            .iter()
            .position(|a| a.source == source && a.key == key)
            .unwrap()
    };
    let source = menu.sources.iter().position(|s| s.provider == "survey");
    let tile = axis(None, "tile");
    let mesh = axis(source, "__proto__");
    let mut transport = ProcessQuery::default();
    transport
        .selection
        .picks
        .push((axis(None, "purpose"), Some("item-route".into())));
    let routes = page(transport).await?.entries;
    for key in [
        metatorio_core::process::orbital_export(),
        metatorio_core::process::orbital_drop(),
    ] {
        assert!(routes.iter().any(|r| r.process == key));
    }
    assert!(
        routes
            .iter()
            .all(|r| r.route.is_some() && r.machine.is_none())
    );
    let select = |picks| {
        page(ProcessQuery {
            selection: ProcessSelection { source, picks },
            ..Default::default()
        })
    };
    let no_tile = process_values(&state, pin.clone(), tile, None, "无地格".into(), 0).await?;
    assert_eq!(no_tile.entries[0].value, None);
    assert_eq!(ids(select(vec![(tile, None)]).await?), ["E"]);
    let literal = (tile, Some("null".into()));
    assert_eq!(ids(select(vec![literal.clone()]).await?), ["F"]);
    assert!(ids(select(vec![literal, (mesh, Some("fine".into()))]).await?).is_empty());
    assert!(select(vec![(tile, Some("removed".into()))]).await.is_err());

    let focus = ProcessMechanic {
        process: ProcessKey::new("coastal", 3, &"C".to_owned())?,
        machine: Some("platform".into()),
        ..Default::default()
    };
    let focused = page(ProcessQuery {
        focus: Some(focus),
        ..Default::default()
    })
    .await?;
    let selection = focused.selection.clone();
    assert_eq!(ids(focused), ["C", "B"]);
    let reopened = page(ProcessQuery {
        selection,
        ..Default::default()
    })
    .await?;
    assert_eq!(ids(reopened), ["B", "C"]);
    let drop = metatorio_core::process::orbital_drop();
    let saved = page(ProcessQuery {
        focus: Some(ProcessMechanic {
            process: drop.clone(),
            item: Some("catch".into()),
            peer: Some(metatorio_core::Location::space()),
            ..Default::default()
        }),
        ..Default::default()
    })
    .await?;
    assert_eq!(saved.entries[0].process, drop);
    Ok(())
}

#[tokio::test]
async fn suggestions_search_typed_fields_even_with_identical_titles() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let (state, pin, menu) = coast(dir.path(), false).await?;
    let [reading]: [_; 1] = menu.resources.try_into().unwrap();
    let survey = suggest_page(
        &state,
        pin.clone(),
        None,
        DualVar::resource(reading),
        None,
        "测量".into(),
        0,
    )
    .await?;
    assert_eq!(
        survey
            .entries
            .iter()
            .map(|e| e.suggestion.role.as_str())
            .collect::<Vec<_>>(),
        ["producer", "consumer"]
    );
    let flow = DualVar::item("catch".into());
    let offers = |provider, text: &str| {
        suggest_page(
            &state,
            pin.clone(),
            None,
            flow.clone(),
            provider,
            text.into(),
            0,
        )
    };
    let fish = offers(None, "湖面 鲜鱼 稀有").await?;
    assert_eq!(fish.processes[0].process.id, "A");
    for query in ["", "湖面 鲜鱼 稀有", "coastal/A@3", "coastal@3", "卤水"] {
        assert_eq!(
            json!(offers(None, query).await?),
            json!(offers(Some("materialized"), query).await?),
            "{query}"
        );
    }
    for (text, ordinal) in [
        ("卤水 72.25 ℃", Some(0)),
        ("盐晶 发射井", Some(1)),
        ("盐晶 72.25", None),
        ("卤水 发射井", None),
        ("垫片", None),
    ] {
        let page = offers(Some("guide"), text).await?;
        assert_eq!(page.total, 2);
        assert_eq!(page.matched, usize::from(ordinal.is_some()), "{text}");
        assert_eq!(page.entries.first().map(|e| e.ordinal), ordinal, "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn recommendations_only_find_a_landing_permitted_by_the_process() -> Result<(), String> {
    // A generic lake platform cannot use an arbitrary customs inventory.
    // The title and class become searchable when the provider installs it there.
    let flow = DualVar::item("catch".into());
    let dir = tempfile::tempdir().unwrap();
    let (state, pin, _) = coast(dir.path(), false).await?;
    let west = Location::custom(ResourceId::new("coastal", 1, "west")?);
    let missing = suggest_page(
        &state,
        pin,
        None,
        Resource::new(west.clone(), flow.clone()),
        None,
        String::new(),
        0,
    )
    .await?;
    assert!(missing.entries.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let (state, pin, _) = coast(dir.path(), true).await?;
    let host = west;
    for provider in [None, Some("materialized")] {
        let page = suggest_page(
            &state,
            pin.clone(),
            None,
            Resource::new(host.clone(), flow.clone()),
            provider,
            "鲜鱼 西港 landing".into(),
            0,
        )
        .await?;
        let [entry] = page.entries.as_slice() else {
            panic!("{page:?}")
        };
        assert_eq!(entry.suggestion.host.as_ref(), Some(&host));
        assert_eq!(entry.suggestion.role, "producer");
    }
    Ok(())
}
