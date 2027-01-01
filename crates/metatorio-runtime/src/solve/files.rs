//! Parse and write project snapshots without a runtime lock. Only the
//! old level-indexed format needs a game context to finish its migration.

use super::{AppDocument, ProjectId, Runtime, RuntimeError};
use crate::document::annotations::RowBindings;
use serde_json::Value;
use std::io::{BufWriter, Write};
use std::path::Path;

mod tagged;
mod tokens;
pub(crate) use tagged::check_setting_fields;

enum Contents {
    Current(AppDocument),
    Legacy(Value),
}

/// A parsed, nonempty project file. Modern files are deserialized directly
/// into typed records so duplicate budget fields cannot collapse to the last
/// value before validation. No process-local ID or context is assigned yet.
pub struct ProjectImport(Contents);

fn data_error(error: serde_json::Error) -> RuntimeError {
    RuntimeError::DataLoad(error.to_string())
}

// Track array positions only after a typed document fails. This retry is
// confined to the file DTO: no host decoder, migration or import is rerun.
fn document_error<'de>(
    original: serde_json::Error,
    source: impl serde::Deserializer<'de, Error = serde_json::Error>,
) -> RuntimeError {
    if original.is_data()
        && let Err(located) = serde_path_to_error::deserialize::<_, AppDocument>(source)
    {
        return RuntimeError::DataLoad(located.to_string());
    }
    data_error(original)
}

fn io_error(error: std::io::Error) -> RuntimeError {
    RuntimeError::Io(error.to_string())
}

fn read_json(path: &Path) -> Result<String, RuntimeError> {
    std::fs::read_to_string(path).map_err(io_error)
}

/// The document model accepts older files with missing fields. At a file
/// boundary an extra field may instead be a constraint we cannot enforce.
/// Keep the first path, without allocating a list for legacy documents.
fn decode<'de, T: serde::Deserialize<'de>>(
    de: impl serde::Deserializer<'de, Error = serde_json::Error>,
) -> Result<(T, Option<String>), serde_json::Error> {
    let mut unused = None;
    let document = serde_ignored::deserialize(de, |path| {
        unused.get_or_insert_with(|| path.to_string());
    })?;
    Ok((document, unused))
}

/// A fresh request must not silently lose numerical bounds or predicates.
/// Keep numeric IDs as u64. Only scan after serde has checked the syntax.
pub(crate) fn strict_input<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, RuntimeError> {
    checked_input(json, |s| tokens::check(s, None))
}

fn checked_input<T: serde::de::DeserializeOwned>(
    json: &str,
    check: impl FnOnce(&str) -> Result<(), RuntimeError>,
) -> Result<T, RuntimeError> {
    let json = json.strip_prefix('\u{feff}').unwrap_or(json);
    let mut de = serde_json::Deserializer::from_str(json);
    let (value, unused) = decode(&mut de).map_err(data_error)?;
    de.end().map_err(data_error)?;
    if let Some(path) = unused {
        return Err(RuntimeError::InvalidValue(format!("输入含未知字段 {path}")));
    }
    check(json)?;
    Ok(value)
}

/// An installed setting or a layer of named setting records uses Value
/// before the registered decoder runs. Opaque settings keep their original
/// text and direct typed readers may accept integers wider than u64.
pub(crate) fn setting_input<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, RuntimeError> {
    checked_input(json, tokens::check_value)
}

fn unknown(path: &str) -> RuntimeError {
    RuntimeError::DataLoad(format!(
        "工程含未知字段 {path}，无法保证完整保留约束，请检查字段名或使用支持该字段的版本"
    ))
}

fn needs_quality_migration(document: &AppDocument) -> Result<bool, RuntimeError> {
    if document.projects.is_empty() {
        return Err(RuntimeError::DataLoad("工程未包含任何项目".into()));
    }
    document.check_legacy_quality()
}

impl ProjectImport {
    pub fn read(path: &Path) -> Result<Self, RuntimeError> {
        let raw = read_json(path)?;
        Self::parse(&raw)
    }

    pub fn parse(json: &str) -> Result<Self, RuntimeError> {
        let json = json.strip_prefix('\u{feff}').unwrap_or(json);
        let mut de = serde_json::Deserializer::from_str(json);
        let (document, unused) = decode::<AppDocument>(&mut de)
            .map_err(|e| document_error(e, &mut serde_json::Deserializer::from_str(json)))?;
        de.end().map_err(data_error)?;
        if document.projects.is_empty() || document.origin.first() {
            // The egui format has no "projects" field. Only legacy formats
            // need a mutable untyped tree for migration.
            drop(document);
            let value = serde_json::from_str(json).map_err(data_error)?;
            tokens::check(json, None)?;
            return Self::from_value(value);
        }
        Self::current(document, unused, |doc| tokens::check(json, Some(doc)))
    }

    pub fn is_legacy(&self) -> bool {
        matches!(self.0, Contents::Legacy(_))
    }

    /// Resolve a user-supplied alias in a detached import only. Never use an
    /// alias as a file name, change an unrelated pin, or rewrite a content ID.
    pub fn resolve_context_alias(&mut self, alias: &str, id: &str) -> Result<(), RuntimeError> {
        use metatorio_data::profile::is_context_id;
        if alias == id {
            return Ok(());
        }
        if alias.trim().is_empty() || is_context_id(alias) || !is_context_id(id) {
            return Err(RuntimeError::DataLoad(format!(
                "无法将上下文 {alias} 映射到 {id}"
            )));
        }
        if let Contents::Current(document) = &mut self.0 {
            for project in &mut document.projects {
                if project.context_id.as_deref() == Some(alias) {
                    project.context_id = Some(id.to_owned());
                }
            }
        }
        Ok(())
    }
    /// Use the checked file without merging it into a session or remapping
    /// IDs. The older level-indexed format requires a runtime game context.
    pub fn into_document(self) -> Result<AppDocument, RuntimeError> {
        match self.0 {
            Contents::Current(document) => Ok(document),
            Contents::Legacy(_) => Err(RuntimeError::DataLoad(
                "旧版工程需要先用对应游戏数据迁移，请在计算器中打开并另存".into(),
            )),
        }
    }

    fn from_value(mut value: Value) -> Result<Self, RuntimeError> {
        if crate::migrate::is_old_project_format(&value) {
            return Ok(Self(Contents::Legacy(value)));
        }
        if value.get("schema_version").and_then(Value::as_u64) == Some(1) {
            crate::migrate::remove_v1_defaults(&mut value);
        }
        let (document, unused) = decode(&value).map_err(|e| document_error(e, &value))?;
        Self::current(document, unused, |doc| tagged::check(doc, &value))
    }

    fn current(
        mut document: AppDocument,
        unused: Option<String>,
        check_input: impl FnOnce(&AppDocument) -> Result<(), RuntimeError>,
    ) -> Result<Self, RuntimeError> {
        if let Some(path) = unused {
            return Err(unknown(&path));
        }
        let migrate = needs_quality_migration(&document)?;
        check_input(&document)?;
        if migrate {
            document.migrate_legacy_major_quality();
        }
        // A prototype store may be offline. Validate the structural
        // contract here and recheck prototype identities on first use.
        for project in &document.projects {
            RowBindings::check(project)?;
            for scope in &project.scopes {
                crate::analysis::Budget::validate_persisted(&scope.budgets)?;
            }
        }
        Ok(Self(Contents::Current(document)))
    }
}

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
        match file.0 {
            Contents::Current(document) => self.state.import_projects(document),
            Contents::Legacy(value) => {
                let context = self.active_context.as_deref();
                let store = context.and_then(|id| self.context_store_by_id(id));
                let (document, notices) =
                    crate::migrate::migrate_old_project_with_notices(&value, context, &[], store)
                        .map_err(RuntimeError::DataLoad)?;
                self.state.import_legacy(document, notices)
            }
        }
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

    pub fn mark_published(&mut self, written: crate::state::ProjectVersion) {
        self.state.mark_published(written);
    }

    /// The caller has verified the current revision was successfully saved.
    pub fn mark_saved(&mut self, project: ProjectId) {
        self.state.mark_saved(project);
    }
}

impl crate::state::read::ReadSnapshot {
    /// Export only the selected project from this pinned World.
    pub fn document_for_save(&self, project: ProjectId) -> Result<AppDocument, RuntimeError> {
        Ok(AppDocument::from_projects(vec![
            self.export_project(project)?,
        ]))
    }
}

/// Raw JSON for legacy consumers. Use [`ProjectImport::read`] for opening a file.
pub fn parse_document_file(path: &Path) -> Result<Value, RuntimeError> {
    let raw = read_json(path)?;
    let json = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let value = serde_json::from_str(json).map_err(data_error)?;
    tokens::check(json, None)?;
    Ok(value)
}

/// Unconditional snapshot export for standalone tools. This accepts no
/// expected disk version and must not be used to save an open editor tab.
/// Never delete the previous version as a fallback for a failed replacement.
pub fn write_document_file(document: &AppDocument, path: &Path) -> Result<(), RuntimeError> {
    stage_document_file(document, path)?
        .persist(path)
        .map_err(|error| io_error(error.error))?;
    Ok(())
}

/// Flush a complete snapshot next to its destination. Hosts that track an
/// open file can check for external changes *after* serialization and before
/// committing through their publication policy. Dropping the file aborts it.
pub fn stage_document_file(
    document: &AppDocument,
    path: &Path,
) -> Result<tempfile::NamedTempFile, RuntimeError> {
    let mut document = std::borrow::Cow::Borrowed(document);
    if needs_quality_migration(&document)? {
        document.to_mut().migrate_legacy_major_quality();
    }
    let projects = &document.projects;
    for project in projects {
        project.validate_persisted()?;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::Builder::new()
        .prefix(".metatorio-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(io_error)?;
    {
        let mut writer = BufWriter::new(temp.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, document.as_ref())
            .map_err(|error| RuntimeError::Io(error.to_string()))?;
        writer.flush().map_err(io_error)?;
    }
    temp.as_file().sync_all().map_err(io_error)?;
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_workspace_is_not_a_readable_project_file() {
        let empty = AppDocument::default();
        let encoded = serde_json::to_value(&empty).unwrap();
        assert_eq!(
            serde_json::from_value::<AppDocument>(encoded).unwrap(),
            empty
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("safe.metatorio");
        let original = br#"{"projects":[{"id":1}]}"#;
        std::fs::write(&path, original).unwrap();
        assert!(write_document_file(&AppDocument::default(), &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn ordered_scopes_require_an_explicit_contract_and_one_unambiguous_layout() {
        let file = |projects: &str| {
            format!(
                r#"{{"schema_version":{{"game":"factorio","requires":["ordered-scopes"]}},"projects":[{projects}]}}"#
            )
        };
        let empty = file(r#"{"scopes":[]}"#);
        ProjectImport::parse(&empty).unwrap();
        for header in [
            serde_json::json!(2),
            serde_json::json!({"game":"factorio","requires":[]}),
        ] {
            let mut missing: Value = serde_json::from_str(&empty).unwrap();
            missing["schema_version"] = header;
            assert!(ProjectImport::parse(&missing.to_string()).is_err());
        }
        for projects in [
            r#"{"scopes":[],"factories":[]}"#,
            r#"{"universes":[]},{"scopes":[]}"#,
            r#"{"scopes":[],"scopes":[]}"#,
            r#"{"scopes":null}"#,
            r#"{"scopes":[{"factory":{},"universe":{}}]}"#,
            r#"[1,"project",{},{},null,[],[],[],{},[]]"#,
        ] {
            assert!(ProjectImport::parse(&file(projects)).is_err(), "{projects}");
        }
    }

    #[test]
    fn scope_tags_do_not_hide_unrecognized_mechanic_fields() {
        let input = r#"{"schema_version":{"game":"factorio","requires":["ordered-scopes"]},"projects":[{"scopes":[
            {"universe":{"id":1,"mechanics":[{"mechanic":{"type":"local","mechanic":{"type":"mining"}}}]}},
            {"factory":{"id":1,"mechanics":[{"mechanic":{"type":"recipe"}}]}}
        ]}]}"#;
        ProjectImport::parse(input).unwrap();
        let mut runtime = Runtime::new();
        runtime
            .import_document_value(serde_json::from_str(input).unwrap())
            .unwrap();
        for kind in ["recipe", "local", "mining"] {
            let bad = input.replace(
                &format!(r#""type":"{kind}""#),
                &format!(r#""type":"{kind}","extra":42"#),
            );
            assert!(ProjectImport::parse(&bad).is_err(), "{kind}");
            let decoded = serde_json::from_str(&bad).unwrap();
            assert!(runtime.import_document_value(decoded).is_err(), "{kind}");
        }
    }

    #[test]
    fn detached_legacy_factory_qualities_survive_staging_without_changing_the_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qualities.metatorio");
        let mut decoded: AppDocument = serde_json::from_str(
            r#"{"schema_version":2,"projects":[{"id":1,
            "factories":[{"id":2,"settings":{"major_quality":"rare"}},
            {"id":3,"settings":{"major_quality":"epic"}}]}]}"#,
        )
        .unwrap();
        write_document_file(&decoded, &path).unwrap();
        assert_eq!(
            decoded.projects[0]
                .factories()
                .next()
                .unwrap()
                .settings
                .legacy_major_quality,
            "rare"
        );
        let saved = std::fs::read(&path).unwrap();
        let reopened: AppDocument = serde_json::from_slice(&saved).unwrap();
        let mut migrated = decoded.clone();
        migrated.migrate_legacy_major_quality();
        migrated.origin = Default::default();
        assert!(!reopened.origin.is_legacy());
        assert_eq!(reopened.projects[0].settings.major_quality, "rare");
        assert_eq!(reopened, migrated);
        ProjectImport::read(&path).unwrap();
        // Mixed versions must fail before the previous file is touched.
        decoded.origin = Default::default();
        assert!(write_document_file(&decoded, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), saved);
    }

    #[test]
    fn invalid_in_memory_settings_cannot_replace_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("safe.metatorio");
        let mut document = AppDocument {
            projects: vec![crate::ProjectDocument {
                scopes: vec![crate::FactoryDocument::default().into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        write_document_file(&document, &path).unwrap();
        let before = std::fs::read(&path).unwrap();
        // An internal caller bypassing message validation must not let
        // serde_json serialize NaN as null in an otherwise readable project.
        document.projects[0]
            .factories_mut()
            .next()
            .unwrap()
            .overrides
            .set(crate::SettingValue::new::<
                crate::settings::fields::MiningProductivity,
            >(f64::NAN));
        assert!(write_document_file(&document, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn file_validation_keeps_zero_exponents_and_strings_but_rejects_lost_bounds() {
        let file = |value: &str| {
            r#"{"projects":[{"name":"α \"1e-400\" \\ 1E-999", "factories":[{"budgets":[{"metric":"cost","max":VALUE}]}]}]}"#
                .replace("VALUE",value)
        };
        for valid in ["-0.0", "0.0e-400", "0E999", "5e-324", "1e-20", "0"] {
            ProjectImport::parse(&file(valid)).unwrap();
        }
        for bad in [
            "-1e-400",
            "1E-999",
            "2e-324",
            &format!("0.{}1", "0".repeat(350)),
        ] {
            assert!(
                ProjectImport::parse(&file(bad))
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("下溢"),
                "{bad}"
            );
        }
    }

    #[test]
    fn unknown_budget_selectors_do_not_turn_into_less_restrictive_limits() {
        let file = |metric: &str| {
            r#"{"projects":[{"factories":[{"budgets":[{"metric":METRIC,"max":10}]}]}]}"#
                .replace("METRIC", metric)
        };
        for (metric, extra) in [
            (
                r#"{"machine":{"id":"mill","quality":"normal","tier":3}}"#,
                r#","tier":3"#,
            ),
            (
                r#"{"supply":{"flow":{"Item":{"id":"gear","quality":"normal","tier":3}}}}"#,
                r#","tier":3"#,
            ),
            (
                r#"{"supply":{"flow":"Electricity","station":"north"}}"#,
                r#","station":"north""#,
            ),
        ] {
            ProjectImport::parse(&file(&metric.replace(extra, ""))).unwrap();
            assert!(ProjectImport::parse(&file(metric)).is_err(), "{metric}");
        }
    }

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
                    read_json(&path).unwrap()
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
