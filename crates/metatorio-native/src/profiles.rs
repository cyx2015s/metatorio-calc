//! Standalone rule editor. The source bytes and installed compilers stay
//! fixed across edits. Only the shell can produce a projected dump.

#[cfg(test)]
use metatorio_factorio_host::extensions::Extensions;
use metatorio_factorio_host::{
    activities::editor::{Change, FieldKind},
    profiles::{self, Compilers, ProfilePreview},
};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    thread::{self, JoinHandle},
};

#[cfg(test)]
mod tests;
mod view;

struct Source {
    base: profiles::ProfileSource,
    capture: String,
    compilers: Compilers,
}

struct Document {
    source: Arc<Source>,
    preview: ProfilePreview,
    values: Vec<Change>,
    search: Vec<String>,
}

impl Source {
    fn compile(self: Arc<Self>, changes: Vec<Change>) -> Result<Update, String> {
        let preview = self.compilers.preview(&self.base, &self.capture, changes)?;
        let mut values = Vec::new();
        let mut search = Vec::new();
        for row in &preview.fields {
            let field = &row.field;
            values.push(Change {
                id: field.id.clone(),
                value: field.value.clone(),
            });
            search.push(row.search_text());
        }
        Ok(Update::Preview(Arc::new(Document {
            source: self,
            preview,
            values,
            search,
        })))
    }
}

enum Update {
    Preview(Arc<Document>),
    Saved(PathBuf, String),
    Cancelled,
}

struct Job {
    status: &'static str,
    worker: JoinHandle<Result<Update, String>>,
}

#[derive(Default)]
pub struct ProfilePanel {
    current: Option<Arc<Document>>,
    // Mirrors the current preview in field order. Keep raw numeric text
    // between selections, including empty or not-yet-parseable values.
    draft: Vec<Change>,
    checkpoint: Vec<Change>,
    job: Option<Job>,
    error: Option<String>,
    saved: Option<(PathBuf, String)>,
    filter: String,
    changed_only: bool,
    selected: usize,
}

impl ProfilePanel {
    pub fn open(dump: PathBuf, capture: PathBuf) -> Self {
        Self::load(dump, capture, || {
            metatorio_bundle::BUNDLED.configured_profiles()
        })
    }

    fn load(
        dump: PathBuf,
        capture: PathBuf,
        install: impl FnOnce() -> Result<Compilers, String> + Send + 'static,
    ) -> Self {
        let mut panel = Self::default();
        panel.run("正在核对原始数据并编译采集记录", move || {
            let compilers = install()?;
            let capture = fs::read_to_string(&capture)
                .map_err(|e| format!("无法读取 {}，{e}", capture.display()))?;
            let raw = fs::read(&dump).map_err(|e| format!("无法读取 {}，{e}", dump.display()))?;
            Arc::new(Source {
                base: profiles::ProfileSource::new(raw),
                capture,
                compilers,
            })
            .compile(vec![])
        });
        panel
    }

    pub fn pending(&self) -> bool {
        self.job.is_some()
    }

    pub fn unsaved(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|d| d.values != self.checkpoint || d.values != self.draft)
    }

    fn run(
        &mut self,
        status: &'static str,
        task: impl FnOnce() -> Result<Update, String> + Send + 'static,
    ) {
        if self.pending() {
            return;
        }
        self.error = None;
        match thread::Builder::new()
            .name("profile-editor".into())
            .spawn(task)
        {
            Ok(worker) => self.job = Some(Job { status, worker }),
            Err(e) => self.error = Some(format!("无法启动后台任务，{e}")),
        }
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        if !job.worker.is_finished() {
            return;
        }
        let job = self.job.take().unwrap();
        match job
            .worker
            .join()
            .unwrap_or_else(|_| Err("后台任务异常终止".into()))
        {
            Ok(Update::Preview(doc)) => {
                if self.current.is_none() {
                    self.checkpoint.clone_from(&doc.values);
                }
                self.draft.clone_from(&doc.values);
                self.current = Some(doc);
                self.saved = None;
            }
            Ok(Update::Saved(path, id)) => {
                self.checkpoint
                    .clone_from(&self.current.as_ref().unwrap().values);
                self.saved = Some((path, id));
            }
            Ok(Update::Cancelled) => {}
            Err(e) => self.error = Some(e),
        }
    }

    fn edit(&mut self, changes: Vec<Change>) {
        let Some(doc) = &self.current else { return };
        let source = doc.source.clone();
        self.run("正在重新编译选择", move || source.compile(changes));
    }

    fn can_save(&self, doc: &Document) -> bool {
        !self.pending()
            && self.error.is_none()
            && self.draft == doc.values
            && doc.preview.rules.is_some()
            && doc.preview.blocked.is_empty()
    }

    fn save(&mut self, choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static) {
        let Some(doc) = self.current.clone().filter(|doc| self.can_save(doc)) else {
            return;
        };
        self.run(
            "请选择新文件名，写入前会核对完整原型",
            move || {
                let Some(path) = choose()? else {
                    return Ok(Update::Cancelled);
                };
                let rules = doc.preview.rules.as_deref().ok_or("没有可应用的规则")?;
                let receipt = profiles::derive_file(doc.source.base.bytes(), rules, &path)
                    .map_err(|e| format!("未能另存 {}，{e}", path.display()))?;
                Ok(Update::Saved(path, receipt.context_id))
            },
        );
    }
}

impl Drop for ProfilePanel {
    fn drop(&mut self) {
        // The desktop defers normal window closure while pending. Explicit
        // teardown must not leave a detached worker writing a file.
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }
}
