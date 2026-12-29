//! Dependencies are manifest strings, not static ECS slot IDs. Link them
//! once, before any transform runs. Each edge authorizes exactly one scalar.
use super::{BTreeMap, BTreeSet, Compiler, Lookup, Value};
use std::cell::Cell;

pub(super) fn order(installed: &mut BTreeMap<String, Compiler>) -> Result<(), String> {
    let mut ready = BTreeSet::new();
    let mut pending = BTreeMap::new();
    let mut readers = BTreeMap::<String, Vec<(String, String)>>::new();
    for (id, compiler) in installed.iter() {
        if compiler.reads.is_empty() {
            ready.insert(id.clone());
        } else {
            pending.insert(id.clone(), compiler.reads.len());
        }
        for key in &compiler.reads {
            let (owner, field) = key
                .split_once('/')
                .ok_or_else(|| format!("{id} 的 reads 需要提供者/字段，收到 {key:?}"))?;
            if !installed.contains_key(owner) {
                return Err(format!("{id} 读取 {key} 需要安装 {owner}"));
            }
            if field.is_empty()
                || field.trim() != field
                || field.contains('=')
                || field.contains(char::is_control)
            {
                return Err(format!("{id} 的 reads 字段无效 {key:?}"));
            }
            readers
                .entry(owner.to_owned())
                .or_default()
                .push((id.clone(), key.clone()));
        }
    }

    // Break ties by ID, as in captures without any declarations.
    for rank in 0..installed.len() {
        let id = ready
            .pop_first()
            .ok_or_else(|| format!("规则扩展字段依赖成环，未能处理 {:?}", pending.keys()))?;
        let producer = installed.get_mut(&id).expect("registered producer");
        producer.rank = rank;
        for (consumer, key) in readers.remove(&id).unwrap_or_default() {
            producer.exports.insert(key);
            let remaining = pending.get_mut(&consumer).expect("registered consumer");
            *remaining -= 1;
            if *remaining == 0 {
                pending.remove(&consumer);
                ready.insert(consumer);
            }
        }
    }
    Ok(())
}

impl Compiler {
    pub(super) fn evaluate(
        &self,
        source: Value,
        lookup: &Lookup<'_>,
        shared: &mut BTreeMap<String, Value>,
        resolve: impl FnOnce(Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let id = &self.id;
        // The input must include every dependency, even if this particular
        // choice would not reach the lookup in the script.
        for key in &self.reads {
            if !shared.contains_key(key) {
                return Err(format!("{id} 所需的采集来源或字段 {key} 缺失"));
            }
        }
        let compiling = Cell::new(false);
        let query = |table: &str, key: &str| {
            if table != "choice" {
                return lookup(table, key);
            }
            if !compiling.get() {
                return Err(format!("{id} 只能在编译阶段读取其他来源的选择"));
            }
            if !self.reads.contains(key) {
                return Err(format!("{id} 未在 reads 声明字段 {key}"));
            }
            Ok(shared[key].clone())
        };
        let mut export = Vec::new();
        let result = (self.evaluate)(
            source,
            &query,
            Box::new(|form| {
                let values = resolve(form)?;
                for key in &self.exports {
                    let (_, field) = key.split_once('/').expect("validated read");
                    if let Some(value) = values.get(field) {
                        export.push((key.clone(), value.clone()));
                    }
                }
                compiling.set(true);
                Ok(values)
            }),
        )?;
        // A native provider could skip resolve or swallow its error. Neither
        // path may publish fields, choices or a partial set of rules.
        if !compiling.get() {
            return Err(format!("{id} 没有成功校验表单"));
        }
        shared.extend(export);
        Ok(result)
    }
}
