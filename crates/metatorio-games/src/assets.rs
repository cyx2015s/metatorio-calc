//! Asset identity belongs to the game. The workspace supplies a live catalog
//! or a document session, so an imported key cannot choose a path or reader.
use std::sync::Arc;

/// The same opaque key can be used in a picker, a report and an editor.
/// Its meaning is local to the provider, including the namespace `kind`.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetKey {
    pub kind: String,
    pub id: String,
}

impl AssetKey {
    pub fn new(kind: impl Into<String>, id: impl ToString) -> Self {
        Self {
            kind: kind.into(),
            id: id.to_string(),
        }
    }
}

type Reader = dyn Fn(&AssetKey) -> Result<Option<Vec<u8>>, String> + Send + Sync;

/// An immutable source for a particular installation/catalog, shared by
/// revisions. Reading a PNG may block. Absence means "use a text label".
#[derive(Clone)]
pub struct Assets(Arc<Reader>);

impl Assets {
    pub fn new(
        read: impl Fn(&AssetKey) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(read))
    }
    pub fn png(&self, key: &AssetKey) -> Result<Option<Vec<u8>>, String> {
        (self.0)(key)
    }
}
