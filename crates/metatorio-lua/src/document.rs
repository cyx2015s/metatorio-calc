//! Optional bridge to the typed activity catalog and its editor.
use crate::{compiler, parameters, read, sibling, vm};
use metatorio_activity_io::{
    Failure, NativeExport,
    loaders::{Adapter, Loader},
};
use std::path::Path;

pub(super) use metatorio_json::MAX_DEPTH;

pub(super) fn parse(input: &str) -> Result<serde_json::Value, Failure> {
    metatorio_json::parse(input).map_err(|e| Failure::new("invalid-json", e.to_string()))
}

metatorio_activity_io::json_record! {
    struct Manifest {
        api: u32,
        id: String,
        label: String,
        description: String,
        script: String,
        #[serde(default)]
        parameters: Vec<parameters::Parameter>,
        #[serde(default)]
        example: Option<Example>,
    }
}

metatorio_activity_io::json_record! {
    struct Example {
        label: String,
        file: String,
    }
}

/// Load an explicitly trusted local package. Only check syntax here. No
/// script runs until an operation selects this adapter by ID.
pub fn load(path: &Path) -> Result<Adapter, String> {
    let root = path.parent().ok_or("需要加载器清单文件路径")?;
    let manifest = read(path, 1 << 20)?;
    let Manifest {
        api,
        id,
        label,
        description,
        script,
        parameters,
        example,
    } = serde_json::from_str(&manifest).map_err(|e| e.to_string())?;
    if api != 1 {
        return Err(format!("不支持 Lua 加载器 API {api}，需要版本 1"));
    }
    let source = sibling(root, &script, 1 << 20)?;
    vm::validate(&source).map_err(|e| format!("{script}: {e}"))?;
    let parameters = parameters::Parameters::new(parameters)?;
    let editor = parameters.editor();
    let example = example
        .map(|example| {
            let text = sibling(root, &example.file, 1 << 20)?;
            parse(&text)
                .and_then(|doc| parameters.validate(&doc))
                .map_err(|e| format!("{}: {e}", example.file))?;
            Ok::<_, String>((example.label, text))
        })
        .transpose()?;
    let model_id = id.clone();
    let source = std::sync::Arc::<str>::from(source);
    let code = source.clone();
    let mut loader = Loader::native(label, description, move |input, evaluation| {
        let project = parse(input)?;
        parameters.validate(&project)?;
        let (catalog, exporter) = compiler::compile(&model_id, &code, project)
            .map_err(|e| Failure::new("adapter-error", e.to_string()))?;
        evaluation.catalog_with_export(catalog, |plan| {
            exporter.map(|exporter| match exporter.render(plan) {
                Ok(output) => NativeExport::json(format!("{model_id} · 导出结果"), vec![], &output),
                Err(e) => NativeExport::Unavailable {
                    reason: e.to_string(),
                },
            })
        })
    })
    .with_revision(&["lua/1", &manifest, &source]);
    if let Some((label, document)) = example {
        loader = loader.with_example(label, document);
    }
    let mut adapter = Adapter::new(id, loader);
    if let Some(editor) = editor {
        adapter = adapter.with_editor(editor);
    }
    Ok(adapter)
}
