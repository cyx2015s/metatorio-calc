use metatorio_core::mechanic::MechanicKind;
#[cfg(feature = "highs")]
use metatorio_core::{Accessibility, BeaconConfig, IdWithQuality, ModuleConfig};
use metatorio_core::{AccessibilityOptions, Accessible, Context, GameState, LocalActivity};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
#[cfg(feature = "highs")]
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    AutoBeaconPlan, ExternalInputId, FactoryId, MechanicId, ProjectId, TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ApplicationAction, FactoryContextAction, HistoryAction, Milestone,
    PlanningAction, ProjectAction, ProjectDocument, ProjectSettings, ScopeAction, SettingAction,
    TargetAction, editor, settings,
};
use metatorio_solver::LpSolver;

use metatorio_factorio_candidates::{EnumerateOptions, enumerate_all};
use metatorio_runtime::*;
use serde_json::{Value, json};

#[path = "../../../tests/support/factorio.rs"]
mod factorio;
#[cfg(feature = "highs")]
#[path = "../../../tests/support/order.rs"]
mod order;
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

fn fixture() -> Value {
    let mut dump = json!({
        "item": {
            "ore": {}, "gear": {}, "red": {},
            "seed": {"plant_result": "plant", "default_import_location": "nauvis"},
            "food": {"spoil_ticks": 60, "spoil_result": "ore"},
            "coal": {"fuel_value": "1MJ", "fuel_categories": ["chemical"]},
            "satellite": {"stack_size": 1, "rocket_launch_products": [{"name": "red", "amount": 1}]}
        },
        "fluid": {"water": {"default_temperature": 15}, "steam": {"default_temperature": 15, "max_temperature": 500}},
        "quality": {"normal": {"level": 0, "order": "a", "next": "legendary"}, "legendary": {"level": 5, "order": "b"}},
        "lab": {"lab": {"inputs": ["red"]}},
        "plant": {"plant": {"growth_ticks": 60, "surface_conditions": [{"property": "gravity", "min": 1}]}},
        "tile": {"water": {"fluid": "water"}, "lava": {"destroys_dropped_items": true}},
        "planet": {
            "nauvis": {"surface_properties": {"gravity": 10, "pressure": 1000}, "map_gen_settings": {
                "autoplace_settings": {"tile": {"settings": {"water": {}, "lava": {}}}}
            }},
            "airless": {"surface_properties": {"gravity": 0, "pressure": 0}, "map_gen_settings": {
                "autoplace_settings": {"tile": {"settings": {"water": {}, "lava": {}}}}
            }}
        },
        "surface": {"space-platform": {"surface_properties": {"gravity": 0, "pressure": 0}}},
        "offshore-pump": {"pump": {"pumping_speed": 1, "energy_source": {"type": "void"}}},
        "resource": {"ore-node": {"minable": {"mining_time": 1, "result": "ore"}}},
        "recipe": {"gear": {"enabled": true, "energy_required": 1, "ingredients": [{"type": "item", "name": "ore", "amount": 1}], "results": [{"type": "item", "name": "gear", "amount": 1}]}},
        "beacon": {"beacon": {"distribution_effectivity": 1, "module_slots": 2, "allowed_effects": ["speed"]}},
        "rocket-silo": {"silo": {"to_be_inserted_to_rocket_inventory_size": 1, "surface_conditions": [{"property": "pressure", "min": 1}]}}
    });
    for (name, speed) in [("fast", 100), ("slow", 1)] {
        dump["assembling-machine"][name] = json!({
            "crafting_speed": speed, "crafting_categories": ["crafting"],
            "allowed_effects": ["speed"],
            "energy_usage": "0J", "energy_source": {"type": "void"}
        });
        dump["mining-drill"][format!("{name}-drill")] = json!({"mining_speed": speed, "resource_categories": ["basic-solid"], "energy_usage": "0J", "energy_source": {"type": "void"}});
    }
    for (name, condition) in [
        ("ground", json!({"property": "pressure", "min": 1})),
        ("space", json!({"property": "pressure", "max": 0})),
    ] {
        let conditions = json!([condition]);
        dump["generator"][format!("{name}-generator")] = json!({"surface_conditions": conditions, "fluid_box": {"filter": "steam"}, "maximum_temperature": 500, "fluid_usage_per_tick": 1});
        dump["boiler"][format!("{name}-boiler")] = json!({"surface_conditions": conditions, "mode": "output-to-separate-pipe", "target_temperature": 165, "fluid_box": {"filter": "water"}, "output_fluid_box": {"filter": "steam"}});
        dump["reactor"][format!("{name}-reactor")] = json!({
            "surface_conditions": conditions,
            "heat_buffer": {"connections": [{"position":[0,0],"direction":0}]}
        });
        dump["solar-panel"][format!("{name}-panel")] =
            json!({"surface_conditions": conditions, "production": "60kW"});
        dump["accumulator"][format!("{name}-accumulator")] = json!({"surface_conditions": conditions, "energy_source": {"type": "electric", "buffer_capacity": "5MJ"}});
    }
    dump
}

fn options(planet: Option<&str>, surface: Option<&str>) -> EnumerateOptions {
    EnumerateOptions {
        ignore_surface_conditions: false,
        alternative_count: Some(1),
        machine_preferences: vec![],
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: planet.map(str::to_owned),
        surface: surface.map(str::to_owned),
        accessibility: None,
    }
}

fn enumerate(store: &PrototypeStore, options: &EnumerateOptions) -> Vec<LocalActivity> {
    let game = GameState::default();
    enumerate_all(store, &Context::new(store, &game), options)
}

fn uses_machine(kind: MechanicKind, id: &str) -> impl Fn(&LocalActivity) -> bool + '_ {
    move |row| row.kind() == kind && row.components().machine.is_some_and(|m| m.id == id)
}

#[cfg(feature = "highs")]
fn offshore(row: &LocalActivity) -> bool {
    row.components()
        .process
        .is_some_and(|key| key.provider == metatorio_core::process::offshore::ID)
}

#[cfg(feature = "highs")]
#[test]
fn script_only_heat_buffers_never_supply_the_network_even_with_surface_checks_off() {
    let reactor = |ports: Value| {
        json!({"consumption":"1GW","energy_source":{"type":"void"},
            "heat_buffer":{"max_temperature":100000,"max_transfer":"1GW",
                "specific_heat":"1MJ","connections":ports}})
    };
    let store = PrototypeStore::load(&json!({
        "reactor":{
            "empty-map": reactor(json!({})),
            "empty-array": reactor(json!([])),
            "connected": reactor(json!([{"position":[0,0],"direction":0}]))
        }
    }))
    .unwrap();
    for ignore in [false, true] {
        let mut opts = options(None, None);
        opts.ignore_surface_conditions = ignore;
        let reactors: Vec<_> = enumerate(&store, &opts)
            .into_iter()
            .filter(|m| m.kind() == MechanicKind::Reactor)
            .map(|m| m.components().machine.unwrap().id.clone())
            .collect();
        assert_eq!(reactors, ["connected"]);
    }
}

#[cfg(feature = "highs")]
#[test]
fn platform_does_not_inherit_ground_tiles_mines_plants_or_silos() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let ground = enumerate(&store, &options(Some("nauvis"), None));
    for predicate in [
        offshore as fn(&LocalActivity) -> bool,
        |m| m.kind() == MechanicKind::TileDispose,
        |m| m.kind() == MechanicKind::Mining,
        |m| m.kind() == MechanicKind::Plant,
        |m| m.kind() == MechanicKind::ItemLaunch,
    ] {
        assert!(ground.iter().any(predicate));
    }
    for planet in [Some("nauvis"), None] {
        let space = enumerate(&store, &options(planet, Some("space-platform")));
        assert!(!space.iter().any(|m| matches!(
            m.kind(),
            MechanicKind::Process
                | MechanicKind::TileDispose
                | MechanicKind::Mining
                | MechanicKind::Plant
                | MechanicKind::ItemLaunch
        )));
        assert!(space.iter().any(|m| m.kind() == MechanicKind::Spoil));
        assert!(space.iter().any(|m| m.kind() == MechanicKind::ItemFuel));
        assert!(
            space
                .iter()
                .any(|m| m.kind() == MechanicKind::VirtualScience)
        );
    }
    // 零重力的普通星球仍有地面，不能用 gravity/pressure=0 一刀切。
    let airless = enumerate(&store, &options(Some("airless"), None));
    assert!(airless.iter().any(offshore));
    assert!(airless.iter().any(|m| m.kind() == MechanicKind::Mining));
    assert!(!airless.iter().any(|m| m.kind() == MechanicKind::Plant));
}

#[cfg(feature = "highs")]
#[test]
fn ignoring_surface_conditions_relaxes_both_prototype_and_tile_filters() {
    let mut dump = fixture();
    let ground_only = json!([{"property": "pressure", "min": 20}]);
    dump["recipe"]["gear"]["surface_conditions"] = ground_only.clone();
    dump["assembling-machine"]["fast"]["tile_buildability_rules"] =
        json!([{"required_tiles":{"layers":{"unobtainable-floor":true}}}]);
    dump["resource"]["ore-node"]["surface_conditions"] = ground_only.clone();
    dump["offshore-pump"]["pump"]["surface_conditions"] = ground_only;
    dump["tile"]["unobtainable-water"] = json!({"fluid":"water"});
    dump["item"]["seed"]["default_import_location"] = json!("airless");
    let store = PrototypeStore::load(&dump).unwrap();
    let mut opts = options(Some("nauvis"), Some("space-platform"));
    let strict = enumerate(&store, &opts);
    assert!(!strict.iter().any(|m| matches!(
        m.kind(),
        MechanicKind::Recipe
            | MechanicKind::Mining
            | MechanicKind::Plant
            | MechanicKind::ItemLaunch
            | MechanicKind::Process
    )));
    opts.ignore_surface_conditions = true;
    let pooled = enumerate(&store, &opts);
    assert!(
        pooled
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "fast"))
    );
    assert!(pooled.iter().any(|m| m.kind() == MechanicKind::Mining));
    assert!(pooled.iter().any(|m| m.kind() == MechanicKind::Plant));
    assert!(pooled.iter().any(|m| m.kind() == MechanicKind::ItemLaunch));
    assert!(pooled.iter().any(|m| {
        m.components()
            .process
            .and_then(metatorio_core::process::offshore::Choice::from_key)
            .is_some_and(|c| c.tile == "unobtainable-water")
    }));
    assert!(
        pooled
            .iter()
            .any(uses_machine(MechanicKind::Generator, "ground-generator"))
    );
    opts.accessibility = Some(Accessibility::default());
    assert!(!enumerate(&store, &opts).iter().any(|m| matches!(
        m.kind(),
        MechanicKind::Recipe
            | MechanicKind::Mining
            | MechanicKind::Plant
            | MechanicKind::Process
            | MechanicKind::ItemLaunch
            | MechanicKind::Generator
    )));
}

#[cfg(feature = "highs")]
#[test]
fn accessible_machines_are_selected_before_truncation_and_locked_fallback_is_removed() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let mut opts = options(Some("nauvis"), None);
    opts.machine_preferences = vec![
        IdWithQuality::new("fast", "normal"),
        IdWithQuality::new("fast-drill", "normal"),
    ];
    opts.accessibility = Some(metatorio_core::compute_accessibility(
        &store,
        &AccessibilityOptions {
            forced_accessible: ["slow", "slow-drill", "pump"]
                .into_iter()
                .map(|name| Accessible::entity(name.into()))
                .collect(),
            ..Default::default()
        },
    ));
    opts.enumerate_beacons = vec![AutoBeaconPlan {
        strategy: Default::default(),
        module_config: ModuleConfig {
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "normal"),
                ..Default::default()
            }],
            ..Default::default()
        },
    }];
    let candidates = enumerate(&store, &opts);
    let recipes: Vec<_> = candidates
        .iter()
        .filter(|m| m.kind() == MechanicKind::Recipe)
        .map(LocalActivity::components)
        .collect();
    assert_eq!(recipes.len(), 1);
    assert_eq!(recipes[0].machine.unwrap().id, "slow");
    assert!(
        recipes[0].modules.unwrap().beacons.is_empty(),
        "未解锁的塔不应绕过可达性"
    );
    assert!(
        candidates
            .iter()
            .any(uses_machine(MechanicKind::Mining, "slow-drill"))
    );
    opts.accessibility = Some(Accessibility::default());
    assert!(!enumerate(&store, &opts).iter().any(|m| matches!(
        m.kind(),
        MechanicKind::Recipe | MechanicKind::Mining | MechanicKind::Process
    )));
}

#[cfg(feature = "highs")]
#[test]
fn energy_equipment_and_launch_infrastructure_obey_surface_and_accessibility() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let opts = options(Some("nauvis"), Some("space-platform"));
    let candidates = enumerate(&store, &opts);
    let mut checked = std::collections::BTreeSet::new();
    for candidate in candidates {
        let fields = candidate.components();
        let kind = match fields.kind {
            MechanicKind::Generator => "generator",
            MechanicKind::Boiler => "boiler",
            MechanicKind::Reactor => "reactor",
            MechanicKind::Solar => {
                assert!(
                    fields.accumulator.unwrap().id.is_empty(),
                    "轨道不应要求蓄电器"
                );
                "solar"
            }
            _ => continue,
        };
        checked.insert(kind);
        let name = &fields.machine.unwrap().id;
        assert!(name.starts_with("space-"), "{name}");
    }
    assert_eq!(
        checked,
        ["generator", "boiler", "reactor", "solar"]
            .into_iter()
            .collect()
    );
    let mut dump = fixture();
    dump["rocket-silo"]["silo"]["surface_conditions"] = json!([{"property": "pressure", "max": 0}]);
    let modded = PrototypeStore::load(&dump).unwrap();
    assert!(
        enumerate(&modded, &opts)
            .iter()
            .any(|m| m.kind() == MechanicKind::ItemLaunch),
        "发射井原型允许时保留模组平台发射能力"
    );
    let mut locked = opts;
    locked.accessibility = Some(Accessibility::default());
    assert!(!enumerate(&modded, &locked).iter().any(|m| matches!(
        m.kind(),
        MechanicKind::ItemLaunch
            | MechanicKind::Generator
            | MechanicKind::Boiler
            | MechanicKind::Reactor
            | MechanicKind::Solar
    )));
}

#[cfg(feature = "highs")]
#[test]
fn mining_candidates_are_not_duplicated_by_product_quality_limit() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let mut opts = options(Some("nauvis"), None);
    let count = |opts: &EnumerateOptions| {
        enumerate(&store, opts)
            .iter()
            .filter(|m| m.kind() == MechanicKind::Mining)
            .count()
    };
    assert_eq!(count(&opts), 1);
    opts.quality_limit = 1;
    assert_eq!(count(&opts), 1);
}

#[cfg(feature = "highs")]
#[test]
fn disposal_covers_the_quality_range_without_duplicating_equivalent_tiles() {
    let mut dump = fixture();
    // Nauvis already has lava. A second eligible tile has identical flow and cost.
    dump["tile"]["water"]["destroys_dropped_items"] = json!(true);
    let store = PrototypeStore::load(&dump).unwrap();
    let mut opts = options(Some("nauvis"), None);
    let qualities = |opts: &EnumerateOptions| {
        enumerate(&store, opts)
            .into_iter()
            .filter(|m| m.kind() == MechanicKind::TileDispose)
            .filter_map(|m| {
                m.components()
                    .item
                    .filter(|i| i.id == "gear")
                    .map(|i| i.quality.clone())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(qualities(&opts), ["normal"]);
    opts.quality_limit = 1;
    for major in 0..=1 {
        opts.major_quality = major;
        assert_eq!(qualities(&opts), ["normal", "legendary"]);
    }
}

#[cfg(feature = "highs")]
#[test]
fn strict_sink_disposes_the_coproduct_at_its_own_quality_in_both_scopes() {
    use metatorio_core::{DualVar, Location};
    let dump = json!({
        "quality":{"normal":{"level":0, "next":"legendary"}, "legendary":{"level":5}},
        "tile":{"lava":{"destroys_dropped_items":true}},
        "planet":{"nauvis":{"map_gen_settings":{
            "autoplace_settings":{"tile":{"settings":{"lava":{}}}}
        }}},
        "item":{
            "ore":{"stack_size":10,"weight":1000}, "gear":{"stack_size":10,"weight":1000},
            "slag":{"stack_size":10,"weight":1000}
        },
        "recipe":{"gear":{"enabled":true, "energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1},{"type":"item","name":"slag","amount":2}]
        }},
        "assembling-machine":{"press":{
            "crafting_speed":1, "crafting_categories":["crafting"], "collision_box":[[0,0],[1,1]],
            "energy_usage":"0W", "energy_source":{"type":"void"}
        }}
    });
    let here = Location::planet("nauvis");
    let ore = DualVar::item(IdWithQuality::new("ore", "legendary"));
    let gear = DualVar::item(IdWithQuality::new("gear", "legendary"));
    let mut rt = Runtime::from_document(serde_json::from_value(json!({"projects":[{
        "id":1, "context_id":"tiles", "settings":{"all_accessible":true, "major_quality":"normal"},
        "planning":{"preserve_existing_mechanics":false},
        "factories":[{"id":2, "settings":{"planet":"nauvis"}, "strict_sink":true,
            "external_inputs":[{"id":4,"flow":ore,"penalty":2.}],
            "targets":[{"id":5,"flow":gear,"amount":1.}]}],
        "universes":[{"id":3, "strict_sink":true,
            "external_inputs":[{"id":6,"flow":metatorio_core::Resource::new(here.clone(),ore),"penalty":2.}],
            "targets":[{"id":7,"flow":metatorio_core::Resource::new(here.clone(),gear),"amount":1.}]}]
    }]})).unwrap())
    .unwrap();
    rt.install_context("tiles".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    let p = ProjectId(1);
    let f = FactoryId(2);
    let u = FactoryId(3);
    // One legendary ore, a normal 1x1 press and two legendary slag per second.
    let expected = 2. + 1. + 2. / 16.;
    rt.auto_plan(p, f).unwrap();
    rt.auto_plan(p, u).unwrap();
    let slag = IdWithQuality::new("slag", "legendary");
    for (scope, location) in [(f, None), (u, Some(&here))] {
        assert!(rt.state().read_scope(p, scope).unwrap().rows().any(|row| {
            row.enabled && row.location == location && {
                let m = row.content;
                m.kind == MechanicKind::TileDispose
                    && m.tile.is_some_and(|tile| tile == "lava")
                    && m.item == Some(&slag)
            }
        }));
    }
    let SolveStatus::Solved { cost, .. } = rt.solve(p, f).unwrap().status else {
        panic!("factory cannot replay its disposal");
    };
    assert!((cost - expected).abs() < 1e-7, "{cost}");
    let SolveStatus::Solved { cost, .. } = rt.solve(p, u).unwrap().status else {
        panic!("universe cannot replay its disposal");
    };
    assert!((cost - expected).abs() < 1e-7, "{cost}");
}

#[cfg(feature = "highs")]
#[test]
fn resources_and_plants_obey_their_own_surface_conditions() {
    let mut dump = fixture();
    dump["resource"]["ore-node"]["surface_conditions"] =
        json!([{"property": "pressure", "min": 1}]);
    let store = PrototypeStore::load(&dump).unwrap();
    let airless = enumerate(&store, &options(Some("airless"), None));
    assert!(
        !airless
            .iter()
            .any(|m| matches!(m.kind(), MechanicKind::Mining | MechanicKind::Plant))
    );
    let ground = enumerate(&store, &options(Some("nauvis"), None));
    assert!(ground.iter().any(|m| m.kind() == MechanicKind::Mining));
    assert!(ground.iter().any(|m| m.kind() == MechanicKind::Plant));
}

#[cfg(feature = "highs")]
#[test]
fn locking_the_seed_recipe_still_allows_imports_but_locking_the_plant_stops_growth() {
    use metatorio_core::DualVar;
    use order::{F, P, U};
    use planner::PlanMode;

    // Nauvis tree loop with a shorter growing time. Replanting uses two
    // of four wood, so a steady 2 wood/s needs no purchases.
    let data = json!({
        "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
        "item":{"wood":{"stack_size":100},
            "seed":{"stack_size":100,"plant_result":"tree","default_import_location":"nauvis"}},
        "plant":{"tree":{"growth_ticks":60,"minable":{"mining_time":0.5,
            "results":[{"type":"item","name":"wood","amount":4}]}}},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"}}},
        "recipe":{"seed":{"enabled":true,"energy_required":2,
            "ingredients":[{"type":"item","name":"wood","amount":2}],
            "results":[{"type":"item","name":"seed","amount":1}]}}
    });
    let seed = DualVar::item("seed".into());
    let wood = DualVar::item("wood".into());
    let mut project = order::project(
        "trees",
        [([TargetId(4), TargetId(5)], wood.clone(), 2.)],
        [
            ([ExternalInputId(6), ExternalInputId(7)], seed.clone(), 50.),
            ([ExternalInputId(8), ExternalInputId(9)], wood.clone(), 100.),
        ],
    );
    project.settings.solver = LpSolver::Highs;
    project.settings.all_accessible = false;
    project.settings.milestones.push(Milestone {
        node: Accessible::entity("press".into()),
        unlocked: true,
    });
    let lock = |node| AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::AddMilestone {
            node,
            unlocked: false,
        },
    };
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = order::install(&data, project.clone());
        mode.install(&mut rt);
        let check = |rt: &mut Runtime, rows: usize, expected: &[(&DualVar, f64)]| {
            for scope in [F, U] {
                let solved = rt.auto_plan(P, scope).unwrap();
                assert_eq!(rt.state().read_scope(P, scope).unwrap().len(), rows);
                let supplies: Vec<_> = solved
                    .report
                    .supplies
                    .iter()
                    .map(|s| (&s.resource.flow, s.amount))
                    .collect();
                assert_eq!(supplies, expected, "{scope:?} {mode:?}");
            }
        };
        check(&mut rt, 2, &[]);
        rt.dispatch(lock(Accessible::recipe("seed".into())))
            .unwrap();
        check(&mut rt, 1, &[(&seed, 0.5)]);
        rt.dispatch(lock(Accessible::entity("tree".into())))
            .unwrap();
        check(&mut rt, 0, &[(&wood, 2.)]);
    }
}

#[cfg(feature = "highs")]
#[test]
fn vanilla_planets_keep_their_ground_resources_out_of_orbit_candidates() {
    for planet in ["nauvis", "vulcanus", "gleba"] {
        let space = enumerate(
            &factorio::VANILLA,
            &options(Some(planet), Some("space-platform")),
        );
        assert!(
            !space.iter().any(|m| matches!(
                m.kind(),
                MechanicKind::Process
                    | MechanicKind::Mining
                    | MechanicKind::Plant
                    | MechanicKind::ItemLaunch
            )),
            "{planet}"
        );
        assert!(
            space
                .iter()
                .any(uses_machine(MechanicKind::Recipe, "crusher"))
        );
        assert!(
            space
                .iter()
                .any(|m| m.components().tile.is_some_and(|t| t == "empty-space"))
        );
        assert!(
            !space
                .iter()
                .any(|m| m.components().tile.is_some_and(|t| t != "empty-space"))
        );
        assert!(space.iter().any(|m| m.kind() == MechanicKind::Solar));
    }
}

#[cfg(feature = "highs")]
#[test]
fn planning_cannot_pump_planet_water_in_orbit_but_preserves_explicit_manual_exceptions() {
    let mut runtime = Runtime::new();
    runtime
        .install_context("test".into(), PrototypeStore::load(&fixture()).unwrap())
        .unwrap();
    runtime.set_active_context(Some("test".into()));
    let created = runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "test".into(),
        }))
        .unwrap()
        .created;
    let project = created.projects[0];
    let factory = created.single_factory().unwrap();
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<settings::fields::AllAccessible>(true),
        })
        .unwrap();
    runtime
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::AddFactory {
                name: "test".into(),
            },
        })
        .unwrap();
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::Target(TargetAction::add(
                metatorio_core::DualVar::fluid("water".into(), [15.into(); 2]),
                1.0,
            )),
        ))
        .unwrap();
    assert!(matches!(
        runtime.auto_plan(project, factory).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::Context(FactoryContextAction::SetSurface {
                surface: Some("space-platform".into()),
            }),
        ))
        .unwrap();
    assert!(
        runtime.auto_plan(project, factory).is_err(),
        "不能把下方星球的水凭空搬上平台"
    );
    let before = runtime.state().read_snapshot().export_document();
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<settings::fields::IgnoreSurfaceConditions>(true),
        })
        .unwrap();
    let snapshot = runtime.factory_snapshot(project, factory).unwrap();
    let (mechanics, _) = snapshot.plan(|_| {}).unwrap();
    assert!(mechanics.iter().any(|row| {
        row.components()
            .process
            .and_then(metatorio_core::process::offshore::Choice::from_key)
            .is_some()
    }));
    runtime
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    assert_eq!(runtime.state().read_snapshot().export_document(), before);
    assert!(!snapshot.current(&runtime));
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<settings::fields::PreserveExistingMechanics>(true),
        })
        .unwrap();
    assert!(
        matches!(
            runtime.auto_plan(project, factory).unwrap().status,
            SolveStatus::Solved { .. }
        ),
        "保留手动机制是显式环境例外"
    );
}

#[cfg(feature = "highs")]
#[test]
fn only_a_platform_generates_edge_disposal_but_manual_previews_can_be_hypothetical() {
    use metatorio_core::{DualVar, Location, TileDisposeMechanic};
    let mut dump = fixture();
    dump["tile"]["lava"] = json!({});
    dump["tile"]["empty-space"] = json!({});
    // Even zero gravity and a similarly named ground tile do not give a
    // planet the platform's implicit ability to eject items.
    dump["planet"]["airless"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"]["empty-space"] =
        json!({});
    let store = PrototypeStore::load(&dump).unwrap();
    for ignore in [false, true] {
        for surface in [None, Some("space-platform")] {
            let mut opts = options(Some("airless"), surface);
            opts.ignore_surface_conditions = ignore;
            let generated = enumerate(&store, &opts);
            assert_eq!(
                generated.iter().any(|m| {
                    let fields = m.components();
                    fields.tile.is_some_and(|t| t == "empty-space")
                        && fields.item.is_some_and(|i| i.id == "gear")
                }),
                surface.is_some(),
                "ignore={ignore}, surface={surface:?}"
            );
        }
    }

    for location in [Location::space(), Location::planet("airless")] {
        let item = IdWithQuality::new("gear", "normal");
        use metatorio_factorio_project::state::read::ReadRow;
        let device = LocalActivity::tile_dispose(TileDisposeMechanic {
            tile: "empty-space".into(),
            item: item.clone(),
        });
        let preview = editor::PreviewRows::new(&store, &GameState::default()).row(ReadRow {
            id: MechanicId(1),
            enabled: true,
            location: Some(&location),
            content: device.components(),
        });
        assert!(
            preview.expansion.error.is_none(),
            "{:?}",
            preview.expansion.error
        );
        assert_eq!(
            preview.expansion.flows,
            Some(vec![(
                metatorio_core::Resource::new(location, DualVar::item(item)),
                -1.
            )])
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_named_tile_fluid_remains_reachable_but_needs_physical_data_to_generate_a_pump() {
    let mut dump = fixture();
    dump["tile"]["water"]["fluid"] = json!("untyped-water");
    let store = PrototypeStore::load(&dump).unwrap();
    let node = Accessible::fluid("untyped-water".into());
    let has_pump = |store: &PrototypeStore, opts: &EnumerateOptions| {
        enumerate(store, opts).iter().any(|m| {
            m.components()
                .process
                .and_then(metatorio_core::process::offshore::Choice::from_key)
                .is_some_and(|c| c.tile == "water")
        })
    };
    for ignore in [false, true] {
        let mut opts = options(Some("nauvis"), None);
        opts.ignore_surface_conditions = ignore;
        let access = metatorio_core::compute_accessibility(
            &store,
            &AccessibilityOptions {
                ignore_surface_conditions: ignore,
                forced_accessible: [node.clone(), Accessible::entity("pump".into())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        );
        assert!(access.is_accessible(&node));
        assert!(!has_pump(&store, &opts));
        opts.accessibility = Some(access);
        assert!(!has_pump(&store, &opts));
    }
    // A saved hypothesis keeps its physical binding, ready for a complete dump.
    let pump = LocalActivity::from(metatorio_core::process::offshore::Choice {
        tile: "water".into(),
        machine: "pump".into(),
    });
    let doc = serde_json::from_value(json!({"projects":[{
        "id":1,"context_id":"tiles","factories":[{"id":2,
        "mechanics":[{"id":3,"mechanic":pump,"enabled":true}]}]
    }]}))
    .unwrap();
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("tiles".into(), store).unwrap();
    let row = rt
        .state()
        .read_scope(ProjectId(1), FactoryId(2))
        .unwrap()
        .row(0)
        .content;
    assert_eq!(
        metatorio_core::process::offshore::Choice::from_key(row.process.unwrap())
            .unwrap()
            .tile,
        "water"
    );
    assert!(row.machine.is_some_and(|machine| machine.id == "pump"));

    dump["fluid"]["untyped-water"] = json!({"default_temperature":42});
    let store = PrototypeStore::load(&dump).unwrap();
    assert!(has_pump(&store, &options(Some("nauvis"), None)));
}

#[cfg(feature = "highs")]
#[test]
fn tile_reachability_recurses_on_ground_and_platform_without_crossing_environments() {
    let mut dump = fixture();
    dump["tile"]["empty-space"] = json!({"collision_mask": {"layers": {"empty_space": true}}});
    dump["tile"]["deck"] = json!({"collision_mask": {"layers": {"floor": true}}});
    dump["tile"]["pool"] = json!({"fluid": "water"});
    dump["tile"]["chute"] = json!({"destroys_dropped_items": true});
    dump["item"]["deck"] = json!({"place_as_tile": {"result": "deck", "condition": {"layers": {"empty_space": true}}, "invert": true}});
    dump["item"]["pool"] = json!({"place_as_tile": {"result": "pool", "condition": {"layers": {}}, "tile_condition": ["deck"]}});
    dump["item"]["chute"] = json!({"place_as_tile": {"result": "chute", "condition": {"layers": {}}, "tile_condition": ["pool"]}});
    // A disconnected cycle must never bootstrap itself.
    for (name, parent) in [("cycle-a", "cycle-b"), ("cycle-b", "cycle-a")] {
        dump["tile"][name] = json!({"fluid": "water"});
        dump["item"][name] = json!({"place_as_tile": {"result": name, "condition": {"layers": {}}, "tile_condition": [parent]}});
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let available =
        |planet, surface| metatorio_core::planet::surface_available_tiles(&store, planet, surface);
    for planet in [None, Some("nauvis"), Some("airless")] {
        let tiles = available(planet, Some("space-platform"));
        assert_eq!(
            tiles,
            ["empty-space", "deck", "pool", "chute"]
                .map(str::to_owned)
                .into_iter()
                .collect()
        );
        let mechanics = enumerate(&store, &options(planet, Some("space-platform")));
        assert!(mechanics.iter().any(|m| {
            m.components()
                .process
                .and_then(metatorio_core::process::offshore::Choice::from_key)
                .is_some_and(|c| c.tile == "pool")
        }));
        assert!(
            mechanics
                .iter()
                .any(|m| m.components().tile.is_some_and(|t| t == "empty-space"))
        );
    }
    assert_eq!(
        available(Some("nauvis"), None),
        ["water", "lava"].map(str::to_owned).into_iter().collect()
    );
    // The identical chain is also reachable from a natural ground tile.
    dump["item"]["deck"]["place_as_tile"] =
        json!({"result": "deck", "condition": {"layers": {}}, "tile_condition": ["water"]});
    let ground_store = PrototypeStore::load(&dump).unwrap();
    let ground =
        metatorio_core::planet::surface_available_tiles(&ground_store, Some("nauvis"), None);
    assert!(ground.contains("chute"));
    assert!(!ground.contains("cycle-a"));
    // A non-coverable intermediate tile stops subsequent placement.
    dump["tile"]["deck"]["allows_being_covered"] = json!(false);
    let blocked = PrototypeStore::load(&dump).unwrap();
    let tiles = metatorio_core::planet::surface_available_tiles(&blocked, Some("nauvis"), None);
    assert!(tiles.contains("deck"));
    assert!(!tiles.contains("pool"));
}

#[cfg(feature = "highs")]
#[test]
fn platform_starter_tiles_are_roots_and_do_not_require_an_orbit_planet() {
    let mut dump = fixture();
    dump["space-platform-starter-pack"] = json!({
        "starter": {"surface": "space-platform", "tiles": [{"tile": "seed-deck", "position": [0,0]}]},
        "other": {"surface": "other-platform", "tiles": [{"tile": "water", "position": [0,0]}]}
    });
    dump["tile"]["seed-deck"] = json!({});
    dump["item"]["chute"] = json!({"place_as_tile": {"result": "lava", "condition": {"layers": {}}, "tile_condition": ["seed-deck"]}});
    let store = PrototypeStore::load(&dump).unwrap();
    let tiles =
        metatorio_core::planet::surface_available_tiles(&store, None, Some("space-platform"));
    assert_eq!(
        tiles,
        ["seed-deck", "lava"]
            .map(str::to_owned)
            .into_iter()
            .collect()
    );
    assert!(
        enumerate(&store, &options(None, Some("space-platform")))
            .iter()
            .any(|m| m.components().tile.is_some_and(|t| t == "lava"))
    );
}

#[test]
fn vanilla_tile_closure_reaches_foundations_without_importing_planet_terrain() {
    let store = &*factorio::VANILLA;
    let space = metatorio_core::planet::surface_available_tiles(
        store,
        Some("vulcanus"),
        Some("space-platform"),
    );
    assert!(space.contains("empty-space"));
    assert!(
        metatorio_core::planet::tile_capabilities(store, "empty-space")
            .unwrap()
            .destroys_dropped_items
    );
    assert!(space.contains("space-platform-foundation"));
    assert!(!space.contains("lava"));
    assert!(!space.contains("water"));
    let ground = metatorio_core::planet::surface_available_tiles(store, Some("vulcanus"), None);
    assert!(ground.contains("foundation"));
    assert!(ground.contains("concrete"));
    assert!(!ground.contains("space-platform-foundation"));
}

#[cfg(feature = "highs")]
#[test]
fn tile_constraints_filter_preferred_machines_before_ranking_and_allow_paved_tiles() {
    let mut dump = fixture();
    dump["tile"]["water"]["collision_mask"] = json!({"layers": {"water_tile": true}});
    dump["tile"]["lava"]["collision_mask"] = json!({"layers": {"water_tile": true}});
    dump["utility-constants"]["default"] = json!({"default_collision_masks": {
        "assembling-machine": {"layers": {"water_tile": true}},
        "mining-drill": {"layers": {"water_tile": true}}
    }});
    // Explicit empty masks override the type default; the faster preferred machines
    // inherit the default and cannot stand on this water-only surface.
    dump["assembling-machine"]["slow"]["collision_mask"] = json!({"layers": {}});
    dump["mining-drill"]["slow-drill"]["collision_mask"] = json!({"layers": {}});
    let mut opts = options(Some("nauvis"), None);
    opts.machine_preferences = vec![
        IdWithQuality::new("fast", "normal"),
        IdWithQuality::new("fast-drill", "normal"),
    ];
    let store = PrototypeStore::load(&dump).unwrap();
    let candidates = enumerate(&store, &opts);
    assert!(
        candidates
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "slow"))
    );
    assert!(
        candidates
            .iter()
            .any(uses_machine(MechanicKind::Mining, "slow-drill"))
    );
    assert!(
        !candidates
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "fast"))
    );
    assert!(
        !candidates
            .iter()
            .any(uses_machine(MechanicKind::Mining, "fast-drill"))
    );
    // A recursively reachable floor makes the default collision masks buildable.
    dump["tile"]["floor"] = json!({"collision_mask": {"layers": {"ground_tile": true}}});
    dump["item"]["floor"] = json!({"place_as_tile": {"result": "floor", "condition": {"layers": {}}, "tile_condition": ["water"]}});
    let paved = PrototypeStore::load(&dump).unwrap();
    let candidates = enumerate(&paved, &opts);
    assert!(
        candidates
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "fast"))
    );
    assert!(
        candidates
            .iter()
            .any(uses_machine(MechanicKind::Mining, "fast-drill"))
    );
    // Without an environment the existing unrestricted enumeration is retained.
    assert!(
        enumerate(&store, &options(None, None))
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "fast"))
    );
}

#[test]
fn buildability_regions_require_compatible_tiles_in_each_region() {
    let mut dump = fixture();
    dump["tile"]["water"]["collision_mask"] = json!({"layers": {"wet": true, "shared": true}});
    dump["tile"]["lava"]["collision_mask"] = json!({"layers": {"hot": true, "shared": true}});
    dump["assembling-machine"]["fast"]["tile_buildability_rules"] = json!([
        {"area": [[-1,-1],[0,0]], "required_tiles": {"layers": {"wet": true, "shared": true}}, "colliding_tiles": {"layers": {"hot": true}}},
        {"area": [[0,0],[1,1]], "required_tiles": {"layers": {"hot": true}}}
    ]);
    let opts = options(Some("nauvis"), None);
    let store = PrototypeStore::load(&dump).unwrap();
    assert!(
        enumerate(&store, &opts)
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "fast")),
        "distinct regions can use distinct tiles"
    );
    dump["assembling-machine"]["fast"]["tile_buildability_rules"][0]["colliding_tiles"] =
        json!({"layers": {"wet": true}});
    let blocked = PrototypeStore::load(&dump).unwrap();
    assert!(
        enumerate(&blocked, &opts)
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "slow")),
        "required and colliding masks must hold on the same tile within a region"
    );
    dump["assembling-machine"]["fast"]["tile_buildability_rules"][0]["colliding_tiles"] =
        json!({"layers": {}});
    dump["tile"]["water"]["collision_mask"] = json!({"layers": {"wet": true}});
    let missing_layer = PrototypeStore::load(&dump).unwrap();
    assert!(
        enumerate(&missing_layer, &opts)
            .iter()
            .any(uses_machine(MechanicKind::Recipe, "slow")),
        "all required layers must exist on a matching tile"
    );
}

#[cfg(feature = "highs")]
#[test]
fn tile_constraints_apply_to_beacons_energy_and_launch_infrastructure() {
    let mut dump = fixture();
    let forbidden = json!({"layers": {"unavailable": true}});
    for kind in [
        "beacon",
        "generator",
        "boiler",
        "reactor",
        "solar-panel",
        "accumulator",
        "rocket-silo",
    ] {
        for prototype in dump[kind].as_object_mut().unwrap().values_mut() {
            prototype["tile_buildability_rules"] =
                json!([{"area": [[-1,-1],[1,1]], "required_tiles": forbidden}]);
        }
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let mut opts = options(Some("nauvis"), None);
    opts.enumerate_beacons = vec![AutoBeaconPlan {
        strategy: Default::default(),
        module_config: ModuleConfig {
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "normal"),
                ..Default::default()
            }],
            ..Default::default()
        },
    }];
    let candidates = enumerate(&store, &opts);
    assert!(candidates.iter().any(|m| m.kind() == MechanicKind::Recipe));
    for candidate in candidates {
        match candidate.kind() {
            MechanicKind::Recipe => {
                assert!(candidate.components().modules.unwrap().beacons.is_empty())
            }
            MechanicKind::Generator
            | MechanicKind::Boiler
            | MechanicKind::Reactor
            | MechanicKind::Solar
            | MechanicKind::ItemLaunch => {
                panic!("unbuildable equipment was enumerated: {candidate:?}")
            }
            _ => {}
        }
    }
}

#[test]
fn relaxed_tiles_reach_dependent_machines_without_unlocking_explicit_milestones() {
    let mut dump = fixture();
    // Grounding the site condition still needs a working device.
    dump["item"]["pump-kit"] = json!({"place_result":"pump"});
    dump["recipe"]["pump-kit"] = json!({"enabled":true,
        "results":[{"type":"item","name":"pump-kit","amount":1}]});
    dump["tile"]["unobtainable"] = json!({"fluid": "brine"});
    dump["fluid"]["brine"] = json!({"default_temperature": 15});
    dump["item"]["seed"]["default_import_location"] = json!("unavailable-planet");
    dump["plant"]["plant"]["minable"] = json!({"mining_time":1, "result":"seed"});
    dump["item"]["machine"] = json!({"place_result":"fast"});
    dump["recipe"]["assembler"] = json!({
        "enabled":true,
        "ingredients":[{"type":"fluid","name":"brine","amount":2},
            {"type":"item","name":"seed","amount":1}],
        "results":[{"type":"item","name":"machine","amount":1}]
    });
    let store = PrototypeStore::load(&dump).unwrap();
    let project = ProjectId(1);
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            id: project,
            context_id: Some("tiles".into()),
            settings: ProjectSettings {
                all_accessible: false,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("tiles".into(), store).unwrap();
    let machine = Accessible::entity("fast".into());
    let fluid = Accessible::fluid("brine".into());
    let original = rt.project_accessibility(project).unwrap();
    assert!(!original.is_accessible(&fluid));
    assert!(!original.is_accessible(&machine));
    let relax = AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::replace::<settings::fields::IgnoreSurfaceConditions>(true),
    };
    rt.dispatch(relax.clone()).unwrap();
    let settings = rt.project_settings_snapshot(project).unwrap();
    let expanded = settings.resolve_accessibility();
    assert!(expanded.is_accessible(&fluid));
    assert!(expanded.is_accessible(&machine));
    assert!(
        rt.project_accessibility(project)
            .unwrap()
            .is_accessible(&machine)
    );
    rt.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    assert!(
        !rt.project_accessibility(project)
            .unwrap()
            .is_accessible(&machine)
    );
    rt.dispatch(relax).unwrap();
    for ban in [
        fluid.clone(),
        Accessible::entity("pump".into()),
        Accessible::recipe("pump-kit".into()),
    ] {
        let options = AccessibilityOptions {
            ignore_surface_conditions: true,
            forced_inaccessible: [ban].into_iter().collect(),
            ..Default::default()
        };
        let locked =
            metatorio_core::compute_accessibility(rt.context_store(project).unwrap(), &options);
        assert!(!locked.is_accessible(&fluid));
        assert!(!locked.is_accessible(&machine));
    }
}

#[cfg(feature = "highs")]
#[test]
fn machine_shortlist_counts_available_types_even_with_an_unbounded_request() {
    let mut dump = fixture();
    for id in ["third", "fourth"] {
        dump["assembling-machine"][id] = dump["assembling-machine"]["fast"].clone();
        dump["mining-drill"][id] = dump["mining-drill"]["fast-drill"].clone();
    }
    for id in ["second", "third", "fourth"] {
        dump["offshore-pump"][id] = dump["offshore-pump"]["pump"].clone();
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let mut opts = options(Some("nauvis"), None);
    for count in [1, 3, 4, u32::MAX as usize, usize::MAX] {
        opts.alternative_count = Some(count);
        let rows = enumerate(&store, &opts);
        let mut machines = [0; 3];
        for row in rows {
            match row.kind() {
                MechanicKind::Recipe => machines[0] += 1,
                MechanicKind::Mining => machines[1] += 1,
                MechanicKind::Process if offshore(&row) => machines[2] += 1,
                _ => {}
            }
        }
        assert_eq!(machines, [count.min(4); 3], "requested {count}");
    }
}

#[cfg(feature = "highs")]
#[test]
fn fourth_machine_restores_feasibility_without_an_electricity_source() {
    let electric = json!({"crafting_speed":2, "crafting_categories":["crafting"],
        "energy_usage":"1MW", "energy_source":{"type":"electric"}});
    let store = PrototypeStore::load(&json!({
        "item":{"sample":{}},
        "recipe":{"make":{"enabled":true, "energy_required":1, "ingredients":[],
            "results":[{"type":"item","name":"sample","amount":1}]}},
        "assembling-machine":{
            "a":electric, "b":electric, "c":electric,
            "manual":{"crafting_speed":1, "crafting_categories":["crafting"],
                "energy_usage":"0W", "energy_source":{"type":"void"}}
        }
    }))
    .unwrap();
    let doc = serde_json::from_value(json!({"projects":[{
        "id":1, "context_id":"test", "settings":{"all_accessible":true},
        "planning":{"alternative_count":3},
        "factories":[{"id":2, "strict_source":true,
            "targets":[{"id":3,"flow":{"Item":{"id":"sample","quality":"normal"}},"amount":1}]}]
    }]}))
    .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(), store).unwrap();
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let error = runtime.auto_plan(project, factory).unwrap_err().to_string();
    assert!(error.contains("3/4") && error.contains("manual"), "{error}");
    assert!(!error.contains("1 至 3"), "{error}");
    let action =
        serde_json::from_value(json!({"set-value":{"field":"alternative_count","value":4}}))
            .unwrap();
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action,
        })
        .unwrap();
    let solved = runtime.auto_plan(project, factory).unwrap();
    assert!(matches!(solved.status, SolveStatus::Solved { .. }));
    assert!(solved.report.planning_notices.is_empty());
    let scope = runtime.state().read_scope(project, factory).unwrap();
    let recipe = scope.row(0).content;
    assert_eq!(recipe.kind, MechanicKind::Recipe);
    assert_eq!(recipe.machine.unwrap().id, "manual");
}

#[test]
fn planning_wire_schema_advertises_a_positive_count_without_a_three_machine_cap() {
    let schema = serde_json::to_value(schemars::schema_for!(SettingAction)).unwrap();
    let entries = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|v| v["properties"]["set-value"]["oneOf"].as_array())
        .unwrap();
    let count = &entries
        .iter()
        .find(|v| v["properties"]["field"]["const"] == "alternative_count")
        .unwrap()["properties"]["value"];
    assert_eq!(count["type"], json!(["integer", "null"]));
    assert_eq!(count["minimum"].as_f64(), Some(1.0), "{count}");
    assert!(count["maximum"].as_u64().is_none_or(|n| n > 3), "{count}");
}

#[cfg(feature = "highs")]
#[test]
fn machine_preference_grades_are_explicit_accessible_and_count_as_one_type() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let game = GameState::default();
    let mut opts = options(Some("nauvis"), None);
    let preferred = ["slow", "slow-drill", "pump"];
    for name in preferred {
        for quality in ["legendary", "normal", "normal", "unknown"] {
            opts.machine_preferences
                .push(IdWithQuality::new(name, quality));
        }
    }
    let run = |opts: &EnumerateOptions, qualities: &[&str]| {
        let set = metatorio_factorio_candidates::enumerate_with_coverage(
            &store,
            &Context::new(&store, &game),
            opts,
            false,
        );
        let machines: Vec<_> = set
            .mechanics
            .iter()
            .filter(|row| {
                row.kind() == MechanicKind::Mining
                    || offshore(row)
                    || row
                        .components()
                        .recipe
                        .is_some_and(|recipe| recipe.quality == "normal")
            })
            .map(|row| row.components().machine.unwrap())
            .collect();
        for id in preferred {
            let chosen: Vec<_> = machines
                .iter()
                .filter(|m| m.id == id)
                .map(|m| m.quality.as_str())
                .collect();
            assert_eq!(chosen, qualities, "{id}");
        }
        let extra = usize::from(opts.alternative_count.is_none_or(|n| n > 1));
        assert_eq!(
            machines.len(),
            preferred.len() * qualities.len() + extra * 2
        );
        assert!(
            machines
                .iter()
                .filter(|m| m.id.starts_with("fast"))
                .all(|m| m.quality == "normal")
        );
        let notices = set.coverage.notices();
        if extra == 0 {
            assert!(notices.join(" ").contains("1/2"), "{notices:?}");
        } else {
            assert!(notices.is_empty(), "{notices:?}");
        }
    };
    run(&opts, &["normal"]);
    opts.quality_limit = 1;
    run(&opts, &["legendary", "normal"]);
    opts.alternative_count = Some(2);
    run(&opts, &["legendary", "normal"]);
    opts.accessibility = Some(metatorio_core::compute_accessibility(
        &store,
        &AccessibilityOptions {
            forced_accessible: ["slow", "slow-drill", "fast", "fast-drill", "pump"]
                .into_iter()
                .map(|name| Accessible::entity(name.into()))
                .collect(),
            forced_inaccessible: [Accessible::quality("legendary".into())]
                .into_iter()
                .collect(),
            ..Default::default()
        },
    ));
    run(&opts, &["normal"]);

    // The preferred normal machines remain usable when the primary grade
    // is banned. The two unpinned fast machines have no other declared grade.
    opts.major_quality = 1;
    let rows = enumerate(&store, &opts);
    for (kind, id) in [
        (MechanicKind::Recipe, "slow"),
        (MechanicKind::Mining, "slow-drill"),
        (MechanicKind::Process, "pump"),
    ] {
        let mut devices = rows
            .iter()
            .filter(|row| row.kind() == kind)
            .map(|row| row.components().machine.unwrap())
            .peekable();
        assert!(devices.peek().is_some(), "{kind:?}");
        assert!(devices.all(|m| m.id == id && m.quality == "normal"));
    }
}

#[test]
fn energy_equipment_distinguishes_the_ceiling_a_preference_and_a_ban() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let mut opts = options(Some("nauvis"), None);
    opts.quality_limit = 1;
    let mut access = AccessibilityOptions {
        forced_accessible: ["ground-generator", "ground-panel", "ground-accumulator"]
            .into_iter()
            .map(|name| Accessible::entity(name.into()))
            .collect(),
        ..Default::default()
    };
    // There is no technology declaration for legendary. Raising the
    // ceiling alone does not request legendary equipment.
    opts.accessibility = Some(metatorio_core::compute_accessibility(&store, &access));
    for (level, grade) in ["normal", "legendary"].into_iter().enumerate() {
        opts.major_quality = level;
        let rows = enumerate(&store, &opts);
        let panels: Vec<_> = rows
            .iter()
            .filter(|row| row.kind() == MechanicKind::Solar)
            .map(|row| {
                let m = row.components();
                assert_eq!(m.accumulator.unwrap().quality, grade);
                m.machine.unwrap().quality.as_str()
            })
            .collect();
        assert_eq!(panels, ["normal", "legendary"][..=level]);
        assert!(rows.iter().any(|row| row.kind() == MechanicKind::Generator
            && row.components().machine.unwrap().quality == grade));
    }
    // A disabled primary must not silently become a normal battery.
    access
        .forced_inaccessible
        .insert(Accessible::quality("legendary".into()));
    opts.accessibility = Some(metatorio_core::compute_accessibility(&store, &access));
    assert!(
        !enumerate(&store, &opts)
            .iter()
            .any(|row| matches!(row.kind(), MechanicKind::Generator | MechanicKind::Solar))
    );
}

#[cfg(feature = "highs")]
#[test]
fn explicitly_selected_second_grade_is_available_to_a_hard_machine_budget() {
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"}, "rare":{"level":2}},
        "item":{"sample":{}},
        "recipe":{"make":{"enabled":true, "energy_required":1, "ingredients":[],
            "results":[{"type":"item","name":"sample","amount":1}]}},
        "assembling-machine":{"mill":{"crafting_speed":1, "crafting_categories":["crafting"],
            "energy_usage":"0W", "energy_source":{"type":"void"}}}
    }))
    .unwrap();
    let doc = serde_json::from_value(json!({"projects":[{
        "id":1, "context_id":"test", "settings":{"all_accessible":true},
        "planning":{"alternative_count":1},
        "factories":[{"id":2, "strict_source":true,
            "targets":[{"id":3,"flow":{"Item":{"id":"sample","quality":"normal"}},"amount":1}],
            "budgets":[{"metric":{"machine":{"id":"mill","quality":"normal"}},"max":0.0}],
            "mechanics":[{"id":4,"mechanic":{"type":"recipe"}}]}]
    }]}))
    .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(), store).unwrap();
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let prefer = |quality: &str| AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::Planning(PlanningAction::AddMachinePreference {
            machine: IdWithQuality::new("mill", quality),
        }),
    };
    runtime.dispatch(prefer("normal")).unwrap();
    assert!(runtime.auto_plan(project, factory).is_err());
    runtime.dispatch(prefer("rare")).unwrap();
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::Select(SelectionEdit::Recipe("make".into())),
            },
        ))
        .unwrap();
    let check = |r: &Runtime, quality: &str| {
        let scope = r.state().read_scope(project, factory).unwrap();
        assert_eq!(scope.len(), 1);
        let recipe = scope.row(0).content;
        assert_eq!(recipe.kind, MechanicKind::Recipe);
        assert_eq!(
            recipe.machine.unwrap(),
            &IdWithQuality::new("mill", quality)
        );
    };
    check(&runtime, "normal");
    assert!(matches!(
        runtime.solve(project, factory).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let solved = runtime.auto_plan(project, factory).unwrap();
    assert!(matches!(solved.status, SolveStatus::Solved { .. }));
    assert!(solved.report.planning_notices.is_empty());
    check(&runtime, "rare");
    runtime
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    check(&runtime, "normal");
}
