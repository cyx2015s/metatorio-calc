use super::{FactoryFrame, Location, UniversePreview};
use metatorio_factorio_candidates::FactoryInputs;

impl crate::ProjectSnapshot {
    pub(crate) fn bind_factory<'a>(&'a self, frame: &'a FactoryFrame) -> FactoryInputs<'a> {
        FactoryInputs::bind(
            self.project,
            &self.games,
            &self.store,
            self.selected.factory_rules(),
            frame,
            self.resolve_accessibility(),
            self.base_game_state(),
        )
    }
}

impl crate::FactorySnapshot {
    pub fn factory_inputs(&self) -> FactoryInputs<'_> {
        self.bind_factory(self.frame())
    }

    /// Expand exactly the captured rows and effective research used by solve().
    pub fn preview(&self) -> UniversePreview {
        super::preview_selected(&self.factory_inputs())
    }

    /// Visit the same concrete connection and temperature choices used by
    /// planning. The callback can stop early without constructing an LP.
    pub fn visit_process_instances(
        &self,
        visit: impl FnMut(Option<&Location>, &metatorio_core::LocalActivity) -> bool,
    ) -> Result<(), metatorio_factorio_model::RuntimeError> {
        self.factory_inputs().visit_process_instances(visit)
    }
}
