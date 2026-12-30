//! Terrain can be a prerequisite without defining an intake or product.
use super::*;
use metatorio_core::accessibility::Accessible;

fn data(wet: bool, dry: bool) -> Value {
    let mut data = raw();
    data["item"]["plate"]["place_result"] = json!("press");
    let blocked = json!({"collision_mask":{"layers":{"wet":true}}});
    data["tile"] = json!({"lake":blocked,"empty-space":blocked,"land":{}});
    let mut tiles = json!({});
    if wet {
        tiles["lake"] = json!({});
    }
    if dry {
        tiles["land"] = json!({});
    }
    data["planet"]["nauvis"]["map_gen_settings"] =
        json!({"autoplace_settings":{"tile":{"settings":tiles}}});
    data
}

fn project(relax: bool) -> Value {
    let mut doc = document();
    let project = &mut doc["projects"][0];
    project["settings"]["all_accessible"] = json!(false);
    project["settings"]["milestones"] = json!([
        {"node":Accessible::Planet("nauvis".into()),"unlocked":true},
        {"node":Accessible::Entity("sorter".into()),"unlocked":true},
        {"node":Accessible::Item("ore".into()),"unlocked":true},
        {"node":Accessible::Item("die".into()),"unlocked":true},
        {"node":Accessible::Item("fast".into()),"unlocked":true}
    ]);
    project["planning"]["alternative_count"] = json!(1);
    project["planning"]["ignore_surface_conditions"] = json!(relax);
    doc
}

#[test]
fn even_a_collision_mask_alone_requires_a_site_in_the_unlock_graph() {
    for (dry, relax) in [(false, false), (true, false), (false, true)] {
        let mut dump = data(true, dry);
        let sorter = &mut dump["container"]["sorter"];
        sorter.as_object_mut().unwrap().remove("surface_conditions");
        sorter["collision_mask"] = json!({"layers":{"wet":true}});
        let rt = setup(project(relax), installed(Default::default(), 3), dump);
        let access = rt.project_accessibility(P).unwrap();
        assert_eq!(access.is_item_accessible("plate"), dry || relax);
        assert_eq!(
            access.is_accessible(&Accessible::Entity("press".into())),
            dry || relax
        );
        let modes = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            modes
                .iter()
                .filter(|r| r.components().process.is_some())
                .count(),
            if dry || relax { 2 } else { 0 }
        );
    }
}

fn with_tile() -> Games {
    installed(
        Sorter {
            tile: Some("lake"),
            ..Default::default()
        },
        4,
    )
}

#[test]
fn a_ground_override_changes_pressure_without_supplying_terrain() {
    for (wet, override_surface) in [(true, true), (true, false), (false, true)] {
        let mut dump = data(wet, true);
        dump["container"]["sorter"]["surface_conditions"] =
            json!([{"property":"pressure","min":2}]);
        dump["surface"]["basin"] = json!({"surface_properties":{"pressure":2}});
        let mut doc = project(false);
        if override_surface {
            doc["projects"][0]["factories"][0]["settings"]["surface"] = json!("basin");
        }
        let rt = setup(doc, with_tile(), dump);
        // Technology asks whether a possible site exists. The factory
        // itself must actually use basin rather than nauvis's pressure 1.
        let access = rt.project_accessibility(P).unwrap();
        assert_eq!(access.is_item_accessible("plate"), wet);
        assert_eq!(
            access.is_accessible(&Accessible::Entity("press".into())),
            wet
        );
        let rows = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|m| m.components().process.is_some())
                .count(),
            if wet && override_surface { 2 } else { 0 }
        );
    }
}

#[test]
fn platform_starter_packs_cannot_lend_terrain_to_each_other() {
    for pave in [false, true] {
        let mut dump = data(false, false);
        // The body cannot stand on lake or empty space. The second
        // starter pack has dry land but lacks the required lake.
        let sorter = &mut dump["container"]["sorter"];
        sorter["surface_conditions"] = json!([{"property":"pressure","max":0}]);
        sorter["collision_mask"] = json!({"layers":{"wet":true}});
        dump["space-platform-starter-pack"] = json!({
            "wet-kit":{"surface":"space-platform","tiles":[{"tile":"lake","position":[0,0]}]},
            "dry-kit":{"surface":"space-platform","tiles":[{"tile":"land","position":[0,0]}]}
        });
        if pave {
            dump["tile"]["lake"]["allows_being_covered"] = json!(true);
            dump["item"]["paving"] = json!({"place_as_tile":{
                "result":"land","condition":{"layers":{}},"tile_condition":["lake"]
            }});
        }
        let mut doc = project(false);
        doc["projects"][0]["factories"][0]["settings"]["surface"] = json!("space-platform");
        let rt = setup(doc, with_tile(), dump);
        assert_eq!(
            rt.project_accessibility(P)
                .unwrap()
                .is_item_accessible("plate"),
            pave
        );
        let store = rt.context_store_by_id("book").unwrap();
        let (_, mode) = Processes::modes(store).next().unwrap();
        let scope = rt.state().read_scope(P, F.into()).unwrap();
        let site = scope.process_site(store, mode, None).unwrap();
        assert_eq!(site.missing_tile, None);
        assert_eq!(site.machine_allowed, pave);
        let rows = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|m| m.components().process.is_some())
                .count(),
            if pave { 2 } else { 0 }
        );
    }
}

#[test]
fn same_tile_and_device_can_have_two_indispensable_working_points() {
    // Neither alone attains 10. Under the 4.5 MW budget the unique optimum
    // uses one fast and three quiet devices even with the shortlist set to 1.
    for (wet, relax) in [(true, false), (false, false), (false, true)] {
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = setup(project(relax), with_tile(), data(wet, true));
            mode.install(&mut rt);
            let enabled = wet || relax;
            let catalog = rt.context_store_by_id("book").unwrap();
            let choices: Vec<_> = Processes::options(catalog).collect();
            assert_eq!(choices.len(), 2);
            for option in &choices {
                assert_eq!(option.tile.as_deref(), Some("lake"));
                assert_eq!(
                    option.items.as_ref(),
                    ["die", "ore", "plate"].map(metatorio_core::IdWithQuality::from)
                );
                assert!(option.fluids.is_empty());
                let op = option.process.get(catalog).unwrap();
                assert!(op.intake_rate().is_none());
            }
            assert_eq!(
                rt.project_accessibility(P)
                    .unwrap()
                    .is_item_accessible("plate"),
                enabled
            );
            if !enabled {
                assert!(rt.auto_plan(P, F).is_err());
                assert!(rt.auto_plan_universe(P, U).is_err());
                continue;
            }
            close(
                rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
                10.,
            );
            close(
                rt.auto_plan_universe(P, U)
                    .unwrap()
                    .report
                    .plan
                    .unwrap()
                    .objective,
                10.,
            );
            check_replay(&mut rt);
        }
    }
}

#[test]
fn disabling_fast_at_the_lake_does_not_remove_the_quiet_mode() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut doc = project(false);
        doc["projects"][0]["planning"]["preserve_existing_mechanics"] = json!(true);
        let mut rt = setup(doc, with_tile(), data(true, true));
        mode.install(&mut rt);
        let fast = NewMechanic::new(MechanicKind::Process).with(MechanicAction::Select(
            SelectionEdit::Process(ProcessKey {
                provider: "sorter".into(),
                revision: 4,
                id: "fast".into(),
            }),
        ));
        for (scope, location) in [
            (metatorio_runtime::analysis::AnalysisScope::from(F), None),
            (U.into(), Some(Location::planet("nauvis"))),
        ] {
            let action = AppMessage::edit(P, scope, fast.clone().at(location));
            let id = rt.dispatch(action).unwrap().created.mechanics[0];
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic: id,
                    enabled: false,
                }),
            ))
            .unwrap();
        }
        close(
            rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
            12.,
        );
        close(
            rt.auto_plan_universe(P, U)
                .unwrap()
                .report
                .plan
                .unwrap()
                .objective,
            12.,
        );
        for scope in [F.into(), U.into()] {
            let s = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(
                s.rows()
                    .filter_map(|r| Some((r.local()?.process?.id.as_str(), r.enabled)))
                    .collect::<Vec<_>>(),
                [("fast", false), ("quiet", true)]
            );
        }
    }
}
