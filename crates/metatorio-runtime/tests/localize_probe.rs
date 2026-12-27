//! Manual release measurement of the public transaction entry, without a
//! backend solve or UI. All timed messages are prebuilt, including both
//! values for the last-key update, so the incoming map is shared by Arc.
use metatorio_runtime::{
    AppDocument, AppMessage, FactoryDocument, FactoryId, ProjectAction, ProjectDocument, ProjectId,
    RuntimeState, SettingAction, SettingKey, UniverseDocument, UniverseId,
    analysis::AnalysisScope,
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

#[test]
#[ignore = "manual release measurement"]
fn settings_publication_cost() {
    let roundtrip = |key: SettingKey| {
        let fields = vec![key];
        [
            SettingAction::Localize {
                fields: fields.clone(),
            },
            SettingAction::Inherit { fields },
        ]
        .map(|action| AppMessage::Settings {
            project: P,
            target: AnalysisScope::Factory(FactoryId(2)),
            action,
        })
    };
    for count in [1, 16_384] {
        for scopes in [1, 64] {
            let mut p = ProjectDocument {
                id: P,
                ..Default::default()
            };
            for index in 0..scopes {
                if index % 2 == 0 {
                    p.factories.push(FactoryDocument {
                        id: FactoryId(index + 2),
                        ..Default::default()
                    });
                } else {
                    p.universes.push(UniverseDocument {
                        id: UniverseId(index + 2),
                        ..Default::default()
                    });
                }
            }
            let original: BTreeMap<String, u8> =
                (0..count).map(|i| (format!("r-{i:05}"), 1)).collect();
            p.settings.reactor_neighbours = original.clone();
            let mut changed = original.clone();
            *changed.last_entry().unwrap().get_mut() = 2;
            let update = [changed, original].map(|values| AppMessage::Project {
                project: P,
                action: ProjectAction::replace::<fields::ReactorNeighbours>(values),
            });
            let mut state = RuntimeState::new(AppDocument {
                projects: vec![p],
                ..Default::default()
            })
            .unwrap();
            let display = pair(&mut state, roundtrip(fields::TimeScale::KEY));
            let map = pair(&mut state, roundtrip(fields::ReactorNeighbours::KEY));
            let tail = pair(&mut state, update);
            eprintln!(
                "settings scopes={scopes:2} keys={count:5} us/edit display={display:.1} local-map={map:.1} project-tail={tail:.1}"
            );
        }
    }
}
