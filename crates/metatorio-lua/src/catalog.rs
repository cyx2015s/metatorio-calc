//! A finite, versioned declaration list. The game supplies a read-only
//! catalog lookup and validates the meanings of all returned declarations.
//! Only the local installation owns code. No VM survives a compilation.
use crate::{Lookup, checked_source, read, vm};
use serde_json::Value;
use std::path::Path;

metatorio_json::json_record! {
    struct Manifest {
        api: u32,
        kind: String,
        id: String,
        revision: u32,
        title: String,
        description: String,
        #[serde(default)]
        menu_group: Option<String>,
        script: String,
    }
}

pub struct Compiler {
    pub id: String,
    pub revision: u32,
    pub title: String,
    pub description: String,
    pub menu_group: Option<String>,
    source: String,
}

impl Compiler {
    /// The API version governs this loader. The provider's revision
    /// independently identifies its interpretation of saved choices.
    pub fn load(path: &Path, kind: &str) -> Result<Self, String> {
        let spec: Manifest =
            serde_json::from_str(&read(path, 1 << 20)?).map_err(|e| e.to_string())?;
        if spec.api != 1 || spec.kind != kind {
            return Err(format!("需要 {kind} 扩展清单，API 版本 1"));
        }
        if spec.revision == 0 {
            return Err("扩展 revision 必须大于零".into());
        }
        if spec.description.trim().is_empty() || spec.description.contains(char::is_control) {
            return Err("需要有效的扩展说明".into());
        }
        let source = checked_source(path, &spec.id, &spec.title, &spec.script)?;
        Ok(Self {
            id: spec.id,
            revision: spec.revision,
            title: spec.title,
            description: spec.description,
            menu_group: spec.menu_group,
            source,
        })
    }

    pub fn compile(&self, lookup: &Lookup<'_>) -> Result<Vec<Value>, String> {
        let output = vm::run(&self.id, &self.source, lookup, |_, _, script, api, _| {
            script.call(api)
        })?;
        match output {
            Value::Array(rows) => Ok(rows),
            _ => Err(format!("{} 应返回一个 api.array 声明列表", self.id)),
        }
    }
}
