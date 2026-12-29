//! Exercise a real context load and the same World picker as the desktop.
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{
    AppMessage, ApplicationAction, MechanicAction, MechanicKind, ModuleAction, NewMechanic,
    ProjectAction, ScopeAction,
    validate::{MechanicOptions, MechanicPicker as Pick, ModuleOptions},
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use metatorio_shell::app::{
    AppState, PickerTarget, PreviewRequest, dispatch, load_dump, mechanic_options,
    restore_contexts, sync_document,
};
use metatorio_shell::host::Host;
use serde_json::json;

struct TestHost {
    state: AppState,
    dir: PathBuf,
}

impl Host for TestHost {
    fn state(&self) -> &AppState {
        &self.state
    }

    fn app_data_dir(&self) -> PathBuf {
        self.dir.clone()
    }

    fn emit(&self, _event: &str, _payload: serde_json::Value) {}
}

fn synthetic_dump_json() -> serde_json::Value {
    json!({
        "module": {
            "speed-module": {
                "name": "speed-module",
                "type": "module",
                "category": "speed",
                "tier": 1,
                "effect": { "speed": 0.2, "consumption": 0.5 }
            },
            "efficiency-module": {
                "name": "efficiency-module",
                "type": "module",
                "category": "efficiency",
                "tier": 1,
                "effect": { "consumption": -0.3 }
            },
            "productivity-module": {
                "name": "productivity-module",
                "type": "module",
                "category": "productivity",
                "tier": 1,
                "effect": { "productivity": 0.04, "consumption": 0.4, "pollution": 0.05 }
            },
            "quality-module": {
                "name": "quality-module",
                "type": "module",
                "category": "quality",
                "tier": 1,
                "effect": { "quality": 0.01, "speed": -0.05 }
            }
        },
        "recipe": {
            "electronic-circuit": {
                "type": "recipe",
                "name": "electronic-circuit",
                "allow_speed": true,
                "allow_efficiency": true,
                "allow_consumption": true,
                "allow_pollution": true,
                "allow_productivity": false,
                "allow_quality": true
            }
        },
        "assembling-machine": {
            "assembling-machine-1": {
                "name": "assembling-machine-1",
                "type": "assembling-machine",
                "crafting_speed": 0.5,
                "crafting_categories": ["crafting"],
                "module_slots": 2,
                "allowed_effects": ["speed", "consumption"],
                "energy_usage": "75kW",
                "energy_source": { "type": "electric", "usage_priority": "secondary-input" }
            }
        },
        "beacon": {
            "beacon": {
                "name": "beacon",
                "type": "beacon",
                "module_slots": 4,
                "allowed_effects": ["speed", "consumption"],
                "allowed_module_categories": ["speed", "efficiency"],
                "energy_usage": "480kW",
                "energy_source": { "type": "electric", "usage_priority": "secondary-input" }
            }
        }
    })
}

#[tokio::test]
async fn allowed_modules_filters_by_machine_and_recipe() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "metatorio-allowed-modules-{}-{unique}",
        std::process::id()
    ));
    let app_dir = root.join("app_data");
    std::fs::create_dir_all(&app_dir).unwrap();
    let dump_path = root.join("dump.json");
    std::fs::write(&dump_path, synthetic_dump_json().to_string()).unwrap();

    let host: Arc<dyn Host> = Arc::new(TestHost {
        state: AppState::configured(metatorio_bundle::BUNDLED),
        dir: app_dir,
    });
    restore_contexts(&host);
    let ctx = load_dump(&host, dump_path.to_string_lossy().into_owned())
        .await
        .expect("load_dump");

    let project = dispatch(
        &host,
        AppMessage::Application(ApplicationAction::NewProject {
            name: "test".into(),
        }),
    )
    .await
    .unwrap()
    .created
    .projects[0];
    dispatch(
        &host,
        AppMessage::Project {
            project,
            action: ProjectAction::SetContext {
                context: Some(ctx.id),
            },
        },
    )
    .await
    .unwrap();
    let factory = dispatch(
        &host,
        AppMessage::Project {
            project,
            action: ProjectAction::AddFactory {
                name: "pick".into(),
            },
        },
    )
    .await
    .unwrap()
    .created
    .factories[0];
    let mechanic = dispatch(
        &host,
        AppMessage::edit(
            project,
            factory,
            NewMechanic::new(MechanicKind::Recipe)
                .with(MechanicAction::Select(SelectionEdit::Recipe(
                    "electronic-circuit".into(),
                )))
                .at(None),
        ),
    )
    .await
    .unwrap()
    .created
    .mechanics[0];
    let edit =
        |action| AppMessage::edit(project, factory, ScopeAction::Mechanic { mechanic, action });
    for action in [
        MechanicAction::Select(SelectionEdit::Machine("assembling-machine-1".into())),
        MechanicAction::Module(ModuleAction::AddBeacon {
            beacon: "beacon".into(),
        }),
    ] {
        dispatch(&host, edit(action)).await.unwrap();
    }
    let sync = sync_document(&host, None).await.unwrap().snapshot;
    let version = sync
        .context_generations
        .into_iter()
        .find(|(id, _)| *id == project)
        .unwrap()
        .1;
    let request = PreviewRequest {
        project,
        scope: factory.into(),
        session: sync.session,
        revision: sync.revision,
        context_generation: Some(version),
    };
    for (field, slots) in [(Pick::Module, 2), (Pick::BeaconModule { beacon: 0 }, 4)] {
        let options = mechanic_options(&host, request.clone(), PickerTarget::Row(mechanic), field)
            .await
            .unwrap();
        assert_eq!(
            options,
            Some(MechanicOptions::Module(ModuleOptions {
                names: vec!["efficiency-module".into(), "speed-module".into()],
                slots,
                used: 0,
            }))
        );
    }
    for stale in [
        PreviewRequest {
            session: "reopened".into(),
            ..request.clone()
        },
        PreviewRequest {
            context_generation: Some(version + 1),
            ..request.clone()
        },
        PreviewRequest {
            revision: request.revision + 1,
            ..request.clone()
        },
    ] {
        assert!(
            mechanic_options(&host, stale, PickerTarget::Row(mechanic), Pick::Module)
                .await
                .is_err()
        );
    }
    // The picker reads a specific row, not the entire revision.
    dispatch(
        &host,
        AppMessage::Project {
            project,
            action: ProjectAction::SetName {
                name: "renamed".into(),
            },
        },
    )
    .await
    .unwrap();
    assert!(
        mechanic_options(
            &host,
            request.clone(),
            PickerTarget::Row(mechanic),
            Pick::Module
        )
        .await
        .is_ok()
    );
    dispatch(
        &host,
        edit(MechanicAction::Module(ModuleAction::RemoveBeacon {
            beacon: 0,
        })),
    )
    .await
    .unwrap();
    assert!(
        mechanic_options(&host, request, PickerTarget::Row(mechanic), Pick::Module)
            .await
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&root);
}
