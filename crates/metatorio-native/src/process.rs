//! Standalone activity workbench. The document, form, compiled coefficients
//! and solution come from the same providers as the other shells.

use metatorio_shell::{
    activities::{
        Evaluation, Fidelity, Mode, Outcome, Report,
        editor::{Change, Field},
        loaders::{LoaderDescriptor, Loaders},
    },
    extensions::Extensions,
};
use metatorio_solver::{LpSolver, activities::Row};
use metatorio_tasks::CancellationToken;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, mpsc},
};

mod graph;
mod project;
#[cfg(test)]
mod tests;
mod view;

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Full(LpSolver),
    Generated,
}

impl Method {
    fn label(self) -> &'static str {
        match self {
            Self::Full(solver) => solver.label(),
            Self::Generated => "HiGHS · 列生成",
        }
    }

    fn mode(self) -> Mode<'static> {
        match self {
            Self::Full(solver) => Mode::Full(Some(solver.as_str())),
            Self::Generated => Mode::ColumnGeneration,
        }
    }
}

struct Form {
    fields: Vec<Field>,
    draft: Vec<String>,
}

impl Form {
    fn new(fields: Vec<Field>) -> Self {
        let draft = fields.iter().map(|f| f.value.clone()).collect();
        Self { fields, draft }
    }

    fn changed(&self) -> bool {
        self.fields
            .iter()
            .zip(&self.draft)
            .any(|(f, s)| f.value != *s)
    }

    fn changes(&self) -> Vec<Change> {
        self.fields
            .iter()
            .zip(&self.draft)
            .filter(|(f, s)| f.value != **s)
            .map(|(f, s)| Change {
                id: f.id.clone(),
                value: s.clone(),
            })
            .collect()
    }
}

struct Document {
    loader: String,
    text: Arc<String>,
    preview: Report,
    form: Form,
    form_warning: Option<String>,
    // Indices into the published preview. Never rebuild the matrix in the UI.
    row_index: HashMap<String, usize>,
    limits: Vec<usize>,
}

impl Document {
    fn read(
        loaders: &Loaders,
        loader: String,
        editable: bool,
        text: Arc<String>,
        changes: Vec<Change>,
        expected_revision: Option<&str>,
    ) -> Result<Self, String> {
        let mut form_warning = None;
        let (text, preview, fields) = if changes.is_empty() {
            let preview = loaders
                .run(
                    &loader,
                    (*text).clone(),
                    Evaluation::new(Mode::Preview).expect_revision(expected_revision),
                )
                .map_err(|e| e.to_string())?;
            // An optional editor can have stricter display limits than the
            // compiler. Only a successful, revision-checked preview may be
            // opened read-only. Never downgrade cancellation or a failed edit.
            let fields = if editable {
                match loaders.configure(&loader, (*text).clone(), vec![]) {
                    Ok(form) => form.fields,
                    Err(e) if e.code == "cancelled" => return Err(e.to_string()),
                    Err(e) => {
                        form_warning = Some(e.to_string());
                        vec![]
                    }
                }
            } else {
                vec![]
            };
            (text, preview, fields)
        } else {
            let updated = loaders
                .configure(&loader, (*text).clone(), changes)
                .map_err(|e| e.to_string())?;
            (
                Arc::new(updated.document.ok_or("未收到原生工程")?),
                updated.preview.ok_or("未收到修改预览")?,
                updated.fields,
            )
        };
        let Outcome::Preview { rows, .. } = preview.outcome() else {
            return Err("加载器未返回模型预览".into());
        };
        let mut row_index = HashMap::with_capacity(rows.len());
        let mut limits = vec![];
        for (i, row) in rows.iter().enumerate() {
            if i % 4096 == 0 {
                metatorio_tasks::check_cancelled()?;
            }
            if matches!(row.bound, Row::AtMost(_)) {
                limits.push(i);
            }
            row_index.insert(row.id.clone(), i);
        }
        Ok(Self {
            loader,
            text,
            preview,
            form: Form::new(fields),
            form_warning,
            row_index,
            limits,
        })
    }

    fn changed(&self) -> bool {
        self.form.changed()
    }
}

enum Transition {
    Open,
    Repair,
    Restore(project::Choice),
    Edit,
    Replay(usize),
}

enum Update {
    #[cfg(feature = "desktop")]
    Picked(project::Dialog, Option<PathBuf>),
    Inspect(Box<project::Review>),
    Saved(PathBuf),
    Fields(Form),
    Preview(Box<Document>, Transition),
    Solution(Arc<Report>),
    Copy(String),
}

struct Job {
    label: &'static str,
    writing: bool,
    result: mpsc::Receiver<Result<Update, String>>,
    token: CancellationToken,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

/// A separate, in-memory document. History stores only native text. Every
/// replay revalidates the input, discarding old results and permissions.
pub struct ProcessPanel {
    loaders: Loaders,
    providers: Vec<LoaderDescriptor>,
    import: Option<(String, String)>,
    // Bound to the pending import's exact text. This form has no program,
    // solution, export, or authority to replace the published document.
    repair: Option<Form>,
    review: Option<Box<project::Review>>,
    file: Option<project::File>,
    confirm_import: Option<view::ImportAction>,
    source_editor: Option<(egui::Id, egui::Id)>,
    document: Option<Box<Document>>,
    solution: Option<Arc<Report>>,
    history: Vec<Arc<String>>,
    cursor: usize,
    // A save marks a history entry, not all the earlier or later entries.
    checkpoint: Option<usize>,
    // egui keeps text-edit undo buffers by widget ID. A newly published
    // document must never inherit a previous document's draft.
    form_version: u64,
    method: Method,
    accepted: bool,
    activity: usize,
    tab: view::Tab,
    job: Option<Job>,
    error: Option<String>,
}

impl Default for ProcessPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessPanel {
    pub fn new() -> Self {
        Self::from_providers(Extensions::configured_loaders())
    }

    pub fn from_providers(loaders: Result<Loaders, String>) -> Self {
        let setup_error = loaders.as_ref().err().cloned();
        let loaders = loaders.unwrap_or_else(|_| Loaders::portable());
        let providers = loaders.descriptors();
        let mut panel = Self {
            loaders,
            providers,
            import: None,
            repair: None,
            review: None,
            file: None,
            confirm_import: None,
            source_editor: None,
            document: None,
            solution: None,
            history: vec![],
            cursor: 0,
            checkpoint: None,
            form_version: 0,
            method: Method::Full(LpSolver::default()),
            accepted: false,
            activity: 0,
            tab: view::Tab::Rows,
            job: None,
            error: None,
        };
        if let Some(e) = setup_error {
            panel.error = Some(format!(
                "扩展初始化失败，仍可取回原文并用内置活动目录试算。{e}"
            ));
            panel.import = Some((
                metatorio_shell::activities::loaders::DEFAULT_ID.into(),
                String::new(),
            ));
            return panel;
        }
        // Only a host-selected example can run on entry. Do not infer
        // execution permission from the order or editability of adapters.
        if let Some((id, example)) = panel.loaders.startup_example() {
            let id = id.to_owned();
            panel.open(&id, example.document.clone());
        } else if let Some(default) = panel.providers.iter().find(|p| p.is_default) {
            panel.import = Some((default.id.clone(), String::new()));
        }
        panel
    }

    /// A new request owns its own channel. Replacing it cancels the old
    /// operation, and even a backend that finishes late cannot publish.
    pub fn open(&mut self, loader: &str, text: String) {
        if self.writing() || self.review.is_some() {
            return;
        }
        if self.repair.is_some()
            || self
                .import
                .as_ref()
                .is_some_and(|(id, s)| self.custom_source(id, s))
        {
            self.error = Some("请先处理正在编辑的输入。".into());
            return;
        }
        self.job = None;
        self.error = None;
        self.confirm_import = None;
        if self.providers.iter().any(|p| p.id == loader) {
            self.import = Some((loader.into(), text.clone()));
            if self.edited_copy() {
                self.confirm_import = Some(view::ImportAction::Open);
                return;
            }
        }
        self.load(loader.into(), Arc::new(text), vec![], Transition::Open);
    }

    fn ready(&self) -> Option<&Document> {
        if self.import.is_some() || self.review.is_some() || self.job.is_some() {
            return None;
        }
        self.document.as_deref()
    }

    /// The project shell can request a joint scenario only with a reviewed
    /// document. Dropping the approval or editing a parameter revokes it.
    pub(crate) fn exchange_source(&self) -> Option<ExchangeSource<'_>> {
        let doc = self.ready()?;
        let model = doc.preview.model();
        if doc.changed() || model.cost_unit != "factory-cost" {
            return None;
        }
        Some(ExchangeSource {
            version: self.form_version,
            loader: &doc.loader,
            document: &doc.text,
            revision: doc.preview.revision(),
            approved: model.fidelity == Fidelity::Exact || self.accepted,
            approximate: model.fidelity == Fidelity::Approximate,
        })
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        ui.push_id("process-workbench", |ui| self.render(ui));
    }

    /// Closing the application also drops this panel if the user has
    /// already navigated back to the project editor.
    pub fn unsaved(&self) -> bool {
        self.edited_copy()
            || self.repair.as_ref().is_some_and(Form::changed)
            || self
                .import
                .as_ref()
                .is_some_and(|(id, text)| self.custom_source(id, text))
    }

    pub fn writing(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.writing)
    }

    fn edited_copy(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| self.checkpoint != Some(self.cursor) || doc.changed())
    }

    fn custom_source(&self, loader: &str, text: &str) -> bool {
        !text.is_empty()
            && !self.providers.iter().any(|p| {
                p.id == loader
                    && p.example
                        .as_ref()
                        .is_some_and(|example| example.document == text)
            })
    }

    fn run(
        &mut self,
        label: &'static str,
        task: impl FnOnce(Loaders) -> Result<Update, String> + Send + 'static,
    ) {
        let loaders = self.loaders.clone();
        self.work(label, false, move || task(loaders));
    }

    fn work(
        &mut self,
        label: &'static str,
        writing: bool,
        task: impl FnOnce() -> Result<Update, String> + Send + 'static,
    ) {
        if self.writing() {
            return;
        }
        self.job = None;
        self.error = None;
        let (sender, result) = mpsc::channel();
        let token = CancellationToken::default();
        let worker = token.clone();
        match std::thread::Builder::new()
            .name("activity-workbench".into())
            .spawn(move || {
                let answer = worker.scope(task);
                let _ = sender.send(answer);
            }) {
            Ok(_) => {
                self.job = Some(Job {
                    label,
                    writing,
                    result,
                    token,
                })
            }
            Err(e) => self.error = Some(format!("无法启动计算线程，{e}")),
        }
    }

    fn load(&mut self, loader: String, text: Arc<String>, edits: Vec<Change>, step: Transition) {
        let editable = self.providers.iter().any(|d| d.id == loader && d.editable);
        self.run("正在校验工程", move |loaders| {
            let doc = Document::read(&loaders, loader, editable, text, edits, None)?;
            Ok(Update::Preview(Box::new(doc), step))
        });
    }

    /// As with CLI --fields, a provider may describe a document whose
    /// unsupported mode prevents a preview. Its editor can still refuse it.
    fn read_form(&mut self, loader: String, text: String) {
        let reason = self.error.take();
        self.run("正在读取参数", move |loaders| {
            let fields = loaders
                .configure(&loader, text, vec![])
                .map_err(|e| e.to_string())?
                .fields;
            if fields.is_empty() {
                return Err("加载器没有提供可修改的参数。".into());
            }
            Ok(Update::Fields(Form::new(fields)))
        });
        if self.job.is_some() {
            self.error = reason;
        }
    }

    fn apply(&mut self) {
        let Some(doc) = self.ready() else { return };
        let edits = doc.form.changes();
        if !edits.is_empty() {
            self.load(
                doc.loader.clone(),
                doc.text.clone(),
                edits,
                Transition::Edit,
            );
        }
    }

    fn replay(&mut self, index: usize) {
        if let (Some(doc), Some(text)) = (self.ready(), self.history.get(index))
            && !doc.changed()
        {
            self.load(
                doc.loader.clone(),
                text.clone(),
                vec![],
                Transition::Replay(index),
            );
        }
    }

    fn solve(&mut self) {
        let Some(doc) = self.ready() else { return };
        if doc.changed() {
            self.error = Some("请先应用或还原参数".into());
            return;
        }
        let (loader, text) = (doc.loader.clone(), doc.text.clone());
        let revision = doc.preview.revision().to_owned();
        let (method, accepted) = (self.method, self.accepted);
        self.solution = None;
        self.tab = view::Tab::Rows;
        self.run("正在求解", move |loaders| {
            let report = loaders
                .run(
                    &loader,
                    (*text).clone(),
                    Evaluation::new(method.mode())
                        .allow_approximate(accepted)
                        .export(true)
                        .expect_revision(Some(&revision)),
                )
                .map_err(|e| e.to_string())?;
            Ok(Update::Solution(Arc::new(report)))
        });
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => Err("后台计算异常中止".into()),
            Err(mpsc::TryRecvError::Empty) => return,
        };
        self.job = None;
        match result {
            Err(error) => self.error = Some(error),
            #[cfg(feature = "desktop")]
            Ok(Update::Picked(dialog, path)) => {
                if let Some(path) = path {
                    match dialog {
                        project::Dialog::Open => self.open_project_file(path),
                        project::Dialog::SaveAs => self.save_project_as(path),
                    }
                }
            }
            Ok(Update::Inspect(review)) => self.review = Some(review),
            Ok(Update::Saved(path)) => {
                self.checkpoint = Some(self.cursor);
                self.file.get_or_insert_with(project::File::default).path = path;
            }
            Ok(Update::Copy(text)) => ctx.copy_text(text),
            Ok(Update::Fields(form)) => {
                self.repair = Some(form);
                self.form_version = self.form_version.wrapping_add(1);
            }
            Ok(Update::Solution(report)) => {
                self.solution = Some(report);
                self.tab = view::Tab::Usage;
            }
            Ok(Update::Preview(doc, step)) => {
                match step {
                    Transition::Open | Transition::Repair | Transition::Restore(_) => {
                        self.clear_source_editor(ctx);
                        // The failed source was never a runnable undo step.
                        self.history = vec![doc.text.clone()];
                        let clean = matches!(step, Transition::Restore(_))
                            || matches!(step, Transition::Open)
                                && !self.custom_source(&doc.loader, &doc.text);
                        self.checkpoint = clean.then_some(0);
                        self.file = match step {
                            Transition::Restore(choice) => {
                                self.review.take().map(|r| r.adopt(choice))
                            }
                            _ => None,
                        };
                    }
                    Transition::Edit => {
                        self.checkpoint = self.checkpoint.filter(|&index| index <= self.cursor);
                        self.history.truncate(self.cursor + 1);
                        self.history.push(doc.text.clone());
                        if self.history.len() > 21 {
                            self.history.remove(0);
                            self.checkpoint = self.checkpoint.and_then(|i| i.checked_sub(1));
                        }
                    }
                    Transition::Replay(_) => {}
                }
                self.cursor = match step {
                    Transition::Replay(index) => index,
                    _ => self.history.len() - 1,
                };
                self.import = None;
                self.repair = None;
                self.form_version = self.form_version.wrapping_add(1);
                self.solution = None;
                self.accepted = false;
                self.activity = 0;
                self.tab = view::Tab::Rows;
                self.document = Some(doc);
            }
        }
    }
}

pub(crate) struct ExchangeSource<'a> {
    pub version: u64,
    pub loader: &'a str,
    pub document: &'a Arc<String>,
    pub revision: &'a str,
    pub approved: bool,
    pub approximate: bool,
}
