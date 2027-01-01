//! Product composition without a window or transport. Install the game set
//! once. Any number of editors can attach to the resulting workspace.
#[cfg(feature = "catalog")]
use metatorio_activity_io::host::ActivityHost;
use metatorio_workspace::DocumentHost;
use std::sync::Arc;

pub struct Services {
    pub documents: Arc<DocumentHost>,
    #[cfg(feature = "catalog")]
    pub activities: Arc<ActivityHost>,
}

impl Services {
    pub fn configured() -> Result<Self, String> {
        #[cfg(feature = "catalog")]
        let metatorio_activity_io::installation::Installation { games, loaders } =
            super::CATALOG.configured();
        #[cfg(not(feature = "catalog"))]
        let games = super::configured_games();
        let documents = Arc::new(DocumentHost::new(games?));
        Ok(Self {
            #[cfg(feature = "catalog")]
            activities: Arc::new(ActivityHost::new(documents.tasks().clone(), loaders)),
            documents,
        })
    }

    #[cfg(feature = "factorio-editor")]
    pub fn factorio(&self) -> Result<metatorio_factorio_host::FactorioEditor, String> {
        let plugin = super::BUNDLED;
        metatorio_factorio_host::FactorioEditor::mount(
            self.documents.clone(),
            self.activities.clone(),
            plugin.configured_inspections(&self.documents.games()?)?,
            plugin.configured_profiles(),
        )
    }
}
