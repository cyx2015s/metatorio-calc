//! A draft has its own allocator, clocks and plugin columns. No file
//! projection can represent the two cyclic links in this fixture.
use super::*;
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    settings::{Definition, InspectionRegistry, SettingField, SettingImpact, fields},
    solve::PreparedProject,
    state::ChildOf,
};

struct MaxLines;
impl SettingField for MaxLines {
    type Value = u32;
    const DEFINITION: Definition<u32> =
        Definition::new("example.max-lines@1", "行数", SettingImpact::Display, || 7);
}

fn host() -> Runtime {
    let mut registry = InspectionRegistry::default();
    registry.register::<MaxLines>().unwrap();
    let mut rt = Runtime::with_document_and_inspectors(
        session().read_snapshot().export_document(),
        registry,
    )
    .unwrap();
    rt.install_context("test".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    rt.set_active_context(Some("test".into()));
    rt
}

fn draft(rt: &Runtime) -> PreparedProject {
    rt.new_project_task("test")
        .unwrap()
        .build(
            "detached".into(),
            "staged".into(),
            FactoryTemplate::Empty,
            |project, factory| {
                let row = |action| AppMessage::Factory {
                    project,
                    factory,
                    action,
                };
                vec![
                    AppMessage::Settings {
                        project,
                        target: None,
                        action: SettingAction::replace::<fields::TimeScale>(TimeScale::Hours),
                    },
                    row(FactoryAction::AddMechanic(NewMechanic::new(
                        MechanicKind::Boiler,
                    ))),
                    row(FactoryAction::Table(TableAction::Target(
                        TargetAction::add(DualVar::Heat, 3.),
                    ))),
                    row(FactoryAction::Table(TableAction::ExternalInput(
                        ExternalInputAction::add(DualVar::Electricity, 2.),
                    ))),
                    row(FactoryAction::Table(TableAction::TargetExpression(
                        TargetExpressionAction::Add {
                            id: Some(TargetExpressionId(9876)),
                            constant: 4.,
                            terms: vec![ExpressionTerm {
                                id: Some(TargetTermId(9877)),
                                flow: DualVar::Electricity,
                                coefficient: 2.,
                            }],
                        },
                    ))),
                    AppMessage::edit(
                        project,
                        factory,
                        ScopeAction::LocalizeSettings {
                            fields: vec![fields::Solver::KEY],
                        },
                    ),
                ]
            },
        )
        .unwrap()
}

#[test]
fn publishing_a_staged_graph_rekeys_only_that_graph_and_replays_once() {
    let mut rt = host();
    let mut source = None;
    let draft = draft(&rt)
        .with_components(|scope, edit| {
            let f = scope.entity();
            let p = edit.world().get::<ChildOf>(f).unwrap().0;
            let row = scope.row_entity(0).unwrap();
            let root = edit.world().get::<ChildOf>(p).unwrap().0;
            let target = edit.world().iter::<TargetId>().next().unwrap().0;
            edit.set(target, Pin(root))?;
            source = Some([p, f, row]);
            edit.set(f, Pin(row))?;
            edit.set(row, Pin(p))?;
            edit.set(p, Pin(f))?;
            edit.set(row, Caption("draft".into()))?;
            Ok(())
        })
        .unwrap();
    let (owner, _, existing) = entities(rt.state());
    let pinned = rt.state().read_snapshot();
    rt.edit_components(&pinned, "unrelated", |edit| {
        edit.set(owner, Pin(existing))?;
        edit.set(existing, Caption("live".into()))
    })
    .unwrap();
    rt.dispatch(AppMessage::Project {
        project: P,
        action: ProjectAction::CloneFactory { factory: F },
    })
    .unwrap();
    let before = rt.state().read_snapshot();
    let result = draft.publish(&mut rt).unwrap();
    assert_eq!(result.revision, before.revision() + 1);
    let ids = &result.created;
    let p = ids.projects[0];
    let f = ids.factories[0];
    assert_ne!(p, P);
    assert_ne!(f, F);
    assert_ne!(ids.target_expressions[0], TargetExpressionId(9876));
    assert_ne!(ids.target_terms[0], TargetTermId(9877));
    let check = |rt: &Runtime| {
        let world = rt.state().world();
        let project = rt.state().read_project(p).unwrap();
        let table = project.scope(f.into()).unwrap();
        let [p0, f0, m0] = [
            project.entity(),
            table.entity(),
            table.row_entity(0).unwrap(),
        ];
        assert!(source.unwrap().iter().all(|&id| !world.contains(id)));
        let target = rt.state().child_entity(f0, ids.targets[0]).unwrap();
        let root = world.get::<ChildOf>(p0).unwrap().0;
        assert!(world.contains(root));
        assert_eq!(world.get::<Pin>(target), Some(&Pin(root)));
        assert_eq!(world.get::<Pin>(p0), Some(&Pin(f0)));
        assert_eq!(world.get::<Pin>(f0), Some(&Pin(m0)));
        assert_eq!(world.get::<Pin>(m0), Some(&Pin(p0)));
        assert_eq!(world.get::<Caption>(m0).unwrap().0, "draft");
        assert_eq!(world.get::<Caption>(existing).unwrap().0, "live");
        assert_eq!(world.get::<Pin>(owner), Some(&Pin(existing)));
        assert_eq!(table.setting::<MaxLines>().unwrap(), &7);
        assert_eq!(
            table.setting::<fields::TimeScale>().unwrap(),
            &TimeScale::Hours
        );
        assert_eq!(
            table.local_fields().collect::<Vec<_>>(),
            [fields::Solver::KEY]
        );
        assert_eq!(table.row_id(0), Some(ids.mechanics[0]));
        assert_eq!(table.external_input_id(0), Some(ids.external_inputs[0]));
        assert_eq!(table.target_id(0), Some(ids.targets[0]));
        assert_eq!(table.expression_id(0), Some(ids.target_expressions[0]));
        assert_eq!(table.term_id(0, 0), Some(ids.target_terms[0]));
        assert_eq!(table.inputs_version(), rt.state().revision());
        assert_eq!(
            table.mechanic_version(ids.mechanics[0]),
            Some(rt.state().revision())
        );
        let frozen = rt.solve_snapshot_inputs(p, f).unwrap();
        assert_eq!(frozen.frame().mechanics[0].id, ids.mechanics[0]);
        assert_eq!(
            frozen.frame().target_expressions[0].terms[0].id,
            ids.target_terms[0]
        );
        m0
    };
    let inserted = check(&rt);
    rt.undo().unwrap();
    assert!(!rt.state().world().contains(inserted));
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        before.export_document()
    );
    rt.redo().unwrap();
    assert_ne!(check(&rt), inserted);
}

#[test]
fn new_project_commands_cannot_escape_the_draft_or_schedule_host_work() {
    let mut rt = host();
    let before = rt.state().checkpoint();
    let reject = |bad: fn(ProjectId, FactoryId) -> AppMessage| {
        let mut attempted = None;
        let result = rt.new_project_task("test").unwrap().build(
            "detached".into(),
            "staged".into(),
            FactoryTemplate::Empty,
            |project, factory| {
                // Allocate one valid provisional row before the failing message.
                let add = AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::AddMechanic(NewMechanic::new(MechanicKind::Boiler)),
                };
                let message = bad(project, factory);
                attempted = Some(message.clone());
                vec![add, message]
            },
        );
        // Reject at the draft boundary, even when the reducer could instead
        // return a missing-ID error, perform a no-op or enqueue a recompute.
        assert!(
            matches!(result, Err(RuntimeError::InvalidOperation(_))),
            "{attempted:?}"
        );
        assert_eq!(rt.state().checkpoint(), before);
    };

    reject(|project, _| AppMessage::Project {
        project,
        action: ProjectAction::AddUniverse {
            name: "unexpected".into(),
        },
    });
    reject(|project, factory| AppMessage::Project {
        project,
        action: ProjectAction::CloneFactory { factory },
    });
    reject(|project, _| AppMessage::Settings {
        project: ProjectId(project.0 + 1),
        target: None,
        action: SettingAction::replace::<fields::TimeScale>(TimeScale::Minutes),
    });
    reject(|project, factory| AppMessage::Settings {
        project,
        target: Some(FactoryId(factory.0 + 1).into()),
        action: SettingAction::replace::<fields::TimeScale>(TimeScale::Minutes),
    });
    reject(|project, factory| {
        AppMessage::edit(
            project,
            UniverseId(factory.0),
            ScopeAction::InheritSettings { fields: vec![] },
        )
    });
    reject(|project, factory| {
        AppMessage::edit(project, factory, ScopeAction::Solve(SolveAction::Recompute))
    });
    reject(|project, factory| {
        AppMessage::edit(
            project,
            factory,
            ScopeAction::Cleanup(CleanupAction::RemoveUnused),
        )
    });

    // A rejected batch consumes neither live IDs nor a history position.
    let mut control = host();
    let expected = draft(&control).publish(&mut control).unwrap();
    let actual = draft(&rt).publish(&mut rt).unwrap();
    assert_eq!(actual.created, expected.created);
    assert_eq!(actual.revision, expected.revision);
}

#[test]
fn a_failed_or_out_of_scope_extension_cannot_consume_ids_or_publish() {
    let mut rt = host();
    let before = rt.state().read_snapshot();
    let (_, _, outside) = entities(rt.state());
    for mode in 0..3 {
        let failure = draft(&rt).with_components(|scope, edit| {
            edit.set(scope.entity(), Caption("provisional".into()))?;
            match mode {
                0 => Err(RuntimeError::InvalidOperation("abort")),
                1 => edit.set(outside, Pin(scope.entity())),
                _ => {
                    let p = edit.world().get::<ChildOf>(scope.entity()).unwrap().0;
                    let root = edit.world().get::<ChildOf>(p).unwrap().0;
                    edit.set(root, Pin(p))
                }
            }
        });
        assert!(failure.is_err());
        assert!(before.is_current(rt.state()));
        assert!(rt.state().world().iter::<Caption>().next().is_none());
    }
    let mut control = host();
    let expected = draft(&control).publish(&mut control).unwrap();
    assert_eq!(
        draft(&rt).publish(&mut rt).unwrap().created,
        expected.created
    );
}

#[test]
fn a_draft_belongs_to_one_host_installation_and_workspace() {
    let mut rt = host();
    let original = rt.games().clone();
    let pending = draft(&rt);
    let inputs = rt.input_version();
    let source = rt.context_arc(P).unwrap();
    // A bare game installation can't drop this host's registered column.
    let other = metatorio_runtime::factorio::bundled();
    assert!(rt.install_games(other.clone()).is_err());
    assert_eq!(inputs, rt.input_version());
    let prepared = |games| {
        metatorio_games::finish(ecs_app::App::new(), |slots| {
            metatorio_runtime::factorio::ProjectLoader::for_workspace(&games, slots, |fields| {
                fields.register::<MaxLines>().map_err(|e| e.to_string())
            })
        })
        .unwrap()
    };
    rt.install_loader(&prepared(other)).unwrap();
    rt.install_loader(&prepared(original)).unwrap();
    assert_eq!(inputs.revision, rt.state().revision());
    assert!(std::sync::Arc::ptr_eq(&source, &rt.context_arc(P).unwrap()));
    let before = rt.state().checkpoint();
    assert!(
        pending.publish(&mut rt).is_err(),
        "A → B → A kept the original store"
    );
    assert_eq!(rt.state().checkpoint(), before);

    let pending = draft(&rt);
    let replacement = rt.state().clone();
    rt.replace_workspace(replacement).unwrap();
    let before = rt.state().checkpoint();
    assert!(
        pending.publish(&mut rt).is_err(),
        "identical replacement workspace"
    );
    assert_eq!(rt.state().checkpoint(), before);
}

#[test]
fn a_named_draft_ignores_other_installs_and_active_selection() {
    let mut rt = host();
    let pending = draft(&rt);
    rt.install_context("other".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    rt.set_active_context(Some("other".into()));
    let p = pending.publish(&mut rt).unwrap().created.projects[0];
    assert_eq!(rt.state().project_context(p).unwrap(), Some("test"));
}
