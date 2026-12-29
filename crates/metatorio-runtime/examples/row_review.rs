//! A display-only tool built against the public runtime. No prototype load,
//! privileged World mutation, application registration or file sidecar.
use metatorio_core::IdWithQuality;
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{
    AppMessage, FactoryId, MechanicAction, MechanicId, ProjectId, ProjectImport, RuntimeState,
    ScopeAction, UniverseId,
    state::{DisplayAnnotation, RowAnnotation, read::ReadSnapshot},
    write_document_file,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{error::Error, path::Path};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Review {
    ticket: String,
    inspected: IdWithQuality,
}

impl DisplayAnnotation for Review {
    const KEY: &'static str = "equipment.review@1";
}

// Read current equipment, never interpret an old ticket as proof that the
// current machine is still the one checked. The link can be another scope.
fn report(view: &ReadSnapshot) -> Result<(), Box<dyn Error>> {
    let mut count = 0;
    for p in view.project_rows() {
        for (target, name) in view.scopes(p.id()) {
            let scope = p.scope(target).unwrap();
            for i in 0..scope.len() {
                let owner = scope.row_entity(i).unwrap();
                let Some(review) = view.row_annotation::<Review>(owner)? else {
                    continue;
                };
                let machine = scope.row(i).local().and_then(|v| v.machine);
                let status = if machine != Some(&review.value.inspected) {
                    "机型或品质已变，需重新复核"
                } else if review.links.iter().any(Option::is_none) {
                    "关联行已删除，需检查"
                } else {
                    "机型与复核记录一致"
                };
                println!(
                    "{} / {} {:?} 第 {} 行  {}  {}",
                    p.name(),
                    name,
                    target,
                    i + 1,
                    review.value.ticket,
                    status
                );
                count += 1;
            }
        }
    }
    if count == 0 {
        println!("没有设备复核记录");
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    if let Some(path) = std::env::args_os().nth(1) {
        // User-specified files are opened read-only.
        let document = ProjectImport::read(Path::new(&path))?.into_document()?;
        return report(&RuntimeState::new(document)?.read_snapshot());
    }

    let mut state = RuntimeState::new(serde_json::from_value(json!({"projects":[{
        "id":1,"name":"供热工程",
        "factories":[{"id":2,"name":"热电厂","mechanics":[
            {"id":3,"mechanic":{"type":"generator","generator":{"id":"steam-engine","quality":"normal"}}}
        ]}],
        "universes":[{"id":4,"name":"蒸汽来源","mechanics":[
            {"id":5,"mechanic":{"type":"local","location":{"kind":"planet","name":"nauvis"},
                "mechanic":{"type":"boiler","boiler":{"id":"boiler","quality":"normal"}}}}
        ]}]
    }]}))?)?;
    let base = state.read_snapshot();
    let local = base.scope(ProjectId(1), FactoryId(2).into()).unwrap();
    let network = base.scope(ProjectId(1), UniverseId(4).into()).unwrap();
    let inspected = local.row(0).local().unwrap().machine.unwrap().clone();
    state.set_row_annotation(
        &base,
        local.row_entity(0).unwrap(),
        Some(RowAnnotation {
            value: Review {
                ticket: "EQ-721".into(),
                inspected,
            },
            links: vec![network.row_entity(0)],
        }),
    )?;

    let folder = tempfile::tempdir()?;
    let path = folder.path().join("review.metatorio");
    write_document_file(
        &state.read_snapshot().document_for_save(ProjectId(1))?,
        &path,
    )?;
    let mut reopened = RuntimeState::new(ProjectImport::read(&path)?.into_document()?)?;
    report(&reopened.read_snapshot())?;
    reopened.dispatch(AppMessage::edit(
        ProjectId(1),
        FactoryId(2),
        ScopeAction::Mechanic {
            mechanic: MechanicId(3),
            action: MechanicAction::Select(SelectionEdit::Machine("steam-turbine".into())),
        },
    ))?;
    report(&reopened.read_snapshot())?;
    reopened.undo()?;
    report(&reopened.read_snapshot())
}
