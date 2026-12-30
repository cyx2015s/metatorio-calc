//! The mixer and the DSP plugin use the same optional analysis. Foundry
//! keeps its variant identities, drive networks and approximation consent.
use super::{Document, Solve};
use crate::{Activity, Item, Resource};
use metatorio_insights::{Named, Report};

fn label(item: &Item) -> String {
    format!("{} · {}", item.id, item.variant)
}

pub type Marginals = metatorio_insights::Marginals<
    Document,
    Solve,
    Report<Resource, Activity, metatorio_activity_io::Model>,
>;

pub fn install(app: &mut ecs_app::App) {
    Marginals::install(app, prices);
}

fn prices(
    document: &Document,
    input: Solve,
) -> Result<Report<Resource, Activity, metatorio_activity_io::Model>, String> {
    let model = document.project.authorized(input.allow_approximate)?;
    let compiled = document.project.compile()?;
    let mut report = metatorio_insights::analyze(
        compiled.program,
        input.backend()?,
        model,
        |row| {
            let (name, unit) = match &row {
                Resource::Material(item) => (label(item), "个/秒"),
                Resource::Stress(id) => (format!("动力网 {id}"), "SU"),
            };
            Ok(Named::new(row, name, unit))
        },
        |column| {
            let (name, unit) = match &column {
                Activity::Mix(id) => (id.clone(), "台"),
                Activity::Import(item) => (format!("外购 · {}", label(item)), "个/秒"),
            };
            Ok(Named::new(column, name, unit))
        },
    )
    .map_err(|e| e.to_string())?;
    report
        .notes
        .extend(report.model.assumptions.iter().cloned());
    report.notes.extend(
        compiled
            .excluded
            .iter()
            .map(|e| format!("{} · {}", e.machine, e.reason)),
    );
    Ok(report)
}
