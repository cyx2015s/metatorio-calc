//! Versioned transforms over immutable, host-provided inputs. Only checked
//! form values may cross a declared dependency. Games own the meaning of
//! the input and output, the save format and whether replay is required.
use crate::{Change, Choice, Error, Field, FieldKind, Fields, Number};
use metatorio_json::json_record;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod links;

// Keep the original choice contract. Numeric fields require a numeric
// capture and a unit. Each variant rejects the other variant's keys.
enum FieldSpec {
    Choice(ChoiceSpec),
    Number(NumberSpec),
}

json_record! {
    struct NumberSpec {
        id: String,
        label: String,
        value: serde_json::Number,
        unit: String,
        #[serde(default)]
        help: String,
        #[serde(default,deserialize_with="bound")]
        min: Option<serde_json::Number>,
        #[serde(default,deserialize_with="bound")]
        max: Option<serde_json::Number>,
    }
}

fn bound<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<serde_json::Number>, D::Error> {
    serde::Deserialize::deserialize(d).map(Some)
}

json_record! {
    struct ChoiceSpec {
        id: String,
        label: String,
        value: String,
        #[serde(default)]
        help: String,
        options: Vec<Variant>,
    }
}

json_record! {
    struct Variant {
        value: String,
        label: String,
        #[serde(default)]
        detail: String,
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ProfileOption {
    pub field: Field,
    pub captured: String,
    pub help: String,
    pub details: BTreeMap<String, String>,
}

impl ProfileOption {
    /// Machine and recipe IDs often only occur inside the effects of a
    /// choice. Native hosts can cache this index for the life of a preview.
    pub fn search_text(&self) -> String {
        let mut text = format!("{}\n{}\n{}", self.field.label, self.field.id, self.help);
        match &self.field.kind {
            FieldKind::Number { unit } => {
                text.push('\n');
                text.push_str(unit);
            }
            FieldKind::Choice { options } => {
                for option in options {
                    text.push('\n');
                    text.push_str(&option.label);
                    text.push('\n');
                    text.push_str(&option.value);
                }
            }
        }
        for detail in self.details.values() {
            text.push('\n');
            text.push_str(detail);
        }
        text.to_lowercase()
    }
}

/// Detached facts from the original catalog, or a declared upstream choice.
pub type Lookup<'a> = dyn Fn(&str, &str) -> Result<Value, String> + 'a;

/// Give the host a field array and receive checked values. A transform must
/// call this exactly once, even for an empty form. The callback cannot escape.
pub type Resolve<'a> = Box<dyn FnOnce(Value) -> Result<Value, String> + 'a>;
type Transform = dyn Fn(Value, &Lookup<'_>, Resolve<'_>) -> Result<Value, String> + Send + Sync;

pub struct Compiler {
    id: String,
    title: String,
    revision: String,
    evaluate: Box<Transform>,
    reads: BTreeSet<String>,
    exports: BTreeSet<String>,
    rank: usize,
}

#[derive(Clone, Default)]
pub struct Compilers(Arc<BTreeMap<String, Compiler>>);

impl Compiler {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Attach a trusted native rule compiler. The input and result use the
    /// same capture, form and contribution schema as the external interface.
    /// Change version whenever code, preset data or semantics change. The
    /// host also records the declared reads in the replay identity.
    pub fn native(
        id: &str,
        title: &str,
        version: &str,
        reads: Vec<String>,
        evaluate: impl Fn(Value, &Lookup<'_>, Resolve<'_>) -> Result<Value, String>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, String> {
        if version.trim().is_empty() {
            return Err(format!("{id} 需要声明规则编译器的版本"));
        }
        let bytes = serde_json::to_vec(&("native-v1", id, title, version, &reads))
            .map_err(|e| e.to_string())?;
        Self::source(id.into(), title.into(), &bytes, reads, evaluate)
    }

    /// A snapshotted script. Include the complete manifest (including
    /// field permissions), source text and any other inputs in its revision.
    pub fn source(
        id: String,
        title: String,
        revision_inputs: &[u8],
        declared: Vec<String>,
        evaluate: impl Fn(Value, &Lookup<'_>, Resolve<'_>) -> Result<Value, String>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, String> {
        if id.is_empty()
            || id.len() > 128
            || id.contains(['/', '=', '\\'])
            || id.contains(|ch: char| ch.is_control() || ch.is_whitespace())
            || title.trim().is_empty()
            || title.len() > 256
            || title.contains(char::is_control)
        {
            return Err("需要有效的扩展 ID 和标题".into());
        }
        if revision_inputs.is_empty() {
            return Err(format!("{id} 需要提供版本输入"));
        }
        let mut reads = BTreeSet::new();
        for key in declared {
            if !reads.insert(key) {
                return Err(format!("{id} 的 reads 重复声明字段"));
            }
        }
        let revision = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(revision_inputs));
        Ok(Self {
            revision,
            id,
            title,
            evaluate: Box::new(evaluate),
            reads,
            exports: BTreeSet::new(),
            rank: 0,
        })
    }
}

impl Compilers {
    /// Public identities for capture commands and remote discovery. Never
    /// return an installation path, executable source or loader diagnostics.
    pub fn catalog(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|(id, compiler)| (id.clone(), compiler.title.clone()))
            .collect()
    }

    pub fn new(compilers: impl IntoIterator<Item = Compiler>) -> Result<Self, String> {
        let mut installed = BTreeMap::new();
        for compiler in compilers {
            let id = compiler.id.clone();
            if installed.insert(id.clone(), compiler).is_some() {
                return Err(format!("规则扩展 {id} 重复注册"));
            }
        }
        links::order(&mut installed)?;
        Ok(Self(Arc::new(installed)))
    }

    pub fn get(&self, id: &str) -> Option<&Compiler> {
        self.0.get(id)
    }

    /// Resolve all inputs on a private draft. Discard everything accumulated
    /// by append on error, including errors from unconsumed form changes.
    /// Materialize each input only as its transform runs. A large common
    /// capture header must not be duplicated for all installed providers.
    pub fn compile<S>(
        &self,
        sources: BTreeMap<String, S>,
        materialize: impl Fn(S) -> Value,
        lookup: &Lookup<'_>,
        changes: Vec<Change>,
        mut append: impl FnMut(&str, Value) -> Result<(), String>,
    ) -> Result<Vec<ProfileOption>, String> {
        let mut order = Vec::with_capacity(sources.len());
        for (id, source) in sources {
            let compiler = self
                .0
                .get(&id)
                .ok_or_else(|| format!("未安装 {id} 的规则扩展"))?;
            order.push((compiler, source));
        }
        order.sort_unstable_by_key(|(p, _)| p.rank);
        let mut shared = BTreeMap::new();
        let mut assembly = Assembly::default();
        let (fields, ()) = Fields::resolve(changes, |fields| {
            for (compiler, source) in order {
                crate::check_cancelled()?;
                let id = &compiler.id;
                compiler
                    .evaluate(materialize(source), lookup, &mut shared, |form| {
                        assembly.resolve(fields, id, form)
                    })
                    .and_then(|v| append(id, v))
                    .map_err(|message| Error::new("profile-error", message))?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        Ok(fields
            .into_iter()
            .zip(assembly.descriptions)
            .map(|(field, (captured, help, details))| ProfileOption {
                field,
                captured,
                help,
                details,
            })
            .collect())
    }
}

impl NumberSpec {
    fn resolve(&self, fields: &mut Fields, key: &str) -> Result<(String, Value), String> {
        if self.unit.trim().is_empty() || self.unit.contains(char::is_control) {
            return Err(format!("数字字段 {key} 缺少有效单位"));
        }
        let read = |n| Number::read(key, n).map_err(|e| e.to_string());
        let lo = self.min.as_ref().map(read).transpose()?.map(Number::value);
        let hi = self.max.as_ref().map(read).transpose()?.map(Number::value);
        if lo.zip(hi).is_some_and(|(a, b)| a > b) {
            return Err(format!("数字字段 {key} 下限高于上限"));
        }
        let check = |v: f64| {
            if let Some(min) = lo
                && v < min
            {
                return Err(format!("数字字段 {key} 不能低于 {min} {}", self.unit));
            }
            if let Some(max) = hi
                && v > max
            {
                return Err(format!("数字字段 {key} 不能高于 {max} {}", self.unit));
            }
            Ok(())
        };
        let mut value = read(&self.value)?;
        check(value.value())?;
        let captured = crate::number_text(value.value());
        value
            .edit(fields, key, &self.label, &self.unit)
            .map_err(|e| e.to_string())?;
        check(value.value())?;
        Ok((captured, value.into_json()))
    }
}

#[derive(Default)]
struct Assembly {
    descriptions: Vec<(String, String, BTreeMap<String, String>)>,
}

impl Assembly {
    fn resolve(
        &mut self,
        fields: &mut Fields,
        provider: &str,
        form: Value,
    ) -> Result<Value, String> {
        let Value::Array(specs) = form else {
            return Err(format!("扩展 {provider} 的表单需要字段数组"));
        };
        let mut values = serde_json::Map::new();
        for (index, raw) in specs.into_iter().enumerate() {
            let key = match raw.get("id").and_then(Value::as_str) {
                Some(id) if id.trim() != id || id.is_empty() || id.contains(char::is_control) => {
                    return Err(format!("扩展 {provider} 第 {} 个字段 id 无效", index + 1));
                }
                Some(id) => format!("{provider}/{id}"),
                None => {
                    return Err(format!(
                        "扩展 {provider} 第 {} 个字段缺少字符串 id",
                        index + 1
                    ));
                }
            };
            // The type of the captured value is the discriminant. Decode
            // only that variant so authors see the actual misspelled key.
            let field = match raw.get("value") {
                Some(Value::Number(_)) => metatorio_json::from_record(raw).map(FieldSpec::Number),
                Some(Value::String(_)) => metatorio_json::from_record(raw).map(FieldSpec::Choice),
                _ => return Err(format!("字段 {key} 需要数字或字符串 value")),
            }
            .map_err(|e| format!("字段 {key} 无效，{e}"))?;
            let mut details = BTreeMap::new();
            let (id, captured, help, value) = match field {
                FieldSpec::Choice(f) => {
                    if !f.options.iter().any(|o| o.value == f.value) {
                        return Err(format!("无效的字段或采集值 {key}"));
                    }
                    let mut value = f.value.clone();
                    let options = f
                        .options
                        .into_iter()
                        .map(|o| {
                            if !o.detail.is_empty() {
                                details.insert(o.value.clone(), o.detail);
                            }
                            Choice {
                                label: o.label,
                                value: o.value,
                            }
                        })
                        .collect();
                    fields
                        .choice(key, f.label, options, &mut value)
                        .map_err(|e| e.to_string())?;
                    (f.id, f.value, f.help, Value::String(value))
                }
                FieldSpec::Number(f) => {
                    let (captured, value) = f.resolve(fields, &key)?;
                    (f.id, captured, f.help, value)
                }
            };
            self.descriptions.push((captured, help, details));
            values.insert(id, value);
        }
        Ok(Value::Object(values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_choices_require_explicit_property_names() {
        let bad = Compiler::native("x", "X", "1", vec![], |_, _, resolve| {
            resolve(json!([{
                "id":"a","label":"A","value":"b",
                "options":[["b","B",""]]
            }]))
        })
        .unwrap();
        let installed = Compilers::new([bad]).unwrap();
        assert!(
            installed
                .compile(
                    BTreeMap::from([("x".into(), ())]),
                    |_| Value::Null,
                    &|_, _| unreachable!(),
                    vec![],
                    |_, _| unreachable!(),
                )
                .unwrap_err()
                .contains("x/a")
        );
    }
}
