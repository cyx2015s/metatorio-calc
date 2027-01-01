//! Two concurrent additions to project defaults, followed by a user retry
//! that races with an independent edit in another project.
use metatorio_core::IdWithQuality;
use metatorio_factorio_native::scenario::document;
use metatorio_runtime::{
    AppMessage, EditGuard, PlanningAction, ProjectDocument, ProjectId, Runtime, SettingAction,
};
use serde_json::{Value, json};

fn add(runtime: &mut Runtime, expected: &EditGuard, quality: &str) -> Value {
    let message = AppMessage::Settings {
        project: expected.project,
        target: None,
        action: SettingAction::Planning(PlanningAction::AddEnumeratedBeaconWithPrototype {
            beacon: IdWithQuality::new("beacon", quality),
        }),
    };
    let result = runtime.dispatch_checked(expected, message.clone());
    json!({
        "request": {"message": message, "expected": expected},
        "result": result,
        "frame": runtime.sync_document(None),
    })
}

pub(super) fn emit() -> Result<(), Box<dyn std::error::Error>> {
    let mut doc = document(3);
    let project = doc.projects[0].id;
    let peer = ProjectId(50);
    doc.projects[0].settings.quality_limit = Some("legendary".into());
    doc.projects.push(ProjectDocument {
        id: peer,
        name: "另一项目".into(),
        settings: doc.projects[0].settings.clone(),
        ..Default::default()
    });
    let mut runtime = super::prepare(doc)?;
    let initial = runtime.sync_document(None);
    let base = runtime.edit_guard(project)?;
    let accepted = add(&mut runtime, &base, "legendary");
    let conflict = add(&mut runtime, &base, "rare");

    let refreshed = runtime.edit_guard(project)?;
    let other = runtime.edit_guard(peer)?;
    let independent = add(&mut runtime, &other, "normal");
    let retry = add(&mut runtime, &refreshed, "rare");
    serde_json::to_writer(
        std::io::stdout().lock(),
        &json!({
            "initial": initial,
            "accepted": accepted,
            "conflict": conflict,
            "independent": independent,
            "retry": retry,
        }),
    )?;
    Ok(())
}
