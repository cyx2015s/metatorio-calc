//! Read-only extensions. The host supplies metadata and borrowed row readers,
//! never the mutable project, an optimizer, or an addressable application.
//! A script reading only purchases will never serialize a machine.

use crate::{
    bridge::{Bridge, charge},
    read, sibling,
    vm::{self, Args},
};
use metatorio_solver::control::check_cancelled;
use mlua::{Error, MultiValue, Result, Value, chunk::ChunkMode};
use std::{cell::RefCell, path::Path};

metatorio_json::json_record! {
    struct Manifest {
        api: u32,
        #[serde(default)]
        kind: Option<String>,
        id: String,
        title: String,
        script: String,
        #[serde(default)]
        data: Option<String>,
    }
}

pub struct Script {
    pub id: String,
    pub title: String,
    source: String,
    data: Option<serde_json::Value>,
}

/// The host names each collection in its API. Lua indexes from one, the
/// host from zero. The name and the derived `{name}_count` must not overlap
/// another table or metadata field. Callbacks expire before the VM returns.
pub struct Rows<'a> {
    pub name: &'static str,
    pub len: usize,
    pub get: &'a dyn Fn(usize) -> serde_json::Result<serde_json::Value>,
}

#[derive(Default, Debug, serde::Serialize)]
pub struct Findings {
    pub facts: Vec<(String, f64, String)>,
    pub notes: Vec<String>,
}

impl Script {
    /// Read an unscoped manifest at host startup. Only the syntax is checked here.
    pub fn load(path: &Path) -> std::result::Result<Self, String> {
        Self::read_manifest(path, None)
    }

    /// Require the script to explicitly name the host's data contract.
    /// The author defines the identifier and all row and metadata names.
    pub fn load_for(path: &Path, kind: &str) -> std::result::Result<Self, String> {
        if kind.trim().is_empty() {
            return Err("需要非空的分析协议名".into());
        }
        Self::read_manifest(path, Some(kind))
    }

    fn read_manifest(path: &Path, expected: Option<&str>) -> std::result::Result<Self, String> {
        let root = path.parent().ok_or("需要分析清单文件路径")?;
        let Manifest {
            api,
            kind,
            id,
            title,
            script,
            data,
        } = serde_json::from_str(&read(path, 1 << 20)?).map_err(|e| e.to_string())?;
        if api != 1 {
            return Err(format!("不支持 Lua 分析 API {api}，需要版本 1"));
        }
        if kind.as_deref() != expected {
            return Err(format!(
                "分析协议不匹配，要求 {expected:?}，实际为 {kind:?}"
            ));
        }
        if id.is_empty()
            || id.len() > 128
            || id.contains(|c: char| c.is_whitespace() || c.is_control())
            || title.trim().is_empty()
            || title.contains(char::is_control)
            || title.len() > 256
        {
            return Err("需要有效的分析插件 ID 和标题".into());
        }
        let source = sibling(root, &script, 1 << 20)?;
        vm::validate(&source).map_err(|e| format!("{script}: {e}"))?;
        let data = data
            .map(|name| {
                let text = sibling(root, &name, 1 << 20)?;
                metatorio_json::parse(&text).map_err(|e| format!("{name}: {e}"))
            })
            .transpose()?;
        Ok(Self {
            id,
            title,
            source,
            data,
        })
    }

    pub fn inspect(
        &self,
        metadata: serde_json::Value,
        tables: &[Rows<'_>],
    ) -> std::result::Result<Option<Findings>, String> {
        self.run(metadata, tables).map_err(|error| {
            // A script error can itself contain a very long string.
            let text = error.to_string();
            if text.len() > 4096 {
                format!("{}…", &text[..text.floor_char_boundary(4096)])
            } else {
                text
            }
        })
    }

    fn run(&self, metadata: serde_json::Value, tables: &[Rows<'_>]) -> Result<Option<Findings>> {
        check_cancelled().map_err(Error::runtime)?;
        let lua = vm::state()?;
        let env = vm::environment(&lua)?;
        let api = lua.create_table()?;
        let bridge = Bridge::install(&lua, &api)?;
        let serde_json::Value::Object(entries) = metadata else {
            return Err(Error::runtime("分析点元数据必须是对象"));
        };
        let point = bridge.object(&lua, entries)?;
        let data = match &self.data {
            Some(value) => bridge.input(&lua, value.clone())?,
            None => Value::Nil,
        };
        let output = RefCell::new((Findings::default(), 64 << 10));
        lua.scope(|scope| {
            let bridge = &bridge;
            for rows in tables {
                let count = format!("{}_count", rows.name);
                for key in [rows.name, count.as_str()] {
                    if !point.raw_get::<Value>(key)?.is_nil() {
                        return Err(Error::runtime(format!("分析点字段重名 {key:?}")));
                    }
                }
                let len = i64::try_from(rows.len)
                    .map_err(|_| Error::runtime("表的行数超出 Lua 的 i64 范围"))?;
                point.raw_set(count, len)?;
                point.raw_set(
                    rows.name,
                    scope.create_function(move |lua, mut args: MultiValue| {
                        check_cancelled().map_err(Error::runtime)?;
                        let [Value::Integer(n)] = args.make_contiguous() else {
                            return Err(Error::runtime("读取一行需要一个整数索引"));
                        };
                        if *n <= 0 || *n as u64 > rows.len as u64 {
                            return Err(Error::runtime(format!("{} 行号 {n} 超出范围", rows.name)));
                        }
                        let value = (rows.get)(*n as usize - 1).map_err(Error::external)?;
                        bridge.input(lua, value)
                    })?,
                )?;
            }
            let output = &output;
            for kind in ["fact", "note"] {
                api.raw_set(
                    kind,
                    scope.create_function(move |_, values| {
                        let mut args = Args(values);
                        let (findings, left) = &mut *output.borrow_mut();
                        charge(left, 64)?;
                        let text = args.text(left)?;
                        if text.trim().is_empty() {
                            return Err(Error::runtime("分析结果不能包含空白标签或说明"));
                        }
                        if kind == "fact" {
                            if findings.facts.len() >= 256 {
                                return Err(Error::runtime("一个分析点最多提供 256 项统计"));
                            }
                            let value = args.number()?;
                            let unit = args.text(left)?;
                            if unit.trim().is_empty() {
                                return Err(Error::runtime("分析结果需要单位"));
                            }
                            findings.facts.push((text, value, unit));
                        } else {
                            if findings.notes.len() >= 32 {
                                return Err(Error::runtime("一个分析点最多提供 32 条说明"));
                            }
                            findings.notes.push(text);
                        }
                        if !args.0.is_empty() {
                            return Err(Error::runtime("分析结果有多余参数"));
                        }
                        Ok(())
                    })?,
                )?;
            }
            let result = lua
                .load(&self.source)
                .set_name("inspection")
                .set_mode(ChunkMode::Text)
                .set_environment(env)
                .call::<MultiValue>((point, api, data))?;
            if !result.is_empty() {
                return Err(Error::runtime("分析脚本只通过 fact 或 note 提交结果"));
            }
            Ok(())
        })?;
        check_cancelled().map_err(Error::runtime)?;
        let (findings, _) = output.into_inner();
        Ok((!findings.facts.is_empty() || !findings.notes.is_empty()).then_some(findings))
    }
}
