//! Use solved rates at the public boundary. Exact synthetic rates, including
//! missing IDs and sub-tolerance values, are covered in state/cleanup/tests.rs.
#![cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]

use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    CleanupAction, FactoryId, MechanicId, ProjectId, Runtime, UniverseId, analysis::AnalysisScope,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: AnalysisScope = AnalysisScope::Factory(FactoryId(2));
const U: AnalysisScope = AnalysisScope::Universe(UniverseId(3));

fn setup() -> Runtime {
    let recipe = json!({
        "type":"recipe", "recipe":{"id":"make","quality":"normal"},
        "machine":{"id":"assembler","quality":"normal"}
    });
    let location = json!({"kind":"planet","name":"nauvis"});
    let local = json!({"type":"local","location":location,"mechanic":recipe});
    let item = json!({"Item":{"id":"plate","quality":"normal"}});
    // The two scopes reuse both row IDs. The only usable machine is different.
    let document = json!({"projects":[{
        "id":1, "settings":{"all_accessible":true},
        "factories":[{
            "id":2,"strict_source":true,
            "targets":[{"id":10,"flow":item,"amount":1}],
            "mechanics":[{"id":8,"mechanic":recipe},{"id":4,"enabled":false,"mechanic":recipe}]
        }],
        "universes":[{
            "id":3,"strict_source":true,
            "targets":[{"id":11,"flow":{"location":location,"flow":item},"amount":1}],
            "mechanics":[{"id":8,"enabled":false,"mechanic":local},{"id":4,"mechanic":local}]
        }]
    }]});
    let mut runtime = Runtime::from_document(serde_json::from_value(document).unwrap()).unwrap();
    let store = PrototypeStore::load(&json!({
        "item":{"plate":{"stack_size":100}},
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{}},
        "recipe":{"make":{"category":"crafting","energy_required":1,
            "results":[{"type":"item","name":"plate","amount":1}]}},
        "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1,
            "energy_usage":"0W","energy_source":{"type":"void"}}}
    }))
    .unwrap();
    runtime.install_context("data".into(), store).unwrap();
    runtime.set_active_context(Some("data".into()));
    runtime
}

#[test]
fn pending_cleanup_is_scoped_to_its_solved_rows_and_rejects_stale_evidence() {
    let mut runtime = setup();
    let prepare = |runtime: &Runtime, scope| {
        runtime
            .analysis_task(P, scope)
            .unwrap()
            .resolve()
            .unwrap()
            .prepare_cleanup(CleanupAction::RemoveUnused)
            .unwrap()
    };
    let ids = |runtime: &Runtime, scope| {
        runtime
            .state()
            .read_scope(P, scope)
            .unwrap()
            .rows()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    let factory = prepare(&runtime, F);
    let stale = prepare(&runtime, F);
    let universe = prepare(&runtime, U);
    let (change, protected) = factory.apply(&mut runtime).unwrap();
    assert!(change.changed);
    assert_eq!(protected, None);
    assert_eq!(ids(&runtime, F), [MechanicId(8)]);
    assert_eq!(ids(&runtime, U), [MechanicId(8), MechanicId(4)]);
    let checkpoint = runtime.state().read_snapshot();
    assert!(stale.apply(&mut runtime).is_err());
    assert!(checkpoint.is_current(runtime.state()));

    let (change, protected) = universe.apply(&mut runtime).unwrap();
    assert!(change.changed);
    assert_eq!(protected, None);
    assert_eq!(ids(&runtime, F), [MechanicId(8)]);
    assert_eq!(ids(&runtime, U), [MechanicId(4)]);
    for scope in [F, U] {
        let before = runtime.state().read_snapshot();
        let (repeat, _) = prepare(&runtime, scope).apply(&mut runtime).unwrap();
        assert!(!repeat.changed);
        assert!(repeat.commands.is_empty());
        assert!(before.is_current(runtime.state()));
    }
}
