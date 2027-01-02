//! Product composition without a window or transport. Install the game set
//! once. Any number of editors can attach to the resulting workspace.
use metatorio_workspace::DocumentHost;
use std::sync::Arc;

pub struct Services {
    pub documents: Arc<DocumentHost>,
    #[cfg(feature = "factorio-editor")]
    selection: metatorio_extensions::selection::Selection,
}

impl Services {
    pub fn configured() -> Result<Self, String> {
        #[cfg(feature = "factorio-editor")]
        return Self::with_plugins(metatorio_extensions::selection::Selection::configured()?);
        #[cfg(not(feature = "factorio-editor"))]
        Ok(Self {
            documents: Arc::new(DocumentHost::new(super::configured_games()?)),
        })
    }

    #[cfg(feature = "factorio-editor")]
    pub fn with_plugins(
        selection: metatorio_extensions::selection::Selection,
    ) -> Result<Self, String> {
        let games = super::plugins::games(&selection)?;
        Ok(Self {
            documents: Arc::new(DocumentHost::new(games)),
            selection,
        })
    }

    #[cfg(feature = "factorio-editor")]
    pub fn factorio(&self) -> Result<metatorio_factorio_host::FactorioEditor, String> {
        use metatorio_extensions::selection::Kind;
        let plugin = super::BUNDLED;
        metatorio_factorio_host::FactorioEditor::mount(
            self.documents.clone(),
            plugin.inspection_group_for(
                &self.documents.games()?,
                self.selection.paths(Kind::Inspector),
            )?,
            plugin.scripts.profiles(self.selection.paths(Kind::Profile)),
        )
    }
}
