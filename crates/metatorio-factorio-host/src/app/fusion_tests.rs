use super::*;
#[tokio::test]
async fn fusion_catalog_details_suggestions_and_quality_facts() {
    let dump = serde_json::json!({
        "quality":{"normal":{"level":0,"next":"rare","order":"a"},"rare":{"level":2,"default_multiplier":1.6,"order":"b"}},
        "fluid":{"cold":{"default_temperature":-150},"hot":{"default_temperature":180},"plasma":{"default_temperature":1000000,"max_temperature":10000000,"heat_capacity":"25J"}},
        "fusion-reactor":{"r":{"max_fluid_usage":4.0/60.0,"power_input":"10MW","burner":{"fuel_categories":["fusion"]},"energy_source":{"type":"electric"},"input_fluid_box":{"filter":"cold"},"output_fluid_box":{"filter":"plasma"}}},
        "fusion-generator":{"g":{"max_fluid_usage":2.0/60.0,"energy_source":{"type":"electric","output_flow_limit":"50MW"},"input_fluid_box":{"filter":"plasma"},"output_fluid_box":{"filter":"hot"}}}
    });
    let store = PrototypeStore::load(&dump).unwrap();
    let index = catalog_index_from_store(&store, &HashMap::new());
    assert!(
        index
            .iter()
            .any(|e| e.kind == "fusion-reactor" && e.name == "r")
    );
    assert!(
        index
            .iter()
            .any(|e| e.kind == "fusion-generator" && e.name == "g")
    );
    let state = FactorioEditor::default();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("fusion".into(), store)
        .unwrap();
    assert!(
        suggest(
            &state,
            &CatalogPin::resolve(&state, Some("fusion"), None)
                .await
                .unwrap(),
            DualVar::electricity(),
            None,
            0,
            50
        )
        .await
        .unwrap()
        .into_suggestions()
        .iter()
        .any(|s| s.preset.kind
            == metatorio_core::mechanic::MechanicKind::FusionGenerator.into()
            && s.preset.fields.contains(
                &metatorio_factorio_catalog::preset::MechanicAction::Select(
                    metatorio_factorio_catalog::preset::SelectionEdit::Machine(
                        metatorio_core::IdWithQuality::from("g")
                    )
                )
            ))
    );
    let reactor = prototype_detail(
        &state,
        "fusion".into(),
        "fusion-reactor".into(),
        "r".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(reactor.output_fluid_filter.as_deref(), Some("plasma"));
    assert_eq!(reactor.editor.burner_fuel_categories, ["fusion"]);
    let facts = reactor.calculation;
    let stats = &facts
        .qualities
        .iter()
        .find(|q| q.quality == "rare")
        .unwrap()
        .stats;
    assert!(
        stats
            .iter()
            .any(|s| s.key == "power" && (s.value - 10e6).abs() < 1e-5)
    );
    assert!(
        stats
            .iter()
            .any(|s| s.key == "fusion-fuel-power" && (s.value - 160e6).abs() < 1e-5)
    );
    assert_eq!(
        metatorio_factorio_project::state::mechanic_quality_level(
            &["normal".into(), "rare".into()],
            &LocalActivity::fusion_generator(metatorio_core::FusionGeneratorMechanic {
                generator: IdWithQuality::new("g", "rare"),
                temperature: None
            })
        ),
        1
    );
}
