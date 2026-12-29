//! A trusted transform declares its form from the original document, then
//! receives only the validated values. Lookups read bounded, detached facts
//! from the same source. The VM dies before a derived catalog is installed
//! or any candidate is enumerated. Neither step exposes file handles.
pub use crate::Lookup;
use crate::{checked_source, read, vm};
use mlua::{MultiValue, Value};
use serde_json::Value as Json;
use std::path::Path;

metatorio_json::json_record! {
    struct Manifest {
        api: u32,
        kind: String,
        id: String,
        title: String,
        script: String,
        #[serde(default)]
        reads: Vec<String>,
    }
}

pub struct Program {
    pub id: String,
    pub title: String,
    manifest: String,
    source: String,
}

impl Program {
    /// The manifest's kind must match the contract expected by the host.
    pub fn load(path: &Path, kind: &str) -> Result<Self, String> {
        let (program, reads) = Self::load_with_reads(path, kind)?;
        if !reads.is_empty() {
            return Err(format!("当前宿主不支持读取其他扩展的字段 {}", program.id));
        }
        Ok(program)
    }

    /// Only opt in if the host resolves and enforces declared reads. The
    /// manifest bytes, including this list, are part of revision_inputs.
    pub fn load_with_reads(path: &Path, kind: &str) -> Result<(Self, Vec<String>), String> {
        let manifest = read(path, 1 << 20)?;
        let spec: Manifest = serde_json::from_str(&manifest).map_err(|e| e.to_string())?;
        if spec.api != 1 || spec.kind != kind {
            return Err(format!("需要 {kind} 扩展清单，API 版本 1"));
        }
        let source = checked_source(path, &spec.id, &spec.title, &spec.script)?;
        Ok((
            Self {
                id: spec.id,
                title: spec.title,
                manifest,
                source,
            },
            spec.reads,
        ))
    }

    /// Snapshot code and declared dependencies as a linked transform.
    /// Fingerprint the original manifest and script exactly as in the
    /// published Factorio profile format, including declared permissions.
    #[cfg(feature = "linked")]
    pub fn linked(path: &Path, kind: &str) -> Result<metatorio_forms::linked::Compiler, String> {
        let (program, declared) = Self::load_with_reads(path, kind)?;
        let bytes = serde_json::to_vec(&program.revision_inputs()).map_err(|e| e.to_string())?;
        metatorio_forms::linked::Compiler::source(
            program.id.clone(),
            program.title.clone(),
            &bytes,
            declared,
            move |input, lookup, resolve| program.evaluate(input, lookup, resolve),
        )
    }

    pub fn revision_inputs(&self) -> [&str; 2] {
        [&self.manifest, &self.source]
    }

    pub fn evaluate(
        &self,
        input: Json,
        lookup: &Lookup<'_>,
        resolve: impl FnOnce(Json) -> Result<Json, String>,
    ) -> Result<Json, String> {
        vm::run(
            &self.id,
            &self.source,
            lookup,
            |lua, bridge, script, api, left| {
                let input = bridge.input(lua, input)?;
                let mut result = script.call::<MultiValue>((input, api))?;
                let (Some(form), Some(Value::Function(compile)), None) =
                    (result.pop_front(), result.pop_front(), result.pop_front())
                else {
                    return Err(mlua::Error::runtime("脚本应返回字段列表和编译函数"));
                };
                let values =
                    resolve(bridge.output(form, 0, left)?).map_err(mlua::Error::runtime)?;
                compile.call(bridge.input(lua, values)?)
            },
        )
    }
}
