//! One production table, one set of conservation coordinates. Placement
//! determines the ambient physics of a device, while each port may point
//! at a distinct inventory, including one addressed by another provider.
mod inputs;
use metatorio_factorio_candidates::FactoryInputs;
use metatorio_factorio_model::frame::SourceSites;

use metatorio_factorio_project::editor::{MechanicPreview, PreviewRows};
use metatorio_factorio_project::state::read::ReadRow;

use metatorio_core::Resource;
use metatorio_factorio_model::FactoryFrame;
use serde::Serialize;
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, Serialize)]
pub struct UniversePreview {
    pub mechanics: Vec<MechanicPreview>,
    pub sources: Vec<Resource>,
}

fn preview_selected(inputs: &FactoryInputs<'_>) -> UniversePreview {
    let store = inputs.store;
    let universe = inputs.frame();
    let accessibility = inputs.access;
    let local = inputs.environment(None);
    let mut page =
        PreviewRows::new(store, &local).with_home(universe.environment.default_location());
    let mechanics = universe
        .mechanics
        .iter()
        .map(|entry| page.row(ReadRow::from(entry)))
        .collect();
    let sources = SourceSites::frame(store, universe, universe.budgets.iter().map(|b| &b.metric))
        .sources(store, accessibility);
    UniversePreview { mechanics, sources }
}
