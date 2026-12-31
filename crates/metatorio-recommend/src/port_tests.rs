use super::*;
use metatorio_core::{
    Flow, ItemFuelMechanic, Location, Temperature, expand::expand_one, mechanic::MechanicComponents,
};
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{
    AppMessage, FactoryId, ProjectId, TemperatureEdit, solve::add_conversion_flows,
};
use serde_json::json;
use std::sync::Arc;

fn steam(t: i32) -> DualVar {
    DualVar::fluid("steam".into(), [t.into(); 2])
}

fn pick<'a>(choices: &'a [Suggestion], name: &str, role: &str) -> Option<&'a Suggestion> {
    let mut found = choices.iter().filter(|s| s.name == name && s.role == role);
    let first = found.next();
    assert!(found.next().is_none(), "duplicate {name} {role}");
    first
}

// Exercise the production commands and the actual World components, not a
// local reconstruction of the device that the recommendation should create.
fn replay(
    store: PrototypeStore,
    suggestions: &[&Suggestion],
    verify: impl Fn(&Suggestion, MechanicComponents<'_>, &Flow),
) {
    replay_on(
        metatorio_runtime::Runtime::new(),
        store,
        suggestions,
        verify,
    )
}

fn replay_on(
    mut rt: metatorio_runtime::Runtime,
    store: PrototypeStore,
    suggestions: &[&Suggestion],
    verify: impl Fn(&Suggestion, MechanicComponents<'_>, &Flow),
) {
    rt.import_document_value(json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories"]},
        "projects":[{"id":1, "context_id":"catalog",
            "scopes":[{"id":2},{"id":3}]}]
    }))
    .unwrap();
    rt.install_context("catalog".into(), store).unwrap();
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let second = FactoryId(3);
    let site = Location::planet("nauvis");
    for &suggestion in suggestions {
        for (scope, location) in [(factory, None), (second, Some(&site))] {
            let command = AppMessage::edit(
                project,
                scope,
                suggestion.preset.clone().at(location.cloned()),
            );
            let id = rt.dispatch(command).unwrap().created.mechanics[0];
            let rows = rt.state().read_scope(project, scope).unwrap();
            assert_eq!(rows.len(), 1);
            let row = rows.row(0);
            assert_eq!(row.id, id);
            assert_eq!(row.location, location);
            assert!(row.enabled);
            let fields = row.content;
            assert_eq!(fields.kind, suggestion.preset.kind);
            if let Some(choice) = fields.process {
                assert_eq!(choice.to_string(), suggestion.name);
            } else {
                assert_eq!(fields.machine.unwrap().id, suggestion.name);
            }
            let store = rt.context_store_by_id("catalog").unwrap();
            let mut game = catalog_game(store);
            game.reactor_neighbours.insert("core".into(), 0);
            let flow = expand_one((), fields, &Context::new(store, &game))
                .unwrap()
                .flow;
            verify(suggestion, fields, &flow);
            rt.undo().unwrap();
            assert!(rt.state().read_scope(project, scope).unwrap().is_empty());
        }
    }
}

// Two keys in isolation. A third, fixed grade can enable a second step,
// but a catalog query cannot assume that it is in the factory.
fn connects(store: &PrototypeStore, source: &DualVar, sink: &DualVar) -> bool {
    let mut flows = Default::default();
    let balances: Flow = [(source.clone(), 1.), (sink.clone(), 1.)]
        .into_iter()
        .collect();
    add_conversion_flows(&mut flows, store, &balances, &Flow::default()).unwrap();
    source == sink
        || flows.values().any(|(f, _)| {
            f.get(source).is_some_and(|q| *q < 0.) && f.get(sink).is_some_and(|q| *q > 0.)
        })
}

#[test]
fn fuel_supply_identity_is_not_burner_compatibility() {
    let store = PrototypeStore::load(&json!({"item":{
        "a":{"fuel_value":"1MJ","fuel_categories":["a"]},
        "ab":{"fuel_value":"1MJ","fuel_categories":["a","b"]},
        "ba":{"fuel_value":"1MJ","fuel_categories":["b","a"]},
        "spent":{"fuel_value":"1MJ","fuel_categories":["a"],"burnt_result":"ash"},
        "ash":{"fuel_categories":["a"]}
    }}))
    .unwrap();
    let game = metatorio_core::GameState::default();
    let ctx = Context::new(&store, &game);
    let supply = |id: &str| {
        let row = ItemFuelMechanic { item: id.into() };
        expand_one((), MechanicComponents::item_fuel(&row), &ctx)?
            .flow
            .into_iter()
            .find_map(|(k, v)| (v > 0. && k.is::<port::ItemFuelSupply>()).then_some(k))
    };
    let demand = |id: &str, slot| DualVar::item_fuel([id].into(), slot);
    for (wanted, expected) in [
        (supply("ab").unwrap(), vec!["ab", "ba"]),
        (supply("a").unwrap(), vec!["a"]),
        (supply("spent").unwrap(), vec!["spent"]),
        (demand("a", false), vec!["a", "ab", "ba"]),
        (demand("a", true), vec!["a", "ab", "ba", "spent"]),
        (demand("b", true), vec!["ab", "ba"]),
    ] {
        let choices = suggest_for_flow(&store, wanted.clone());
        let mut names: Vec<_> = choices.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, expected, "{wanted:?}");
        for name in ["a", "ab", "ba", "spent", "ash"] {
            let reachable = supply(name).is_some_and(|key| connects(&store, &key, &wanted));
            assert_eq!(pick(&choices, name, "producer").is_some(), reachable);
        }
    }
}

#[test]
fn steam_ports_are_directional_and_conditionally_cool() {
    let store = PrototypeStore::load(&json!({
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"0.2kJ"}},
        "recipe":{
            "low":{"results":[{"type":"fluid","name":"steam","amount":1,"temperature":165}]},
            "high":{"results":[{"type":"fluid","name":"steam","amount":1,"temperature":500}]},
            "either":{"results":[{"type":"fluid","name":"steam","amount":1,"temperature":500},
                                {"type":"fluid","name":"steam","amount":1,"temperature":165}]},
            "default":{"results":[{"type":"fluid","name":"steam","amount":1}]},
            "zero":{"results":[{"type":"fluid","name":"steam","amount":0,"temperature":500}]},
            "low-in":{"ingredients":[{"type":"fluid","name":"steam","amount":1,"temperature":165}]},
            "high-in":{"ingredients":[{"type":"fluid","name":"steam","amount":1,"minimum_temperature":500}]},
            "range":{"ingredients":[{"type":"fluid","name":"steam","amount":1,"maximum_temperature":165}]},
            "any":{"ingredients":[{"type":"fluid","name":"steam","amount":1}]},
            "unknown":{"results":[{"type":"fluid","name":"undeclared","amount":1}]}
        }
    })).unwrap();
    assert!(connects(&store, &steam(500), &steam(165)));
    assert!(!connects(&store, &steam(165), &steam(500)));
    let low = suggest_for_flow(&store, steam(165));
    let high = suggest_for_flow(&store, steam(500));
    for name in ["low", "either"] {
        assert!(pick(&low, name, "producer").unwrap().note.is_none());
    }
    assert!(
        pick(&low, "high", "producer")
            .unwrap()
            .note
            .as_ref()
            .unwrap()
            .contains("降温")
    );
    for name in ["low-in", "range", "any"] {
        assert!(pick(&low, name, "consumer").unwrap().note.is_none());
    }
    assert!(pick(&low, "high-in", "consumer").is_none());
    for name in ["low", "default", "zero"] {
        assert!(pick(&high, name, "producer").is_none());
    }
    assert!(pick(&high, "high-in", "consumer").unwrap().note.is_none());
    assert!(
        pick(&high, "low-in", "consumer")
            .unwrap()
            .note
            .as_ref()
            .unwrap()
            .contains("降温")
    );
    let range = DualVar::fluid("steam".into(), [15, 165].map(Into::into));
    assert!(connects(&store, &steam(500), &range));
    assert!(!connects(&store, &range, &steam(165)));
    assert!(
        pick(&high, "range", "consumer")
            .unwrap()
            .note
            .as_ref()
            .unwrap()
            .contains("降温")
    );
    assert!(pick(&suggest_for_flow(&store, range), "low-in", "consumer").is_none());
    let unknown = suggest_for_flow(&store, DualVar::fluid("undeclared".into(), [165.into(); 2]));
    assert!(
        pick(&unknown, "unknown", "producer")
            .unwrap()
            .note
            .is_some()
    );
}

#[test]
fn equipment_uses_real_inlets_not_rated_temperature_or_filter_alone() {
    let store=PrototypeStore::load(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "water":{"default_temperature":15,"heat_capacity":"200J"},
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}
        },
        "generator":{
            "rated":{"fluid_box":{"filter":"steam"},"fluid_usage_per_tick":1,"maximum_temperature":165,
                     "energy_source":{"type":"electric"}},
            "hot":{"fluid_box":{"filter":"steam"},"fluid_usage_per_tick":1,"maximum_temperature":500,
                   "minimum_input_temperature":165.5,"energy_source":{"type":"electric"}}
        },
        "boiler":{
            "separate":{"mode":"output-to-separate-pipe","energy_source":{"type":"void"},
                "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
                "energy_consumption":"1MW","target_temperature":165},
            "inside":{"mode":"heat-fluid-inside","energy_source":{"type":"void"},
                "fluid_box":{"filter":"steam"},"energy_consumption":"1MW","maximum_input_temperature":499.5}
        },
        "fusion-generator":{"fusion":{
            "input_fluid_box":{"filter":"steam"},"output_fluid_box":{"filter":"water"},
            "max_fluid_usage":1,"effectivity":1,"minimum_input_temperature":500,
            "energy_source":{"type":"electric","output_flow_limit":"50MW"}
        }},
        "burner-generator":{"burner":{
            "max_power_output":"100MW","burner":{"type":"burner","fuel_categories":["cell"],"effectivity":1},
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}
        }}
    })).unwrap();
    let low = suggest_for_flow(&store, steam(165));
    let high = suggest_for_flow(&store, steam(500));
    assert!(pick(&low, "separate", "producer").unwrap().note.is_none());
    let inside = pick(&low, "inside", "producer").unwrap();
    assert_eq!(inside.preset.kind, Kind::Boiler);
    assert!(inside.note.as_ref().unwrap().contains("165"));
    for name in ["inside", "separate"] {
        assert!(pick(&high, name, "producer").is_none());
    }
    for name in ["hot", "fusion"] {
        assert!(pick(&low, name, "consumer").is_none());
    }
    for name in ["hot", "fusion", "rated"] {
        let hit = pick(&high, name, "consumer").unwrap();
        assert!(hit.note.as_ref().unwrap().contains("500"));
        assert_eq!(
            hit.preset.fields[0],
            Field::Select(SelectionEdit::Machine(name.into()))
        );
        assert!(
            hit.preset
                .fields
                .contains(&Field::SetTemperature(TemperatureEdit::Input(Some(
                    500.into()
                ))))
        );
    }
    let electricity = suggest_for_flow(&store, DualVar::electricity());
    for name in ["rated", "hot", "fusion", "burner"] {
        assert!(pick(&electricity, name, "producer").is_some());
    }
    let consumer = pick(&low, "inside", "consumer").unwrap();
    let separate = pick(&low, "separate", "producer").unwrap();
    let fusion = pick(&high, "fusion", "consumer").unwrap();
    replay(
        store,
        &[inside, consumer, separate, fusion],
        |s, fields, flow| {
            if s.name == "fusion" {
                assert!(fields.fluid.is_none());
                assert_eq!(fields.input, Some(&Some(500.into())));
                assert_eq!(flow[&steam(500)], -60.);
                assert_eq!(flow[&DualVar::electricity()], 6_000_000.);
                return;
            }
            if s.name == "separate" {
                assert_eq!(fields.fluid.unwrap(), "water");
                assert_eq!(fields.output, Some(&None));
                assert!(flow[&steam(165)] > 0.);
                return;
            }
            // One continuous heater has two different, equally direct
            // witnesses for 165 °C. Its final trial must not overwrite both.
            let (from, to) = if s.role == "producer" {
                (15., 165.)
            } else {
                (165., 499.5)
            };
            assert_eq!(fields.fluid.unwrap(), "steam");
            assert_eq!(fields.input, Some(&Temperature::new(from)));
            assert_eq!(fields.output, Some(&Temperature::new(to)));
            let rate = 1e6 / 200. / (to - from);
            let signed = if s.role == "producer" { rate } else { -rate };
            assert!((flow[&steam(165)] - signed).abs() < 1e-9);
        },
    );
}

#[test]
fn a_fusion_temperature_depends_on_the_actual_neighbour_choice() {
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "cold":{"default_temperature":-150,"max_temperature":15},
            "plasma":{"default_temperature":100,"max_temperature":500,"heat_capacity":"25J"}
        },
        "fusion-reactor":{"core":{
            "max_fluid_usage":1,"power_input":"10MW","neighbour_bonus":1,
            "burner":{"fuel_categories":["fusion"],"effectivity":1},
            "energy_source":{"type":"electric"},
            "input_fluid_box":{"filter":"cold"},"output_fluid_box":{"filter":"plasma"}
        }},
        "fusion-generator":{"missing":{
            "input_fluid_box":{"filter":"plasma"},"output_fluid_box":{"filter":"not-in-dump"}
        }}
    }))
    .unwrap();
    let at = |t: i32| suggest_for_flow(&store, DualVar::fluid("plasma".into(), [t.into(); 2]));
    // With one neighbour it delivers 200 directly. The catalog default of
    // three would require cooling 400 down to 200.
    let two = at(200);
    let hit = pick(&two, "core", "producer").unwrap();
    assert_eq!(hit.preset.kind, Kind::FusionReactor);
    let note = hit.note.as_ref().unwrap();
    assert!(
        note.contains("相邻数 1") && !note.contains("降温"),
        "{note}"
    );
    let partial = pick(&two, "missing", "consumer").unwrap();
    assert!(partial.note.as_ref().unwrap().contains("原型不完整"));
    assert_eq!(
        partial.preset.fields,
        [Field::Select(SelectionEdit::Machine("missing".into()))]
    );
    let five = at(500);
    let estimate = pick(&five, "core", "producer")
        .unwrap()
        .note
        .as_ref()
        .unwrap();
    assert!(
        estimate.contains("4") && estimate.contains("手工"),
        "{estimate}"
    );
    assert!(pick(&at(26000), "core", "producer").is_none());
    let hot = pick(&five, "core", "producer").unwrap();
    assert_eq!(
        hot.preset.fields,
        [
            Field::Select(SelectionEdit::Machine("core".into())),
            Field::SetNeighbours(Some(4)),
        ]
    );
    assert!(hit.preset.fields.contains(&Field::SetNeighbours(Some(1))));
    replay(store, &[hot], |_, fields, flow| {
        assert_eq!(fields.neighbours, Some(&Some(4)));
        assert_eq!(flow[&DualVar::fluid("plasma".into(), [500.into(); 2])], 60.);
    });
}

#[test]
fn an_open_generator_must_select_a_working_inlet_even_for_an_exhaust_query() {
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"},
            "waste":{"default_temperature":75}
        },
        "generator":{"open":{
            "fluid_box":{}, "fluid_usage_per_tick":1, "maximum_temperature":165,
            "effectivity":1, "scale_fluid_usage":false, "destroy_non_fuel_fluid":true,
            "output_fluid_box":{"filter":"waste"}, "spent_fluid":{"name":"waste","amount":0.5},
            "energy_source":{"type":"electric"}
        }}
    }))
    .unwrap();
    let waste = DualVar::fluid("waste".into(), [75.into(); 2]);
    let cold = suggest_for_flow(&store, steam(15));
    let hot = suggest_for_flow(&store, steam(165));
    let power = suggest_for_flow(&store, DualVar::electricity());
    let spent = suggest_for_flow(&store, waste.clone());
    let sink = pick(&cold, "open", "consumer").unwrap();
    let direct = pick(&hot, "open", "consumer").unwrap();
    let generator = pick(&power, "open", "producer").unwrap();
    let outlet = pick(&spent, "open", "producer").unwrap();
    assert!(!direct.note.as_ref().unwrap().contains("降温"));
    assert_eq!(
        direct.preset.fields,
        [
            Field::Select(SelectionEdit::Machine("open".into())),
            Field::Select(SelectionEdit::Fluid("steam".into())),
            Field::SetTemperature(TemperatureEdit::Input(Some(165.into()))),
        ]
    );
    assert_eq!(generator.preset, outlet.preset);
    assert!(
        outlet
            .preset
            .fields
            .contains(&Field::SetTemperature(TemperatureEdit::Input(Some(
                500.into()
            ))))
    );
    assert_eq!(
        sink.preset.fields,
        [
            Field::Select(SelectionEdit::Machine("open".into())),
            Field::Select(SelectionEdit::Fluid("steam".into()))
        ]
    );
    replay(
        store,
        &[generator, outlet, direct, sink],
        |s, fields, flow| {
            assert_eq!(fields.fluid.unwrap(), "steam");
            let input = fields.input.unwrap();
            if input.is_none() {
                // A cold inlet destroys fluid but has no useful exhaust or power.
                assert_eq!(s.role, "consumer");
                assert_eq!(flow[&steam(15)], -60.);
                assert!(!flow.contains_key(&DualVar::electricity()));
                assert!(!flow.contains_key(&waste));
            } else {
                // 60 units/s × 200 J/(unit °C) × 150 °C rated temperature rise.
                assert_eq!(
                    flow[&steam(if s.role == "consumer" { 165 } else { 500 })],
                    -60.
                );
                assert_eq!(flow[&DualVar::electricity()], 1_800_000.);
                assert_eq!(flow[&waste], 30.);
            }
        },
    );
}

#[test]
fn a_host_can_select_only_stocked_fuels_without_replacing_the_catalog() {
    let mut app = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install_game)
        .add(install_service)
        .add(install_provider);
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "stock",
        "库存",
        "只推荐有现货的燃料",
        Arc::new(|store, flow, emit| {
            visit_for_flow(
                store,
                flow,
                &mut |row: metatorio_runtime::suggestion::Suggestion| {
                    if row.name == "coal" {
                        emit.push(row);
                    }
                },
            );
            Ok(())
        }),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    let store = PrototypeStore::load(&json!({"item":{
        "coal":{"fuel_value":"4MJ","fuel_categories":["chemical"]},
        "wood":{"fuel_value":"2MJ","fuel_categories":["chemical"]}
    }}))
    .unwrap();
    let flow = DualVar::item_fuel(["chemical"].into(), false);
    games
        .set_preference(
            "factorio",
            "recommend",
            Preference::Provider("stock".into()),
        )
        .unwrap();
    let stock = games.select::<Recommendations>(None).unwrap();
    let rows = Recommendations::collect(stock.provider, &store, flow.clone()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].preset,
        NewMechanic::new(Kind::ItemFuel).with(Field::Select(SelectionEdit::Item("coal".into())))
    );
    let original = games.select::<Recommendations>(Some("catalog")).unwrap();
    let catalog = Recommendations::collect(original.provider, &store, flow).unwrap();
    assert_eq!(catalog.len(), 2);
    games
        .set_preference("factorio", "recommend", Preference::Disabled)
        .unwrap();
    assert!(games.select::<Recommendations>(Some("stock")).is_err());
}

#[test]
fn an_impossible_catalog_inlet_hides_both_item_and_fluid_suggestions() {
    // An invalid catalyst inlet invalidates the whole operation, including
    // its unrelated item output. Use the same fractions as auto_fluid_energy.
    let item = DualVar::item("product".into());
    let returned = DualVar::fluid(
        "f".into(),
        metatorio_core::Temperature::new(0.125).unwrap().point(),
    );
    for (inlet, valid) in [(0.875, true), (1.0001, false)] {
        let store = PrototypeStore::load(&json!({
            "quality":{"normal":{"level":0}},
            "fluid":{"f":{"default_temperature":0,"max_temperature":1,"heat_capacity":"1kJ"}},
            "item":{"product":{"stack_size":1}},
            "recipe":{"cycle":{
                "enabled":true,"category":"crafting","energy_required":1,
                "ingredients":[{"type":"fluid","name":"f","amount":1,"temperature":inlet}],
                "results":[{"type":"fluid","name":"f","amount":1,"temperature":0.125},
                           {"type":"item","name":"product","amount":1}]
            }}
        }))
        .unwrap();
        for key in [&item, &returned] {
            let rows = suggest_for_flow(&store, key.clone());
            assert_eq!(rows.iter().any(|s| s.name == "cycle"), valid, "{key:?}");
            if valid {
                assert!(pick(&rows, "cycle", "producer").is_some());
            }
        }
    }
}

#[test]
fn selecting_a_transfer_preserves_the_exact_inventory_and_item_quality() {
    use metatorio_core::process::{orbital_drop, orbital_export};
    use metatorio_runtime::{
        Runtime,
        factorio::{self, processes::*},
    };

    let site = Location::planet("nauvis").named("dock");
    let stock = |lane: &str| Resource {
        location: Some(site.clone()),
        flow: DualVar::item(IdWithQuality::new("plate", "rare")),
        dimensions: Dimensions::new([DimensionValue {
            axis: ResourceId::new("freight", 1, "lane").unwrap(),
            member: lane.into(),
        }])
        .unwrap(),
    };
    let incoming = stock("in");
    let outgoing = stock("out");
    let ordinary = Resource {
        flow: DualVar::item("plate".into()),
        ..outgoing.clone()
    };
    let stamp = Resource {
        flow: DualVar::item("stamp".into()),
        ..incoming.clone()
    };
    let mut app = ecs_app::App::new().add(factorio::install).add(install);
    let host = site.clone();
    let input = incoming.dimensions.clone();
    let output = outgoing.dimensions.clone();
    let fee = ordinary.clone();
    let byproduct = Resource {
        location: None,
        ..stamp.clone()
    };
    app.provide::<Provider>(compiled_provider(
        "freight",
        1,
        "Freight",
        "Same dock",
        move |_| {
            Ok(vec![Declaration {
                id: "move".into(),
                title: "换道".into(),
                facets: vec![],
                process: Process {
                    ports: vec![(fee.clone(), -1.), (byproduct.clone(), 1.)],
                    route: Some(ItemRoute {
                        rate: 1.,
                        fixed: Some(FixedPair {
                            host: host.clone(),
                            peer: host.clone(),
                        }),
                        input: RoutePort {
                            end: RouteEnd::Peer,
                            dimensions: input.clone(),
                        },
                        output: RoutePort {
                            end: RouteEnd::Host,
                            dimensions: output.clone(),
                        },
                        lift: None,
                        charges: Default::default(),
                    }),
                    ..Default::default()
                },
            }])
        },
    ));
    let runtime = Runtime::with_games(app.try_finish(Games::assemble).unwrap()).unwrap();
    let store = PrototypeStore::load_with(
        &json!({
            "planet":{"nauvis":{}}, "item":{"plate":{"stack_size":10},"stamp":{"stack_size":10}},
            "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}
        }),
        |b| runtime.catalog_passes().attach(b),
    )
    .unwrap();

    let take = suggest_for_flow(&store, incoming.clone());
    assert!(pick(&take, "freight/move@1", "consumer").is_some());
    assert!(pick(&take, "freight/move@1", "producer").is_none());
    assert!(suggest_for_flow(&store, stock("other")).is_empty());
    let mut elsewhere = outgoing.clone();
    elsewhere.location = Some(Location::planet("nauvis"));
    assert!(suggest_for_flow(&store, elsewhere).is_empty());
    let put = suggest_for_flow(&store, outgoing.clone());
    let transfer = pick(&put, "freight/move@1", "producer").unwrap();
    // The same choice delivering a normal plate also takes a normal plate
    // from that exact inventory. It cannot be recommended as a supplier.
    let recycle = suggest_for_flow(&store, ordinary.clone());
    assert!(pick(&recycle, "freight/move@1", "producer").is_none());
    let turnover = pick(&recycle, "freight/move@1", "return").unwrap();

    // A stamp is made at the input every time the dock transfers anything.
    // Sending that very stamp returns it, sending a plate leaves it for sale.
    let local = suggest_for_flow(&store, stamp.clone());
    let send_stamp = pick(&local, "freight/move@1", "return").unwrap();
    let make_stamp = pick(&local, "freight/move@1", "producer").unwrap();
    assert_eq!(send_stamp.matched_end, Some(RouteEnd::Peer));
    assert_eq!(make_stamp.matched_end, Some(RouteEnd::Host));
    assert_eq!(make_stamp.host.as_ref(), Some(&site));

    let peer = Location::orbit("nauvis").named("north");
    let cargo = Resource::new(peer, outgoing.flow.clone());
    let routes = suggest_for_flow(&store, cargo.clone());
    let export = pick(&routes, &orbital_export().to_string(), "producer").unwrap();
    assert_eq!(export.matched_end, Some(RouteEnd::Peer));
    assert!(export.host.is_none());
    assert!(pick(&routes, &orbital_drop().to_string(), "consumer").is_some());

    let page = replay_at(
        runtime,
        store,
        &site,
        &[transfer, export, turnover, send_stamp, make_stamp],
    );
    let rates = |i: usize| page.mechanics[i].expansion.flows.as_ref().unwrap();
    assert!(rates(0).contains(&(incoming, -1.)));
    assert!(rates(0).contains(&(outgoing, 1.)));
    assert!(rates(1).contains(&(cargo, 1.)));
    assert!(!rates(2).iter().any(|(r, _)| r == &ordinary));
    assert_eq!(page.mechanics[2].expansion.returns, [(ordinary, -1., 1.)]);
    assert_eq!(
        page.mechanics[3].expansion.returns,
        [(stamp.clone(), -1., 1.)]
    );
    assert!(rates(4).contains(&(stamp, 1.)));
    assert!(rates(4).contains(&(
        Resource {
            flow: DualVar::item("plate".into()),
            ..stock("in")
        },
        -1.
    )));
}

fn replay_at(
    mut runtime: metatorio_runtime::Runtime,
    store: PrototypeStore,
    fallback: &Location,
    offers: &[&Suggestion],
) -> metatorio_runtime::universe::UniversePreview {
    runtime
        .import_document_value(json!({
            "schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories"]},
            "projects":[{"id":1, "context_id":"catalog", "scopes":[{"id":2}]}]
        }))
        .unwrap();
    runtime.install_context("catalog".into(), store).unwrap();
    let (p, f) = (ProjectId(1), FactoryId(2));
    for offer in offers {
        let host = offer.host.as_ref().unwrap_or(fallback);
        runtime
            .dispatch(AppMessage::edit(
                p,
                f,
                offer.preset.clone().at(Some(host.clone())),
            ))
            .unwrap();
    }
    runtime.solve_snapshot_inputs(p, f).unwrap().preview()
}

#[test]
fn overlapping_ports_can_return_or_supply_by_changing_site_or_grade() {
    use metatorio_runtime::{
        Runtime,
        factorio::{self, processes::*},
    };
    let home = Location::planet("nauvis");
    let away = Location::planet("vulcanus");
    let stamp = DualVar::item("stamp".into());
    let wanted = Resource::new(home.clone(), stamp.clone());
    let source = Resource::from(stamp.clone());
    let sink = wanted.clone();
    let pair = FixedPair {
        host: home.clone(),
        peer: away.clone(),
    };
    let mut app = ecs_app::App::new().add(factorio::install).add(install);
    app.provide::<Provider>(compiled_provider("press", 1, "Press", "Stamp", move |_| {
        Ok(vec![
            Declaration {
                id: "collect".into(),
                title: "收集".into(),
                facets: vec![],
                process: Process {
                    ports: vec![(source.clone(), -1.), (sink.clone(), 1.)],
                    ..Default::default()
                },
            },
            Declaration {
                id: "issue".into(),
                title: "签发".into(),
                facets: vec![],
                process: Process {
                    ports: vec![(source.clone(), 1.)],
                    route: Some(ItemRoute {
                        rate: 1.,
                        fixed: Some(pair.clone()),
                        input: RouteEnd::Host.into(),
                        output: RouteEnd::Peer.into(),
                        lift: None,
                        charges: Default::default(),
                    }),
                    ..Default::default()
                },
            },
        ])
    }));
    let runtime = Runtime::with_games(app.try_finish(Games::assemble).unwrap()).unwrap();
    let store = PrototypeStore::load_with(
        &json!({
            "planet":{"nauvis":{},"vulcanus":{}}, "item":{"stamp":{"stack_size":10}},
            "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}
        }),
        |b| runtime.catalog_passes().attach(b),
    )
    .unwrap();
    let offers = suggest_for_flow(&store, wanted.clone());
    let mut rows = Vec::new();
    for name in ["press/collect@1", "press/issue@1"] {
        rows.push(pick(&offers, name, "return").unwrap());
        rows.push(pick(&offers, name, "producer").unwrap());
        assert!(pick(&offers, name, "consumer").is_none());
    }
    let page = replay_at(runtime, store, &home, &rows);
    for pair in page.mechanics.chunks_exact(2) {
        assert_eq!(pair[0].expansion.returns, [(wanted.clone(), -1., 1.)]);
        assert!(
            pair[1]
                .expansion
                .flows
                .as_ref()
                .unwrap()
                .contains(&(wanted.clone(), 1.))
        );
    }
    let flows = |i: usize| page.mechanics[i].expansion.flows.as_ref().unwrap();
    assert!(flows(1).contains(&(Resource::new(away.clone(), stamp), -1.)));
    let rare = DualVar::item(IdWithQuality::new("stamp", "rare"));
    assert!(flows(3).contains(&(Resource::new(home, rare.clone()), -1.)));
    assert!(flows(3).contains(&(Resource::new(away, rare), 1.)));
}

#[test]
fn returned_catalysts_never_claim_a_net_source_or_sink() {
    use metatorio_core::Process;
    use metatorio_data::store::PrototypeCatalog;
    use metatorio_runtime::{
        Runtime,
        factorio::{
            self,
            processes::{self, Mechanism},
        },
    };

    struct Screen;
    impl Mechanism for Screen {
        type Choice = String;
        type Output = Process;
        fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<String>, String> {
            Ok(["neutral", "enrich", "exhaust", "scrub"]
                .map(String::from)
                .into())
        }
        fn expand(&self, _: &PrototypeCatalog, id: &Self::Choice) -> Result<Process, String> {
            let pollution = DualVar::pollution("pollution".into());
            if id == "scrub" {
                return Ok(Process {
                    machine: Some("screen".into()),
                    watts: 50.,
                    ports: vec![(pollution, -0.25)],
                    ..Default::default()
                });
            }
            let returns = match id.as_str() {
                "neutral" => 2.,
                "enrich" => 3.,
                "exhaust" => 1.,
                _ => return Err(id.into()),
            };
            let die = DualVar::item("die".into());
            Ok(Process {
                machine: Some("screen".into()),
                watts: 25.,
                ports: vec![
                    (die.clone(), -2.),
                    (die, returns),
                    (steam(165), 1.),
                    (pollution.clone(), -1.),
                    (pollution, returns * 0.5),
                ],
                ..Default::default()
            })
        }
    }

    let mut app = ecs_app::App::new().add(factorio::install).add(install);
    app.provide::<Provider>(processes::provider(
        "screen",
        1,
        "Screen",
        "Net changes and internal returns",
        Screen,
    ));
    let rt = Runtime::with_games(app.try_finish(Games::assemble).unwrap()).unwrap();
    let store = PrototypeStore::load_with(
        &json!({
            "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
            "planet":{"nauvis":{}},
            "airborne-pollutant":{"pollution":{}},
            "container":{"screen":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}},
            "item":{"die":{"stack_size":1}},
            "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}}
        }),
        |b| rt.catalog_passes().attach(b),
    )
    .unwrap();
    let mut expected = [
        ("neutral", "return"),
        ("enrich", "producer"),
        ("exhaust", "consumer"),
    ]
    .into_iter();
    let catalog = rt.games().select::<Recommendations>(None).unwrap();
    (catalog.provider)(&store, DualVar::item("die".into()).into(), &mut |choice: Suggestion| {
        let (id, role) = expected.next().expect("unexpected extra mode");
        assert_eq!(choice.name, format!("screen/{id}@1"));
        assert_eq!(choice.role, role);
        assert!(
            matches!(choice.preset.fields.as_slice(), [Field::Select(SelectionEdit::Process(key))] if key.id==id)
        );
        assert!(choice.note.as_deref().unwrap().contains("返还"));
    }).unwrap();
    assert!(expected.next().is_none());
    assert!(
        suggest_for_flow(
            &store,
            DualVar::item(IdWithQuality {
                id: "die".into(),
                quality: "rare".into()
            })
        )
        .is_empty()
    );
    let cold = suggest_for_flow(&store, steam(120));
    assert_eq!(cold.len(), 3);
    assert!(
        cold.iter()
            .all(|s| s.role == "producer" && s.note.as_deref().unwrap().contains("降温"))
    );
    assert!(suggest_for_flow(&store, steam(200)).is_empty());
    assert!(suggest_for_flow(&store, DualVar::electricity()).is_empty());
    assert!(suggest_for_flow(&store, DualVar::pollution("spores".into())).is_empty());

    let pollution = DualVar::pollution("pollution".into());
    let points = suggest_for_flow(&store, pollution.clone());
    assert_eq!(points.len(), 4);
    let rows = [
        ("scrub", "consumer"),
        ("neutral", "return"),
        ("enrich", "producer"),
        ("exhaust", "consumer"),
    ]
    .map(|(id, role)| pick(&points, &format!("screen/{id}@1"), role).unwrap());
    replay_on(rt, store, &rows, |suggestion, row, flow| {
        assert_eq!(row.machine.unwrap().id, "screen");
        let expected = match suggestion.name.as_str() {
            "screen/scrub@1" => -0.25,
            "screen/neutral@1" => 0.,
            "screen/enrich@1" => 0.5,
            "screen/exhaust@1" => -0.5,
            _ => unreachable!(),
        };
        assert_eq!(flow.get(&pollution).copied().unwrap_or_default(), expected);
    });
}
