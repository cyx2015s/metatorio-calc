//! A trusted transform declares its form from the original document, then
//! receives only the validated values. Lookups read bounded, detached facts
//! from the same source. The VM dies before a derived catalog is installed
//! or any candidate is enumerated. Neither step exposes file handles.
use crate::{
    bridge::{Bridge, charge},
    read, sibling, vm,
};
#[cfg(feature = "activities")]
use metatorio_activity_io::{Failure, editor::Fields};
use metatorio_tasks::check_cancelled;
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
        #[serde(default)]
        reads: Vec<String>,
    }
}

/// A numeric Lua field must survive a trip through the editor's f64 and
/// string representations. Preserve the integer subtype where possible
/// because Lua programs can distinguish it from a floating point value.
#[cfg(feature = "activities")]
#[derive(Clone, Copy)]
pub struct Number {
    value: f64,
    integer: bool,
}

#[cfg(feature = "activities")]
impl Number {
    pub fn read(id: &str, source: &serde_json::Number) -> Result<Self, Failure> {
        let value = source
            .as_f64()
            .filter(|_| source.is_f64() || source.as_i64().is_some_and(exact))
            .ok_or_else(|| Failure::invalid(format!("参数 {id:?} 无法无损转换为 f64")))?;
        Ok(Self {
            value,
            integer: source.is_i64(),
        })
    }

    pub fn value(self) -> f64 {
        self.value
    }

    pub fn edit(
        &mut self,
        fields: &mut Fields,
        id: &str,
        label: &str,
        unit: &str,
    ) -> Result<(), Failure> {
        if let Some(raw) = fields.pending_value(id)
            && !raw.contains(['.', 'e', 'E'])
            && !raw.parse::<i64>().is_ok_and(exact)
        {
            return Err(Failure::new(
                "invalid-change",
                format!("参数 {id:?} 需要能精确表示的 i64 整数"),
            ));
        }
        fields.number(id, label, unit, &mut self.value)
    }

    pub fn into_json(self) -> Json {
        let value = self.value;
        if self.integer
            && let Ok(i) = i64::try_from(value as i128)
            && (i as f64).to_bits() == value.to_bits()
        {
            return Json::from(i);
        }
        Json::from(value)
    }
}

#[cfg(feature = "activities")]
fn exact(integer: i64) -> bool {
    // Casting back to i64 would saturate at MAX and hide a rounded 2^63.
    integer as f64 as i128 == i128::from(integer)
}

/// A scoped read from the host's immutable input. No Lua values cross the
/// host boundary. The caller determines which tables and keys are public.
pub type Lookup<'a> = dyn Fn(&str, &str) -> Result<Json, String> + 'a;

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

    pub fn revision_inputs(&self) -> [&str; 2] {
        [&self.manifest, &self.source]
    }

    pub fn evaluate(
        &self,
        input: Json,
        lookup: &Lookup<'_>,
        resolve: impl FnOnce(Json) -> Result<Json, String>,
    ) -> Result<Json, String> {
        let result = (|| {
            check_cancelled().map_err(|e| e.to_string())?;
            let lua = vm::state().map_err(|e| e.to_string())?;
            let env = vm::environment(&lua).map_err(|e| e.to_string())?;
            let api = lua.create_table().map_err(|e| e.to_string())?;
            let bridge = Bridge::install(&lua, &api).map_err(|e| e.to_string())?;
            lua.scope(|scope| {
                let mut left = 16 << 20;
                let encoder = &bridge;
                api.raw_set(
                    "lookup",
                    scope.create_function_mut(move |lua, args: MultiValue| {
                        use mlua::Error;
                        check_cancelled().map_err(Error::runtime)?;
                        let mut args = vm::Args(args);
                        let table = args.text(&mut left)?;
                        let key = args.text(&mut left)?;
                        if !args.0.is_empty() || table.is_empty() || key.is_empty() {
                            return Err(Error::runtime("lookup 需要表名和键"));
                        }
                        charge(&mut left, 64)?;
                        let answer = lookup(&table, &key).map_err(Error::runtime)?;
                        charge(
                            &mut left,
                            serde_json::to_vec(&answer).map_err(Error::runtime)?.len(),
                        )?;
                        encoder.input(lua, answer)
                    })?,
                )?;
                let input = bridge.input(&lua, input)?;
                let mut result = lua
                    .load(&self.source)
                    .set_name(&self.id)
                    .set_mode(ChunkMode::Text)
                    .set_environment(env)
                    .call::<MultiValue>((input, api))?;
                let mut left = 16 << 20;
                let (Some(form), Some(Value::Function(compile)), None) =
                    (result.pop_front(), result.pop_front(), result.pop_front())
                else {
                    return Err(mlua::Error::runtime("脚本应返回字段列表和编译函数"));
                };
                let values =
                    resolve(bridge.output(form, 0, &mut left)?).map_err(mlua::Error::runtime)?;
                let values = bridge.input(&lua, values)?;
                let mut result = compile.call::<MultiValue>(values)?;
                if result.len() != 1 {
                    return Err(mlua::Error::runtime("编译函数必须返回一个 JSON 值"));
                }
                check_cancelled().map_err(mlua::Error::runtime)?;
                bridge.output(result.pop_front().unwrap(), 0, &mut left)
            })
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
