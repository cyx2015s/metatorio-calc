//! Native documents are immutable once opened. Read-only commands can
//! borrow the game and provider. An explicit edit proposes a new document,
//! leaving publication and undo with the host.

use super::{Binding, Capability, Game, Games, Selected, Service, Slots};
use crate::worksheet::SheetProblem;
use crate::{GameQuery, ReportView, Response};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::any::{Any, TypeId};
use std::sync::Arc;

mod worksheet;

mod requirements;
pub use requirements::{FileContract, FileFeatures};
mod directory;
mod schema;
pub use directory::{DataRoot, DirectoryImport};
use metatorio_json::parse_record as arguments;
mod editing;
pub use editing::{
    EditReply, EditRequest, Editable, Editor, Proposal, ProposedVersion, SavedDocument, Writable,
};

/// Host-provided content. Requests never grant a plugin a host file path.
/// The companion data can be large and need not be UTF-8 or JSON.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub document: &'a str,
    pub data: Option<&'a [u8]>,
}

/// The selected native reader and scope. Used to retrieve a starter or
/// re-encode an existing file without invoking an editor or a solver.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameSelection {
    pub game: String,
    /// JSON matching the game's selection_schema. Default {}.
    pub selection: Option<String>,
}

/// A human label and an opaque argument for this game's reader. In particular,
/// JavaScript never has to round-trip a native 64-bit document ID as a number.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SelectionChoice {
    pub label: String,
    pub selection: String,
}

/// An empty object. In particular, flags unknown to the plugin are errors.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

/// Check an existing, independently selected Save As destination. The
/// reader starts at byte zero and grants no path or write access. Allow
/// unrelated formats, propagate read failures and reject unsafe replacements.
/// A host may repeat this check before committing a pending write.
pub type ReplacementCheck = fn(&mut dyn std::io::Read) -> std::io::Result<()>;

/// A native game need not implement a shared recipe, machine or flow model.
/// Its mandatory operation solves the user's current constraints. The caller
/// may keep the opened session to reuse the same native data across commands.
pub trait Document: Sized + Send + Sync + 'static {
    const GAME: &'static str;
    /// Label for required companion data. None means a self-contained input.
    const DATA: Option<&'static str> = None;
    /// Optional local way to build DATA. Never invoked by a document.
    const DIRECTORY: Option<DirectoryImport> = None;
    /// Small, directly openable starter document for clients without a file.
    const EXAMPLE: Option<&'static str> = None;
    /// Protect, for example, a multi-document archive even when a different
    /// game is saving. Ordinary single-document formats need no probe.
    const REPLACEMENT_CHECK: Option<ReplacementCheck> = None;
    type Selection: DeserializeOwned + Serialize + JsonSchema;
    /// Offer native selections in document order before requesting companion
    /// data. A document that only needs static arguments uses selection_schema.
    /// Implementations see the chosen document, never a path or a host ticket.
    const SELECTION_MENU: Option<fn(&str) -> Result<Vec<(String, Self::Selection)>, String>> = None;
    type Solve: DeserializeOwned + JsonSchema;

    /// Selection may include the IDs of explicitly installed readers. This
    /// uses [Game::choices] without opening a file or running a reader.
    fn selection_schema(_: &Game) -> Value {
        schemars::schema_for!(Self::Selection).to_value()
    }

    /// Return native text for this selection, without opening a document.
    /// A provider supplying its own starter should declare it with
    /// [crate::Provider::offers_example]. Discovery never invokes this hook.
    /// A game with multiple readers must honor the choice even when that
    /// reader has no example. The host still supplies any companion data.
    fn example(
        _: &Games,
        _: Self::Selection,
        registered: Option<&'static str>,
    ) -> Result<String, String> {
        registered
            .map(str::to_owned)
            .ok_or_else(|| format!("游戏 {} 没有注册示例文档", Self::GAME))
    }

    /// The SDK has populated a private set of slots from this game's
    /// enabled services. Consume supported imports once. Unclaimed imports
    /// reject the entire document before a session can be published.
    fn open(
        games: &Games,
        imports: &mut Slots<'_>,
        source: Source<'_>,
        selection: Self::Selection,
    ) -> Result<Self, String>;
    /// Interactive hosts can retain installation-local resources, such as
    /// native texture archives, for this session. The default reader simply
    /// imports companion bytes. No document or remote request chooses a path.
    fn open_directory(
        games: &Games,
        imports: &mut Slots<'_>,
        document: &str,
        root: &DataRoot,
        selection: Self::Selection,
    ) -> Result<Self, String> {
        let bytes = Self::DIRECTORY.ok_or("该游戏没有目录导入器")?.read(root)?;
        Self::open(
            games,
            imports,
            Source {
                document,
                data: Some(&bytes),
            },
            selection,
        )
    }

    /// Optional catalog bound to this open document. The reader lives only
    /// in memory and is never part of a save or remote result.
    fn assets(&self) -> Option<crate::Assets> {
        None
    }

    fn solve(&self, request: Self::Solve) -> Result<impl crate::Response, String>;
    /// Import repairs and approximation notices must be available without
    /// a solver, installed editor, or a call to the native writer.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }

    /// A repaired, migrated or incomplete source cannot be replaced by
    /// saving this document. Informational solve notices are independent.
    /// The host captures this once on import and retains the restriction
    /// across edits and history until a different file is written.
    fn protect_source(&self) -> bool {
        false
    }
}

/// Opt in to a read-only transport for a typed service. An implementation
/// borrows both the document and the chosen provider. No global lookup,
/// serialized copy of the document or second provider preference is needed.
/// The same service can be provided outside the editor. Implement this
/// binding in the crate that owns the document or the capability.
pub trait Operation<D: Document>: Capability + Sized {
    type Input: DeserializeOwned + JsonSchema;

    /// Structural support for a specific native document and provider.
    /// Called once on publication of each version, before any user input.
    /// Only inspect frozen facts. Do not solve, decode or prepare a report.
    fn supports(_: &D, _: Selected<'_, Self>) -> Result<(), String> {
        Ok(())
    }

    /// An operation may restrict a string field to its own native names.
    /// Expose the same constraints checked on invocation. This runs during
    /// discovery, without opening a game or invoking a provider.
    fn input_schema() -> Value {
        schemars::schema_for!(Self::Input).to_value()
    }

    fn invoke<'a>(
        document: &'a D,
        selected: Selected<'a, Self>,
        input: Self::Input,
    ) -> Result<impl crate::Response + 'a, String>;
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DocumentDescriptor {
    pub data: Option<String>,
    pub data_directory: Option<String>,
    /// At least one selection has a starter. Ask [Games::example] for its text.
    pub has_example: bool,
    /// A writer can save a migrated copy even with no editors installed.
    pub writable: bool,
    pub has_selection_menu: bool,
    pub selection_schema: Value,
    pub solve_schema: Value,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct Reply {
    pub game: String,
    /// Absent for a basic solve.
    pub capability: Option<String>,
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<UnavailableCommand>,
    pub result: Value,
    #[serde(skip)]
    view: Option<ReportView>,
    #[serde(skip)]
    worksheet: Option<Arc<crate::worksheet::Worksheet>>,
}

impl Reply {
    pub fn into_query(self) -> Result<GameQuery, String> {
        let raw = serde_json::to_string_pretty(&self).map_err(|e| e.to_string())?;
        Ok(GameQuery {
            raw,
            worksheet: self.worksheet,
            problem: None,
            view: self.view.map(ReportView::bounded),
            actions: Vec::new(),
        })
    }
}
type Presentation = (Value, Option<ReportView>);
type Encoded = Result<Presentation, String>;

/// Only exceptions to host discovery travel with a document. A provider
/// which cannot serve this version stays installed for other documents.
/// An unavailable default never silently falls back to a different provider.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct UnavailableCommand {
    pub capability: String,
    pub provider: String,
    pub reason: String,
}

/// A session publishes immutable native content. Evaluate the document's
/// diagnostics once, on the same worker that constructs it. Ticket creation
/// under a host lock must never run a third-party callback.
struct Native {
    assets: Option<crate::Assets>,
    displayed: worksheet::Displayed,
    data: Box<dyn Any + Send + Sync>,
    protect_source: bool,
    warnings: Vec<String>,
    unavailable: Vec<UnavailableCommand>,
}

impl Native {
    fn new<D: Document>(document: D) -> Self {
        Self {
            warnings: document.warnings(),
            protect_source: document.protect_source(),
            assets: document.assets(),
            data: Box::new(document),
            displayed: Default::default(),
            unavailable: Vec::new(),
        }
    }

    fn publish(mut self, game: &Game) -> Self {
        for service in game.services.iter() {
            let Some(command) = service.operation else {
                continue;
            };
            if service.check_enabled().is_err() {
                continue;
            }
            for provider in service.active() {
                let selected = Binding {
                    game,
                    service,
                    provider,
                };
                if let Err(reason) = (command.supports)(&self, selected) {
                    self.unavailable.push(UnavailableCommand {
                        capability: service.contract.id.to_owned(),
                        provider: provider.info.id.clone(),
                        reason,
                    });
                }
            }
        }
        self
    }

    fn restriction(&self, selected: Binding<'_>) -> Option<&UnavailableCommand> {
        self.unavailable.iter().find(|entry| {
            entry.capability == selected.service.contract.id
                && entry.provider == selected.provider.info.id
        })
    }

    // Every entry point that hands a selected provider the document uses
    // this lookup, including direct edits and detached proposal requests.
    fn for_command<D: Document>(&self, selected: Binding<'_>) -> Result<&D, String> {
        if let Some(blocked) = self.restriction(selected) {
            return Err(blocked.reason.clone());
        }
        typed(self)
    }
}

enum Origin<'a> {
    Bytes(Source<'a>),
    Directory {
        document: &'a str,
        root: &'a DataRoot,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Reader {
    document: TypeId,
    replacement_check: Option<ReplacementCheck>,
    data: Option<&'static str>,
    directory: Option<DirectoryImport>,
    selection: fn(&Game) -> Value,
    menu: Option<fn(&str) -> Result<Vec<SelectionChoice>, String>>,
    example: fn(&Games, &str, Option<&'static str>) -> Result<String, String>,
    arguments: fn() -> Value,
    open: fn(&Games, &mut Slots<'_>, Origin<'_>, &str) -> Result<Native, String>,
    solve: fn(&Native, &str, bool) -> Encoded,
    save: Option<editing::Save>,
}

fn selection_choices<D: Document>(document: &str) -> Result<Vec<SelectionChoice>, String> {
    D::SELECTION_MENU.expect("registered document menu")(document)?
        .into_iter()
        .map(|(label, value)| {
            let selection = serde_json::to_string(&value).map_err(|e| e.to_string())?;
            Ok(SelectionChoice { label, selection })
        })
        .collect()
}

impl Reader {
    pub(super) fn check(&self, game: &str) -> Result<(), String> {
        if let Some(import) = self.directory
            && (self.data.is_none() || import.label().trim().is_empty())
        {
            return Err(format!("游戏 {game} 的目录导入需要配套数据与目录名称"));
        }
        Ok(())
    }

    pub(super) fn descriptor(&self, game: &Game) -> DocumentDescriptor {
        let mut selection_schema = (self.selection)(game);
        schema::expose_string_choices(&mut selection_schema);
        DocumentDescriptor {
            data_directory: self.directory.map(|d| d.label().to_owned()),
            has_example: game.example.is_some()
                || game
                    .services
                    .iter()
                    .any(|s| s.check_enabled().is_ok() && s.active().any(|p| p.offers_example)),
            writable: self.save.is_some(),
            data: self.data.map(str::to_owned),
            has_selection_menu: self.menu.is_some(),
            selection_schema,
            solve_schema: (self.arguments)(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Handler {
    document: TypeId,
    pub schema: fn() -> Value,
    supports: fn(&Native, Binding<'_>) -> Result<(), String>,
    invoke: fn(&Native, Binding<'_>, &str, bool) -> Encoded,
    write: Option<editing::Write>,
    worksheet: Option<worksheet::SheetHandler>,
}

fn schema<T: JsonSchema>() -> Value {
    let mut schema = schemars::schema_for!(T).to_value();
    schema::expose_string_choices(&mut schema);
    schema
}

fn typed<D: Document>(document: &Native) -> Result<&D, String> {
    document
        .data
        .downcast_ref::<D>()
        .ok_or_else(|| format!("游戏 {} 的文档类型不匹配", D::GAME))
}

impl Game {
    fn document_reader(&self) -> Result<Reader, String> {
        self.reader
            .ok_or_else(|| format!("游戏 {} 没有安装原生文档入口", self.id))
    }

    /// An executable can distribute its own starter document with a
    /// reader. This never opens it on behalf of the user.
    #[must_use]
    pub fn with_example(mut self, example: &'static str) -> Self {
        self.example = Some(example);
        self
    }

    pub fn document<D: Document>(label: impl Into<String>, description: impl Into<String>) -> Self {
        let mut game = Self::new(D::GAME, label, description);
        game.example = D::EXAMPLE;
        game.reader = Some(Reader {
            document: TypeId::of::<D>(),
            replacement_check: D::REPLACEMENT_CHECK,
            data: D::DATA,
            directory: D::DIRECTORY,
            selection: D::selection_schema,
            menu: D::SELECTION_MENU.map(|_| selection_choices::<D> as _),
            example: |games, selection, registered| {
                D::example(games, arguments(selection)?, registered)
            },
            arguments: schema::<D::Solve>,
            open: |games, imports, source, selection| {
                let selection = arguments(selection)?;
                Ok(Native::new(match source {
                    Origin::Bytes(source) => D::open(games, imports, source, selection)?,
                    Origin::Directory { document, root } => {
                        D::open_directory(games, imports, document, root, selection)?
                    }
                }))
            },
            solve: |document, input, view| {
                typed::<D>(document)?.solve(arguments(input)?)?.encode(view)
            },
            save: None,
        });
        game
    }
}

impl Service {
    /// A regular [Service::new] remains internal, even when its implementation
    /// is selectable or it is a prerequisite for another command.
    pub fn command<D: Document, C: Operation<D>>(
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        let mut service = Self::new::<C>(label, description);
        service.operation = Some(Handler {
            document: TypeId::of::<D>(),
            schema: || {
                let mut schema = C::input_schema();
                schema::expose_string_choices(&mut schema);
                schema
            },
            write: None,
            worksheet: None,
            supports: |document, selected| C::supports(typed(document)?, selected.typed::<C>()),
            invoke: |document, provider, input, view| {
                let d = document.for_command::<D>(provider)?;
                C::invoke(d, provider.typed::<C>(), arguments(input)?)?.encode(view)
            },
        });
        service
    }

    pub(super) fn validate_document(&self, game: &Game) -> Result<(), String> {
        if let Some(handler) = self.operation
            && game.reader.map(|r| r.document) != Some(handler.document)
        {
            return Err(format!(
                "命令 {}/{} 缺少匹配的原生文档",
                game.id, self.contract.id
            ));
        }
        if let Some(write) = self.operation.and_then(|h| h.write) {
            if game.reader.is_none_or(|r| r.save.is_none()) {
                return Err(format!(
                    "游戏 {} 没有为编辑器 {} 安装原生文档保存入口",
                    game.id, self.contract.id
                ));
            }
            if let editing::Write::Propose { label, .. } = write
                && (label.is_empty() || label.len() > 512)
            {
                return Err(format!(
                    "命令 {}/{} 需要有效的确认按钮标题",
                    game.id, self.contract.id
                ));
            }
        }
        Ok(())
    }
}

/// A document and a frozen selection of providers, owned by the caller.
/// A session cannot be rebound to a different registry or document.
pub struct Session {
    games: Games,
    game: usize,
    document: Native,
}

/// Arguments and selection travel as JSON *text*. This preserves exact
/// numbers and duplicate-key errors across JavaScript and MCP boundaries.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub game: String,
    /// JSON matching the game's selection_schema. Default {}.
    pub selection: Option<String>,
    /// Omit for basic LP. Only services with an input_schema are callable.
    pub capability: Option<String>,
    /// Explicit provider ID, otherwise the host's default.
    pub provider: Option<String>,
    /// JSON matching solve_schema or the selected operation's input_schema.
    pub input: Option<String>,
}

impl Games {
    /// Only readers opting into destination protection inspect content.
    pub fn replacement_checks(&self) -> impl Iterator<Item = ReplacementCheck> + '_ {
        self.entries
            .iter()
            .filter_map(|game| game.reader?.replacement_check)
    }

    /// An embedded editor may rely on a concrete document contract. An
    /// independent reader using the same wire ID does not satisfy it.
    pub fn contains_document<D: Document>(&self) -> bool {
        self.document_game::<D>().is_some()
    }

    fn document_game<D: Document>(&self) -> Option<&Game> {
        self.entries.iter().find(|game| {
            game.id == D::GAME && game.reader.is_some_and(|r| r.document == TypeId::of::<D>())
        })
    }

    /// Can an existing typed workspace retain its prepared fields and
    /// catalog passes? All providers of an enabled service are prepared.
    /// Adding an unrelated game or a pure algorithm preserves the reader
    /// and its ordered import hooks. A newly blocked dependency may remove
    /// an import even if the choice was for another capability.
    pub fn same_imports<D: Document>(&self, other: &Self) -> bool {
        self.document_game::<D>()
            .zip(other.document_game::<D>())
            .is_some_and(|(a, b)| a.same_imports(b))
    }

    /// Embedded workspaces build their own catalog outside [Games::open].
    /// Install native imports only for a matching document contract. An
    /// unrelated game using this public ID has its own import slots.
    /// Private slots keep even a matching reader's import code from
    /// consuming or registering an unrelated host service.
    pub fn prepare<D: Document>(
        &self,
        consume: impl FnOnce(&mut Slots<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(owner) = self.document_game::<D>() {
            owner.with_imports(consume)?;
        }
        Ok(())
    }

    /// A single detached invocation. Resolve the requested service before
    /// giving any source bytes to the document reader.
    pub fn execute(&self, source: Source<'_>, request: &Request) -> Result<Reply, String> {
        self.prepare_read(request, false)?(source)
    }

    pub(crate) fn prepare_read<'a>(
        &'a self,
        r: &'a Request,
        view: bool,
    ) -> Result<impl FnOnce(Source<'_>) -> Result<Reply, String> + 'a, String> {
        let index = self.game_index(&r.game)?;
        let command =
            self.entries[index].command(r.capability.as_deref(), r.provider.as_deref())?;
        Ok(move |source: Source<'_>| {
            let session = self.load(index, source, r.selection.as_deref().unwrap_or("{}"))?;
            session
                .dispatch(command, r.input.as_deref().unwrap_or("{}"), view)
                .map_err(|e| e.message)
        })
    }

    fn game_index(&self, game: &str) -> Result<usize, String> {
        self.entries
            .iter()
            .position(|g| g.id == game)
            .ok_or_else(|| format!("未注册游戏 {game:?}"))
    }

    pub fn open(&self, game: &str, source: Source<'_>, selection: &str) -> Result<Session, String> {
        self.load(self.game_index(game)?, source, selection)
    }

    /// Resolve only document choices. The reader still validates every
    /// selection, including arguments received directly from headless callers.
    pub fn document_menu(
        &self,
        game: &str,
        document: &str,
    ) -> Result<Vec<SelectionChoice>, String> {
        let reader = self.entries[self.game_index(game)?].document_reader()?;
        let menu = reader
            .menu
            .ok_or_else(|| format!("游戏 {game} 未提供文档读取选项"))?;
        let choices = menu(document)?;
        if choices.is_empty() {
            return Err("此文档没有可打开的内容".into());
        }
        Ok(choices)
    }

    /// Resolve a starter against the same installation and native selection
    /// as [Self::open]. This does not grant consent to run the document.
    pub fn example(&self, game: &str, selection: &str) -> Result<String, String> {
        let game = &self.entries[self.game_index(game)?];
        (game.document_reader()?.example)(self, selection, game.example)
    }

    /// Label for a required companion file, if any. A host can prompt for
    /// it before opening the document, without requesting any JSON schemas.
    pub fn companion(&self, game: &str) -> Result<Option<&'static str>, String> {
        Ok(self.entries[self.game_index(game)?].document_reader()?.data)
    }

    pub fn directory_import(&self, game: &str) -> Result<Option<DirectoryImport>, String> {
        Ok(self.entries[self.game_index(game)?]
            .document_reader()?
            .directory)
    }

    fn load(&self, index: usize, source: Source<'_>, selection: &str) -> Result<Session, String> {
        let game = &self.entries[index].id;
        let reader = self.entries[index].document_reader()?;
        match (reader.data, source.data) {
            (Some(label), None) => return Err(format!("游戏 {game} 需要 {label}")),
            (None, Some(_)) => return Err(format!("游戏 {game} 不接受附加数据")),
            _ => {}
        }
        self.mount(index, reader, Origin::Bytes(source), selection)
    }

    /// The directory comes from a local picker or an explicit native argument.
    /// It is never a field of a serialized [Source] or game request.
    pub fn open_directory(
        &self,
        game: &str,
        document: &str,
        path: &std::path::Path,
        selection: &str,
    ) -> Result<Session, String> {
        let index = self.game_index(game)?;
        let reader = self.entries[index].document_reader()?;
        let dir = reader
            .directory
            .ok_or_else(|| format!("游戏 {game} 不支持从本地目录导入"))?;
        let root = DataRoot::new(path).map_err(|e| format!("{}无法打开，{e}", dir.label()))?;
        self.mount(
            index,
            reader,
            Origin::Directory {
                document,
                root: &root,
            },
            selection,
        )
    }

    fn mount(
        &self,
        index: usize,
        reader: Reader,
        source: Origin<'_>,
        selection: &str,
    ) -> Result<Session, String> {
        let document = self.entries[index]
            .with_imports(|imports| (reader.open)(self, imports, source, selection))?;
        Ok(Session {
            games: self.clone(),
            game: index,
            document: document.publish(&self.entries[index]),
        })
    }
}

struct Command<'a> {
    handler: Handler,
    selected: Binding<'a>,
}

impl Game {
    fn command(
        &self,
        name: Option<&str>,
        provider: Option<&str>,
    ) -> Result<Option<Command<'_>>, String> {
        let Some(name) = name else {
            if provider.is_some() {
                return Err("基础求解不接受可选功能实现名".into());
            }
            return Ok(None);
        };
        self.named(name, provider).map(Some)
    }
    fn named(&self, name: &str, provider: Option<&str>) -> Result<Command<'_>, String> {
        let service = self.service(name)?;
        let handler = service
            .operation
            .ok_or_else(|| format!("能力 {}/{} 不能单独调用", self.id, name))?;
        Ok(Command {
            handler,
            selected: service.bind(self, provider)?,
        })
    }
}

impl Session {
    pub fn assets(&self) -> Option<&crate::Assets> {
        self.document.assets.as_ref()
    }

    /// Expose native reads for embedded clients without transporting or
    /// reconstructing a second document.
    pub fn read<D: Document>(&self) -> Option<&D> {
        self.document.data.downcast_ref()
    }

    pub fn protects_source(&self) -> bool {
        self.document.protect_source
    }

    pub fn warnings(&self) -> &[String] {
        &self.document.warnings
    }

    /// Commands narrowed by this document, in installation order.
    pub fn unavailable(&self) -> &[UnavailableCommand] {
        &self.document.unavailable
    }

    /// No capability selects the game's basic LP. A specified but missing
    /// service, a disabled provider, and a non-command service are errors.
    pub fn run(
        &self,
        capability: Option<&str>,
        provider: Option<&str>,
        input: &str,
    ) -> Result<Reply, String> {
        self.dispatch(
            self.games.entries[self.game].command(capability, provider)?,
            input,
            false,
        )
        .map_err(|e| e.message)
    }

    pub fn query(
        &self,
        capability: Option<&str>,
        provider: Option<&str>,
        input: &str,
    ) -> Result<GameQuery, String> {
        self.dispatch(
            self.games.entries[self.game].command(capability, provider)?,
            input,
            true,
        )
        .map_err(|e| e.message)?
        .into_query()
    }

    fn dispatch(
        &self,
        command: Option<Command<'_>>,
        input: &str,
        view: bool,
    ) -> Result<Reply, SheetProblem> {
        let (selected, response) = if let Some(Command { handler, selected }) = command {
            if let Some(worksheet) = handler.worksheet {
                return worksheet.run(self, selected, input, view);
            }
            (
                Some(selected),
                (handler.invoke)(&self.document, selected, input, view)?,
            )
        } else {
            let game = &self.games.entries[self.game];
            let reader = game.reader.expect("session pinned its reader");
            (None, (reader.solve)(&self.document, input, view)?)
        };
        Ok(self.reply(selected, response))
    }

    fn reply(
        &self,
        selected: Option<Binding<'_>>,
        (result, mut view): (Value, Option<ReportView>),
    ) -> Reply {
        let game = &self.games.entries[self.game];
        if let Some(view) = &mut view {
            // Resolve against the pinned document before merging captions.
            // An obsolete offer must not hide a valid one with the same label.
            view.edits.retain(|edit| {
                edit.game == game.id
                    && game
                        .named(&edit.capability, Some(&edit.provider))
                        .is_ok_and(|cmd| {
                            matches!(cmd.handler.write, Some(editing::Write::Edit(_)))
                                && edit.targets(cmd.selected)
                                && self.document.restriction(cmd.selected).is_none()
                        })
            });
        }
        Reply {
            game: game.id.clone(),
            capability: selected.map(|s| s.service.contract.id.to_owned()),
            provider: selected.map(|s| s.provider.info.id.clone()),
            warnings: self.warnings().to_vec(),
            unavailable: self.unavailable().to_vec(),
            result,
            worksheet: None,
            view,
        }
    }
}
