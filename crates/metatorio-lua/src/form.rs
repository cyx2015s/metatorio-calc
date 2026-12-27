//! A trusted transform declares its form from the original document, then
//! receives only the validated values. The VM dies before the host loads
//! prototypes or enumerates candidates. Neither step can read a file.
use crate::{bridge::Bridge, read, sibling, vm};
use metatorio_solver::control::check_cancelled;
use mlua::{MultiValue, Value, chunk::ChunkMode};
use serde_json::Value as Json;
use std::path::Path;

metatorio_json::json_record! {
    struct Manifest {
        api: u32,
        kind: String,
        id: String,
        title: String,
        script: String,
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
        let root = path.parent().ok_or("需要扩展清单路径")?;
        let manifest = read(path, 1 << 20)?;
        let spec: Manifest = serde_json::from_str(&manifest).map_err(|e| e.to_string())?;
        if spec.api != 1 || spec.kind != kind {
            return Err(format!("需要 {kind} 扩展清单，API 版本 1"));
        }
        if spec.id.is_empty()
            || spec.id.len() > 128
            || spec.id.contains(['/', '=', '\\'])
            || spec
                .id
                .contains(|c: char| c.is_control() || c.is_whitespace())
            || spec.title.trim().is_empty()
            || spec.title.len() > 256
            || spec.title.contains(char::is_control)
        {
            return Err("需要有效的扩展 ID 和标题".into());
        }
        let source = sibling(root, &spec.script, 1 << 20)?;
        vm::validate(&source).map_err(|e| format!("{}: {e}", spec.script))?;
        Ok(Self {
            id: spec.id,
            title: spec.title,
            manifest,
            source,
        })
    }

    pub fn revision_inputs(&self) -> [&str; 2] {
        [&self.manifest, &self.source]
    }

    pub fn evaluate(
        &self,
        input: Json,
        resolve: impl FnOnce(Json) -> Result<Json, String>,
    ) -> Result<Json, String> {
        let result = (|| {
            check_cancelled().map_err(|e| e.to_string())?;
            let lua = vm::state().map_err(|e| e.to_string())?;
            let env = vm::environment(&lua).map_err(|e| e.to_string())?;
            let api = lua.create_table().map_err(|e| e.to_string())?;
            let bridge = Bridge::install(&lua, &api).map_err(|e| e.to_string())?;
            let input = bridge.input(&lua, input).map_err(|e| e.to_string())?;
            let mut result = lua
                .load(&self.source)
                .set_name(&self.id)
                .set_mode(ChunkMode::Text)
                .set_environment(env)
                .call::<MultiValue>((input, api))
                .map_err(|e| e.to_string())?;
            let mut left = 16 << 20;
            let (Some(form), Some(Value::Function(compile)), None) =
                (result.pop_front(), result.pop_front(), result.pop_front())
            else {
                return Err("脚本应返回字段列表和编译函数".into());
            };
            let values = resolve(
                bridge
                    .output(form, 0, &mut left)
                    .map_err(|e| e.to_string())?,
            )?;
            let values = bridge.input(&lua, values).map_err(|e| e.to_string())?;
            let mut result = compile
                .call::<MultiValue>(values)
                .map_err(|e| e.to_string())?;
            if result.len() != 1 {
                return Err("编译函数必须返回一个 JSON 值".into());
            }
            check_cancelled().map_err(|e| e.to_string())?;
            bridge
                .output(result.pop_front().unwrap(), 0, &mut left)
                .map_err(|e| e.to_string())
        })();
        result.map_err(|mut message: String| {
            if message.len() > 4096 {
                message.truncate(message.floor_char_boundary(4096));
                message.push('…');
            }
            format!("{} — {message}", self.id)
        })
    }
}
