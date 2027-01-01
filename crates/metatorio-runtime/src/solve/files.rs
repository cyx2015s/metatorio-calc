//! Bind a configured session to the project's file boundary.
use super::{AppDocument, ProjectId, Runtime, RuntimeError};
use metatorio_factorio_project::{ProjectImport, write_document_file};
use serde_json::Value;
use std::path::Path;

impl Runtime {
    /// Append the projects using fresh IDs where necessary.
    pub fn load_document_file(&mut self, path: impl AsRef<Path>) -> Result<(), RuntimeError> {
        self.import_project_file(ProjectImport::read(path.as_ref())?)
    }

    /// Compatibility entry for callers that already hold decoded JSON.
    /// File loaders should use [`ProjectImport::read`] to retain duplicate-field diagnostics.
    pub fn import_document_value(&mut self, value: Value) -> Result<(), RuntimeError> {
        self.import_project_file(ProjectImport::from_value(value)?)
    }

    /// Legacy imports use the active game's quality order and milestone graph.
    pub fn import_project_file(&mut self, file: ProjectImport) -> Result<(), RuntimeError> {
        let context = self.active_context.as_deref();
        let store = context
            .and_then(|id| self.contexts.get(id))
            .map(|entry| entry.store.as_ref());
        self.state.import_file(file, context, store)
    }

    /// Unconditionally export one project from a detached runtime and mark
    /// it saved. This runtime has no knowledge of files opened by a host.
    /// Editors with bound files use the shell's guarded save command instead.
    pub fn save_document_file(
        &mut self,
        project: ProjectId,
        path: impl AsRef<Path>,
    ) -> Result<(), RuntimeError> {
        let document = self.document_for_save(project)?;
        write_document_file(&document, path.as_ref())?;
        self.mark_saved(project);
        Ok(())
    }

    pub fn document_for_save(&self, project: ProjectId) -> Result<AppDocument, RuntimeError> {
        self.state.read_snapshot().document_for_save(project)
    }

    pub fn mark_published(&mut self, written: metatorio_factorio_project::state::ProjectVersion) {
        self.state.mark_published(written);
    }

    /// The caller has verified the current revision was successfully saved.
    pub fn mark_saved(&mut self, project: ProjectId) {
        self.state.mark_saved(project);
    }
}

#[cfg(test)]
mod legacy_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "explicit project import timing and optional read-only fixture check"]
    fn measure_project_import() {
        use std::{hint::black_box, time::Instant};
        fn measure(input: &str, count: u32, label: &str) {
            let baseline = || {
                let parsed: AppDocument = serde_json::from_str(input).unwrap();
                drop(black_box(parsed));
            };
            let current = || drop(black_box(ProjectImport::parse(input).unwrap()));
            baseline();
            current();
            let elapsed = |operation: &dyn Fn()| {
                let start = Instant::now();
                for _ in 0..count {
                    operation();
                }
                start.elapsed() / count
            };
            eprintln!(
                "{label}, {} bytes: typed {:?}, import {:?}",
                input.len(),
                elapsed(&baseline),
                elapsed(&current)
            );
        }
        let entry = r#"{"mechanic":{"type":"recipe","machine":{"id":"mill","quality":"normal"},"recipe":{"id":"gear","quality":"normal"},"module_config":{"modules":[],"beacons":[]},"fuel":null}}"#;
        for (n, count) in [(32, 100), (10_000, 3)] {
            let file = format!(
                r#"{{"projects":[{{"factories":[{{"mechanics":[{}]}}]}}]}}"#,
                vec![entry; n].join(",")
            );
            measure(&file, count, &format!("{n} recipes"));
        }
        if let Some(paths) = std::env::var_os("METATORIO_IMPORT_FILES") {
            for path in std::env::split_paths(&paths) {
                let raw = if path == Path::new("-") {
                    std::io::read_to_string(std::io::stdin()).unwrap()
                } else {
                    std::fs::read_to_string(&path).unwrap()
                };
                let raw = raw.trim_start_matches('\u{feff}');
                let parsed = ProjectImport::parse(raw).unwrap();
                if parsed.is_legacy() {
                    // The historical egui fixture uses the stock quality chain.
                    // Like the native --project loader, install the matching
                    // dump before importing its numeric grades.
                    let store = crate::test_dumps::VANILLA.clone();
                    assert_eq!(
                        store.quality_order(),
                        ["normal", "uncommon", "rare", "epic", "legendary"]
                    );
                    let mut rt = Runtime::new();
                    rt.install_context("asset".into(), store).unwrap();
                    rt.set_active_context(Some("asset".into()));
                    rt.import_project_file(parsed).unwrap();
                    eprintln!(
                        "legacy: {} scopes",
                        rt.state.project_rows().next().unwrap().scopes().len()
                    );
                } else {
                    measure(raw, 3, &path.to_string_lossy());
                }
            }
        }
    }
}
