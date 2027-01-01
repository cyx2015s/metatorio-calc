//! 规划与流图实验使用同样的矿源、电价及目标编号。各实验自行选择科技和插件。

use metatorio_core::{DualVar, IdWithQuality};
use metatorio_factorio_model::id::{ExternalInputId, FactoryId, TargetId};
use metatorio_factorio_model::{ExternalInput, FlowTarget};
use metatorio_factorio_project::document::{FactoryDocument, FactorySettings};

pub fn nauvis(name: &str, targets: impl IntoIterator<Item = (DualVar, f64)>) -> FactoryDocument {
    with_resources(
        "nauvis",
        name,
        &["iron-ore", "copper-ore", "coal", "crude-oil", "stone"],
        targets,
    )
}

pub fn with_resources(
    planet: &str,
    name: &str,
    resources: &[&str],
    targets: impl IntoIterator<Item = (DualVar, f64)>,
) -> FactoryDocument {
    let mut external_inputs: Vec<_> = resources
        .iter()
        .enumerate()
        .map(|(i, &resource)| ExternalInput {
            id: ExternalInputId(i as u64 + 1),
            flow: DualVar::entity(IdWithQuality::new(resource, "normal")).into(),
            penalty: 1.0,
        })
        .collect();
    external_inputs.push(ExternalInput {
        id: ExternalInputId(resources.len() as u64 + 1),
        flow: DualVar::electricity().into(),
        penalty: 1e-6,
    });
    FactoryDocument {
        id: FactoryId(2),
        name: name.into(),
        settings: FactorySettings {
            planet: Some(planet.into()),
            ..Default::default()
        },
        strict_source: true,
        strict_sink: false,
        targets: targets
            .into_iter()
            .enumerate()
            .map(|(i, (flow, amount))| FlowTarget {
                id: TargetId(i as u64 + 1),
                flow: flow.into(),
                amount,
            })
            .collect(),
        external_inputs,
        ..Default::default()
    }
}
