//! JSON has two empty containers and a null. Lua has one empty table and
//! assigning nil removes the key. Carry the distinction through the VM.
use metatorio_json::MAX_DEPTH;
use mlua::{Error, Lua, MultiValue, Result, Table, Value};
use serde_json::{Map, Value as Json};

pub(super) struct Bridge {
    array: Table,
}

impl Bridge {
    pub fn install(lua: &Lua, api: &Table) -> Result<Self> {
        let array = lua.create_table()?;
        api.raw_set("null", Value::NULL)?;
        let tag = array.clone();
        api.raw_set(
            "array",
            lua.create_function(move |lua, mut args: MultiValue| {
                // Allow the Lua constructor idiom api.array{a,b}. Only
                // explicitly tagged tables can cross as JSON arrays. The
                // output bridge still rejects holes and non-index keys.
                let result = match (args.pop_front(), args.pop_front()) {
                    (None, None) => lua.create_table()?,
                    (Some(Value::Table(t)), None) if t.metatable().is_none() => t,
                    _ => return Err(Error::runtime("请使用 array() 或 array{...}")),
                };
                result.set_metatable(Some(tag.clone()))?;
                Ok(result)
            })?,
        )?;
        let tag = array.clone();
        api.raw_set(
            "kind",
            lua.create_function(move |_, v: Value| {
                Ok(match v {
                    Value::Table(t) if t.metatable().as_ref() == Some(&tag) => "array",
                    Value::Table(_) => "object",
                    _ if v.is_null() => "null",
                    Value::Integer(_) => "number",
                    _ => v.type_name(),
                })
            })?,
        )?;
        // Object order is not a game property. Do not expose the VM's
        // randomized table iteration order to a candidate enumerator.
        let tag = array.clone();
        api.raw_set(
            "keys",
            lua.create_function(move |lua, t: Table| {
                if t.metatable().as_ref() == Some(&tag) {
                    return Err(Error::runtime("keys() 需要对象，数组请用 ipairs"));
                }
                let mut names = Vec::new();
                for pair in t.pairs::<Value, Value>() {
                    let (Value::String(key), _) = pair? else {
                        return Err(Error::runtime("keys() 需要字符串键对象"));
                    };
                    names.push(key.to_str()?.to_owned());
                }
                names.sort_unstable();
                let names = lua.create_sequence_from(names)?;
                names.set_metatable(Some(tag.clone()))?;
                Ok(names)
            })?,
        )?;
        Ok(Self { array })
    }

    pub fn object(&self, lua: &Lua, entries: serde_json::Map<String, Json>) -> Result<Table> {
        let t = lua.create_table_with_capacity(0, entries.len())?;
        for (k, v) in entries {
            t.raw_set(k, self.input(lua, v)?)?;
        }
        Ok(t)
    }

    pub fn input(&self, lua: &Lua, value: Json) -> Result<Value> {
        Ok(match value {
            Json::String(s) => Value::String(lua.create_string(s)?),
            Json::Null => Value::NULL,
            Json::Bool(b) => Value::Boolean(b),
            Json::Number(n) => match n.as_i64() {
                Some(i) => Value::Integer(i),
                // Host lookups and lazy rows can supply u64 IDs directly.
                // as_f64() would silently alias adjacent IDs above i64::MAX.
                None if n.is_f64() => {
                    Value::Number(n.as_f64().ok_or_else(|| Error::runtime("无效浮点数"))?)
                }
                None => {
                    return Err(Error::runtime(
                        "Lua 整数超出 i64 范围，请用字符串传递大整数 ID",
                    ));
                }
            },
            Json::Object(entries) => Value::Table(self.object(lua, entries)?),
            Json::Array(entries) => {
                let t = lua.create_table_with_capacity(entries.len(), 0)?;
                t.set_metatable(Some(self.array.clone()))?;
                for (i, value) in entries.into_iter().enumerate() {
                    t.raw_set(i + 1, self.input(lua, value)?)?;
                }
                Value::Table(t)
            }
        })
    }

    pub(super) fn output(&self, value: Value, depth: usize, left: &mut usize) -> Result<Json> {
        if depth > MAX_DEPTH {
            return Err(Error::runtime("导出数据含循环或嵌套过深"));
        }
        charge(left, 64)?;
        Ok(match value {
            Value::Boolean(b) => Json::Bool(b),
            Value::Integer(i) => i.into(),
            Value::Number(n) if n.is_finite() => n.into(),
            Value::String(s) => {
                charge(left, s.as_bytes().len())?;
                Json::String(s.to_str()?.to_owned())
            }
            Value::Table(t) if t.metatable().as_ref() == Some(&self.array) => {
                let len = t.raw_len();
                let mut count = 0;
                for pair in t.pairs::<Value, Value>() {
                    match pair?.0 {
                        Value::Integer(i) if i > 0 && i as u64 <= len as u64 => count += 1,
                        _ => return Err(Error::runtime("导出数组必须从 1 连续编号且无额外字段")),
                    }
                }
                if count != len {
                    return Err(Error::runtime("导出数组不能有空洞"));
                }
                Json::Array(
                    (1..=len)
                        .map(|i| self.output(t.raw_get(i)?, depth + 1, left))
                        .collect::<Result<_>>()?,
                )
            }
            Value::Table(t) => {
                let mut map = Map::new();
                for pair in t.pairs::<Value, Value>() {
                    let (Value::String(key), v) = pair? else {
                        return Err(Error::runtime("导出对象需要字符串键，列表请用 array()"));
                    };
                    charge(left, key.as_bytes().len())?;
                    map.insert(key.to_str()?.to_owned(), self.output(v, depth + 1, left)?);
                }
                Json::Object(map)
            }
            _ if value.is_null() => Json::Null,
            _ => return Err(Error::runtime("导出值无法表示为 JSON")),
        })
    }
}

pub(super) fn charge(left: &mut usize, size: usize) -> Result<()> {
    *left = left
        .checked_sub(size)
        .ok_or_else(|| Error::runtime("Lua 扩展输出超出容量限制"))?;
    Ok(())
}

/// Held only until this request ends. The program cannot call Lua during
/// pricing or optimization. Export receives a copy of the final balances.
#[cfg(feature = "activities")]
pub(super) struct Exporter {
    pub function: mlua::Function,
    pub bridge: Bridge,
    pub lua: Lua,
}

#[cfg(feature = "activities")]
impl Exporter {
    pub fn render(self, plan: &metatorio_solver::activities::Plan<String, String>) -> Result<Json> {
        let view = self.lua.create_table()?;
        view.raw_set("cost", plan.cost)?;
        view.raw_set(
            "amounts",
            self.lua
                .create_table_from(plan.amounts.iter().map(|(k, v)| (k.as_str(), *v)))?,
        )?;
        view.raw_set(
            "totals",
            self.lua
                .create_table_from(plan.totals.iter().map(|(k, v)| (k.as_str(), *v)))?,
        )?;
        view.raw_set(
            "method",
            if plan.column_generation {
                "column-generation"
            } else {
                "full"
            },
        )?;
        view.raw_set("solver", plan.solver.as_str())?;
        let mut result = self.function.call::<MultiValue>(view)?;
        if result.len() != 1 {
            return Err(Error::runtime("导出函数必须返回一个 JSON 值"));
        }
        self.bridge
            .output(result.pop_front().unwrap(), 0, &mut (16 << 20))
    }
}
