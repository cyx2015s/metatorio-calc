//! A display-only tool built against the public runtime. No prototype load,
//! privileged World mutation, application registration or file sidecar.
use metatorio_core::{
    BoilerMechanic, GeneratorMechanic, IdWithQuality, LocalActivity, Location, PlanColumn,
};
use metatorio_factorio_catalog::preset::{MechanicAction, SelectionEdit};
use metatorio_factorio_model::{FactoryId, MechanicId, ProductionEntry, ProjectId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, FactoryDocument, ProjectDocument, ProjectImport, RuntimeState,
    ScopeAction,
    state::{DisplayAnnotation, RowAnnotation, read::ReadSnapshot},
    write_document_file,
};
use serde::{Deserialize, Serialize};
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
        for (target, scope) in p.scopes() {
            for i in 0..scope.len() {
                let owner = scope.row_entity(i).unwrap();
                let Some(review) = view.row_annotation::<Review>(owner)? else {
                    continue;
                };
                let machine = scope.row(i).content.machine;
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
                    scope.name(),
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

    let engine = LocalActivity::generator(GeneratorMechanic {
        generator: "steam-engine".into(),
        fluid: "steam".into(),
        ..Default::default()
    });
    let boiler = LocalActivity::boiler(BoilerMechanic {
        boiler: "boiler".into(),
        fluid: "water".into(),
        ..Default::default()
    });
    let factory = |id, name: &str, row, mechanic| FactoryDocument {
        id,
        name: name.into(),
        mechanics: vec![ProductionEntry {
            id: row,
            enabled: true,
            mechanic,
        }]
        .into(),
        ..Default::default()
    };
    let mut state = RuntimeState::new(AppDocument::from_projects(vec![ProjectDocument {
        id: ProjectId(1),
        name: "供热工程".into(),
        scopes: vec![
            factory(FactoryId(2), "热电厂", MechanicId(3), engine.into()),
            factory(
                FactoryId(4),
                "蒸汽来源",
                MechanicId(5),
                PlanColumn::placed(boiler, Some(Location::planet("nauvis"))),
            ),
        ],
        ..Default::default()
    }]))?;
    let base = state.read_snapshot();
    let local = base.scope(ProjectId(1), FactoryId(2)).unwrap();
    let source = base.scope(ProjectId(1), FactoryId(4)).unwrap();
    let inspected = local.row(0).content.machine.unwrap().clone();
    state.set_row_annotation(
        &base,
        local.row_entity(0).unwrap(),
        Some(RowAnnotation {
            value: Review {
                ticket: "EQ-721".into(),
                inspected,
            },
            links: vec![source.row_entity(0)],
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
