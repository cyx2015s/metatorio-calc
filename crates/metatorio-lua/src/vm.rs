//! Shared VM limits and strict argument checks for explicitly installed scripts.

use crate::Lookup;
use crate::bridge::{Bridge, charge};
use metatorio_tasks::check_cancelled;
use mlua::{
    Error, HookTriggers, Lua, LuaOptions, MultiValue, Result, StdLib, Table, Value, VmState,
    chunk::ChunkMode,
};
use serde_json::Value as Json;
use std::cell::Cell;

pub(super) fn state() -> Result<Lua> {
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8,
        LuaOptions::default(),
    )?;
    lua.set_memory_limit(64 << 20)?;
    Ok(lua)
}

pub(super) fn validate(source: &str) -> Result<()> {
    state()?
        .load(source)
        .set_name("adapter")
        .set_mode(ChunkMode::Text)
        .into_function()?;
    Ok(())
}

// Only for explicitly trusted scripts. These guardrails limit accidental
// infinite loops and ambient authority, not the CPU cost of a C function.
pub(super) fn environment(lua: &Lua) -> Result<Table> {
    let env = lua.create_table()?;
    let globals = lua.globals();
    for name in [
        "assert", "error", "type", "tonumber", "tostring", "ipairs", "select", "math", "table",
        "string", "utf8",
    ] {
        env.raw_set(name, globals.raw_get::<Value>(name)?)?;
    }
    let math = env.raw_get::<Table>("math")?;
    math.raw_set("random", Value::Nil)?;
    math.raw_set("randomseed", Value::Nil)?;
    env.raw_get::<Table>("string")?
        .raw_set("dump", Value::Nil)?;
    let remaining = Cell::new(16_384u32);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(4096),
        move |_, _| {
            check_cancelled().map_err(Error::runtime)?;
            remaining.set(
                remaining
                    .get()
                    .checked_sub(1)
                    .ok_or_else(|| Error::runtime("Lua 计算超过指令预算"))?,
            );
            Ok(VmState::Continue)
        },
    )?;
    Ok(env)
}

/// A form and a catalog compiler have different entry points, but the
/// same read budget, lifetime, result contract and cancellation checks.
pub(super) fn run(
    id: &str,
    source: &str,
    lookup: &Lookup<'_>,
    invoke: impl FnOnce(&Lua, &Bridge, mlua::Function, Table, &mut usize) -> Result<MultiValue>,
) -> std::result::Result<Json, String> {
    let result = (|| {
        check_cancelled().map_err(Error::runtime)?;
        let lua = state()?;
        let env = environment(&lua)?;
        let api = lua.create_table()?;
        let bridge = Bridge::install(&lua, &api)?;
        lua.scope(|scope| {
            let mut left = 16 << 20;
            let encoder = &bridge;
            api.raw_set(
                "lookup",
                scope.create_function_mut(move |lua, args: MultiValue| {
                    check_cancelled().map_err(Error::runtime)?;
                    let mut args = Args(args);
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
            let script = lua
                .load(source)
                .set_name(id)
                .set_mode(ChunkMode::Text)
                .set_environment(env)
                .into_function()?;
            let mut left = 16 << 20;
            let mut output = invoke(&lua, &bridge, script, api, &mut left)?;
            if output.len() != 1 {
                return Err(Error::runtime("编译函数必须返回一个 JSON 值"));
            }
            check_cancelled().map_err(Error::runtime)?;
            bridge.output(output.pop_front().unwrap(), 0, &mut left)
        })
    })();
    result.map_err(|error| {
        let mut message = error.to_string();
        if message.len() > 4096 {
            message.truncate(message.floor_char_boundary(4096));
            message.push('…');
        }
        format!("{id} — {message}")
    })
}

pub(super) struct Args(pub MultiValue);

impl Args {
    pub fn text(&mut self, left: &mut usize) -> Result<String> {
        let Some(Value::String(v)) = self.0.pop_front() else {
            return Err(Error::runtime("需要 UTF-8 字符串参数"));
        };
        charge(left, v.as_bytes().len())?;
        Ok(v.to_str()?.to_owned())
    }

    pub fn number(&mut self) -> Result<f64> {
        match self.0.pop_front() {
            Some(Value::Integer(i)) if (i as f64) as i128 == i as i128 => Ok(i as f64),
            Some(Value::Number(n)) if n.is_finite() => Ok(n),
            _ => Err(Error::runtime("需要可表示为有限 f64 的数值参数")),
        }
    }
}
