//! A writer belongs to the file format. Editors are optional, independently
//! selectable providers. Neither is a plan exporter or an implicit solve.
use super::*;

pub trait Writable: Document {
    /// Encode the entire native document without the external companion.
    fn save(&self) -> Result<String, String>;
    /// Selection to reopen the encoded content, including repaired file IDs.
    fn selection(&self) -> Self::Selection;
    /// Surface any import repairs before a user saves a copy.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The ordinary read command returns the current change schema. Reading a
/// form never applies a change. Dynamic editors may refine it per document.
/// The provider must validate its own invariants even for direct API clients.
pub trait Editor: Capability {
    type Document: Writable;
    type Change: DeserializeOwned + JsonSchema;
    fn schema(_: &Self::Document, _: &Self::Provider) -> Result<Value, String> {
        Ok(schema::<Self::Change>())
    }
    /// Return None only for a semantic no-op. Two distinct native documents
    /// can compile to exactly the same optimization model.
    fn edit(
        document: &Self::Document,
        provider: &Self::Provider,
        change: Self::Change,
    ) -> Result<Option<Self::Document>, String>;
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SavedDocument {
    pub document: String,
    /// JSON text like [Request::selection]. Large IDs never pass via f64.
    pub selection: String,
    pub warnings: Vec<String>,
}

pub(super) type Save = fn(&Native) -> Result<SavedDocument, String>;
pub(super) type Apply = fn(&Native, &Provider, &str) -> Result<Option<Box<Native>>, String>;

impl Game {
    pub fn writable<D: Writable>(label: impl Into<String>, description: impl Into<String>) -> Self
    where
        D::Selection: Serialize,
    {
        let mut game = Self::document::<D>(label, description);
        game.reader.as_mut().expect("installed reader").save = Some(|native| {
            let d = typed::<D>(native)?;
            Ok(SavedDocument {
                document: d.save()?,
                selection: serde_json::to_string(&d.selection()).map_err(|e| e.to_string())?,
                warnings: d.warnings(),
            })
        });
        game
    }
}

impl Handler {
    pub(crate) fn is_editor(&self) -> bool {
        self.edit.is_some()
    }
}

impl Service {
    /// Expose a provider through the same availability and selection rules
    /// as read-only operations. A writable game can have many editors.
    pub fn editor<C: Editor>(label: impl Into<String>, description: impl Into<String>) -> Self {
        let mut service = Self::new::<C>(label, description);
        service.operation = Some(Handler {
            document: TypeId::of::<C::Document>(),
            schema: schema::<Empty>,
            invoke: |document, provider, input| {
                arguments::<Empty>(input)?;
                C::schema(
                    typed::<C::Document>(document)?,
                    provider.selected::<C>().provider,
                )
            },
            edit: Some(|document, provider, input| {
                let edited = C::edit(
                    typed::<C::Document>(document)?,
                    provider.selected::<C>().provider,
                    arguments(input)?,
                )?;
                Ok(edited.map(|value| Box::new(value) as Box<Native>))
            }),
        });
        service
    }
}

impl Session {
    /// Prepare a replacement against the same game, catalog and provider
    /// selection. No host side effects and no re-opening the input files.
    pub fn edited(
        &self,
        capability: &str,
        provider: Option<&str>,
        input: &str,
    ) -> Result<Option<Self>, String> {
        let game = &self.games.0[self.game];
        let command = game.named(capability, provider)?;
        let apply = command
            .handler
            .edit
            .ok_or_else(|| format!("能力 {}/{} 不支持编辑", game.id, capability))?;
        Ok(
            apply(&*self.document, command.selected, input)?.map(|document| Self {
                games: self.games.clone(),
                game: self.game,
                document,
            }),
        )
    }
    /// Save through the native writer without pricing, export or solving.
    pub fn save(&self) -> Result<SavedDocument, String> {
        let game = &self.games.0[self.game];
        let save = game
            .document_reader()?
            .save
            .ok_or_else(|| format!("游戏 {} 未安装原生文档保存入口", game.id))?;
        save(&*self.document)
    }
}
