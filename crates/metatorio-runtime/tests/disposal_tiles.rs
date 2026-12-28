//! A sink equivalence class is local to one site, item and quality.
//! Real Vulcanus has both lava and lava-hot. Neither represents a disabled row.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;

use ecs_app::App;
use metatorio_core::{
    DualVar, IdWithQuality, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location,
    Mechanic, TileDisposeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::{
    analysis::AnalysisScope,
    solve::{
        PlanMethod,
        planning::{Candidates, Job, Planner, Planning, Verified},
    },
    *,
};
use planner::PlanMode;
use serde_json::json;
use std::sync::Arc;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const HOME: &str = "vulcanus";
const OTHER: &str = "twin";
// One ore, one 1x1 press and two units of slag disposed per second.
const COST: f64 = 2. + 1. + 2. / 16.;

fn runtime(disabled: &[&str]) -> Runtime {
    let planet = json!({"map_gen_settings":{
        "autoplace_settings":{"tile":{"settings":{"lava":{},"lava-hot":{}}}}
    }});
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0, "next":"legendary"}, "legendary":{"level":5}},
        "tile":{
            "lava":{"destroys_dropped_items":true},
            "lava-hot":{"destroys_dropped_items":true},
            "unavailable":{"destroys_dropped_items":true}
        },
        "planet":{(HOME):planet,(OTHER):planet},
        "item":{
            "ore":{"weight":1000, "stack_size":10}, "gear":{"weight":1000,"stack_size":10},
            "slag":{"weight":1000,"stack_size":10}
        },
        "recipe":{"gear":{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1},{"type":"item","name":"slag","amount":2}]
        }},
        "assembling-machine":{"press":{
            "crafting_speed":1,"crafting_categories":["crafting"],"collision_box":[[0,0],[1,1]],
            "energy_usage":"0W","energy_source":{"type":"void"}
        }}
    })).unwrap();
    let ore = DualVar::Item(IdWithQuality::new("ore", "legendary"));
    let gear = DualVar::Item(IdWithQuality::new("gear", "legendary"));
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":1,"context_id":"tile-test","settings":{"all_accessible":true,"solver":"highs"},
        "planning":{"preserve_existing_mechanics":true},
        "factories":[{"id":2,"settings":{"planet":HOME},"strict_source":true,"strict_sink":true,
            "external_inputs":[{"id":4,"flow":ore,"penalty":2.}],
            "targets":[{"id":5,"flow":gear,"amount":1.}]}],
        "universes":[{"id":3,"strict_source":true,"strict_sink":true}]
    }]}))
    .unwrap();
    let project = &mut doc.projects[0];
    let universe = &mut project.universes[0];
    for (id, site) in [(1, HOME), (2, OTHER)] {
        let at = |v| LocatedDualVar::new(Location::planet(site), v);
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(id),
            flow: at(ore.clone()),
            penalty: 2.,
        });
        universe.targets.push(LocatedTarget {
            id: TargetId(id),
            flow: at(gear.clone()),
            amount: 1.,
        });
    }

    let slag = |name: &str| {
        Mechanic::TileDispose(TileDisposeMechanic {
            tile: name.into(),
            item: IdWithQuality::new("slag", "legendary"),
        })
    };
    for (i, &tile) in disabled.iter().enumerate() {
        project.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(10 + i as u64),
            enabled: false,
            mechanic: slag(tile),
        });
        // Opposite exclusions for the same slag at the two sites. There is
        // no rocket capacity, and no off-site workaround for either leg.
        let opposite = if tile == "lava" { "lava-hot" } else { "lava" };
        for (offset, site, sink) in [(10, HOME, tile), (20, OTHER, opposite)] {
            universe.mechanics.push(UniverseMechanicEntry {
                id: MechanicId(offset + i as u64),
                enabled: false,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet(site),
                    mechanic: slag(sink),
                }),
            });
        }
    }
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("tile-test".into(), store).unwrap();
    rt
}

fn check_disposal(
    rt: &Runtime,
    scope: AnalysisScope,
    site: Option<&str>,
    enabled: bool,
    tile: &str,
) {
    let location = site.map(Location::planet);
    let slag = IdWithQuality::new("slag", "legendary");
    assert!(
        rt.state()
            .read_scope(P, scope)
            .unwrap()
            .rows()
            .any(|row| row.location == location.as_ref()
                && row.enabled == enabled
                && row
                    .local()
                    .is_some_and(|m| m.kind == MechanicKind::TileDispose
                        && m.item == Some(&slag)
                        && m.tile.is_some_and(|v| v == tile))),
        "expected {scope:?}/{site:?} slag disposal on {tile}, enabled={enabled}"
    );
}

fn check_method(method: &PlanMethod, mode: PlanMode) {
    match mode {
        PlanMode::Physical => assert_eq!(method, &PlanMethod::Enumerated),
        PlanMode::Optimized => assert!(matches!(method, PlanMethod::ColumnGeneration { .. })),
    }
}

#[test]
fn factory_uses_an_eligible_sibling_after_the_first_tile_is_disabled() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        for (blocked, eligible) in [("lava", "lava-hot"), ("lava-hot", "lava")] {
            let mut rt = runtime(&[blocked]);
            mode.install(&mut rt);
            let result = rt.auto_plan(P, F).unwrap();
            check_method(&result.report.plan.unwrap().method, mode);
            check_disposal(&rt, F.into(), None, false, blocked);
            check_disposal(&rt, F.into(), None, true, eligible);
            assert!(
                matches!(rt.solve_factory(P,F).unwrap().status, SolveStatus::Solved {cost,..} if (cost-COST).abs()<1e-9)
            );
        }
    }
}

#[test]
fn universe_resolves_the_representative_separately_at_each_site() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = runtime(&["lava"]);
        mode.install(&mut rt);
        let result = rt.auto_plan_universe(P, U).unwrap();
        check_method(&result.report.plan.unwrap().method, mode);
        for (planet, blocked, eligible) in [(HOME, "lava", "lava-hot"), (OTHER, "lava-hot", "lava")]
        {
            check_disposal(&rt, U.into(), Some(planet), false, blocked);
            check_disposal(&rt, U.into(), Some(planet), true, eligible);
        }
        assert!(
            matches!(rt.solve_universe(P,U).unwrap().status, UniverseSolveStatus::Solved {cost,..} if (cost-2.*COST).abs()<1e-9)
        );
    }
}

#[test]
fn blocked_disposals_cannot_reappear_or_fall_back_to_an_unavailable_tile() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = runtime(&["lava", "lava-hot"]);
        mode.install(&mut rt);
        let rev = rt.state().revision();
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
        assert_eq!(rt.state().revision(), rev);
    }
}

struct LavaHotOnly;

impl Planner for LavaHotOnly {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        job.select(|available| {
            let keep =
                |m: &Mechanic| !matches!(m, Mechanic::TileDispose(d) if d.tile != "lava-hot");
            Ok(match available {
                Candidates::Factory(rows) => rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| keep(m).then_some(i))
                    .collect(),
                Candidates::Universe(rows) => rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| match &row.mechanic {
                        LocatedMechanic::Local(m) if keep(&m.mechanic) => Some(i),
                        _ => None,
                    })
                    .collect(),
            })
        })
    }
}

#[test]
fn physical_catalog_and_column_counts_include_all_eligible_sinks() {
    for blocked in [vec![], vec!["lava"], vec!["lava-hot"]] {
        let rt = runtime(&blocked);
        let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
        let physical = solve::factory_candidates(&snapshot).unwrap();
        let (_, _, stats) = column_gen::solve_autoplan_column_gen(&snapshot, |_, _| {}).unwrap();
        assert_eq!(stats.raw_full_candidates, physical.len());
        // Three items x two qualities, except the disabled legendary slag.
        assert_eq!(
            stats.raw_full_candidates - stats.total_unique_candidates,
            6 - blocked.len()
        );
        let mut tiles = physical
            .into_iter()
            .filter_map(|m| match m {
                Mechanic::TileDispose(d)
                    if d.item.id == "slag" && d.item.quality == "legendary" =>
                {
                    Some(d.tile)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        tiles.sort();
        let expected = ["lava", "lava-hot"]
            .into_iter()
            .filter(|t| !blocked.contains(t))
            .collect::<Vec<_>>();
        assert_eq!(tiles, expected);
    }
}

#[test]
fn third_party_selection_can_distinguish_equal_sinks() {
    let mut rt = runtime(&[]);
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(Provider::new::<Planning>(
        "operator",
        "Tile policy",
        "Only accessible hot lava",
        Arc::new(LavaHotOnly),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference("factorio", "plan", Preference::Provider("operator".into()))
        .unwrap();
    rt.install_games(games).unwrap();

    rt.auto_plan(P, F).unwrap();
    rt.auto_plan_universe(P, U).unwrap();
    check_disposal(&rt, F.into(), None, true, "lava-hot");
    for site in [HOME, OTHER] {
        check_disposal(&rt, U.into(), Some(site), true, "lava-hot");
    }
}
