//! Same factory, different research and planning scenarios. Assertions on
//! solutions, prepared plans, edit lifetimes and visibility use one fixture.
use metatorio_core::{Accessible, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::settings::{SettingField, fields};
use metatorio_runtime::{analysis::AnalysisScope as Scope, *};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const A: Scope = Scope::Factory(FactoryId(2));
const B: Scope = Scope::Factory(FactoryId(3));
const U: Scope = Scope::Universe(UniverseId(4));

fn setup() -> Runtime {
    let raw = json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1,"next":"legendary"},"legendary":{"level":2}},
        "item":{"ore":{},"part":{},"science":{}},
        "recipe":{"part":{"category":"crafting","enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"part","amount":1}]}},
        "module":{"boost":{"category":"speed","tier":1,"effect":{"speed":0.5}}},
        "lab":{"lab":{"inputs":["science"],"energy_source":{"type":"void"}}},
        "technology":{"efficiency":{"prerequisites":[],"enabled":true,"max_level":"infinite",
            "effects":[{"type":"change-recipe-productivity","recipe":"part","change":0.1}],
            "unit":{"count":1,"time":1,"ingredients":[]}}},
        "assembling-machine":{
            "slow":{"crafting_speed":1.0,"crafting_categories":["crafting"],"energy_source":{"type":"void"},
                "allowed_effects":["speed","productivity"],"module_slots":1},
            "fast":{"crafting_speed":3.0,"crafting_categories":["crafting"],"energy_source":{"type":"void"},
                "allowed_effects":["speed","productivity"],"module_slots":1}
        }
    });
    let part = json!({"Item":IdWithQuality::from("part")});
    let ore = json!({"Item":IdWithQuality::from("ore")});
    let row = json!({"type":"recipe","recipe":IdWithQuality::from("part"),"machine":IdWithQuality::from("slow")});
    let space = json!({"kind":"space"});
    let factory = |id: u32| {
        json!({"id":id,"strict_source":true,
            "mechanics":[{"id":id*10,"enabled":true,"mechanic":row}],
            "targets":[{"id":id*10+1,"flow":part,"amount":12.0}],
            "external_inputs":[{"id":id*10+2,"flow":ore,"penalty":2.0}]
        })
    };
    let document=serde_json::from_value(json!({"projects":[{"id":1,"context_id":"game",
        "settings":{"ignore_productivity":true},
        "factories":[factory(2),factory(3)],"universes":[{"id":4,"strict_source":true,
            "mechanics":[{"id":40,"enabled":true,"mechanic":{"type":"local","location":space,"mechanic":row}}],
            "targets":[{"id":41,"amount":12.0,"flow":{"location":space,"flow":part}}],
            "external_inputs":[{"id":42,"penalty":2.0,"flow":{"location":space,"flow":ore}}]
        }]}]})).unwrap();
    let mut r = Runtime::from_document(document).unwrap();
    r.install_context("game".into(), PrototypeStore::load(&raw).unwrap())
        .unwrap();
    r
}

fn message(target: Option<Scope>, action: SettingAction) -> AppMessage {
    AppMessage::Settings {
        project: P,
        target,
        action,
    }
}
fn edit(target: Scope, action: SettingAction) -> AppMessage {
    message(Some(target), action)
}
fn project(action: SettingAction) -> AppMessage {
    message(None, action)
}
fn localize(target: Scope, fields: &[SettingKey]) -> AppMessage {
    AppMessage::edit(
        P,
        target,
        ScopeAction::LocalizeSettings {
            fields: fields.to_vec(),
        },
    )
}
fn inherit(target: Scope, fields: &[SettingKey]) -> AppMessage {
    AppMessage::edit(
        P,
        target,
        ScopeAction::InheritSettings {
            fields: fields.to_vec(),
        },
    )
}
fn tech(level: u32) -> SettingAction {
    SettingAction::SetInfiniteTechLevel {
        level: InfiniteTechLevel {
            tech: "efficiency".into(),
            level,
        },
    }
}
fn effective(r: &Runtime, target: Scope) -> ProjectSnapshot {
    r.settings_snapshot(P, Some(target)).unwrap()
}
fn setting<F: SettingField>(r: &Runtime, target: Scope) -> &F::Value {
    r.state().setting::<F>(P, Some(target)).unwrap()
}
fn stamps(r: &Runtime) -> [u64; 3] {
    [A, B, U].map(|s| r.state().read_scope(P, s).unwrap().solve_version())
}
fn requests(receipt: &DispatchResult) -> Vec<Scope> {
    receipt
        .commands
        .iter()
        .filter_map(|c| match c {
            RuntimeCommand::Recompute { target, .. } => Some(*target),
            _ => None,
        })
        .collect()
}

#[test]
fn every_field_can_be_detached_and_reattached_without_invalidating_unchanged_lps() {
    let mut r = setup();
    let start = r.state().read_snapshot().export_document();
    let p = &start.projects[0];
    let keys = SettingKey::ALL;
    let settings = json!(p.settings);
    let planning = json!(p.planning);
    assert_eq!(
        keys.len(),
        settings.as_object().unwrap().len() + planning.as_object().unwrap().len()
    );
    for scope in [A, U] {
        let message = localize(scope, keys);
        let first = r.dispatch(message.clone()).unwrap();
        assert!(first.changed);
        assert_eq!(requests(&first), []);
        let frame = r.state().read_snapshot();
        assert!(!frame.export_document().origin.is_legacy());
        let local: Vec<_> = frame.scope(P, scope).unwrap().local_fields().collect();
        assert_eq!(local.len(), keys.len());
        assert!(keys.iter().all(|key| local.contains(key)));
        let saved = frame.export_project(P).unwrap();
        let layer = match scope {
            Scope::Factory(id) => {
                &saved
                    .factories
                    .iter()
                    .find(|f| f.id == id)
                    .unwrap()
                    .overrides
            }
            Scope::Universe(id) => {
                &saved
                    .universes
                    .iter()
                    .find(|u| u.id == id)
                    .unwrap()
                    .overrides
            }
        };
        assert_eq!(layer.iter().count(), keys.len());
        let wire = serde_json::to_value(layer).unwrap();
        for key in keys {
            let encoded = serde_json::to_value(key).unwrap();
            let field = encoded.as_str().unwrap();
            let expected = settings.get(field).or_else(|| planning.get(field)).unwrap();
            let entry = wire
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["field"] == field)
                .unwrap();
            assert_eq!(entry.get("value"), Some(expected), "{field}");
        }
        assert_eq!(
            *layer,
            serde_json::from_value::<LocalSettings>(wire).unwrap()
        );
        assert!(!r.dispatch(message).unwrap().changed);
        let undo = r.undo().unwrap();
        assert_eq!(requests(&undo), []);
        assert_eq!(r.state().read_snapshot().export_document(), start);
        r.redo().unwrap();
        r.dispatch(inherit(scope, keys)).unwrap();
        assert_eq!(r.state().read_snapshot().export_document(), start);
        assert_eq!(stamps(&r), [0, 0, 0]);
    }
}

#[test]
fn localizing_a_list_shares_its_snapshot_until_either_side_is_edited() {
    use fields::InfiniteLevels;
    let keys = [
        InfiniteLevels::KEY,
        fields::TimeScale::KEY,
        InfiniteLevels::KEY,
    ];
    for target in [A, U] {
        let mut r = setup();
        r.dispatch(project(tech(7))).unwrap();
        let before = r.state().read_snapshot();
        let saved = before
            .project(P)
            .unwrap()
            .setting::<InfiniteLevels>()
            .unwrap();
        let receipt = r.dispatch(localize(target, &keys)).unwrap();
        assert!(receipt.changed && requests(&receipt).is_empty());
        assert!(std::ptr::eq(saved, setting::<InfiniteLevels>(&r, target)));
        assert!(!r.dispatch(localize(target, &keys)).unwrap().changed);

        r.dispatch(project(tech(8))).unwrap();
        assert!(std::ptr::eq(saved, setting::<InfiniteLevels>(&r, target)));
        assert_eq!(saved[0].level, 7);
        assert_eq!(setting::<InfiniteLevels>(&r, B)[0].level, 8);
        r.dispatch(edit(target, tech(9))).unwrap();
        assert_eq!(setting::<InfiniteLevels>(&r, target)[0].level, 9);
        assert_eq!(saved[0].level, 7);
        r.undo().unwrap();
        assert!(std::ptr::eq(saved, setting::<InfiniteLevels>(&r, target)));
        r.redo().unwrap();
        assert_eq!(setting::<InfiniteLevels>(&r, target)[0].level, 9);

        r.dispatch(inherit(target, &[InfiniteLevels::KEY])).unwrap();
        assert!(std::ptr::eq(
            setting::<InfiniteLevels>(&r, B),
            setting::<InfiniteLevels>(&r, target)
        ));
        assert_eq!(
            r.state()
                .read_scope(P, target)
                .unwrap()
                .local_fields()
                .collect::<Vec<_>>(),
            [fields::TimeScale::KEY]
        );
    }
}

#[test]
fn incremental_noops_preserve_inheritance_history_and_later_project_edits() {
    use PlanningAction::*;
    use SettingAction::Planning;

    let add = |id: &str| Planning(AddMachinePreference { machine: id.into() });
    for target in [A, U] {
        let mut r = setup();
        r.dispatch(project(add("slow"))).unwrap();
        r.dispatch(project(tech(7))).unwrap();
        r.dispatch(project(add("fast"))).unwrap();
        r.undo().unwrap();
        let before = r.state().checkpoint();
        let guard = r.edit_guard(P).unwrap();
        // "fast" and "part" are valid prototypes, absent only from these lists.
        for action in [
            Planning(RemoveMachinePreference {
                machine: "fast".into(),
            }),
            add("slow"),
            Planning(ReorderMachinePreference {
                machine: "slow".into(),
                position: 0,
            }),
            tech(7),
            SettingAction::RemoveRecipeProductivity {
                recipe: "part".into(),
            },
        ] {
            let receipt = r.dispatch_checked(&guard, edit(target, action)).unwrap();
            assert!(!receipt.changed && receipt.commands.is_empty());
            assert_eq!(r.state().checkpoint(), before);
        }
        assert!(
            r.state()
                .read_scope(P, target)
                .unwrap()
                .local_fields()
                .next()
                .is_none()
        );

        r.redo().unwrap();
        r.dispatch(project(tech(8))).unwrap();
        assert_eq!(
            setting::<fields::MachinePreferences>(&r, target),
            setting::<fields::MachinePreferences>(&r, B)
        );
        assert_eq!(setting::<fields::MachinePreferences>(&r, target).len(), 2);
        assert_eq!(setting::<fields::InfiniteLevels>(&r, target)[0].level, 8);
    }
}

#[test]
fn localize_still_validates_a_repairable_legacy_default_atomically() {
    let mut doc = setup().state().read_snapshot().export_document();
    doc.projects[0].planning.alternative_count = Some(0);
    let mut r = Runtime::from_document(doc).unwrap();
    let before = r.state().read_snapshot();
    let keys = [fields::TimeScale::KEY, fields::AlternativeCount::KEY];
    assert!(r.dispatch(localize(A, &keys)).is_err());
    assert!(before.is_current(r.state()));
    assert!(r.dispatch(localize(A, &keys[..1])).unwrap().changed);
}

#[test]
fn local_fields_are_atomic_and_cannot_smuggle_project_commands() {
    let mut r = setup();
    let initial = r.state().checkpoint();
    // Project-only operations are unrepresentable in the typed command.
    // A caller sending either the direct or the old nested shape must fail.
    for command in [
        json!({"set-context":{"context":null}}),
        json!({"remove-scope":{"target":B}}),
    ] {
        serde_json::from_value::<ProjectAction>(command.clone()).unwrap();
        for action in [command.clone(), json!({"set":command})] {
            let wire = json!({"scope":"settings","action":{
                "project":P,"target":A,"action":action
            }});
            assert!(serde_json::from_value::<AppMessage>(wire).is_err());
        }
    }
    for failure in [
        edit(
            U,
            SettingAction::replace::<fields::MiningProductivity>(-0.25),
        ),
        edit(
            A,
            SettingAction::replace::<fields::AlternativeCount>(Some(0)),
        ),
        edit(
            A,
            SettingAction::Planning(PlanningAction::RemoveEnumeratedBeacon { beacon: 44 }),
        ),
        edit(
            U,
            SettingAction::replace::<fields::MajorQuality>("no-such-quality".into()),
        ),
        edit(Scope::Factory(FactoryId(4)), tech(10)),
        edit(Scope::Universe(UniverseId(2)), tech(10)),
    ] {
        assert!(r.dispatch(failure).is_err());
        assert_eq!(r.state().checkpoint(), initial);
    }
    let guard = r.edit_guard(P).unwrap();
    r.dispatch_checked(&guard, edit(A, tech(3))).unwrap();
    r.dispatch_checked(&guard, edit(B, tech(6))).unwrap();
    r.dispatch_checked(&guard, edit(U, tech(8))).unwrap();
    assert!(r.dispatch_checked(&guard, edit(A, tech(9))).is_err());
    r.undo().unwrap();
    assert!(r.dispatch_checked(&guard, edit(U, tech(12))).is_err());
    assert_eq!(stamps(&r), [1, 2, 4]);
}

#[test]
fn direct_writes_preserve_scope_validation_and_cannot_bypass_list_commands() {
    // The wire decoder is not an authority: native clients also construct
    // commands directly, and must not use a lookalike marker to address a slot.
    struct Impostor;
    impl settings::SettingField for Impostor {
        type Value = bool;
        const DEFINITION: settings::Definition<bool> = fields::AllAccessible::DEFINITION;
    }
    let mut r = setup();
    let before = r.state().checkpoint();
    for bad in [
        SettingAction::replace::<fields::QualityLimit>(Some("unknown".into())),
        SettingAction::replace::<fields::MajorQuality>("unknown".into()),
        SettingAction::replace::<fields::ReactorNeighbours>([("fast".into(), 1)].into()),
        SettingAction::replace::<fields::AlternativeCount>(Some(0)),
        SettingAction::replace::<fields::MiningProductivity>(f64::NAN),
        SettingAction::replace::<fields::MachinePreferences>(vec![IdWithQuality::from("slow")]),
        SettingAction::replace::<fields::EnumerateBeacons>(vec![]),
        SettingAction::replace::<fields::Milestones>(vec![]),
        SettingAction::replace::<Impostor>(true),
    ] {
        for msg in [project(bad.clone()), edit(A, bad.clone()), edit(U, bad)] {
            assert!(r.dispatch(msg).is_err());
            assert_eq!(r.state().checkpoint(), before);
        }
    }
}

#[test]
fn typed_and_wire_settings_commit_the_same_state_including_undo_and_accessibility() {
    let mut native = setup();
    let mut ipc = setup();
    let compare = |native: &Runtime, ipc: &Runtime| {
        let a = native.state();
        let b = ipc.state();
        assert_eq!(
            a.read_snapshot().export_document(),
            b.read_snapshot().export_document()
        );
        assert_eq!(a.revision(), b.revision());
        assert_eq!(a.dirty_projects(), b.dirty_projects());
        assert_eq!(a.history_status(), b.history_status());
        assert_eq!(a.project_revision(P), b.project_revision(P));
        for key in [A, B, U] {
            let stamps = |s: &RuntimeState| {
                let scope = s.read_scope(P, key).unwrap();
                (
                    scope.inputs_version(),
                    scope.planning_version(),
                    scope.solve_version(),
                )
            };
            assert_eq!(stamps(a), stamps(b));
        }
    };
    let ore = Accessible::Item("ore".into());
    for r in [&mut native, &mut ipc] {
        r.dispatch(project(SettingAction::AddMilestone {
            node: ore.clone(),
            unlocked: false,
        }))
        .unwrap();
        assert!(!r.project_accessibility(P).unwrap().is_accessible(&ore));
    }
    for (target, action, change) in [
        (
            None,
            SettingAction::replace::<fields::AllAccessible>(true),
            json!({"field":"all_accessible","value":true}),
        ),
        (
            Some(A),
            SettingAction::replace::<fields::AllAccessible>(false),
            json!({"field":"all_accessible","value":false}),
        ),
        (
            Some(U),
            SettingAction::replace::<fields::QualityLimit>(None),
            json!({"field":"quality_limit","value":null}),
        ),
        (
            Some(U),
            SettingAction::replace::<fields::AlternativeCount>(Some(8)),
            json!({"field":"alternative_count","value":8}),
        ),
        (
            Some(U),
            SettingAction::replace::<fields::IgnoreSurfaceConditions>(true),
            json!({"field":"ignore_surface_conditions","value":true}),
        ),
        (
            None,
            SettingAction::replace::<fields::MajorQuality>("rare".into()),
            json!({"field":"major_quality","value":"rare"}),
        ),
        (
            None,
            SettingAction::replace::<fields::QualityLimit>(Some("normal".into())),
            json!({"field":"quality_limit","value":"normal"}),
        ),
    ] {
        let wire = json!({"scope":"settings","action":{
            "project":P, "target":target, "action":{"set-value":change}
        }});
        let typed = message(target, action);
        assert_eq!(json!(typed), wire);
        let decoded = serde_json::from_value::<AppMessage>(wire).unwrap();
        assert_eq!(typed, decoded);
        let expected = native
            .dispatch_checked(&native.edit_guard(P).unwrap(), typed)
            .unwrap();
        assert_eq!(
            ipc.dispatch_checked(&ipc.edit_guard(P).unwrap(), decoded)
                .unwrap(),
            expected
        );
        compare(&native, &ipc);
        assert!(ipc.project_accessibility(P).unwrap().is_accessible(&ore));
        if expected.changed {
            assert_eq!(native.undo().unwrap(), ipc.undo().unwrap());
            compare(&native, &ipc);
            assert_eq!(native.redo().unwrap(), ipc.redo().unwrap());
            compare(&native, &ipc);
        }
    }
    assert!(
        !effective(&ipc, A)
            .resolve_accessibility()
            .is_accessible(&ore)
    );
    assert!(
        effective(&ipc, U)
            .resolve_accessibility()
            .is_accessible(&ore)
    );
    assert_eq!(
        ipc.state()
            .read_project(P)
            .unwrap()
            .setting::<fields::QualityLimit>()
            .unwrap()
            .as_deref(),
        Some("rare")
    );
}

#[test]
fn published_scope_versions_match_full_field_comparisons() {
    let mut r = setup();
    let solve = fields::InfiniteLevels::KEY;
    let plan = fields::AlternativeCount::KEY;
    let display = fields::TimeScale::KEY;
    for message in [
        localize(A, &[solve, display]),
        localize(U, &[plan]),
        project(tech(3)),
        project(SettingAction::replace::<fields::AlternativeCount>(Some(23))),
        project(SettingAction::replace::<fields::TimeScale>(
            TimeScale::Hours,
        )),
        inherit(A, &[solve]),
        localize(B, &[solve, plan]),
        edit(U, tech(8)),
        project(tech(8)),           // same as the local value on U
        inherit(U, &[solve, plan]), // one equal and one different effective value
        project(tech(9)),
    ] {
        let previous = r.state().read_snapshot();
        let result = r.dispatch(message).unwrap();
        assert!(result.changed);
        for scope in [A, B, U] {
            let old = previous.scope(P, scope).unwrap();
            let new = r.state().read_scope(P, scope).unwrap();
            assert_eq!(old.entity(), new.entity());
            // The public registry walks the actual links in both Worlds,
            // without shortcuts based on the project's unpublished diff.
            let (_, changes) = settings::builtin_settings()
                .component_changes(previous.world(), r.state().world(), new.entity())
                .unwrap();
            let stamp = |prior, changed| if changed { result.revision } else { prior };
            let solve = changes.iter().any(|v| v.value_changed && v.impact.solve());
            let plan = changes
                .iter()
                .any(|v| v.value_changed && v.impact.planning());
            assert_eq!(
                new.inputs_version(),
                stamp(old.inputs_version(), !changes.is_empty())
            );
            assert_eq!(new.solve_version(), stamp(old.solve_version(), solve));
            assert_eq!(new.planning_version(), stamp(old.planning_version(), plan));
            assert_eq!(requests(&result).contains(&scope), solve);
        }
    }
}

#[test]
fn inherited_planning_changes_expire_plans_but_only_changed_lps_are_scheduled() {
    let mut r = setup();
    // All three scopes inherit candidate policy. Only B pins its own quality limit.
    r.dispatch(localize(B, &[fields::QualityLimit::KEY]))
        .unwrap();
    let alternative_count = SettingAction::replace::<fields::AlternativeCount>(Some(9));
    let prefer_rare = SettingAction::Planning(PlanningAction::AddMachinePreference {
        machine: IdWithQuality::new("fast", "rare"),
    });
    // Keep the rare preference local to A. U sees only the rise in the
    // shared ceiling. A project-wide preference would raise B's own limit too.
    for (message, raises_limit) in [
        (project(alternative_count), false),
        (edit(A, prefer_rare), true),
    ] {
        for change in [
            message,
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
        ] {
            let previous = r.state().read_snapshot();
            let plans = [A, B, U].map(|s| r.analysis_snapshot(P, s).unwrap());
            let result = r.dispatch(change).unwrap();
            assert!(result.changed);
            assert!(result.commands.contains(&RuntimeCommand::Persist {
                project: P,
                path: None
            }));
            assert_eq!(
                requests(&result),
                if raises_limit { vec![A, U] } else { vec![] }
            );
            for (target, plan) in [A, B, U].into_iter().zip(plans) {
                let live = r.state().read_scope(P, target).unwrap();
                let prior = previous.scope(P, target).unwrap();
                let affected = !raises_limit || target != B;
                assert_eq!(plan.current(&r), !affected);
                assert_eq!(
                    live.planning_version(),
                    if affected {
                        result.revision
                    } else {
                        prior.planning_version()
                    }
                );
                let solve = if raises_limit && target != B {
                    result.revision
                } else {
                    prior.solve_version()
                };
                assert_eq!(live.solve_version(), solve);
            }
        }
    }
    for target in [A, U] {
        assert_eq!(
            setting::<fields::QualityLimit>(&r, target).as_deref(),
            Some("rare")
        );
    }
    assert_eq!(setting::<fields::QualityLimit>(&r, B), &None);
}

#[test]
fn only_followers_observe_project_updates_including_history_and_paused_calculations() {
    let mut r = setup();
    let fields = [fields::InfiniteLevels::KEY];
    r.dispatch(localize(A, &fields)).unwrap();
    let a_before = r.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let u_before = r.universe_snapshot_inputs(P, UniverseId(4)).unwrap();
    let independent = r.edit_guard(P).unwrap();
    let project_change = r.dispatch(project(tech(7))).unwrap();
    assert_eq!(requests(&project_change), [B, U]);
    assert_eq!(stamps(&r), [0, 2, 2]);
    assert!(a_before.current(&r));
    assert!(!u_before.current(&r));
    assert_eq!(requests(&r.undo().unwrap()), [B, U]);
    assert_eq!(requests(&r.redo().unwrap()), [B, U]);
    assert_eq!(stamps(&r), [0, 4, 4]);
    assert!(a_before.current(&r));
    assert!(!u_before.current(&r));
    r.dispatch_checked(&independent, edit(A, tech(10))).unwrap();
    assert!(!a_before.current(&r));
    let reset = r.dispatch(inherit(A, &fields)).unwrap();
    assert_eq!(requests(&reset), [A]);
    assert_eq!(setting::<fields::InfiniteLevels>(&r, A)[0].level, 7);
    r.undo().unwrap();
    assert_eq!(setting::<fields::InfiniteLevels>(&r, A)[0].level, 10);
    assert_eq!(
        r.state()
            .read_project(P)
            .unwrap()
            .setting::<fields::InfiniteLevels>()
            .unwrap()[0]
            .level,
        7
    );
}

#[cfg(feature = "highs")]
#[test]
fn different_levels_in_one_project_are_visible_in_productivity_and_both_lps() {
    let mut r = setup();
    r.dispatch(project(tech(2))).unwrap();
    r.dispatch(edit(A, tech(5))).unwrap();
    r.dispatch(edit(U, tech(10))).unwrap();
    for (scope, rate, bonus) in [(A, 8.0, 0.5), (B, 10.0, 0.2), (U, 6.0, 1.0)] {
        let input = effective(&r, scope);
        let view = productivity_view(&input);
        let recipe = view.recipes.iter().find(|e| e.recipe == "part").unwrap();
        assert!((recipe.value - bonus).abs() < 1e-10);
        let actual = match scope {
            Scope::Factory(id) => {
                let result = r.solve_factory(P, id).unwrap();
                let SolveStatus::Solved { mechanics, .. } = result.status else {
                    panic!("{result:?}")
                };
                mechanics
                    .iter()
                    .find(|m| m.mechanic == MechanicId(id.0 * 10))
                    .unwrap()
                    .amount
            }
            Scope::Universe(id) => {
                let result = r.solve_universe(P, id).unwrap();
                let UniverseSolveStatus::Solved { mechanics, .. } = result.status else {
                    panic!("{result:?}")
                };
                mechanics
                    .iter()
                    .find(|m| m.mechanic == MechanicId(id.0 * 10))
                    .unwrap()
                    .amount
            }
        };
        assert!(
            (actual - rate).abs() < 1e-9,
            "{scope:?}: {actual} vs {rate}"
        );
    }
}

#[test]
fn interleaved_catalog_queries_match_a_cold_start_even_for_the_same_project_id() {
    let mut r = setup();
    let ore = Accessible::Item("ore".into());
    let force = |unlocked| SettingAction::AddMilestone {
        node: ore.clone(),
        unlocked,
    };
    let unlock = SettingAction::SetMilestoneUnlocked {
        node: ore.clone(),
        unlocked: true,
    };
    r.dispatch(project(force(false))).unwrap();
    r.dispatch(edit(A, unlock)).unwrap();
    r.dispatch(edit(
        U,
        SettingAction::replace::<fields::AllAccessible>(true),
    ))
    .unwrap();
    let source = r.state().read_snapshot().export_document();
    for targets in [[U, B, A], [A, B, U], [B, U, A]] {
        for target in targets {
            let snap = effective(&r, target);
            let access = snap.resolve_accessibility();
            assert_eq!(access.is_accessible(&ore), target != B);
            let cold = snap.base_game_state();
            let mut copy = setup();
            copy.replace_workspace(RuntimeState::new(source.clone()).unwrap())
                .unwrap();
            let other = effective(&copy, target);
            let isolated = other.resolve_accessibility();
            assert_eq!(isolated.accessible(), access.accessible());
            assert!(r.cache_accessibility_if_current(&snap));
            let cached = effective(&r, target);
            assert!(cached.has_cached_accessibility());
            let replay = cached.resolve_accessibility();
            assert!(std::ptr::eq(access.accessible(), replay.accessible()));
            assert_eq!(cold, cached.base_game_state());
            assert!(!r.project_accessibility(P).unwrap().is_accessible(&ore));
        }
    }
    let stale = effective(&r, A);
    r.dispatch(edit(
        A,
        SettingAction::RemoveMilestone { node: ore.clone() },
    ))
    .unwrap();
    assert!(setting::<fields::Milestones>(&r, A).is_empty());
    stale.resolve_accessibility();
    assert!(!r.cache_accessibility_if_current(&stale));
    assert_eq!(setting::<fields::Milestones>(&r, B)[0].node, ore);
    r.dispatch(edit(A, SettingAction::SetDefaultMilestones))
        .unwrap();
    assert_eq!(
        setting::<fields::Milestones>(&r, A)[0].node,
        Accessible::Item("science".into())
    );
    r.dispatch(inherit(A, &[fields::Milestones::KEY])).unwrap();
    assert!(!effective(&r, A).resolve_accessibility().is_accessible(&ore));
    let previous = effective(&r, U);
    r.install_context(
        "game".into(),
        PrototypeStore::load(&json!({"item":{"other":{}}})).unwrap(),
    )
    .unwrap();
    previous.resolve_accessibility();
    assert!(!r.cache_accessibility_if_current(&previous));
    assert!(!effective(&r, U).resolve_accessibility().is_accessible(&ore));
}

#[test]
fn detached_quality_limits_bound_only_their_own_requirements() {
    let mut r = setup();
    let major = |q: &str| SettingAction::replace::<fields::MajorQuality>(q.into());
    let limit = |q: &str| SettingAction::replace::<fields::QualityLimit>(Some(q.into()));
    let ceiling = |r: &Runtime| {
        [A, B, U].map(|t| {
            let input = effective(r, t);
            input.base_game_state().max_quality
        })
    };
    r.dispatch(project(limit("rare"))).unwrap();
    r.dispatch(localize(A, &[fields::QualityLimit::KEY]))
        .unwrap();
    r.dispatch(edit(
        U,
        SettingAction::replace::<fields::QualityLimit>(None),
    ))
    .unwrap();
    assert_eq!(ceiling(&r), [1, 1, 0]);
    let receipt = r.dispatch(edit(A, major("legendary"))).unwrap();
    assert_eq!(requests(&receipt), [A]);
    assert_eq!(ceiling(&r), [2, 1, 0]);
    let unchanged = r.state().checkpoint();
    let constrained = r.dispatch(edit(A, limit("rare"))).unwrap();
    assert!(!constrained.changed);
    assert_eq!(r.state().checkpoint(), unchanged);
    r.dispatch(project(major("rare"))).unwrap();
    assert_eq!(ceiling(&r), [2, 1, 1]);
    r.dispatch(edit(
        U,
        SettingAction::replace::<fields::AllAccessible>(true),
    ))
    .unwrap();
    assert_eq!(ceiling(&r), [2, 1, 2]);
    r.undo().unwrap();
    r.undo().unwrap();
    assert_eq!(ceiling(&r), [2, 1, 0]);
    assert_eq!(
        r.state()
            .read_project(P)
            .unwrap()
            .setting::<fields::QualityLimit>()
            .unwrap()
            .as_deref(),
        Some("rare")
    );
    r.dispatch(inherit(
        A,
        &[fields::MajorQuality::KEY, fields::QualityLimit::KEY],
    ))
    .unwrap();
    assert_eq!(ceiling(&r), [1, 1, 0]);
}

#[cfg(feature = "highs")]
#[test]
fn local_preservation_and_candidate_settings_are_used_by_both_publication_paths() {
    for s in [A, U] {
        let mut r = setup();
        let preserve = |flag| SettingAction::replace::<fields::PreserveExistingMechanics>(flag);
        let snapshot = r.analysis_snapshot(P, s).unwrap();
        r.dispatch(edit(s, preserve(true))).unwrap();
        assert!(!snapshot.current(&r));
        assert_eq!(stamps(&r), [0, 0, 0]);
        let before = r.state().read_snapshot();
        let unchanged = match s {
            Scope::Factory(f) => r
                .solve_snapshot_inputs(P, f)
                .unwrap()
                .publish(&mut r, vec![]),
            Scope::Universe(u) => r
                .universe_snapshot_inputs(P, u)
                .unwrap()
                .publish(&mut r, vec![]),
        }
        .unwrap();
        assert!(!unchanged.changed);
        assert!(before.is_current(r.state()));
        assert_eq!(
            r.state().read_snapshot().export_document(),
            before.export_document()
        );
        r.dispatch(edit(s, preserve(false))).unwrap();
        let replaced = match s {
            Scope::Factory(f) => r
                .solve_snapshot_inputs(P, f)
                .unwrap()
                .publish(&mut r, vec![]),
            Scope::Universe(u) => r
                .universe_snapshot_inputs(P, u)
                .unwrap()
                .publish(&mut r, vec![]),
        }
        .unwrap();
        assert!(replaced.changed);
        assert_eq!(requests(&replaced), [s]);
        r.dispatch(edit(
            s,
            SettingAction::replace::<fields::AllAccessible>(true),
        ))
        .unwrap();
        r.dispatch(edit(
            s,
            SettingAction::Planning(PlanningAction::UseBestModules {
                quality: "normal".into(),
            }),
        ))
        .unwrap();
        assert_eq!(
            setting::<fields::EnumerateModules>(&r, s).as_slice(),
            [IdWithQuality::from("boost")]
        );
        assert!(setting::<fields::EnumerateModules>(&r, B).is_empty());
        let a = r.solve_snapshot_inputs(P, FactoryId(3)).unwrap();
        r.dispatch(edit(
            s,
            SettingAction::replace::<fields::AlternativeCount>(Some(1)),
        ))
        .unwrap();
        assert_eq!(*setting::<fields::AlternativeCount>(&r, s), Some(1));
        assert_eq!(*setting::<fields::AlternativeCount>(&r, B), None);
        assert!(a.current(&r));
    }
}

#[test]
fn unmasking_a_field_observes_only_the_default_it_is_about_to_read_even_after_undo() {
    for target in [A, U] {
        let mut r = setup();
        let fields = [fields::InfiniteLevels::KEY, fields::AlternativeCount::KEY];
        r.dispatch(localize(target, &fields)).unwrap();
        let before = r.edit_guard(P).unwrap();
        r.dispatch(project(tech(7))).unwrap();
        let restore = inherit(target, &fields[..1]);
        let check = |r: &mut Runtime| {
            let snapshot = r.state().checkpoint();
            assert_eq!(
                r.dispatch_checked(&before, restore.clone())
                    .unwrap_err()
                    .code,
                "stale-edit"
            );
            assert_eq!(r.state().checkpoint(), snapshot);
        };
        check(&mut r);
        r.undo().unwrap();
        check(&mut r);
        // A masked technology change did not affect the requested limit.
        r.dispatch_checked(&before, inherit(target, &fields[1..]))
            .unwrap();
        let current = r.edit_guard(P).unwrap();
        assert!(r.dispatch_checked(&current, restore).unwrap().changed);
    }
}

#[test]
fn external_editors_can_use_the_same_field_address_for_a_single_write_and_a_batch() {
    let mut r = setup();
    let factory = match A {
        Scope::Factory(f) => f.0,
        _ => unreachable!(),
    };
    let send = |r: &mut Runtime, scope: &str, action: serde_json::Value| {
        let message = serde_json::from_value::<AppMessage>(json!({
            "scope":scope,"action":{"project":P.0,"target":{"factory":factory},"action":action}
        }))
        .unwrap();
        let guard = r.edit_guard(P).unwrap();
        assert!(r.dispatch_checked(&guard, message).unwrap().changed);
    };
    send(
        &mut r,
        "edit",
        json!({"localize-settings":{"fields":["quality_limit","infinite_levels"]}}),
    );
    send(
        &mut r,
        "settings",
        json!({"set-infinite-tech-level":{"level":{"tech":"efficiency","level":5}}}),
    );
    assert_eq!(setting::<fields::InfiniteLevels>(&r, A)[0].level, 5);
    send(
        &mut r,
        "edit",
        json!({"inherit-settings":{"fields":["quality_limit","infinite_levels"]}}),
    );
    let owner = r.state().read_project(P).unwrap();
    assert!(
        owner
            .factories()
            .all(|(_, scope)| scope.local_fields().next().is_none())
    );
    assert!(
        owner
            .universes()
            .all(|(_, scope)| scope.local_fields().next().is_none())
    );
}

#[test]
fn display_units_are_independent_of_an_in_flight_plan() {
    let mut r = setup();
    let a = r.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let u = r.universe_snapshot_inputs(P, UniverseId(4)).unwrap();
    let set = |time_scale| SettingAction::replace::<fields::TimeScale>(time_scale);
    let old = stamps(&r);
    r.dispatch(project(set(TimeScale::Minutes))).unwrap();
    assert_eq!(old, stamps(&r));
    assert!(a.current(&r));
    assert!(u.current(&r));
    r.dispatch(edit(U, set(TimeScale::Hours))).unwrap();
    let field = SettingKey::of::<settings::fields::TimeScale>();
    r.dispatch(localize(A, &[field])).unwrap();
    assert_eq!(old, stamps(&r));
    assert!(a.current(&r));
    assert!(u.current(&r));
    r.dispatch(edit(U, tech(2))).unwrap();
    assert!(!u.current(&r));
    r.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    assert!(!u.current(&r));
    assert!(a.current(&r));
}

#[path = "settings_scopes/best_modules.rs"]
mod best_modules;

#[test]
fn only_a_resolved_result_from_the_same_snapshot_can_be_published() {
    let mut r = setup();
    let ore = Accessible::Item("ore".to_owned());
    r.dispatch(project(SettingAction::AddMilestone {
        node: ore.clone(),
        unlocked: false,
    }))
    .unwrap();
    r.dispatch(edit(
        A,
        SettingAction::SetMilestoneUnlocked {
            node: ore.clone(),
            unlocked: true,
        },
    ))
    .unwrap();
    let a = effective(&r, A);
    let b = effective(&r, B);
    assert!(a.resolve_accessibility().is_accessible(&ore));
    assert!(!r.cache_accessibility_if_current(&b));
    assert!(!b.has_cached_accessibility());
    let other = b.clone();
    let worker = std::thread::spawn(move || other.resolve_accessibility().clone());
    let access = b.resolve_accessibility();
    assert!(std::ptr::eq(
        access.accessible(),
        worker.join().unwrap().accessible()
    ));
    assert!(!access.is_accessible(&ore));
    assert!(!effective(&r, B).has_cached_accessibility());
    assert!(r.cache_accessibility_if_current(&b));
    assert!(effective(&r, B).has_cached_accessibility());
    assert!(r.cache_accessibility_if_current(&a));
    assert!(!r.project_accessibility(P).unwrap().is_accessible(&ore));
    assert!(effective(&r, A).resolve_accessibility().is_accessible(&ore));
}
