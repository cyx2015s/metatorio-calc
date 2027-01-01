//! The LP must not change after writing a high quality plan, or after
//! an unrelated toggle happens to reconcile the same configuration.
use metatorio_core::{
    Accessible, DualVar, IdWithQuality, LocalActivity, Location, RecipeMechanic, Resource,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    RuntimeError, TargetId,
};
use metatorio_factorio_project::settings::{SettingField as _, fields};
use metatorio_factorio_project::{
    AppDocument, AppMessage, CleanupAction, DispatchResult, DocumentSync, DocumentUpdate,
    ExternalInputAction, FactoryDocument, HistoryAction, MechanicListAction, Milestone,
    PlanningAction, ProjectAction, ProjectDocument, ProjectSettings, RuntimeCommand, ScopeAction,
    SettingAction, TargetAction, TimeScale,
};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
fn q(id: &str, quality: &str) -> IdWithQuality {
    IdWithQuality::new(id, quality)
}
fn game() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "item":{"part":{},"ore":{}},
        "module":{"gain":{"category":"speed","tier":1,"effect":{"speed":1.0}}},
        "recipe":{"part":{"category":"crafting","enabled":true,"energy_required":1.0,
            "ingredients":[{"type":"item","name":"ore","amount":1,"quality_change":1}],
            "results":[{"type":"item","name":"part","amount":1}]}},
        "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1.0,
            "module_slots":1,"allowed_effects":["speed","quality"],
            "energy_usage":"10kW","energy_source":{"type":"electric"}}}
    }))
    .unwrap()
}
fn base_document() -> AppDocument {
    let milestones = [
        Accessible::item("ore".into()),
        Accessible::item("part".into()),
        Accessible::entity("assembler".into()),
        Accessible::recipe("part".into()),
    ]
    .map(|node| Milestone {
        node,
        unlocked: true,
    });
    let mut base = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    base.targets.push(FlowTarget {
        id: TargetId(4),
        flow: DualVar::item("part".into()).into(),
        amount: 1.,
    });
    base.external_inputs = vec![
        ExternalInput {
            id: ExternalInputId(5),
            flow: DualVar::item("ore".into()).into(),
            penalty: 1.,
        },
        ExternalInput {
            id: ExternalInputId(6),
            flow: DualVar::electricity().into(),
            penalty: 0.,
        },
    ];
    AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("game".into()),
        scopes: vec![base],
        settings: ProjectSettings {
            quality_limit: Some("normal".into()),
            all_accessible: false,
            milestones: milestones.into(),
            ..Default::default()
        },
        ..Default::default()
    }])
}

fn disabled_row(id: u64, quality: &str, orbit: bool) -> ProductionEntry {
    let activity = LocalActivity::recipe(RecipeMechanic {
        machine: q("assembler", quality),
        recipe: "part".into(),
        ..Default::default()
    });
    ProductionEntry {
        id: MechanicId(id),
        enabled: false,
        mechanic: metatorio_core::PlanColumn::placed(activity, orbit.then(Location::space)),
    }
}

fn setup() -> Runtime {
    let mut doc = base_document();
    let milestones = std::mem::take(&mut doc.projects[0].settings.milestones);
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("game".into(), game()).unwrap();
    for Milestone { node, unlocked } in milestones {
        r.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::AddMilestone { node, unlocked },
        })
        .unwrap();
    }
    r
}
fn major() -> AppMessage {
    AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<fields::MajorQuality>("rare".into()),
    }
}
#[cfg(feature = "highs")]
fn prefer() -> AppMessage {
    AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::Planning(PlanningAction::AddMachinePreference {
            machine: q("assembler", "rare"),
        }),
    }
}

#[test]
#[cfg(feature = "highs")]
fn changed_ingredient_grade_is_seen_before_planning_and_after_replay() {
    for preference in [major(), prefer()] {
        let mut r = setup();
        let before = r.state().read_snapshot();
        r.dispatch(preference).unwrap();
        assert_eq!(stored_limit(&r), Some("rare"));
        r.undo().unwrap();
        assert_eq!(
            r.state().read_snapshot().export_document(),
            before.export_document()
        );
        r.redo().unwrap();
        let snapshot = r.state().read_snapshot();
        let rejected = r.auto_plan(P, F);
        assert!(
            !rejected
                .as_ref()
                .is_ok_and(|answer| matches!(answer.status, SolveStatus::Solved { .. })),
            "{rejected:?}"
        );
        assert_eq!(
            r.state().read_snapshot().export_document(),
            snapshot.export_document()
        );
        r.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
                input: ExternalInputId(5),
                resource: DualVar::item(q("ore", "rare")).into(),
            }),
        ))
        .unwrap();
        let SolveStatus::Solved { cost, .. } = r.auto_plan(P, F).unwrap().status else {
            panic!("rare ore must work")
        };
        assert!((cost - 13.307692307692307).abs() < 1e-8, "{cost}");
        r.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<fields::IgnoreProductivity>(true),
        })
        .unwrap();
        let SolveStatus::Solved { cost: replay, .. } = r.solve(P, F).unwrap().status else {
            panic!("no change to input grades")
        };
        assert!((cost - replay).abs() < 1e-8);
    }
}

#[test]
fn world_quality_inputs_match_the_original_file_without_changing_it() {
    for path in [
        "preferred",
        "module",
        "tower",
        "tower-module",
        "major",
        "other-factory",
        "located",
    ] {
        let mut doc = base_document();
        let p = &mut doc.projects[0];
        let rare = q("gain", "rare");
        match path {
            "preferred" => p.planning.machine_preferences.push(q("assembler", "rare")),
            "module" => p.planning.enumerate_modules.push(rare),
            "tower" | "tower-module" => {
                let mut b = metatorio_core::BeaconConfig::default();
                if path == "tower" {
                    b.beacon = q("b", "rare");
                } else {
                    b.modules.push((rare, 0));
                }
                let mut template = metatorio_factorio_model::AutoBeaconPlan::default();
                template.module_config.beacons.push(b);
                p.planning.enumerate_beacons.push(template);
            }
            "major" => p.settings.major_quality = "rare".into(),
            "other-factory" => p.scopes.push(FactoryDocument {
                id: FactoryId(44),
                targets: vec![FlowTarget {
                    id: TargetId(45),
                    flow: DualVar::item(q("part", "rare")).into(),
                    amount: 1.,
                }],
                ..Default::default()
            }),
            "located" => p.scopes.push(FactoryDocument {
                id: FactoryId(77),
                external_inputs: vec![ExternalInput {
                    id: ExternalInputId(78),
                    flow: Resource::new(Location::space(), DualVar::item(q("ore", "rare"))),
                    penalty: 1.,
                }],
                ..Default::default()
            }),
            _ => unreachable!(),
        }
        let mut r = Runtime::from_document(doc.clone()).unwrap();
        r.install_context("game".into(), game()).unwrap();

        // Every path contains one explicit rare reference. It must raise
        // the production ceiling in both the owning project and its child
        // without changing the saved "normal" default.
        let snap = r.project_settings_snapshot(P).unwrap();
        assert_eq!(snap.project, P);
        assert_eq!(
            snap.selected.settings.quality_limit.as_deref(),
            Some("rare"),
            "{path}"
        );
        let game = snap.base_game_state();
        assert_eq!(game.max_quality, 1, "{path}");
        let f = r.factory_snapshot(P, F).unwrap();
        assert_eq!(f.selected, snap.selected, "{path}");
        assert_eq!(f.game_state().max_quality, 1, "{path}");
        assert_eq!(r.state().read_snapshot().export_document(), doc);
        assert_eq!(r.state().revision(), 0);
    }
}

#[test]
fn prepared_project_never_publishes_against_a_replaced_store() {
    let mut r = setup();
    let make = |r: &Runtime| {
        r.new_project_task("game")
            .unwrap()
            .build("new".into(), "configured".into(), |p, f| {
                vec![AppMessage::edit(
                    p,
                    f,
                    ScopeAction::Target(TargetAction::add(DualVar::item(q("part", "rare")), 1.0)),
                )]
            })
            .unwrap()
    };
    let aborted = make(&r);
    let old = make(&r);
    let revision = r.state().revision();
    drop(aborted);
    r.install_context("game".into(), game()).unwrap();
    let before = r.state().checkpoint();
    assert_eq!(before.revision(), revision);
    assert!(
        old.publish(&mut r)
            .unwrap_err()
            .to_string()
            .contains("已更换")
    );
    assert_eq!(r.state().checkpoint(), before);
    let live = make(&r);
    r.dispatch(major()).unwrap();
    let earlier = r.state().read_snapshot();
    let receipt = live.publish(&mut r).unwrap();
    assert_eq!(receipt.revision, revision + 2);
    let id = receipt.created.projects[0];
    assert_ne!(id, P);
    let project = r.state().read_project(id).unwrap();
    assert_eq!(
        project
            .setting::<fields::QualityLimit>()
            .unwrap()
            .as_deref(),
        Some("rare")
    );
    let (_, factory) = project.factories().next().unwrap();
    assert_eq!(receipt.created.targets, [factory.target_id(0).unwrap()]);
    r.undo().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        earlier.export_document()
    );
}

/// An old file can declare a low ceiling while another line requires a
/// higher one. Removing the last such line is not permission to lower it.
#[test]
#[cfg(feature = "highs")]
fn cleanup_and_planning_carry_the_effective_floor_as_one_history_step() {
    for universe in [false, true] {
        for cleanup in [true, false] {
            let mut doc = base_document();
            let p = &mut doc.projects[0];
            let scope = FactoryId(44);
            let ore = Resource::from(DualVar::item("ore".into()))
                .at_default(universe.then(Location::space).as_ref());
            p.scopes.push(FactoryDocument {
                id: scope,
                strict_source: true,
                targets: vec![FlowTarget {
                    id: TargetId(46),
                    flow: ore.clone(),
                    amount: 1.,
                }],
                external_inputs: vec![ExternalInput {
                    id: ExternalInputId(47),
                    flow: ore,
                    penalty: 0.5,
                }],
                mechanics: vec![disabled_row(45, "rare", universe)].into(),
                ..Default::default()
            });
            let mut r = Runtime::from_document(doc.clone()).unwrap();
            r.install_context("game".into(), game()).unwrap();
            let effective = |r: &Runtime| {
                r.state()
                    .resolved_inputs(P, None, r.context_store(P).unwrap())
                    .unwrap()
                    .settings
                    .quality_limit
            };
            assert_eq!(effective(&r).as_deref(), Some("rare"));
            if cleanup {
                let (result, _) = r
                    .factory_snapshot(P, scope)
                    .unwrap()
                    .prepare_cleanup(CleanupAction::RemoveUnused)
                    .unwrap()
                    .apply(&mut r)
                    .unwrap();
                assert!(result.changed);
            } else {
                r.auto_plan(P, scope).unwrap();
            }
            assert_eq!(
                effective(&r).as_deref(),
                Some("rare"),
                "universe={universe}, cleanup={cleanup}"
            );
            assert_eq!(r.state().revision(), 1);
            assert!(r.state().read_scope(P, scope).unwrap().is_empty());
            assert_eq!(stored_limit(&r), Some("rare"));
            let after = r.state().read_snapshot().export_document();
            assert_eq!(
                after.projects[0].factories().next().unwrap(),
                doc.projects[0].factories().next().unwrap()
            );
            r.undo().unwrap();
            assert_eq!(r.state().read_snapshot().export_document(), doc);
            r.redo().unwrap();
            assert_eq!(r.state().read_snapshot().export_document(), after);
        }
    }
}

const U: FactoryId = FactoryId(3);
const DETACHED: FactoryId = FactoryId(4);

fn implicit_document(universe: bool, local: bool) -> AppDocument {
    let limit =
        || serde_json::from_value(json!([{"field":"quality_limit","value":"normal"}])).unwrap();
    AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("game".into()),
        settings: ProjectSettings {
            all_accessible: false,
            ..Default::default()
        },
        scopes: vec![
            FactoryDocument {
                id: F,
                ..Default::default()
            },
            FactoryDocument {
                id: DETACHED,
                overrides: limit(),
                ..Default::default()
            },
            FactoryDocument {
                id: U,
                discover_sites: true,
                ..Default::default()
            },
            FactoryDocument {
                id: FactoryId(5),
                overrides: if local { limit() } else { Default::default() },
                mechanics: vec![disabled_row(6, "rare", universe)].into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    }])
}

fn implicit_runtime(universe: bool, local: bool) -> Runtime {
    Runtime::from_document(implicit_document(universe, local)).unwrap()
}

fn stored_limit(r: &Runtime) -> Option<&str> {
    r.state()
        .read_project(P)
        .unwrap()
        .setting::<fields::QualityLimit>()
        .unwrap()
        .as_deref()
}

fn assert_peers(r: &Runtime, result: &DispatchResult, expected: Option<&str>, advanced: bool) {
    for scope in [F, U, DETACHED] {
        let detached = scope == DETACHED;
        let changed = advanced && !detached;
        assert_eq!(
            r.effective_settings(P, scope)
                .unwrap()
                .settings
                .quality_limit
                .as_deref(),
            if detached { Some("normal") } else { expected }
        );
        let version = if changed { result.revision } else { 0 };
        let table = r.state().read_scope(P, scope).unwrap();
        assert_eq!(table.solve_version(), version);
        assert_eq!(table.planning_version(), version);
        let cache_key = r.factory_task(P, scope).unwrap().numerical_key();
        assert_eq!(cache_key.1, version);
        let command = RuntimeCommand::Recompute {
            project: P,
            target: scope,
        };
        assert_eq!(
            result.commands.iter().filter(|c| **c == command).count(),
            usize::from(changed)
        );
    }
}

#[test]
fn deleting_the_only_implicit_floor_invalidates_inheriting_peers_and_pending_plans() {
    let target = FactoryId(5);
    for located in [false, true] {
        for online in [false, true] {
            let mut r = implicit_runtime(located, false);
            let original = r.state().read_snapshot();
            if online {
                r.install_context("game".into(), game()).unwrap();
            }
            let remove = AppMessage::Project {
                project: P,
                action: ProjectAction::RemoveScope { target },
            };
            let receipt = r.dispatch(remove.clone()).unwrap();
            if !online {
                r.install_context("game".into(), game()).unwrap();
            }
            assert_peers(&r, &receipt, None, online);
            let a = r.factory_snapshot(P, F).unwrap();
            let b = r.factory_snapshot(P, U).unwrap();
            let guard = r.edit_guard(P).unwrap();
            let undo = r
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                })
                .unwrap();
            assert_peers(&r, &undo, Some("rare"), true);
            assert_eq!(
                r.state().read_snapshot().export_document(),
                original.export_document()
            );
            let redo = r
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                })
                .unwrap();
            assert_peers(&r, &redo, None, true);
            assert!(!a.current(&r));
            assert!(!b.current(&r));
            let inherit = AppMessage::edit(
                P,
                DETACHED,
                ScopeAction::InheritSettings {
                    fields: vec![fields::QualityLimit::KEY],
                },
            );
            assert_eq!(
                r.check_edit(&guard, &inherit).unwrap_err().code,
                "stale-edit"
            );
            r.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
            let branch = r.dispatch(remove).unwrap();
            assert_peers(&r, &branch, None, true);
            assert!(branch.history.workspace.redo.is_none());
        }
    }
}

#[test]
fn remaining_requirement_keeps_shared_solutions_and_pending_plans_live() {
    let mut doc = implicit_document(true, false);
    let project = &mut doc.projects[0];
    project.context_id = None;
    project.scopes[0].targets.push(FlowTarget {
        id: TargetId(7),
        flow: DualVar::item(q("part", "rare")).into(),
        amount: 1.,
    });
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("game".into(), game()).unwrap();
    r.set_active_context(Some("game".into()));
    let a = r.factory_snapshot(P, F).unwrap();
    let b = r.factory_snapshot(P, U).unwrap();
    for action in [
        AppMessage::Project {
            project: P,
            action: ProjectAction::RemoveScope {
                target: FactoryId(5),
            },
        },
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
        AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        },
    ] {
        let result = r.dispatch(action).unwrap();
        assert_peers(&r, &result, Some("rare"), false);
        assert!(a.current(&r));
        assert!(b.current(&r));
    }
}

#[test]
fn offline_row_history_tracks_only_its_effective_quality_owner() {
    for universe in [false, true] {
        for local in [false, true] {
            let mut r = implicit_runtime(universe, local);
            let original = r.state().read_snapshot();
            let action = MechanicAction::Select(SelectionEdit::Machine(q("assembler", "normal")));
            let mechanic = MechanicId(6);
            let edit = if universe {
                AppMessage::edit(P, FactoryId(5), ScopeAction::Mechanic { mechanic, action })
            } else {
                AppMessage::edit(P, FactoryId(5), ScopeAction::Mechanic { mechanic, action })
            };
            let base = r.dispatch(edit).unwrap().revision;
            r.install_context("game".into(), game()).unwrap();
            let guard = r.edit_guard(P).unwrap();
            let undo = r
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                })
                .unwrap();
            let update = r.sync_document(Some(base)).update;
            let expected = if universe { FactoryId(5) } else { FactoryId(5) };
            let DocumentUpdate::Row {
                project: P,
                scope,
                entry,
                ..
            } = update
            else {
                panic!("expected a single machine edit")
            };
            assert_eq!(scope, expected);
            assert_eq!(entry.id, mechanic);
            assert_eq!(entry.location.is_some(), universe);
            assert_eq!(entry.mechanic.machine, Some(q("assembler", "rare")));
            assert_eq!(
                r.state().read_snapshot().export_document(),
                original.export_document()
            );
            assert_peers(&r, &undo, (!local).then_some("rare"), !local);
            let localize = AppMessage::edit(
                P,
                F,
                ScopeAction::LocalizeSettings {
                    fields: vec![fields::QualityLimit::KEY],
                },
            );
            assert_eq!(r.check_edit(&guard, &localize).is_ok(), local);
            let redo = r
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                })
                .unwrap();
            assert_peers(&r, &redo, None, !local);
            for receipt in [&undo, &redo] {
                let first = receipt.commands.iter().find_map(|command| match command {
                    RuntimeCommand::Recompute {
                        target: factory, ..
                    } if !universe => Some(factory.0),
                    RuntimeCommand::Recompute { target: id, .. } if universe => Some(id.0),
                    _ => None,
                });
                assert_eq!(first, Some(5));
            }
        }
    }
}

#[test]
fn localize_freezes_only_the_visible_shared_ceiling() {
    for target in [F, U] {
        for (online, local) in [(true, false), (false, false), (true, true)] {
            // The rare machine is in another universe. Its ceiling is
            // shared only with a loaded catalog and an inherited limit.
            let mut r = implicit_runtime(true, local);
            if online {
                r.install_context("game".into(), game()).unwrap();
            }
            let key = fields::QualityLimit::KEY;
            let receipt = r
                .dispatch(AppMessage::edit(
                    P,
                    target,
                    ScopeAction::LocalizeSettings {
                        fields: vec![fields::TimeScale::KEY, key, key],
                    },
                ))
                .unwrap();
            assert!(receipt.changed);
            let scope = r.state().read_scope(P, target).unwrap();
            assert!(scope.local_fields().any(|k| k == key));
            assert_eq!(
                scope.setting::<fields::QualityLimit>().unwrap().as_deref(),
                (online && !local).then_some("rare")
            );
        }
    }
}

#[test]
fn display_edits_do_not_persist_an_implicit_floor_in_another_scope() {
    for local in [false, true] {
        let mut r = implicit_runtime(true, local);
        r.install_context("game".into(), game()).unwrap();
        let before = r.state().read_snapshot().export_document();
        let original = &before.projects[0];
        let source = r.factory_snapshot(P, FactoryId(5)).unwrap();
        let key = fields::TimeScale::KEY;
        for edit in [
            AppMessage::edit(P, F, ScopeAction::LocalizeSettings { fields: vec![key] }),
            AppMessage::Settings {
                project: P,
                target: Some(F),
                action: SettingAction::replace::<fields::TimeScale>(TimeScale::Hours),
            },
            AppMessage::edit(P, F, ScopeAction::InheritSettings { fields: vec![key] }),
        ] {
            let guard = r.edit_guard(P).unwrap();
            let receipt = r.dispatch_checked(&guard, edit.clone()).unwrap();
            assert!(receipt.changed);
            assert!(r.check_edit(&guard, &edit).is_err());
            assert!(
                !receipt
                    .commands
                    .iter()
                    .any(|command| matches!(command, RuntimeCommand::Recompute { .. }))
            );
            let saved = r.state().export_project(P).unwrap();
            assert_eq!(saved.settings, original.settings);
            assert_eq!(saved.scopes[1..], original.scopes[1..]);
            assert!(source.current(&r));
        }
        assert_eq!(r.state().read_snapshot().export_document(), before);
    }
}

#[test]
fn inspecting_an_old_quality_limit_matches_the_solve_and_never_repairs_the_file() {
    for local in [true, false] {
        let mut r = implicit_runtime(true, local);
        let before = r.state().checkpoint();
        assert_eq!(r.effective_quality_limit(P, None).unwrap(), None);
        r.install_context("game".into(), game()).unwrap();
        for scope in [None, Some(DETACHED), Some(F), Some(U), Some(FactoryId(5))] {
            let snapshot = r.settings_snapshot(P, scope).unwrap();
            let game = snapshot.base_game_state();
            let quality = r.effective_quality_limit(P, scope).unwrap().unwrap();
            assert_eq!(quality, game.qualities[game.max_quality]);
            if scope == Some(FactoryId(5)) {
                assert_eq!(quality, "rare");
            }
        }
        assert_eq!(r.state().checkpoint(), before);
        r.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<fields::AllAccessible>(true),
        })
        .unwrap();
        assert_eq!(
            r.effective_quality_limit(P, Some(DETACHED))
                .unwrap()
                .as_deref(),
            Some("rare")
        );
    }
}

#[test]
fn ceiling_read_pins_the_world_and_catalog_and_disambiguates_reused_ids() {
    let mut doc = implicit_document(true, false);
    let other = ProjectId(8);
    doc.projects.push(ProjectDocument {
        id: other,
        context_id: Some("game".into()),
        settings: ProjectSettings {
            all_accessible: false,
            quality_limit: Some("absent".into()),
            ..Default::default()
        },
        scopes: vec![
            FactoryDocument {
                id: F,
                ..Default::default()
            },
            FactoryDocument {
                id: U,
                discover_sites: true,
                overrides: serde_json::from_value(json!([{"field":"all_accessible","value":true}]))
                    .unwrap(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let mut r = Runtime::from_document(doc).unwrap();
    let f = Some(F);
    let u = Some(U);
    let offline = r.quality_limit_task(P, f);
    r.install_context("game".into(), game()).unwrap();
    assert_eq!(offline().unwrap(), None);
    for (p, scope, expected) in [
        (P, u, "rare"),
        (P, f, "rare"),       // shared floor from a disabled sibling
        (other, f, "normal"), // unknown saved limit
        (other, u, "rare"),   // sibling with local all-accessible
    ] {
        let full = r.settings_snapshot(p, scope).unwrap();
        let store = r.context_store(p).unwrap();
        assert_eq!(
            Runtime::resolved_quality_limit(&full.selected, store),
            Some(expected)
        );
        assert_eq!(
            r.effective_quality_limit(p, scope).unwrap().as_deref(),
            Some(expected)
        );
    }
    assert!(matches!(
        r.effective_quality_limit(other, Some(DETACHED)),
        Err(RuntimeError::FactoryNotFound { .. })
    ));
    let saved = r.quality_limit_task(other, f);
    r.dispatch(AppMessage::Settings {
        project: other,
        target: f,
        action: SettingAction::replace::<fields::AllAccessible>(true),
    })
    .unwrap();
    let live = r.quality_limit_task(other, f);
    r.install_context(
        "game".into(),
        PrototypeStore::load(&json!({
            "quality":{"normal":{"level":0,"next":"epic"},"epic":{"level":1}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved().unwrap().as_deref(), Some("normal"));
    assert_eq!(live().unwrap().as_deref(), Some("rare"));
    assert_eq!(
        r.effective_quality_limit(other, f).unwrap().as_deref(),
        Some("epic")
    );
    assert_eq!(
        r.effective_quality_limit(P, f).unwrap().as_deref(),
        Some("normal")
    );
}

// An unrelated local edit must also reconcile a disabled row in a sibling
// universe. Give the two rows the same file ID to exercise scope ownership.
fn quality_pair(local: bool) -> Runtime {
    let mut doc = implicit_document(true, local);
    doc.projects[0].scopes[0]
        .mechanics
        .push(disabled_row(6, "normal", false));
    Runtime::from_document(doc).unwrap()
}

fn toggle(enabled: bool) -> AppMessage {
    AppMessage::edit(
        P,
        F,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: MechanicId(6),
            enabled,
        }),
    )
}

#[test]
fn comparing_quality_orders_uses_the_entire_chain() {
    let mut r = quality_pair(true);
    let target = FactoryId(5);
    let limit = |r: &Runtime| {
        r.state()
            .resolved_settings(P, Some(target))
            .unwrap()
            .settings
            .quality_limit
    };
    r.dispatch(AppMessage::Settings {
        project: P,
        target: Some(target),
        action: SettingAction::replace::<fields::QualityLimit>(Some("epic".into())),
    })
    .unwrap();
    let order = |a: &str, b: &str| {
        PrototypeStore::load(&json!({"quality":{
            "normal":{"level":0,"next":a},(a):{"level":1,"next":b},(b):{"level":2}
        }}))
        .unwrap()
    };
    r.install_context("game".into(), order("rare", "epic"))
        .unwrap();
    r.dispatch(toggle(true)).unwrap();
    assert_eq!(limit(&r).as_deref(), Some("epic"));
    r.install_context("game".into(), order("epic", "rare"))
        .unwrap();
    r.dispatch(toggle(false)).unwrap();
    assert_eq!(limit(&r).as_deref(), Some("rare"));
    assert_eq!(stored_limit(&r), None);
    r.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    assert_eq!(limit(&r).as_deref(), Some("epic"));
    r.dispatch(toggle(false)).unwrap();
    assert_eq!(limit(&r).as_deref(), Some("rare"));
}

#[test]
fn offline_rows_history_and_bulk_changes_invalidate_project_quality() {
    let machine = |quality| {
        AppMessage::edit(
            P,
            FactoryId(5),
            ScopeAction::Mechanic {
                mechanic: MechanicId(6),
                action: MechanicAction::Select(SelectionEdit::Machine(q("assembler", quality))),
            },
        )
    };
    for mode in ["offline", "undo", "settings"] {
        let mut r = quality_pair(false);
        r.dispatch(machine("normal")).unwrap();
        r.install_context("game".into(), game()).unwrap();
        r.dispatch(toggle(true)).unwrap();
        if mode == "undo" {
            r.undo().unwrap(); // first toggle
            r.undo().unwrap();
        } else {
            r.remove_context("game");
            r.dispatch(if mode == "offline" {
                machine("rare")
            } else {
                major()
            })
            .unwrap();
            r.install_context("game".into(), game()).unwrap();
        }
        assert_eq!(stored_limit(&r), None);
        let before = r.state().read_snapshot();
        r.dispatch(toggle(mode == "undo")).unwrap();
        assert_eq!(stored_limit(&r), Some("rare"), "{mode}");
        r.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_eq!(
            r.state().read_snapshot().export_document(),
            before.export_document()
        );
    }
}

#[test]
fn flow_cache_sees_the_effective_ceiling_of_its_pinned_publication() {
    // The card's own normal assembler is unchanged. Its recipe consumes
    // one grade higher ore, capped by the *shared* effective quality.
    fn ore_grade(r: &Runtime, expected: &str) {
        let scope = F;
        let inputs = r.settings_task(P, Some(scope)).unwrap().resolve().unwrap();
        let game = inputs.base_game_state();
        let row = r
            .state()
            .read_scope(P, scope)
            .unwrap()
            .factory_entry(0)
            .unwrap();
        let ctx = metatorio_core::Context::new(&inputs.store, &game);
        let expansion = metatorio_core::expand::expand([(row.id, &row.mechanic.activity)], &ctx);
        assert_eq!(
            expansion.variables[0]
                .flow
                .get(&DualVar::item(q("ore", expected))),
            Some(&-1.0)
        );
        assert_eq!(stored_limit(r), None);
    }
    let mut r = quality_pair(false);
    r.install_context("game".into(), game()).unwrap();
    ore_grade(&r, "rare");
    let before = r.sync_task(None);
    let deletion = r
        .dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::RemoveScope {
                target: FactoryId(5),
            },
        })
        .unwrap();
    ore_grade(&r, "normal");
    let after = r.sync_task(Some(0));
    r.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    ore_grade(&r, "rare");
    let restored = r.sync_document(Some(deletion.revision));

    // Execute queued work only after editing the World and evicting the game.
    // Factory 4 detaches its own floor and must not share this invalidation.
    r.remove_context("game");
    let field =
        |sync: DocumentSync| serde_json::to_value(sync).unwrap()["implicit_quality"].clone();
    let expected = json!([[1, 2, 1], [1, 3, 1], [1, 5, 1]]);
    assert_eq!(field(before()), expected);
    assert_eq!(field(after()), serde_json::Value::Null);
    assert_eq!(field(restored), expected);
    assert_eq!(field(r.sync_document(None)), serde_json::Value::Null);
    let mut local = quality_pair(true);
    local.install_context("game".into(), game()).unwrap();
    ore_grade(&local, "normal");
    assert_eq!(field(local.sync_document(None)), json!([[1, 5, 1]]));
}

#[test]
fn sparse_quality_sources_preserve_project_and_factory_order() {
    let mut doc = implicit_document(true, true);
    let sample = doc.projects.remove(0);
    for (id, context) in [(8, "game"), (1, "offline"), (5, "flat"), (3, "game")] {
        let mut project = sample.clone();
        project.id = ProjectId(id);
        project.context_id = Some(context.into());
        doc.projects.push(project);
    }
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("game".into(), game()).unwrap();
    r.install_context(
        "flat".into(),
        PrototypeStore::load(&json!({"quality":{"normal":{"level":0}}})).unwrap(),
    )
    .unwrap();
    let sync = r.sync_document(None);
    assert_eq!(json!(sync.implicit_quality), json!([[8, 5, 1], [3, 5, 1]]));
    let versions = json!(sync.solve_generations);
    for (i, p) in [8, 1, 5, 3].into_iter().enumerate() {
        assert_eq!(versions[i * 4], json!([p, 2, 0]));
        assert_eq!(versions[i * 4 + 3], json!([p, 5, 0]));
    }
}
