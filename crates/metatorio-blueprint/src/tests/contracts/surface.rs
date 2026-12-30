use super::*;
use crate::LogisticsCatalog;
use metatorio_runtime::{
    AppDocument, FactoryDocument, FactoryId, ProjectDocument, ProjectId, Runtime, SolveSnapshot,
};
use serde_json::json;

fn runtime(store: &PrototypeStore, factories: Vec<FactoryDocument>) -> Runtime {
    let mut project = ProjectDocument {
        id: ProjectId(10),
        context_id: Some("catalog".into()),
        factories,
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.planning.ignore_surface_conditions = false;
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime
        .install_context("catalog".into(), store.clone())
        .unwrap();
    runtime
}

fn snapshot(runtime: &Runtime, id: u64) -> SolveSnapshot {
    runtime
        .solve_snapshot_inputs(ProjectId(10), FactoryId(id))
        .unwrap()
}

#[test]
fn logistics_and_actual_production_observe_the_selected_surface() {
    let (store, ports) = data();
    let (rows, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.)]);
    let mut orbit = FactoryDocument {
        id: FactoryId(2),
        mechanics: rows.mechanics,
        ..Default::default()
    };
    orbit.settings.planet = Some("nauvis".into());
    orbit.settings.surface = Some("space-platform".into());
    orbit.targets.push(FlowTarget {
        flow: item("iron-gear-wheel"),
        amount: 2.5,
        ..Default::default()
    });
    let ignored = FactoryDocument {
        id: FactoryId(3),
        settings: orbit.settings.clone(),
        overrides: serde_json::from_value(json!([
            {"field":"ignore_surface_conditions","value":true}
        ]))
        .unwrap(),
        ..Default::default()
    };
    let mut ground = FactoryDocument {
        id: FactoryId(4),
        ..Default::default()
    };
    ground.settings.planet = Some("nauvis".into());
    let unset = FactoryDocument {
        id: FactoryId(5),
        ..Default::default()
    };
    let rt = runtime(store, vec![orbit, ignored, ground, unset]);
    for (id, available) in [(2, false), (3, true), (4, true), (5, true)] {
        let scoped = snapshot(&rt, id);
        let mut filtered = ports.clone();
        let c = LogisticsCatalog::for_site(
            &scoped.store,
            scoped.resolve_accessibility(),
            (!scoped.selected.planning.ignore_surface_conditions)
                .then_some(&scoped.frame().environment),
            &mut filtered,
            false,
        );
        assert_eq!(c.roboports.iter().any(|r| r.name == "roboport"), available);
        assert_eq!(
            filtered.output_container(),
            available.then_some("steel-chest")
        );
        assert!(c.belt_by_name("transport-belt").is_some());

        let scope = metatorio_runtime::analysis::AnalysisScope::Factory(FactoryId(id));
        let task = rt.settings_task(ProjectId(10), Some(scope)).unwrap();
        let site = task.scope().unwrap().factory_environment().unwrap().clone();
        let inputs = task.resolve().unwrap();
        let mut menu_ports = ports.clone();
        let menu = LogisticsCatalog::for_site(
            &inputs.store,
            inputs.resolve_accessibility(),
            (!inputs.selected.planning.ignore_surface_conditions).then_some(&site),
            &mut menu_ports,
            false,
        );
        assert_eq!(menu.roboports, c.roboports);
        assert_eq!(menu.belts, c.belts);
        assert_eq!(menu.tech_bonuses, c.tech_bonuses);
        assert_eq!(menu_ports.output_container(), filtered.output_container());
    }

    // A deliberately manual choice stays exportable. Checking the actual
    // production area must not certify a chest or station in vacuum.
    let s = snapshot(&rt, 2);
    let mut manual = ports.clone();
    let catalog = LogisticsCatalog::for_site(
        &s.store,
        s.resolve_accessibility(),
        (!s.selected.planning.ignore_surface_conditions).then_some(&s.frame().environment),
        &mut manual,
        true,
    );
    let (mut options, _) =
        LayoutOptions::from_catalog(&catalog, Some("fast-transport-belt"), 1, None);
    options.search.placement_trials = 0;
    options.boxed_outputs.insert("iron-gear-wheel".into());
    options.roboport = Some(
        catalog
            .roboports
            .into_iter()
            .find(|r| r.name == "roboport")
            .unwrap(),
    );
    let out = build_factory_blueprint(
        s.frame(),
        &status,
        store,
        &manual,
        &GameState::default(),
        &options,
    )
    .unwrap();
    assert!(out.verification.routing_passed());
    assert!(!out.verification.passed);
    let recheck = crate::verify_generated(
        &out.blueprint,
        &options,
        &out.plan,
        &out.layout_report,
        store,
        &manual,
    );
    for name in ["steel-chest", "roboport"] {
        assert!(out.blueprint.entities.iter().any(|e| e.name == name));
        assert!(recheck.unverified.iter().any(|note| note.contains(name)));
    }
}

#[test]
fn a_smaller_legal_container_survives_surface_filtering() {
    let raw = json!({
        "surface": {"deck": {"surface_properties":{"gravity":0}}},
        "item": {"a": {"place_result":"large"}, "b":{"place_result":"small"}},
        "container": {
            "large":{"collision_box":[[-0.35,-0.35],[0.35,0.35]],"inventory_size":48,
                     "surface_conditions":[{"property":"gravity","min":0.1}]},
            "small":{"collision_box":[[-0.35,-0.35],[0.35,0.35]],"inventory_size":16,
                     "surface_conditions":[{"property":"gravity","max":0}]}
        }
    });
    let store = PrototypeStore::load(&raw).unwrap();
    let mut ports = FluidPortRegistry::from_raw_dump(&raw);
    assert_eq!(ports.output_container(), Some("large"));
    let mut f = FactoryDocument {
        id: FactoryId(2),
        ..Default::default()
    };
    f.settings.surface = Some("deck".into());
    let scoped = snapshot(&runtime(&store, vec![f]), 2);
    LogisticsCatalog::for_site(
        &scoped.store,
        scoped.resolve_accessibility(),
        (!scoped.selected.planning.ignore_surface_conditions)
            .then_some(&scoped.frame().environment),
        &mut ports,
        false,
    );
    assert_eq!(ports.output_container(), Some("small"));
}
