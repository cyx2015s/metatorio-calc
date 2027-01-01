use crate::{ProjectSettings, ResolvedSettings};
use metatorio_core::AccessibilityOptions;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::RuntimeError;
impl ResolvedSettings {
    pub fn accessibility_options(
        &self,
        store: &PrototypeStore,
    ) -> Result<AccessibilityOptions, RuntimeError> {
        let mut options = accessibility_options(store, &self.settings)?;
        options.ignore_surface_conditions = self.planning.ignore_surface_conditions;
        Ok(options)
    }
}

pub fn accessibility_options(
    store: &PrototypeStore,
    settings: &ProjectSettings,
) -> Result<AccessibilityOptions, RuntimeError> {
    Ok(AccessibilityOptions {
        connections: metatorio_core::process::Connections::compile(store, &settings.connections)
            .map_err(RuntimeError::InvalidValue)?,
        forced_accessible: settings
            .milestones
            .iter()
            .filter(|milestone| milestone.unlocked)
            .map(|milestone| milestone.node.clone())
            .collect(),
        forced_inaccessible: settings
            .milestones
            .iter()
            .filter(|milestone| !milestone.unlocked)
            .map(|milestone| milestone.node.clone())
            .collect(),
        ignore_surface_conditions: false,
        all_accessible: settings.all_accessible,
    })
}
