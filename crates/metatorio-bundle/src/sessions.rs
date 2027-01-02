//! Product composition without a window or transport. Install the game set
//! once. Any number of editors can attach to the resulting workspace.
use metatorio_workspace::DocumentHost;
use std::sync::Arc;

pub struct Services {
    pub documents: Arc<DocumentHost>,
}

impl Services {
    pub fn configured() -> Result<Self, String> {
        Ok(Self {
            documents: Arc::new(DocumentHost::new(super::configured_games()?)),
        })
    }

    #[cfg(feature = "factorio-editor")]
    pub fn factorio(&self) -> Result<metatorio_factorio_host::FactorioEditor, String> {
        let plugin = super::BUNDLED;
        metatorio_factorio_host::FactorioEditor::mount(
            self.documents.clone(),
            plugin.configured_inspections(&self.documents.games()?)?,
            plugin.configured_profiles(),
        )
    }
}
