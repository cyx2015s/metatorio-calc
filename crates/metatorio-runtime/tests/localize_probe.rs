//! Manual release measurement of the public transaction entry, without a
//! backend solve or UI. All timed messages are prebuilt, including both
//! values for the last-key update, so the incoming map is shared by Arc.
use metatorio_runtime::{
    AppDocument, AppMessage, FactoryDocument, FactoryId, ProjectDocument, ProjectId, RuntimeState,
    ScopeAction, SettingAction, SettingKey, UniverseDocument, UniverseId,
    settings::{SettingField, fields},
};
use std::{collections::BTreeMap, time::Instant};

const P: ProjectId = ProjectId(1);

fn pair(state: &mut RuntimeState, messages: [AppMessage; 2]) -> f64 {
    let mut run = || {
        for message in &messages {
            let receipt = state.dispatch(message.clone()).unwrap();
            assert!(receipt.changed);
        }
    };
    run();
    let start = Instant::now();
    for _ in 0..8 {
        run();
    }
    start.elapsed().as_secs_f64() * 1e6 / 16.
}

// Time the panel's one-field query against the original complete projection.
// Installation and file replay are outside the timed sections.
fn quality_read_cost(state: &RuntimeState) -> (f64, f64) {
    use metatorio_data::store::PrototypeStore;
    use metatorio_runtime::{Runtime, analysis::AnalysisScope};
    let mut r = Runtime::from_document(state.read_snapshot().export_document()).unwrap();
    r.install_context(
        "probe".into(),
        PrototypeStore::load(&serde_json::json!({
            "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}}
        }))
        .unwrap(),
    )
    .unwrap();
    r.set_active_context(Some("probe".into()));
    let target = Some(AnalysisScope::Factory(FactoryId(2)));
    let column = || r.effective_quality_limit(P, target).unwrap();
    let full = || {
        let store = r.context_store(P).unwrap();
        let settings = r.state().resolved_inputs(P, target, store).unwrap();
        Runtime::resolved_quality_limit(&settings, store).map(str::to_owned)
    };
    assert_eq!(column(), full());
    let measure = |read: &dyn Fn() -> Option<String>| {
        let start = Instant::now();
        for _ in 0..32 {
            std::hint::black_box(read());
        }
        start.elapsed().as_secs_f64() * 1e6 / 32.
    };
    (measure(&column), measure(&full))
}

#[test]
#[ignore = "manual release measurement"]
fn settings_publication_cost() {
    let roundtrip = |key: SettingKey| {
        let fields = vec![key];
        [
            ScopeAction::LocalizeSettings {
                fields: fields.clone(),
            },
            ScopeAction::InheritSettings { fields },
        ]
        .map(|action| AppMessage::edit(P, FactoryId(2), action))
    };
    for count in [1, 16_384] {
        for scopes in [1, 64] {
            let mut p = ProjectDocument {
                id: P,
                ..Default::default()
            };
            for index in 0..scopes {
                if index % 2 == 0 {
                    p.scopes.push(
                        FactoryDocument {
                            id: FactoryId(index + 2),
                            ..Default::default()
                        }
                        .into(),
                    );
                } else {
                    p.scopes.push(
                        UniverseDocument {
                            id: UniverseId(index + 2),
                            ..Default::default()
                        }
                        .into(),
                    );
                }
            }
            let original: BTreeMap<String, u8> =
                (0..count).map(|i| (format!("r-{i:05}"), 1)).collect();
            p.settings.reactor_neighbours = original.clone();
            let mut changed = original.clone();
            *changed.last_entry().unwrap().get_mut() = 2;
            let update = [changed, original].map(|values| AppMessage::Settings {
                project: P,
                target: None,
                action: SettingAction::replace::<fields::ReactorNeighbours>(values),
            });
            let mut state = RuntimeState::new(AppDocument {
                projects: vec![p],
                ..Default::default()
            })
            .unwrap();
            let display = pair(&mut state, roundtrip(fields::TimeScale::KEY));
            let map = pair(&mut state, roundtrip(fields::ReactorNeighbours::KEY));
            let tail = pair(&mut state, update);
            let (quality, full) = quality_read_cost(&state);
            eprintln!(
                "settings scopes={scopes:2} keys={count:5} us/edit display={display:.1} local-map={map:.1} project-tail={tail:.1} us/read quality={quality:.2} full={full:.2}"
            );
        }
    }
}
