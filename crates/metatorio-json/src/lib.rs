//! Preserve JSON value types at extension boundaries. Serde's
//! ordinary Value decoder keeps the last duplicate key, can round out-of-range
//! integer IDs, and can turn a very small, nonzero rate into zero.
mod records;
use serde::de::{self, Deserializer, Error, MapAccess, SeqAccess};
use serde_json::{Map, Value, value::RawValue};
use std::fmt;

/// Require every key in a nested value to be consumed by the actual decoder.
/// Use this for request fields whose types must stay tolerant in old saves.
/// Deserialize from the original input to retain duplicate checks and paths.
pub fn reject_unknown<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    let mut unknown = None;
    let value = serde_ignored::deserialize(d, |path| {
        unknown.get_or_insert_with(|| path.to_string());
    })?;
    match unknown {
        Some(path) => Err(D::Error::custom(format!("输入含未知字段 {path}"))),
        None => Ok(value),
    }
}

/// Decode a numeric token already delimited by a JSON parser. Use this
/// before conversion to a JSON value, which can lose a very small rate.
pub fn parse_number(token: &str) -> Result<f64, String> {
    let value = token.parse::<f64>().map_err(|e| e.to_string())?;
    if !value.is_finite() {
        return Err("数字超出有限 f64 范围".into());
    }
    if value == 0. {
        let mantissa = token.split(['e', 'E']).next().unwrap_or_default();
        if mantissa.bytes().any(|c| matches!(c, b'1'..=b'9')) {
            return Err("非零数字下溢为零".into());
        }
    }
    Ok(value)
}

pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy)]
enum Integers {
    Signed,
    Native,
}

/// Parse signed integers and finite floats, suitable for Lua. Reject
/// duplicates and nonzero underflow.
pub fn parse(input: &str) -> serde_json::Result<Value> {
    value(serde_json::from_str(input)?, 0, Integers::Signed)
}

/// Same checks as [parse], but a typed Rust command may also address a
/// native file ID anywhere in the u64 range. Never round via f64.
pub fn parse_native(input: &str) -> serde_json::Result<Value> {
    value(serde_json::from_str(input)?, 0, Integers::Native)
}

fn value(raw: &RawValue, depth: usize, integers: Integers) -> serde_json::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(serde_json::Error::custom("原生文档嵌套过深"));
    }
    let token = raw.get();
    match token.as_bytes()[0] {
        b'{' | b'[' => {
            serde_json::Deserializer::from_str(token).deserialize_any(Container(depth, integers))
        }
        b'-' | b'0'..=b'9' if token.contains(['.', 'e', 'E']) => parse_number(token)
            .map(Value::from)
            .map_err(serde_json::Error::custom),
        b'0'..=b'9' if matches!(integers, Integers::Native) => {
            token.parse::<u64>().map(Value::from).map_err(|_| {
                serde_json::Error::custom("整数字面量超出 u64 范围，请用字符串保存大整数 ID")
            })
        }
        b'-' | b'0'..=b'9' => token.parse::<i64>().map(Value::from).map_err(|_| {
            serde_json::Error::custom("整数字面量超出 i64 范围，请用字符串保存大整数 ID")
        }),
        _ => serde_json::from_str(token),
    }
}

struct Container(usize, Integers);

impl<'de> de::Visitor<'de> for Container {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON array or object")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        let mut values = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(M::Error::custom(format!("重复字段 {key:?}")));
            }
            let raw = map.next_value::<&RawValue>()?;
            values.insert(
                key,
                value(raw, self.0 + 1, self.1).map_err(M::Error::custom)?,
            );
        }
        Ok(Value::Object(values))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Value, S::Error> {
        let mut values = Vec::new();
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            values.push(value(raw, self.0 + 1, self.1).map_err(S::Error::custom)?);
        }
        Ok(Value::Array(values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_and_script_inputs_only_differ_on_large_unsigned_integers() {
        let raw = r#"{"ids":[-9223372036854775808,18446744073709551615]}"#;
        assert!(parse(raw).is_err());
        let ids = parse_native(raw).unwrap();
        assert_eq!(ids["ids"][0].as_i64(), Some(i64::MIN));
        assert_eq!(ids["ids"][1].as_u64(), Some(u64::MAX));
        assert_eq!(ids.to_string(), raw);
        for bad in [
            "18446744073709551616",
            "-9223372036854775809",
            "[1e-400]",
            r#"{"a":1,"a":2}"#,
        ] {
            assert!(parse_native(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn invalid_values_never_reach_the_adapter_or_editor() {
        for invalid in [
            r#"{"items":[{"a":2,"\u0061":3}]}"#,
            r#"{"items":[{"rate":1e-400}]}"#,
            "9223372036854775808",
            "-9223372036854775809",
            "1e400",
            "[00]",
            "{}{}",
            "",
            &format!("{}0{}", "[".repeat(65), "]".repeat(65)),
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        let v = parse(r#"{"💧":[0e-400,null,false,9223372036854775807,1.5]}"#).unwrap();
        assert_eq!(v["💧"][3].as_i64(), Some(i64::MAX));
        assert_eq!(v["💧"][4].as_f64(), Some(1.5));
    }
}
