//! Parameter paths name a scalar or a map of named scalars. The editor can
//! change values, never insert, remove or retarget a key. No script runs here.
use crate::document;
use metatorio_activity_io::{
    Failure,
    editor::{Choice, Editor, Fields},
    json_record,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};

#[cfg(test)]
mod tests;

#[derive(Debug, Deserialize, Serialize)]
#[serde(try_from = "Declaration")]
pub(super) struct Parameter {
    path: String,
    label: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    per_key: bool,
    #[serde(flatten)]
    scalar: Scalar,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Scalar {
    Number { unit: String },
    Choice { options: Vec<OptionSpec> },
}

json_record! {
    #[derive(Debug)]
    pub(super) struct OptionSpec {
        value: String,
        label: String,
    }
}

// Require an object and a string tag. Deny even null extra properties on
// the wrong variant, as well as positional arrays and numeric enum tags.
json_record! {
    struct Declaration {
        kind: String,
        path: String,
        label: String,
        #[serde(default)]
        per_key: bool,
        #[serde(default, deserialize_with = "present")]
        unit: Option<String>,
        #[serde(default, deserialize_with = "present")]
        options: Option<Vec<OptionSpec>>,
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl TryFrom<Declaration> for Parameter {
    type Error = &'static str;

    fn try_from(d: Declaration) -> Result<Self, Self::Error> {
        let scalar = match (d.kind.as_str(), d.unit, d.options) {
            ("number", Some(unit), None) => Scalar::Number { unit },
            ("choice", None, Some(options)) => Scalar::Choice { options },
            _ => return Err("数值参数只接受 number 和 unit，选项参数只接受 choice 和 options"),
        };
        Ok(Self {
            path: d.path,
            label: d.label,
            per_key: d.per_key,
            scalar,
        })
    }
}

fn valid_pointer(path: &str) -> bool {
    // Empty would mean the whole document. '=' separates CLI assignments.
    if !path.starts_with('/')
        || path.contains('=')
        || path.contains(char::is_control)
        || path.matches('/').nth(document::MAX_DEPTH).is_some()
    {
        return false;
    }
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return false;
        }
    }
    true
}

fn named(s: &str) -> bool {
    !s.trim().is_empty() && !s.contains(char::is_control)
}

#[derive(Clone)]
pub(super) struct Parameters(Arc<[Parameter]>);

impl Parameters {
    pub(super) fn new(parameters: Vec<Parameter>) -> Result<Self, String> {
        check_declarations(&parameters)?;
        Ok(Self(parameters.into()))
    }

    /// Enforce every declaration before calling Lua. The read-only form
    /// may still show an unavailable choice so the user can replace it.
    pub(super) fn validate(&self, document: &Value) -> Result<(), Failure> {
        for parameter in self.0.iter() {
            parameter.validate(document)?;
        }
        Ok(())
    }

    pub(super) fn editor(&self) -> Option<Editor> {
        if self.0.is_empty() {
            return None;
        }
        let parameters = self.clone();
        Some(Editor::new(move |input, fields| {
            let mut document = document::parse(input)?;
            let mut budget = FormBudget::default();
            for parameter in parameters.0.iter() {
                parameter.edit(&mut document, fields, &mut budget)?;
            }
            Ok(document)
        }))
    }
}

fn check_declarations(parameters: &[Parameter]) -> Result<(), String> {
    let mut paths = HashSet::new();
    for p in parameters {
        let Parameter {
            path,
            label,
            scalar,
            per_key,
        } = p;
        if *per_key && path.matches('/').count() >= document::MAX_DEPTH {
            return Err(format!("参数 {path:?} 不能再包含子键"));
        }
        match scalar {
            Scalar::Number { unit } => {
                if !named(unit) {
                    return Err(format!("参数 {path:?} 缺少有效单位"));
                }
            }
            Scalar::Choice { options } => {
                let mut seen = HashSet::new();
                if options.is_empty()
                    || options.iter().any(|o| {
                        !named(&o.label)
                            || o.value.contains(char::is_control)
                            || !seen.insert(&o.value)
                    })
                {
                    return Err(format!("参数 {path:?} 的选项无效或重复"));
                }
            }
        }
        if !named(label) || !valid_pointer(path) || !paths.insert(path.as_str()) {
            return Err(format!("参数 {path:?} 的标题或路径无效，或路径重复"));
        }
    }
    for &path in &paths {
        if path
            .match_indices('/')
            .skip(1)
            .any(|(i, _)| paths.contains(&path[..i]))
        {
            return Err(format!("参数 {path:?} 的父路径已经声明为可编辑值"));
        }
    }
    Ok(())
}

impl Parameter {
    fn missing(&self) -> Failure {
        Failure::invalid(format!("未找到参数 {:?}，请检查路径和数组下标", self.path))
    }

    fn not_map(&self) -> Failure {
        Failure::invalid(format!("参数 {:?} 必须是以名称为键的对象", self.path))
    }

    fn validate(&self, document: &Value) -> Result<(), Failure> {
        let value = document.pointer(&self.path).ok_or_else(|| self.missing())?;
        if !self.per_key {
            self.scalar.read(&self.path, &self.label, value, None)?;
            return Ok(());
        }
        // Do not build a form, replicate choices or materialize escaped
        // paths just to compile a potentially large native document.
        let items = value.as_object().ok_or_else(|| self.not_map())?;
        let choices = match &self.scalar {
            Scalar::Number { .. } => None,
            Scalar::Choice { options } => Some(
                options
                    .iter()
                    .map(|o| o.value.as_str())
                    .collect::<HashSet<_>>(),
            ),
        };
        for (key, item) in items {
            metatorio_solver::control::check_cancelled()
                .map_err(|e| Failure::new("cancelled", e))?;
            if let Some(choices) = &choices {
                if !item.as_str().is_some_and(|s| choices.contains(s)) {
                    return Err(Failure::invalid(format!(
                        "参数 {:?} 的键 {key:?} 需要可用选项",
                        self.path
                    )));
                }
            } else {
                self.scalar
                    .read(&self.path, &self.label, item, None)
                    .map_err(|mut e| {
                        e.message.push_str(&format!("（键 {key:?}）"));
                        e
                    })?;
            }
        }
        Ok(())
    }

    fn edit(
        &self,
        document: &mut Value,
        fields: &mut Fields,
        budget: &mut FormBudget,
    ) -> Result<(), Failure> {
        let value = document
            .pointer_mut(&self.path)
            .ok_or_else(|| self.missing())?;
        let mut field = |path: &str, label: &str, value: &mut Value| -> Result<(), Failure> {
            if let Some(change) = self.scalar.read(path, label, value, Some(fields))? {
                *value = change;
            }
            Ok(())
        };
        if !self.per_key {
            return field(&self.path, &self.label, value);
        }
        let items = value.as_object_mut().ok_or_else(|| self.not_map())?;
        budget.reserve(self, items)?;
        // serde_json can be built with preserve_order. The UI and CLI use
        // stable names in either build, never the ordinal of an object key.
        let mut sorted: Vec<_> = items.iter_mut().collect();
        sorted.sort_unstable_by_key(|(k, _)| *k);
        for (key, item) in sorted {
            let escaped = key.replace('~', "~0").replace('/', "~1");
            let path = format!("{}/{escaped}", self.path);
            field(&path, &format!("{} · {key:?}", self.label), item)?;
        }
        Ok(())
    }
}

/// Limit expansion of repeated descriptors before cloning labels or option
/// tables. A panel limit is not a limit on the compiler or solver.
#[derive(Default)]
struct FormBudget {
    fields: usize,
    bytes: usize,
}

impl FormBudget {
    fn reserve(
        &mut self,
        p: &Parameter,
        items: &serde_json::Map<String, Value>,
    ) -> Result<(), Failure> {
        let limit = || Failure::new("editor-limit", "动态字段过多或描述过长，请在原生文件中编辑");
        self.fields += items.len();
        if self.fields > 4096 {
            return Err(limit());
        }
        let extra = match &p.scalar {
            Scalar::Number { unit } => unit.len(),
            Scalar::Choice { options } => options
                .iter()
                .map(|o| 64 + o.value.len() + o.label.len())
                .sum(),
        };
        let descriptor = 256 + 2 * p.path.len() + p.label.len() + extra;
        for key in items.keys() {
            if key.contains('=') || key.contains(char::is_control) {
                return Err(Failure::new(
                    "invalid-editor",
                    format!("键 {key:?} 含命令分隔符或控制字符，不能用表单编辑"),
                ));
            }
            self.bytes += descriptor + 8 * key.len();
            if self.bytes > 8 << 20 {
                return Err(limit());
            }
        }
        Ok(())
    }
}

impl Scalar {
    fn read(
        &self,
        path: &str,
        label: &str,
        value: &Value,
        fields: Option<&mut Fields>,
    ) -> Result<Option<Value>, Failure> {
        match (self, value) {
            (Self::Number { unit }, Value::Number(n)) => number(fields, path, label, unit, n),
            (Self::Choice { options }, Value::String(s)) => {
                let Some(fields) = fields else {
                    if !options.iter().any(|o| o.value == *s) {
                        return Err(Failure::invalid(format!(
                            "参数 {path:?} 当前选项 {s:?} 不可用"
                        )));
                    }
                    return Ok(None);
                };
                let mut selected = s.clone();
                let choices = options
                    .iter()
                    .map(|o| Choice {
                        value: o.value.clone(),
                        label: o.label.clone(),
                    })
                    .collect();
                fields.repairable_choice(path, label, choices, &mut selected)?;
                Ok((selected != *s).then_some(Value::String(selected)))
            }
            (Self::Number { .. }, _) => Err(Failure::invalid(format!("参数 {path:?} 必须是数值"))),
            (Self::Choice { .. }, _) => {
                Err(Failure::invalid(format!("参数 {path:?} 必须是字符串")))
            }
        }
    }
}

fn exact(integer: i64) -> bool {
    // Casting back to i64 would saturate at MAX and hide a rounded 2^63.
    integer as f64 as i128 == i128::from(integer)
}

fn number(
    fields: Option<&mut Fields>,
    path: &str,
    label: &str,
    unit: &str,
    n: &serde_json::Number,
) -> Result<Option<Value>, Failure> {
    let old = n
        .as_f64()
        .filter(|_| n.as_i64().is_none_or(exact))
        .ok_or_else(|| Failure::invalid(format!("参数 {path:?} 无法无损转换为 f64")))?;
    let Some(fields) = fields else {
        return Ok(None);
    };
    if let Some(raw) = fields.pending_value(path)
        && !raw.contains(['.', 'e', 'E'])
        && !raw.parse::<i64>().is_ok_and(exact)
    {
        return Err(Failure::new(
            "invalid-change",
            format!("参数 {path:?} 需要能精确表示的 i64 整数"),
        ));
    }
    let mut value = old;
    fields.number(path, label, unit, &mut value)?;
    if value.to_bits() == old.to_bits() {
        return Ok(None);
    }
    // Keep native integer parameters integral whenever possible.
    if n.is_i64()
        && let Ok(i) = i64::try_from(value as i128)
        && (i as f64).to_bits() == value.to_bits()
    {
        return Ok(Some(Value::from(i)));
    }
    Ok(Some(Value::from(value)))
}
