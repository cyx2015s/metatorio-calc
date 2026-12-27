//! Compile a native game document into Rust rows and columns with a trusted local adapter.
//!
//! The installation list belongs to the process owner. Never use a path
//! supplied by an opened document, RPC, or downloaded mod. Snapshot the
//! source at registration, run a fresh VM per request, and give pricing no
//! handles into that VM.

mod bridge;
mod compiler;
pub mod form;
pub mod inspection;
mod parameters;
mod vm;

use metatorio_activity_io::{
    Failure, NativeExport,
    loaders::{Adapter, Loader},
};
use std::{fs::File, io::Read, path::Path};

mod document {
    use super::Failure;
    pub(super) use metatorio_json::MAX_DEPTH;

    pub(super) fn parse(input: &str) -> Result<serde_json::Value, Failure> {
        metatorio_json::parse(input).map_err(|e| Failure::new("invalid-json", e.to_string()))
    }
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

fn read(path: &Path, max_bytes: u64) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("需要普通文件 {}", path.display()));
    }
    let mut text = String::new();
    file.take(max_bytes + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() as u64 > max_bytes {
        return Err(format!("文件 {} 超过 {max_bytes} 字节", path.display()));
    }
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Ok(text)
}

fn sibling(root: &Path, name: &str, limit: u64) -> Result<String, String> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\', ':', '\0']) {
        return Err(format!("扩展文件名无效 {name:?}，需要同目录文件"));
    }
    read(&root.join(name), limit)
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
            document::parse(&text)
                .and_then(|doc| parameters.validate(&doc))
                .map_err(|e| format!("{}: {e}", example.file))?;
            Ok::<_, String>((example.label, text))
        })
        .transpose()?;
    let model_id = id.clone();
    let source = std::sync::Arc::<str>::from(source);
    let code = source.clone();
    let mut loader = Loader::native(label, description, move |input, evaluation| {
        let project = document::parse(input)?;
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
