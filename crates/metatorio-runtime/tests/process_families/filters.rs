//! A provider can publish several indivisible configurations of a machine.
//! Project and factory preferences restrict generation, never saved physics.
use super::*;
use metatorio_runtime::{
    analysis::AnalysisScope,
    settings::{
        SettingField,
        fields::{PreserveExistingMechanics, ProcessFilters},
    },
};

fn rule(drive: &str, screen: &str) -> ProcessFilter {
    ProcessFilter {
        provider: "sorter".into(),
        revision: 3,
        facets: [
            ("drive".into(), drive.into()),
            ("screen".into(), screen.into()),
        ]
        .into(),
    }
}

fn edit(target: Option<AnalysisScope>, filters: Vec<ProcessFilter>) -> AppMessage {
    AppMessage::Settings {
        project: P,
        target,
        action: SettingAction::replace::<ProcessFilters>(filters),
    }
}

fn modes(rt: &Runtime) -> Vec<(String, String)> {
    let mut ids = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
        .unwrap()
        .iter()
        .filter_map(|row| {
            row.components()
                .process
                .map(|k| (k.provider.clone(), k.id.clone()))
        })
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

#[test]
fn inherited_restrictions_change_both_searches_but_never_the_manual_matrix() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut rt = setup(document(), batch(calls.clone(), "sparse"), raw());
        mode.install(&mut rt);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan_universe(P, U).unwrap();
        rt.dispatch(edit(Some(U.into()), vec![])).unwrap();
        let f = rt.solve_snapshot_inputs(P, F).unwrap();
        let u = rt.universe_snapshot_inputs(P, U).unwrap();
        let numeric = rt.factory_task(P, F).unwrap().numerical_key().unwrap();
        rt.dispatch(edit(None, vec![rule("quiet", "fine")]))
            .unwrap();
        assert!(f.publish(&mut rt, vec![]).is_err());
        assert!(
            u.current(&rt),
            "the local empty list is a complete override"
        );
        assert_eq!(
            rt.factory_task(P, F).unwrap().numerical_key(),
            Some(numeric)
        );
        check_replay(&mut rt);

        rt.dispatch(AppMessage::Settings {
            project: P,
            target: Some(F.into()),
            action: SettingAction::replace::<PreserveExistingMechanics>(true),
        })
        .unwrap();
        close(
            rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
            10.,
        );
        check_replay(&mut rt);
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::InheritSettings {
                fields: vec![PreserveExistingMechanics::KEY],
            },
        ))
        .unwrap();
        // Six quiet sorters + three speed-module presses + six ore at 0.5.
        let local = rt.auto_plan(P, F).unwrap().report.plan.unwrap();
        let joint = rt.auto_plan_universe(P, U).unwrap().report.plan.unwrap();
        close(local.objective, 12.);
        close(joint.objective, 10.);
        for plan in [local, joint] {
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { added_columns, .. } if added_columns > 0)
                ),
            }
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let saved = serde_json::to_value(rt.document_for_save(P).unwrap()).unwrap();
        let mut rt = reopen(saved, batch(calls.clone(), "sparse"), raw());
        assert_eq!(modes(&rt), [("sorter".into(), "quiet".into())]);
        let u = rt.universe_snapshot_inputs(P, U).unwrap();
        rt.dispatch(AppMessage::edit(
            P,
            U,
            ScopeAction::InheritSettings {
                fields: vec![ProcessFilters::KEY],
            },
        ))
        .unwrap();
        assert!(!u.current(&rt));
        rt.undo().unwrap();
        assert!(
            rt.universe_snapshot_inputs(P, U)
                .unwrap()
                .selected
                .planning
                .process_filters
                .is_empty()
        );
        rt.redo().unwrap();
        mode.install(&mut rt);
        close(
            rt.auto_plan_universe(P, U)
                .unwrap()
                .report
                .plan
                .unwrap()
                .objective,
            12.,
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn match_a_real_tuple_by_provider_revision_and_keys_never_display_strings() {
    let mut rt = setup(document(), batch(Default::default(), "sparse"), raw());
    let before = rt.state().read_snapshot();
    let quiet = rule("quiet", "fine");
    for invalid in [
        vec![rule("fast", "fine")], // each value exists on its own
        vec![rule("静音", "细筛")],
        vec![ProcessFilter {
            provider: "Sorter".into(),
            ..quiet.clone()
        }],
        vec![ProcessFilter {
            revision: 2,
            ..quiet.clone()
        }],
        vec![ProcessFilter {
            facets: Default::default(),
            ..quiet.clone()
        }],
        vec![quiet.clone(), rule("fast", "coarse")],
    ] {
        // Typed and wire callers must both reject the entire update. Some
        // errors require the catalog, others can be caught during decoding.
        let message = edit(None, invalid);
        if let Ok(decoded) = serde_json::from_value::<AppMessage>(json!(message)) {
            assert!(rt.dispatch(decoded).is_err());
        }
        assert!(rt.dispatch(message).is_err());
        assert!(before.is_current(rt.state()));
    }
    assert!(
        serde_json::from_str::<ProcessFilter>(
            r#"{"provider":"sorter","revision":3,"facets":{"drive":"fast","drive":"quiet"}}"#
        )
        .is_err()
    );
    let wire = json!(edit(None, vec![quiet]));
    rt.dispatch(serde_json::from_value(wire).unwrap()).unwrap();
    assert_eq!(modes(&rt), [("sorter".into(), "quiet".into())]);
    rt.dispatch(edit(None, vec![rule("fast", "coarse")]))
        .unwrap();
    assert_eq!(modes(&rt), [("sorter".into(), "fast".into())]);
    // Two fast sorters would need 6 MW. Neither search can silently
    // substitute the quiet mode to satisfy the 4.5 MW limit.
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());
}

#[test]
fn a_rule_applies_to_its_author_only_and_is_checked_again_on_catalog_changes() {
    let mut rt = setup(document(), batch(Default::default(), "peer"), raw());
    rt.dispatch(edit(None, vec![rule("quiet", "coarse")]))
        .unwrap();
    assert_eq!(
        modes(&rt),
        [
            ("peer".into(), "fast".into()),
            ("peer".into(), "quiet".into()),
            ("sorter".into(), "quiet".into())
        ]
    );
    // No machine has been written to either document. The restriction
    // alone must forbid an unnoticed fallback after replacing extensions.
    let saved = serde_json::to_value(rt.document_for_save(P).unwrap()).unwrap();
    for games in [
        factorio::bundled(),
        installed(Sorter::default(), 4),
        installed(Sorter::default(), 3), // same key, removed facets
        batch(Default::default(), "sparse"), // formerly constant screen changed
    ] {
        let mut rt = reopen(saved.clone(), games, raw());
        let before = rt.state().read_snapshot();
        for error in [
            rt.auto_plan(P, F).err().unwrap(),
            rt.auto_plan_universe(P, U).err().unwrap(),
        ] {
            assert!(error.to_string().contains("sorter@3"), "{error}");
        }
        assert!(before.is_current(rt.state()));
        rt.dispatch(edit(None, vec![])).unwrap();
        let _ = modes(&rt);
    }
}

#[test]
fn edits_can_repair_a_filter_at_a_time_but_planning_never_ignores_the_rest() {
    let mut doc = document();
    let stale = |provider: &str| ProcessFilter {
        provider: provider.into(),
        ..rule("quiet", "coarse")
    };
    let first = stale("retired");
    let second = stale("removed");
    doc["projects"][0]["planning"]["process_filters"] = json!([first, second]);
    let mut rt = setup(doc, batch(Default::default(), ""), raw());
    let local = Some(F.into());
    let before = rt.state().read_snapshot();
    let changed = ProcessFilter {
        revision: 99,
        ..first.clone()
    };
    for invalid in [changed, stale("invented")] {
        assert!(rt.dispatch(edit(local, vec![invalid])).is_err());
        assert!(before.is_current(rt.state()));
    }
    let quiet = rule("quiet", "coarse");
    rt.dispatch(edit(local, vec![first, quiet.clone()]))
        .unwrap();
    let partially_repaired = rt.state().read_snapshot();
    assert!(rt.auto_plan(P, F).is_err());
    assert!(partially_repaired.is_current(rt.state()));
    rt.dispatch(edit(local, vec![quiet])).unwrap();
    assert_eq!(modes(&rt), [("sorter".into(), "quiet".into())]);
    // Repair of a local copy must not clear the other scope's restrictions.
    assert!(rt.auto_plan_universe(P, U).is_err());
    rt.undo().unwrap();
    assert!(rt.auto_plan(P, F).is_err());
}

#[test]
fn a_second_revision_cannot_bypass_the_rule_by_installing_after_the_first_match() {
    use metatorio_core::process::Family;
    // Programmatic catalogs can publish more than one revision, unlike
    // the default installation. Even an entirely matching older tuple
    // is ambiguous if the planner can also see the new provider.
    let store = |revisions: &[u32]| {
        PrototypeStore::load_with(&raw(), |builder| {
            let mut installed = Processes::default();
            for &revision in revisions {
                let family = Family::compiled("sorter", revision, "Sorting", "Batch", |catalog| {
                    Ok(vec![Declaration {
                        id: "quiet".into(),
                        title: "分拣".into(),
                        facets: vec![
                            attr("drive", "驱动", "quiet", "静音"),
                            attr("screen", "筛网", "fine", "细筛"),
                        ],
                        process: Sorter::default().expand(catalog, &Drive::Quiet)?,
                    }])
                });
                installed = family.bind(builder.catalog(), installed, || Ok(()))?;
            }
            installed.publish(builder)
        })
        .unwrap()
    };
    let action = edit(None, vec![rule("quiet", "fine")]);
    validate::validate_message(&store(&[3]), &action).unwrap();
    assert!(validate::validate_message(&store(&[3, 4]), &action).is_err());
}

#[test]
fn excluded_outlets_cannot_seed_recipe_fuel_temperatures() {
    let mut rt = setup(
        document(),
        batch(Default::default(), "steam"),
        thermal_press(),
    );
    assert!(sees_grade(&rt));
    rt.dispatch(edit(None, vec![rule("fast", "coarse")]))
        .unwrap();
    assert!(!sees_grade(&rt), "no remaining source of 165°C steam");
    rt.undo().unwrap();
    assert!(sees_grade(&rt));
}
