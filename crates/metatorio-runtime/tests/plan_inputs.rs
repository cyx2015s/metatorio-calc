//! A Rust plan can contain values no JSON caller could submit. Reject them
//! before any row, identifier, strict-source flag or undo edge is published.
#![cfg(feature = "highs")]

use metatorio_core::{
    BeaconConfig, BoilerMechanic, LocalActivity, LocalLocatedMechanic, LocatedMechanic, Location,
    RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, FactoryId, MechanicEntry, MechanicId, ProjectId, Runtime, UniverseId,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(2);

fn document() -> AppDocument {
    serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"game",
        "factories":[{"id":F}],"universes":[{"id":U}]
    }]}))
    .unwrap()
}

fn check_invalid(row: LocalActivity, field: &str) {
    let mut invalid = document();
    invalid.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(MechanicEntry {
            id: MechanicId(3),
            enabled: true,
            mechanic: row.clone(),
        });
    assert!(Runtime::from_document(invalid).is_err());

    let mut runtime = Runtime::from_document(document()).unwrap();
    runtime
        .install_context("game".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    let factory = runtime.analysis_snapshot(P, F.into()).unwrap();
    let universe = runtime.analysis_snapshot(P, U.into()).unwrap();
    let before = runtime.state().read_snapshot();
    let history = runtime.state().history_status();
    let local = |mechanic| {
        LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::space(),
            mechanic,
        })
    };
    let rows = [LocalActivity::recipe(RecipeMechanic::default()), row];
    let err = factory.publish(&mut runtime, &rows).unwrap_err();
    assert!(err.to_string().contains(field), "{err}");
    assert!(before.is_current(runtime.state()));
    let err = universe
        .publish(&mut runtime, &rows.map(local))
        .unwrap_err();
    assert!(err.to_string().contains(field), "{err}");
    assert!(before.is_current(runtime.state()));
    assert!(runtime.state().dirty_projects().is_empty());
    assert_eq!(runtime.state().history_status(), history);
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
}

#[test]
fn nonfinite_heat_would_turn_into_an_absent_limit_on_disk() {
    check_invalid(
        LocalActivity::boiler(BoilerMechanic {
            heat_temperature: Some(f64::NAN),
            ..Default::default()
        }),
        "heat_temperature",
    );
}

#[test]
fn nonfinite_beacon_share_would_make_the_saved_row_unreadable() {
    let mut recipe = RecipeMechanic::default();
    recipe.module_config.beacons.push(BeaconConfig {
        share: f64::INFINITY,
        ..Default::default()
    });
    check_invalid(LocalActivity::recipe(recipe), "share");
}
