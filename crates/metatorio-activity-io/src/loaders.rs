//! Assemble trusted decoders once. The host chooses a loader by ID,
//! independently of the input, and lends it only the input text.

use crate::{
    Catalog, Compiled, Evaluated, Evaluation, Failure, Mode, NativeRequest, Report,
    check_cancelled,
    editor::{Change, Configuration, Editor},
    evaluate_with, parse_catalog,
};
use ecs_app::{App, Slot, Slots, order::Node};
use serde::Serialize;
use std::{collections::HashMap, sync::Arc};

#[cfg(test)]
mod tests;

pub const DEFAULT_ID: &str = "catalog";

/// Optional small starting document, owned by the adapter. It takes the
/// same validation and consent path as a user-supplied file.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LoaderExample {
    pub label: String,
    pub document: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LoaderDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub editable: bool,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<LoaderExample>,
}

type Decode = dyn Fn(&str) -> Result<Catalog, Failure> + Send + Sync;
type Native =
    dyn for<'r> Fn(&str, NativeRequest<'r>) -> Result<Evaluated<'r>, Failure> + Send + Sync;

#[derive(Clone)]
enum Decoder {
    Portable,
    Catalog(Arc<Decode>),
    Native(Arc<Native>),
}

/// Register with `app.provide::<Loaders>(Node::new(id, loader))`. The
/// callback can capture adapter-specific read-only data. Only the shared
/// evaluator needs to understand authorization and solver selection.
#[derive(Clone)]
pub struct Loader {
    pub(crate) label: String,
    pub(crate) description: String,
    decoder: Decoder,
    pub(crate) revision: Option<String>,
    pub(crate) editor: Option<Editor>,
    pub(crate) example: Option<LoaderExample>,
}

impl Loader {
    /// The reserved, code-free frozen format. A host may omit the bundled
    /// example, but cannot replace the decoder used for archive recovery.
    pub fn catalog() -> Self {
        Self {
            label: "通用活动目录".into(),
            description: "读取版本 1 的活动、约束、成本和模型假设。".into(),
            decoder: Decoder::Portable,
            revision: None,
            editor: None,
            example: None,
        }
        .with_revision(&["catalog/1"])
    }

    pub fn new(
        label: impl Into<String>,
        description: impl Into<String>,
        load: impl Fn(&str) -> Result<Catalog, Failure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            description: description.into(),
            decoder: Decoder::Catalog(Arc::new(load)),
            revision: None,
            editor: None,
            example: None,
        }
    }

    /// Compile the original document and call `evaluation.native(&compiled)`.
    /// The input and any objects borrowing from it stay on this stack.
    pub fn native(
        label: impl Into<String>,
        description: impl Into<String>,
        compile: impl for<'r> Fn(&str, NativeRequest<'r>) -> Result<Evaluated<'r>, Failure>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            description: description.into(),
            decoder: Decoder::Native(Arc::new(compile)),
            revision: None,
            editor: None,
            example: None,
        }
    }

    /// Identify the native format, editing and exporter rules independently
    /// of the LP. Include any tables or code that can change these semantics.
    /// Unpinned loaders can still export projects for read-only recovery.
    pub fn with_revision(mut self, definition: &[&str]) -> Self {
        self.revision = definition
            .iter()
            .any(|part| !part.trim().is_empty())
            .then(|| crate::project::stamp("adapter/v1", definition));
        self
    }

    pub fn with_example(mut self, label: impl Into<String>, document: impl Into<String>) -> Self {
        self.example = Some(LoaderExample {
            label: label.into(),
            document: document.into(),
        });
        self
    }

    fn attach_editor(&mut self, id: &str, editor: Editor) -> Result<(), String> {
        if self.editor.replace(editor).is_some() {
            return Err(format!("活动加载器 {id:?} 重复注册编辑器"));
        }
        Ok(())
    }

    fn validate(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("无效的加载器 ID {id:?}"));
        }
        let valid = |s: &str| !s.is_empty() && s.trim() == s && !s.contains(char::is_control);
        if !valid(&self.label) || !valid(&self.description) {
            return Err(format!("加载器 {id:?} 需要有效的标题和说明"));
        }
        if self
            .example
            .as_ref()
            .is_some_and(|e| !valid(&e.label) || e.document.trim().is_empty())
        {
            return Err(format!("加载器 {id:?} 的示例标题或文档无效"));
        }
        Ok(())
    }

    pub(crate) fn configure(
        &self,
        editor: &Editor,
        input: String,
        changes: Vec<Change>,
    ) -> Result<Configuration, Failure> {
        editor.configure(input, changes, |text| {
            self.run(text, Evaluation::new(Mode::Preview))?.report()
        })
    }

    pub(crate) fn compile(
        &self,
        input: impl AsRef<str>,
        expected_revision: Option<&str>,
        allow_approximate: bool,
    ) -> Result<Compiled, Failure> {
        self.run(
            input,
            Evaluation::compile(expected_revision, allow_approximate),
        )?
        .compiled()
    }

    pub(crate) fn run<'r>(
        &self,
        input: impl AsRef<str>,
        request: Evaluation<'r>,
    ) -> Result<Evaluated<'r>, Failure> {
        match &self.decoder {
            Decoder::Portable => evaluate_with(input, request, parse_catalog),
            Decoder::Catalog(load) => evaluate_with(input, request, load.as_ref()),
            Decoder::Native(compile) => {
                check_cancelled()?;
                let text = input.as_ref();
                let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                let report = compile(text, request.bind());
                check_cancelled()?;
                report
            }
        }
    }
}

/// Runtime IDs need no static ordering nodes. Install with
/// `app.provide::<Adapter>(Adapter::new(id, loader).with_editor(editor))`.
/// These providers follow the ordered native nodes in installation order.
pub struct Adapter {
    id: String,
    loader: Loader,
    editors: Vec<Editor>,
}

impl Slot for Adapter {
    type Item = Self;
}

impl Adapter {
    pub fn new(id: impl Into<String>, loader: Loader) -> Self {
        Self {
            id: id.into(),
            loader,
            editors: Vec::new(),
        }
    }

    /// Defer conflicts to assembly, including a duplicate on this builder.
    pub fn with_editor(mut self, editor: Editor) -> Self {
        self.editors.push(editor);
        self
    }

    pub(crate) fn resolve(mut self) -> Result<(String, Loader), String> {
        for editor in self.editors {
            self.loader.attach_editor(&self.id, editor)?;
        }
        self.loader.validate(&self.id)?;
        Ok((self.id, self.loader))
    }
}

/// The typed slot at startup and its immutable provider list at runtime.
/// Workers share the registry, including any example documents.
#[derive(Clone)]
pub struct Loaders {
    providers: Arc<[(String, Loader)]>,
    startup: Option<usize>,
}

impl Slot for Loaders {
    type Item = Node<Loader>;
}

/// Install the portable reader without choosing a game's example or
/// startup document. Hosts that bundle one can register
/// `Node::new(DEFAULT_ID, Loader::catalog().with_example(label, input))` instead.
pub fn install(app: &mut App) {
    app.provide::<Loaders>(Node::new(DEFAULT_ID, Loader::catalog()));
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

impl Loaders {
    /// Recovery path independent of manifests, examples and native editors.
    pub fn portable() -> Self {
        Self {
            providers: Arc::new([(DEFAULT_ID.to_owned(), Loader::catalog())]),
            startup: None,
        }
    }

    /// IDs are case-sensitive CLI tokens, starting with an ASCII letter or
    /// digit and otherwise allowing ASCII alphanumerics, dots, '-' and '_'.
    pub fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        let native = slots
            .take_ordered_with_ids::<Self>()
            .map_err(|e| e.to_string())?;
        // Recovery must not call adapter code, even in an embedded host.
        let has_default = native
            .iter()
            .any(|(id, loader)| *id == DEFAULT_ID && matches!(loader.decoder, Decoder::Portable));
        let adapters = slots.take::<Adapter>();
        let mut loaders = Vec::with_capacity(native.len() + adapters.len());
        for (id, loader) in native {
            loader.validate(id)?;
            loaders.push((id.to_owned(), loader));
        }
        for adapter in adapters {
            loaders.push(adapter.resolve()?);
        }
        if loaders.is_empty() {
            return Err("没有注册任何活动加载器".into());
        }
        let mut by_id = HashMap::with_capacity(loaders.len());
        for (id, loader) in &mut loaders {
            if by_id.insert(id.as_str(), loader).is_some() {
                return Err(format!("重复注册活动加载器 {id:?}"));
            }
        }
        // The initial selection is independent of an explicit display order.
        if !has_default {
            return Err(format!(
                "缺少默认活动加载器 {DEFAULT_ID:?}，请注册内置 Loader::catalog()"
            ));
        }
        // An independently installed editor can also target a runtime ID.
        for (id, editor) in slots
            .take_ordered_with_ids::<Editor>()
            .map_err(|e| e.to_string())?
        {
            by_id
                .remove(id)
                .ok_or_else(|| format!("编辑器 {id:?} 缺少对应的活动加载器"))?
                .attach_editor(id, editor)?;
        }
        // Opening the panel is never implicit permission to execute a
        // third-party example, including a custom editor on the default.
        let startup = loaders.iter().position(|(id, provider)| {
            id == DEFAULT_ID && provider.example.is_some() && provider.editor.is_none()
        });
        Ok(Self {
            providers: loaders.into(),
            startup,
        })
    }

    /// Explicit opt-in by the host, after registration. Neither a manifest
    /// nor a provider's display order can request execution on first open.
    pub fn with_startup_example(mut self, id: &str) -> Result<Self, String> {
        let position = self
            .providers
            .iter()
            .position(|(key, provider)| key == id && provider.example.is_some())
            .ok_or_else(|| format!("启动示例不存在或加载器 {id:?} 未注册"))?;
        self.startup = Some(position);
        Ok(self)
    }

    pub fn startup_example(&self) -> Option<(&str, &LoaderExample)> {
        let (id, loader) = self.providers.get(self.startup?)?;
        Some((id, loader.example.as_ref()?))
    }

    pub fn descriptors(&self) -> Vec<LoaderDescriptor> {
        self.providers
            .iter()
            .map(|(id, loader)| LoaderDescriptor {
                id: id.clone(),
                label: loader.label.clone(),
                description: loader.description.clone(),
                editable: loader.editor.is_some(),
                is_default: id == DEFAULT_ID,
                example: loader.example.clone(),
            })
            .collect()
    }

    fn provider(&self, id: &str) -> Result<&Loader, Failure> {
        self.providers
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, loader)| loader)
            .ok_or_else(|| Failure::new("unknown-loader", format!("未知活动加载器 {id:?}")))
    }

    /// Read-only identity lookup. Never decodes a document or invokes code.
    pub fn adapter_revision(&self, id: &str) -> Result<Option<&str>, Failure> {
        Ok(self.provider(id)?.revision.as_deref())
    }

    /// Read the form or apply a whole batch to an independent native document.
    pub fn configure(
        &self,
        id: &str,
        input: String,
        changes: Vec<Change>,
    ) -> Result<Configuration, Failure> {
        let provider = self.provider(id)?;
        provider.configure(
            &Editor::require(id, provider.editor.clone())?,
            input,
            changes,
        )
    }

    pub fn evaluate(
        &self,
        loader: &str,
        input: String,
        mode: Mode<'_>,
        allow_approximate: bool,
    ) -> Result<Report, Failure> {
        self.run(
            loader,
            input,
            Evaluation::new(mode).allow_approximate(allow_approximate),
        )
    }

    /// Submit an evaluation optionally bound to a previously reviewed preview.
    pub fn run(
        &self,
        loader: &str,
        input: String,
        request: Evaluation<'_>,
    ) -> Result<Report, Failure> {
        self.provider(loader)?.run(input, request)?.report()
    }

    /// Compile for composition with an independent optimizer. Use the
    /// revision from a reviewed preview to bind all rows, costs, units and
    /// assumptions. No adapter is involved after this function returns.
    pub fn compile(
        &self,
        loader: &str,
        input: String,
        expected_revision: Option<&str>,
        allow_approximate: bool,
    ) -> Result<Compiled, Failure> {
        self.provider(loader)?
            .compile(input, expected_revision, allow_approximate)
    }

    /// Attach a game-specific explanation if the selected adapter has one.
    /// The mathematical result stays available if export is unsupported.
    pub fn evaluate_with_export(
        &self,
        loader: &str,
        input: String,
        mode: Mode<'_>,
        allow_approximate: bool,
    ) -> Result<Report, Failure> {
        self.run(
            loader,
            input,
            Evaluation::new(mode)
                .allow_approximate(allow_approximate)
                .export(true),
        )
    }
}
