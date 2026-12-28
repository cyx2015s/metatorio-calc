//! Read-only, one-shot inputs. A project file plus an explicit game dump
//! never consults a user's cached contexts, preferences or save paths.

use super::{AnalysisReport, AnalysisRequest, AnalysisSnapshot};
use crate::extensions::Extensions;
use metatorio_runtime::{
    Diagnostic, ProjectId, ProjectImport, Runtime,
    analysis::{AnalysisQuery, AnalysisScope},
};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct Receipt<T> {
    #[serde(flatten)]
    pub result: T,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub import_notices: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub context_id: String,
    pub request: AnalysisRequest,
    pub replaces_budgets: bool,
    pub report: AnalysisReport,
}

pub(super) struct Project {
    pub runtime: Runtime,
    pub id: ProjectId,
    pub scope: AnalysisScope,
    notices: Vec<Diagnostic>,
    pub context_id: String,
}

/// File IDs precede session-local collision repair. Locate the exact
/// object while its file identity is still available. The importer
/// preserves project and scope order, including for legacy prices.
fn unique(
    ids: impl Iterator<Item = u64>,
    expected: Option<u64>,
    flag: &str,
) -> Result<usize, String> {
    let mut matches = ids
        .enumerate()
        .filter(|(_, id)| expected.is_none_or(|v| v == *id));
    match (matches.next(), matches.next(), expected) {
        (Some((index, _)), None, _) => Ok(index),
        (_, _, None) => Err(format!("请用 --{flag} 指定一个文件中的 ID")),
        (None, _, Some(id)) => Err(format!("工程中找不到 {flag} ID {id}")),
        (_, Some(_), Some(id)) => Err(format!("工程中存在重复的 {flag} ID {id}，无法唯一定位")),
    }
}

impl Project {
    pub fn read(
        project_path: &Path,
        dump_path: &Path,
        project: Option<u64>,
        scope: Option<AnalysisScope>,
    ) -> Result<Self, String> {
        let providers = Extensions::inspectors(std::iter::empty::<std::path::PathBuf>())?;
        Self::read_with(project_path, dump_path, project, scope, &providers)
    }

    fn read_with(
        project_path: &Path,
        dump_path: &Path,
        project: Option<u64>,
        scope: Option<AnalysisScope>,
        providers: &metatorio_insights::Inspectors,
    ) -> Result<Self, String> {
        let file = ProjectImport::read(project_path).map_err(|e| e.to_string())?;
        let (context_id, store) =
            crate::app::load_context_dump_with(dump_path, None, providers.catalog_passes())?;
        let mut runtime = Runtime::with_games(Extensions::configured_games()?);
        runtime
            .attach_inspectors(providers.settings())
            .map_err(|e| e.to_string())?;
        runtime.install_context(context_id.clone(), store);
        runtime.set_active_context(Some(context_id.clone()));
        let (flag, expected) = match scope {
            Some(AnalysisScope::Universe(id)) => ("universe", Some(id.0)),
            Some(AnalysisScope::Factory(id)) => ("factory", Some(id.0)),
            None => ("factory", None),
        };
        let universe = matches!(scope, Some(AnalysisScope::Universe(_)));
        let original = if file.is_legacy() {
            // Pre-document projects only acquire IDs during migration.
            runtime
                .import_project_file(file)
                .map_err(|e| e.to_string())?;
            None
        } else {
            let doc = file.into_document().map_err(|e| e.to_string())?;
            let i = unique(doc.projects.iter().map(|p| p.id.0), project, "project")?;
            let p = &doc.projects[i];
            let j = if universe {
                unique(p.universes.iter().map(|u| u.id.0), expected, flag)?
            } else {
                unique(p.factories.iter().map(|f| f.id.0), expected, flag)?
            };
            runtime.import_projects(doc).map_err(|e| e.to_string())?;
            Some((i, j))
        };
        let view = runtime.state().read_snapshot();
        let i = match original {
            Some((i, _)) => i,
            None => unique(view.projects().map(|(p, _)| p.0), project, "project")?,
        };
        let (id, _) = view.projects().nth(i).ok_or("导入后未找到原项目")?;
        if let Some(expected) = view.project_context(id).map_err(|e| e.to_string())?
            && expected != context_id
        {
            return Err(format!(
                "工程需要上下文 {expected}，当前文件为 {context_id}"
            ));
        }
        let scopes = || {
            view.scopes(id).filter_map(|(scope, _)| match scope {
                AnalysisScope::Factory(f) if !universe => Some((scope, f.0)),
                AnalysisScope::Universe(u) if universe => Some((scope, u.0)),
                _ => None,
            })
        };
        let j = match original {
            Some((_, j)) => j,
            None => unique(scopes().map(|(_, key)| key), expected, flag)?,
        };
        let (selected, _) = scopes().nth(j).ok_or("导入后未找到原工厂")?;
        let mut notices = runtime.state().import_notices(id).to_vec();
        if project.is_some_and(|key| key != id.0) || scope.is_some_and(|s| s != selected) {
            notices.push(Diagnostic::new("remapped-scope",
                format!("已按文件 ID 定位。导入后项目 ID 为 {}，工厂为 {selected:?}。结果中的行号属于这次载入的工程。",id.0)));
        }
        Ok(Self {
            runtime,
            id,
            scope: selected,
            context_id,
            notices,
        })
    }

    pub fn receipt<T>(self, result: T) -> Receipt<T> {
        Receipt {
            result,
            import_notices: self.notices,
        }
    }
}

/// Same analysis and inspectors as the live hosts, without a writable
/// preview or an application service. Report explicit budget replacement.
pub fn analyze(
    project_path: &Path,
    dump_path: &Path,
    json: &str,
) -> Result<Receipt<Analysis>, String> {
    analyze_window(project_path, dump_path, json, None)
}

/// A CLI invocation owns its input files and solves one price basis. Live
/// clients that need a shared optimum should use a single quote handle.
pub struct QuoteRange<'a> {
    pub offset: usize,
    pub limit: std::num::NonZeroUsize,
    pub recipe: Option<&'a str>,
}

pub fn analyze_window(
    project_path: &Path,
    dump_path: &Path,
    json: &str,
    range: Option<QuoteRange<'_>>,
) -> Result<Receipt<Analysis>, String> {
    let request = AnalysisRequest::parse(json).map_err(|e| e.to_string())?;
    let mode = super::PriceMode::for_request(&request);
    if range.is_some() && mode.is_none() {
        return Err(
            "报价窗口需要 recipe-quotes 且 candidates=false，或 recipe-loss 且 candidates=true"
                .into(),
        );
    }
    let inspections = Extensions::configured_inspections()?;
    let project = Project::read_with(
        project_path,
        dump_path,
        Some(request.project.0),
        Some(request.scope),
        &inspections,
    )?;
    let snapshot = project
        .runtime
        .analysis_task(project.id, project.scope)
        .and_then(|task| task.resolve())
        .map_err(|e| e.to_string())?;
    let saved = match &*snapshot {
        AnalysisSnapshot::Factory(s) => &s.factory_doc.budgets,
        AnalysisSnapshot::Universe(s) => &s.universe_doc.budgets,
    };
    let replaces_budgets = matches!(&request.query,
        AnalysisQuery::Frontier {budgets, ..} if budgets != saved
    );
    let report = if let Some(mode) = mode {
        // The choice of output range must not change the mathematical
        // model or assign a different support to equivalent configurations.
        let book = mode.open(snapshot, |_, _| {})?;
        let (offset, limit, recipe) = range.as_ref().map_or((0, usize::MAX, None), |r| {
            (r.offset, r.limit.get(), r.recipe)
        });
        let mut report = book
            .page(offset, limit, recipe)
            .map_err(|e| e.to_string())?;
        if range.is_none()
            && let super::AnalysisResult::RecipeLoss(prices) = &mut report.result
        {
            prices.quote_window = None;
        }
        report
    } else {
        super::evaluate(snapshot, request.clone(), Ok(&inspections), |_, _| {})?.into_report()
    };
    let context_id = project.context_id.clone();
    Ok(project.receipt(Analysis {
        context_id,
        request,
        replaces_budgets,
        report,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{fs, path::PathBuf};

    #[test]
    fn scope_arguments_are_file_ids_not_new_addresses_from_import() {
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/purchases");
        let mut doc: Value =
            serde_json::from_slice(&fs::read(root.join("sample.metatorio")).unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ids.metatorio");
        let dump = root.join("dump.json");
        let write = |doc: &Value| fs::write(&path, serde_json::to_vec(doc).unwrap()).unwrap();
        let mut second = doc["projects"][0]["factories"][0].clone();
        second["id"] = json!(3); // scope ID is also the first factory's target ID
        second["external_inputs"][0]["penalty"] = json!(91);
        doc["projects"][0]["factories"]
            .as_array_mut()
            .unwrap()
            .push(second);
        write(&doc);
        let mut request: Value =
            serde_json::from_slice(&fs::read(root.join("factory.json")).unwrap()).unwrap();
        request["scope"]["factory"] = json!(3);
        let selected = analyze(&path, &dump, &request.to_string()).unwrap();
        assert!(
            selected
                .import_notices
                .iter()
                .any(|d| d.code == "remapped-scope")
        );
        let output = serde_json::to_value(selected).unwrap();
        assert_eq!(output["request"]["scope"]["factory"], 3);
        let point = &output["report"]["result"]["frontier"]["points"][0];
        assert!((point["cost"].as_f64().unwrap() - 182.).abs() < 1e-6);

        let old = AnalysisScope::Factory(metatorio_runtime::FactoryId(3));
        let remapped = Project::read(&path, &dump, Some(1), Some(old))
            .unwrap()
            .scope;
        assert_ne!(remapped, old);
        assert!(Project::read(&path, &dump, Some(1), Some(remapped)).is_err());
        assert!(Project::read(&path, &dump, Some(1), None).is_err());

        // Universe and factory IDs live in distinct namespaces.
        doc["projects"][0]["universes"][0]["id"] = json!(3);
        write(&doc);
        let universe = AnalysisScope::Universe(metatorio_runtime::UniverseId(3));
        let selected = Project::read(&path, &dump, Some(1), Some(universe)).unwrap();
        assert!(matches!(selected.scope, AnalysisScope::Universe(_)));
        assert!(Project::read(&path, &dump, Some(1), Some(old)).is_ok());

        doc["projects"][0]["factories"][0]["id"] = json!(3);
        write(&doc);
        let error = analyze(&path, &dump, &request.to_string()).unwrap_err();
        assert!(
            error.contains("重复") && error.contains("factory"),
            "{error}"
        );
        let duplicate = doc["projects"][0].clone();
        doc["projects"].as_array_mut().unwrap().push(duplicate);
        write(&doc);
        let error = analyze(&path, &dump, &request.to_string()).unwrap_err();
        assert!(
            error.contains("重复") && error.contains("project"),
            "{error}"
        );
    }

    #[test]
    fn offline_import_keeps_migration_notices_and_requires_the_matching_data() {
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/purchases");
        let original = fs::read(root.join("sample.metatorio")).unwrap();
        let mut doc: Value = serde_json::from_slice(&original).unwrap();
        let inputs = doc["projects"][0]["factories"][0]["external_inputs"]
            .as_array_mut()
            .unwrap();
        let mut another = inputs[0].clone();
        another["penalty"] = json!(3);
        another["id"] = json!(12);
        inputs.push(another);
        let out = tempfile::tempdir().unwrap();
        let project = out.path().join("duplicate.metatorio");
        let bytes = serde_json::to_vec(&doc).unwrap();
        fs::write(&project, &bytes).unwrap();
        let dump = root.join("dump.json");
        let request = fs::read_to_string(root.join("factory.json")).unwrap();
        let checked = analyze(&project, &dump, &request).unwrap();
        assert_eq!(checked.import_notices.len(), 2);
        assert_eq!(checked.import_notices[0].code, "merged-external-price");
        let point =
            &serde_json::to_value(checked).unwrap()["report"]["result"]["frontier"]["points"][0];
        assert!((point["cost"].as_f64().unwrap() - 6.).abs() < 1e-6);
        assert_eq!(fs::read(&project).unwrap(), bytes);
        doc["projects"][0]["context_id"] = json!("1111111111111111");
        fs::write(&project, serde_json::to_vec(&doc).unwrap()).unwrap();
        let error = analyze(&project, &dump, &request).unwrap_err();
        assert!(error.contains("1111111111111111"), "{error}");
    }
}
