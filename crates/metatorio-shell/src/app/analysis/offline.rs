//! Read-only, one-shot inputs. A project file plus an explicit game dump
//! never consults a user's cached contexts, preferences or save paths.

use super::{AnalysisReport, AnalysisRequest, AnalysisSnapshot};
use metatorio_extensions::Distribution;
use metatorio_runtime::{
    Diagnostic, ProjectImport,
    analysis::{AnalysisQuery, AnalysisScope},
    factorio::{Project, Selection},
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

pub(super) fn receipt<T>(project: Project, result: T) -> Receipt<T> {
    Receipt {
        result,
        import_notices: project.notices().to_vec(),
    }
}

pub(super) fn read(
    distribution: Distribution,
    project_path: &Path,
    dump_path: &Path,
    project: Option<u64>,
    scope: Option<AnalysisScope>,
) -> Result<Project, String> {
    let games = distribution.catalog.configured_games()?;
    let providers =
        distribution.inspectors_for(&games, std::iter::empty::<std::path::PathBuf>())?;
    read_with(project_path, dump_path, project, scope, &providers)
}

fn read_with(
    project_path: &Path,
    dump_path: &Path,
    project: Option<u64>,
    scope: Option<AnalysisScope>,
    providers: &metatorio_runtime::analysis::inspection::Inspectors,
) -> Result<Project, String> {
    let file = ProjectImport::read(project_path).map_err(|e| e.to_string())?;
    let raw = std::fs::read(dump_path).map_err(|e| e.to_string())?;
    providers.project_loader().open(
        file,
        &raw,
        Selection {
            project: project.map(Into::into),
            scope,
        },
    )
}

/// Same analysis and inspectors as the live hosts, without a writable
/// preview or an application service. Report explicit budget replacement.
pub fn analyze(
    distribution: Distribution,
    project_path: &Path,
    dump_path: &Path,
    json: &str,
) -> Result<Receipt<Analysis>, String> {
    analyze_window(distribution, project_path, dump_path, json, None)
}

/// A CLI invocation owns its input files and solves one price basis. Live
/// clients that need a shared optimum should use a single quote handle.
pub struct QuoteRange<'a> {
    pub offset: usize,
    pub limit: std::num::NonZeroUsize,
    pub recipe: Option<&'a str>,
}

pub fn analyze_window(
    distribution: Distribution,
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
    let games = distribution.catalog.configured_games()?;
    let inspections = distribution.configured_inspections(&games)?;
    let project = read_with(
        project_path,
        dump_path,
        Some(request.project.0),
        Some(request.scope),
        &inspections,
    )?;
    let snapshot = project
        .runtime()
        .analysis_task(project.id(), project.scope())
        .and_then(|task| task.resolve())
        .map_err(|e| e.to_string())?;
    let saved = match &snapshot {
        AnalysisSnapshot::Factory(s) => &s.frame().budgets,
        AnalysisSnapshot::Universe(s) => &s.frame().budgets,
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
    let context_id = project.context_id().to_owned();
    Ok(receipt(
        project,
        Analysis {
            context_id,
            request,
            replaces_budgets,
            report,
        },
    ))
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
        let selected = analyze(
            metatorio_bundle::BUNDLED,
            &path,
            &dump,
            &request.to_string(),
        )
        .unwrap();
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
        let remapped = read(metatorio_bundle::BUNDLED, &path, &dump, Some(1), Some(old))
            .unwrap()
            .scope();
        assert_ne!(remapped, old);
        assert!(
            read(
                metatorio_bundle::BUNDLED,
                &path,
                &dump,
                Some(1),
                Some(remapped)
            )
            .is_err()
        );
        assert!(read(metatorio_bundle::BUNDLED, &path, &dump, Some(1), None).is_err());

        // Universe and factory IDs live in distinct namespaces.
        doc["projects"][0]["universes"][0]["id"] = json!(3);
        write(&doc);
        let universe = AnalysisScope::Universe(metatorio_runtime::UniverseId(3));
        let selected = read(
            metatorio_bundle::BUNDLED,
            &path,
            &dump,
            Some(1),
            Some(universe),
        )
        .unwrap();
        assert!(matches!(selected.scope(), AnalysisScope::Universe(_)));
        assert!(read(metatorio_bundle::BUNDLED, &path, &dump, Some(1), Some(old)).is_ok());

        doc["projects"][0]["factories"][0]["id"] = json!(3);
        write(&doc);
        let error = analyze(
            metatorio_bundle::BUNDLED,
            &path,
            &dump,
            &request.to_string(),
        )
        .unwrap_err();
        assert!(
            error.contains("重复") && error.contains("factory"),
            "{error}"
        );
        let duplicate = doc["projects"][0].clone();
        doc["projects"].as_array_mut().unwrap().push(duplicate);
        write(&doc);
        let error = analyze(
            metatorio_bundle::BUNDLED,
            &path,
            &dump,
            &request.to_string(),
        )
        .unwrap_err();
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
        let checked = analyze(metatorio_bundle::BUNDLED, &project, &dump, &request).unwrap();
        assert_eq!(checked.import_notices.len(), 2);
        assert_eq!(checked.import_notices[0].code, "merged-external-price");
        let point =
            &serde_json::to_value(checked).unwrap()["report"]["result"]["frontier"]["points"][0];
        assert!((point["cost"].as_f64().unwrap() - 6.).abs() < 1e-6);
        assert_eq!(fs::read(&project).unwrap(), bytes);
        doc["projects"][0]["context_id"] = json!("1111111111111111");
        fs::write(&project, serde_json::to_vec(&doc).unwrap()).unwrap();
        let error = analyze(metatorio_bundle::BUNDLED, &project, &dump, &request).unwrap_err();
        assert!(error.contains("1111111111111111"), "{error}");
    }
}
