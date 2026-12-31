//! A writer belongs to the file format. Editors are optional, independently
//! selectable providers. Neither is a plan exporter or an implicit solve.
use super::*;

pub trait Writable: Document {
    /// Encode the entire native document without the external companion.
    fn save(&self) -> Result<String, String>;
    /// Selection to reopen the encoded content, including repaired file IDs.
    fn selection(&self) -> Self::Selection;
}

/// The game owns draft construction, validation and no-op detection.
/// A writer used only for file export need not provide a mutable interface.
/// An editable game can expose a full order or a narrowly scoped transaction.
pub trait Editable: Writable {
    type Draft<'a>;

    /// Propose a change to this exact document. Publish only after a successful
    /// callback and game validation. Return None for a semantic no-op. Two
    /// distinct native documents can compile to the same optimization model.
    fn propose(
        &self,
        apply: impl FnOnce(&mut Self::Draft<'_>) -> Result<(), String>,
    ) -> Result<Option<Self>, String>;
}

/// The ordinary read command returns the current change schema. Reading a
/// form never applies a change. Dynamic editors may refine it per document.
/// The provider must validate its own invariants even for direct API clients.
pub trait Editor: Capability + Sized {
    type Document: Editable;
    type Change: DeserializeOwned + JsonSchema;
    /// Same contract as [Operation::supports]. This must not construct
    /// the editor form or ask a script to parse its document again.
    fn supports(_: &Self::Document, _: Selected<'_, Self>) -> Result<(), String> {
        Ok(())
    }

    fn schema(_: &Self::Document, _: Selected<'_, Self>) -> Result<Value, String> {
        Ok(schema::<Self::Change>())
    }
    /// Edit the draft lent by the game. The editor cannot return a cached
    /// document from another version, installation or session.
    fn edit(
        document: &Self::Document,
        draft: &mut <Self::Document as Editable>::Draft<'_>,
        selected: Selected<'_, Self>,
        change: Self::Change,
    ) -> Result<(), String>;
}

/// An operation whose answer can be adopted as an exact new version.
/// Read-only callers still use `Operation::invoke`. In an interactive host
/// compute once on the lent draft, using the explicitly selected provider.
/// The result must describe that version. Never reconstruct it from the view.
pub trait Proposal: Operation<Document: Editable> {
    const LABEL: &'static str;
    fn prepare<'a>(
        document: &'a Self::Document,
        draft: &mut <Self::Document as Editable>::Draft<'_>,
        selected: Selected<'a, Self>,
        input: Self::Input,
    ) -> Result<impl Response + 'a, String>;
}

/// Native content, held by the caller. It is never encoded into an editor
/// request, and carries no authority to publish on top of a newer version.
pub struct ProposedVersion {
    pub capability: &'static str,
    pub provider: String,
    pub label: &'static str,
    pub next: Session,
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
pub(super) type Apply = fn(&Native, Binding<'_>, &str) -> Result<Option<Native>, String>;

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
                warnings: native.warnings.clone(),
            })
        });
        game
    }
}

type Preview =
    fn(&Native, Binding<'_>, &str, bool) -> Result<(Presentation, Option<Native>), String>;

#[derive(Clone, Copy)]
pub(super) enum Write {
    Edit(Apply),
    Propose {
        label: &'static str,
        prepare: Preview,
    },
}

impl Handler {
    pub(crate) fn write_mode(&self) -> Option<crate::WriteMode> {
        self.write.map(|write| match write {
            Write::Edit(_) if self.worksheet.is_some() => crate::WriteMode::Worksheet,
            Write::Edit(_) => crate::WriteMode::Editor,
            Write::Propose { .. } => crate::WriteMode::Proposal,
        })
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
            worksheet: None,
            supports: |document, selected| C::supports(typed(document)?, selected.typed::<C>()),
            invoke: |document, provider, input, _| {
                arguments::<Empty>(input)?;
                Ok((
                    C::schema(
                        document.for_command::<C::Document>(provider)?,
                        provider.typed::<C>(),
                    )?,
                    None,
                ))
            },
            write: Some(Write::Edit(|document, provider, input| {
                let document = document.for_command::<C::Document>(provider)?;
                let change = arguments(input)?;
                let edited = document
                    .propose(|draft| C::edit(document, draft, provider.typed::<C>(), change))?;
                Ok(edited.map(Native::new))
            })),
        });
        service
    }

    /// A worksheet uses the same native validation, proposal and undo path
    /// as an ordinary form. Providers remain selectable by their registered ID.
    pub fn worksheet<C: crate::worksheet::WorksheetEditor>(
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        let mut service = Self::editor::<C>(label, description);
        let handler = service.operation.as_mut().expect("registered editor");
        handler.worksheet = Some(|document, selected| {
            C::worksheet(
                document.for_command::<C::Document>(selected)?,
                selected.typed::<C>(),
            )
        });
        handler.write = Some(Write::Edit(|document, selected, input| {
            let doc = document.for_command::<C::Document>(selected)?;
            let edit = arguments(input)?;
            C::worksheet(doc, selected.typed::<C>())?.check_edit(&edit)?;
            let edited = doc.propose(|draft| C::edit(doc, draft, selected.typed::<C>(), edit))?;
            Ok(edited.map(Native::new))
        }));
        service
    }

    /// Keep raw evaluation available to ordinary stateless commands.
    pub fn proposal<C: Proposal>(label: impl Into<String>, description: impl Into<String>) -> Self {
        let mut service = Self::command::<C>(label, description);
        service.operation.as_mut().expect("installed command").write = Some(Write::Propose {
            label: C::LABEL.trim(),
            prepare: |document, provider, input, view| {
                let document = document.for_command::<C::Document>(provider)?;
                let input = arguments(input)?;
                let mut answer = None;
                let next = document.propose(|draft| {
                    answer = Some(
                        C::prepare(document, draft, provider.typed::<C>(), input)?.encode(view)?,
                    );
                    Ok(())
                })?;
                Ok((answer.ok_or("原生文档未执行预览")?, next.map(Native::new)))
            },
        });
        service
    }
}

/// A detached native change. Input must be explicit even for an empty edit.
/// Editors use the schema returned by [Games::execute]. Proposals use the
/// command input schema and return both the answer and its matching copy.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditRequest {
    pub game: String,
    pub selection: Option<String>,
    pub capability: String,
    pub provider: Option<String>,
    /// JSON text for an editor form, a worksheet row edit or a proposal's input_schema.
    pub input: String,
}

#[derive(Debug, Serialize)]
pub struct EditReply {
    pub game: String,
    pub capability: String,
    pub provider: String,
    pub changed: bool,
    /// Present for proposals, including no-ops. Computed by the same call
    /// that produced the saved version. No interactive handle is involved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// The detached caller never saw the open receipt. Repairs to that input
    /// still matter even if the new draft has no warnings of its own.
    pub source_warnings: Vec<String>,
    pub saved: SavedDocument,
}

impl Game {
    fn writer(&self) -> Result<Save, String> {
        self.document_reader()?
            .save
            .ok_or_else(|| format!("游戏 {} 未安装原生文档保存入口", self.id))
    }
}

impl Games {
    /// Open and save an inline document. Check warnings before using the
    /// copy, and reopen it with the returned selection and original companion.
    pub fn save_copy(
        &self,
        source: Source<'_>,
        request: &GameSelection,
    ) -> Result<SavedDocument, String> {
        self.prepare_copy(request)?(source)
    }

    pub(crate) fn prepare_copy<'a>(
        &'a self,
        r: &'a GameSelection,
    ) -> Result<impl FnOnce(Source<'_>) -> Result<SavedDocument, String> + 'a, String> {
        let index = self.game_index(&r.game)?;
        let save = self.entries[index].writer()?;
        Ok(move |source: Source<'_>| {
            let doc = self.load(index, source, r.selection.as_deref().unwrap_or("{}"))?;
            save(&doc.document)
        })
    }

    /// Edit an inline file and return a complete copy. This cannot mutate
    /// another session or write to a caller's path. The result is reopenable
    /// with the same companion data, even when import repaired the selection.
    pub fn edit_copy(
        &self,
        source: Source<'_>,
        request: &EditRequest,
    ) -> Result<EditReply, String> {
        self.prepare_edit(request)?(source)
    }

    /// Hosts that may block on input (notably stdin) select the actual
    /// write capability first, before opening the data or loading any plugin input.
    pub(crate) fn prepare_edit<'a>(
        &'a self,
        r: &'a EditRequest,
    ) -> Result<impl FnOnce(Source<'_>) -> Result<EditReply, String> + 'a, String> {
        let index = self.game_index(&r.game)?;
        let game = &self.entries[index];
        let cmd = game.named(&r.capability, r.provider.as_deref())?;
        let write = cmd
            .handler
            .write
            .ok_or_else(|| format!("能力 {}/{} 不支持编辑", game.id, r.capability))?;
        let save = game.writer()?;
        Ok(move |source: Source<'_>| {
            let doc = self.load(index, source, r.selection.as_deref().unwrap_or("{}"))?;
            let (result, next) = match write {
                Write::Edit(apply) => (None, apply(&doc.document, cmd.selected, &r.input)?),
                Write::Propose { prepare, .. } => {
                    let ((answer, _), next) =
                        prepare(&doc.document, cmd.selected, &r.input, false)?;
                    (Some(answer), next)
                }
            };
            Ok(EditReply {
                game: r.game.clone(),
                capability: r.capability.clone(),
                provider: cmd.selected.provider.info.id.clone(),
                changed: next.is_some(),
                result,
                source_warnings: doc.warnings().to_vec(),
                saved: save(next.as_ref().unwrap_or(&doc.document))?,
            })
        })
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
        let game = &self.games.entries[self.game];
        let cmd = game.named(capability, provider)?;
        let Some(Write::Edit(apply)) = cmd.handler.write else {
            return Err(format!("能力 {}/{} 不支持表单编辑", game.id, capability));
        };
        Ok(apply(&self.document, cmd.selected, input)?.map(|doc| self.version(doc)))
    }

    fn version(&self, document: Native) -> Self {
        Self {
            games: self.games.clone(),
            game: self.game,
            document: document.publish(&self.games.entries[self.game]),
        }
    }

    /// Same provider resolution, result encoding and presentation limits
    /// as `query`. A proposal is absent for ordinary reads or a semantic no-op.
    pub fn preview(
        &self,
        capability: Option<&str>,
        provider: Option<&str>,
        input: &str,
    ) -> Result<(GameQuery, Option<ProposedVersion>), String> {
        let command = self.games.entries[self.game].command(capability, provider)?;
        if let Some(cmd) = &command
            && let Some(Write::Propose { label, prepare }) = cmd.handler.write
        {
            let (answer, next) = prepare(&self.document, cmd.selected, input, true)?;
            let query = self.reply(Some(cmd.selected), answer).into_query()?;
            let proposed = next.map(|doc| ProposedVersion {
                capability: cmd.selected.service.contract.id,
                provider: cmd.selected.provider.info.id.clone(),
                label,
                next: self.version(doc),
            });
            return Ok((query, proposed));
        }
        Ok((self.dispatch(command, input, true)?.into_query()?, None))
    }

    /// Does this installation provide the native writer for this session?
    pub fn writable(&self) -> bool {
        self.games.entries[self.game].writer().is_ok()
    }
    /// Save through the native writer without pricing, export or solving.
    pub fn save(&self) -> Result<SavedDocument, String> {
        let save = self.games.entries[self.game].writer()?;
        save(&self.document)
    }
}
