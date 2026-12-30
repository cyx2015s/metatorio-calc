//! 宽松反序列化：容忍 Lua→JSON 导出的不严格类型。
//!
//! 背景（游戏数据的事实）：
//! - Lua 的 `15/4 = 3.75` 会被 mod 直接放进期望整数的字段（类型转换不规范），
//!   导出 JSON 为浮点；游戏引擎的实际行为是**向 0 舍入**（truncation）。
//!   serde 默认拒绝 float→int，必须在这里兜底。
//! - Lua 的空 table `{}` 既是空 map 也是空 list，导出为 `{}`（空 object），
//!   期望 `Vec<T>` 的字段会收到空 map —— 视为空 Vec。
//!
//! # 用法（serde `deserialize_with` 按字面量替换，可填泛型函数路径）
//!
//! 生成器在字段上输出（无需任何辅助函数）：
//! ```ignore
//! #[serde(deserialize_with = "crate::lenient::de_int::<u16, _>")]
//! pub count: u16,
//! #[serde(deserialize_with = "crate::lenient::de_vec_lenient::<String, _>")]
//! pub flags: Vec<String>,
//! ```

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde::de::{Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

// ── 整数（float → 向 0 舍入）──────────────────────────────────────

/// 宽松整数类型：从整数/浮点转换（浮点向 0 舍入），与游戏引擎一致。
pub trait LenientInt: Sized {
    fn from_i64(v: i64) -> Self;
    fn from_u64(v: u64) -> Self;
    fn from_f64(v: f64) -> Self;
}

macro_rules! impl_lenient_int {
    ($($t:ty),*) => {
        $(impl LenientInt for $t {
            fn from_i64(v: i64) -> Self { (v as i128).clamp(<$t>::MIN as i128, <$t>::MAX as i128) as $t }
            fn from_u64(v: u64) -> Self { v.min(<$t>::MAX as u64) as $t }
            fn from_f64(v: f64) -> Self { v.trunc() as $t }
        })*
    };
}
impl_lenient_int!(u8, u16, u32, u64, i8, i16, i32, i64);

/// 宽松整数：接受整数与浮点（浮点向 0 舍入）。
///
/// `#[serde(deserialize_with = "crate::lenient::de_int::<u16, _>")]`
pub fn de_int<'de, T: LenientInt, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
    struct V<T>(PhantomData<T>);
    impl<'de, T: LenientInt> Visitor<'de> for V<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("一个整数（浮点会被截断到零）")
        }
        fn visit_i64<E: Error>(self, v: i64) -> Result<T, E> {
            Ok(T::from_i64(v))
        }
        fn visit_u64<E: Error>(self, v: u64) -> Result<T, E> {
            Ok(T::from_u64(v))
        }
        fn visit_f64<E: Error>(self, v: f64) -> Result<T, E> {
            Ok(T::from_f64(v))
        }
    }
    d.deserialize_any(V(PhantomData))
}

/// 可选的宽松整数。
///
/// `#[serde(deserialize_with = "crate::lenient::de_opt_int::<u16, _>")]`
pub fn de_opt_int<'de, T: LenientInt, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Ok(de_int(Value::deserialize(d)?).ok())
}

/// 先消费完整 JSON 值，再回退，避免错误类型的嵌套表干扰下一个字段。
pub fn de_scalar_or<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    d: D,
    fallback: impl FnOnce() -> T,
) -> Result<T, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).unwrap_or_else(|_| fallback()))
}

pub fn de_scalar<'de, T: DeserializeOwned + Default, D: Deserializer<'de>>(
    d: D,
) -> Result<T, D::Error> {
    de_scalar_or(d, T::default)
}

/// 仅产能上限接受 math.huge 的导出表示，不把无穷传给一般的速率或成本字段。
pub fn de_productivity_cap<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let value = Value::deserialize(d)?;
    if value == "inf" {
        return Ok(f64::INFINITY);
    }
    // Factorio requires a nonnegative cap. A negative upper bound would
    // also make the shared [0, cap] clamp panic during machine ranking.
    value
        .as_f64()
        .filter(|cap| cap.is_finite() && *cap >= 0.)
        .ok_or_else(|| Error::custom("maximum_productivity 必须是非负数或 \"inf\""))
}

// ── Vec（空 map → 空 Vec）────────────────────────────────────────

/// 宽松 Vec：接受序列，也接受空 map（Lua 空 table 导出 `{}`）。
/// 元素用标准反序列化（适用于 String/struct/Value 等元素）。
///
/// `#[serde(deserialize_with = "crate::lenient::de_vec_lenient::<String, _>")]`
pub fn de_vec_lenient<'de, T: serde::Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct V<T>(PhantomData<T>);
    impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for V<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("一个数组，或空 map（Lua 空表）")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut out = Vec::new();
            while let Some(v) = seq.next_element::<T>()? {
                out.push(v);
            }
            Ok(out)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
            if map.next_key::<IgnoredAny>()?.is_none() {
                Ok(Vec::new())
            } else {
                Err(A::Error::custom(
                    "期望空 map（Lua 空表）或数组，实际拿到非空 map",
                ))
            }
        }
    }
    d.deserialize_any(V(PhantomData))
}

/// 可选的宽松 Vec。
///
/// `#[serde(deserialize_with = "crate::lenient::de_opt_vec_lenient::<String, _>")]`
pub fn de_opt_vec_lenient<'de, T: serde::Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<T>>, D::Error> {
    struct V<T>(PhantomData<T>);
    impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for V<T> {
        type Value = Option<Vec<T>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("一个可选数组，或空 map（Lua 空表）")
        }
        fn visit_unit<E: Error>(self) -> Result<Option<Vec<T>>, E> {
            Ok(None)
        }
        fn visit_none<E: Error>(self) -> Result<Option<Vec<T>>, E> {
            Ok(None)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Option<Vec<T>>, D2::Error> {
            de_vec_lenient(d).map(Some)
        }
    }
    d.deserialize_option(V(PhantomData))
}

/// 宽松整数 Vec：空 map → 空 Vec；元素用宽松整数（float → 向 0 舍入）。
///
/// `#[serde(deserialize_with = "crate::lenient::de_vec_int::<u16, _>")]`
pub fn de_vec_int<'de, T: LenientInt, D: Deserializer<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(de_vec_lenient::<Int<T>, _>(d)?
        .into_iter()
        .map(|v| v.0)
        .collect())
}

/// 数组、字典与科技包元组共用同一种整数叶子，外部类型保持不变。
#[derive(Deserialize)]
#[serde(transparent, bound(deserialize = "T: LenientInt"))]
struct Int<T>(#[serde(deserialize_with = "de_int")] T);

pub fn de_named_counts<'de, T: LenientInt, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<(String, T)>, D::Error> {
    Ok(de_vec_lenient::<(String, Int<T>), _>(d)?
        .into_iter()
        .map(|(name, n)| (name, n.0))
        .collect())
}

pub fn de_int_map<'de, T: LenientInt, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    let Value::Object(map) = Value::deserialize(d)? else {
        return Ok(BTreeMap::new());
    };
    Ok(map
        .into_iter()
        .filter_map(|(key, value)| de_int(value).ok().map(|n| (key, n)))
        .collect())
}

pub fn de_opt_vec_int<'de, T: LenientInt, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<T>>, D::Error> {
    struct V<T>(PhantomData<T>);
    impl<'de, T: LenientInt> Visitor<'de> for V<T> {
        type Value = Option<Vec<T>>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("一个可选的整数数组，或空 map")
        }
        fn visit_unit<E: Error>(self) -> Result<Option<Vec<T>>, E> {
            Ok(None)
        }
        fn visit_none<E: Error>(self) -> Result<Option<Vec<T>>, E> {
            Ok(None)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Option<Vec<T>>, D2::Error> {
            de_vec_int(d).map(Some)
        }
    }
    d.deserialize_option(V(PhantomData))
}

/// 游戏已验证实际使用的表。残留的非对象值视作缺省，真实对象仍逐字段解析。
pub fn de_opt_struct_lenient<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    let value = Value::deserialize(d)?;
    if !value.is_object() {
        return Ok(None);
    }
    T::deserialize(value).map(Some).map_err(Error::custom)
}

/// 在反序列化前选择变体，不能用 Vec::is_empty 判定，也不能在多项解析失败时回退。
pub(crate) enum Alternative<T, N> {
    Multiple(Vec<T>),
    Single {
        name: Option<String>,
        extra: Option<N>,
    },
}

impl<T: DeserializeOwned, N: LenientInt> Alternative<T, N> {
    pub(crate) fn take(
        value: &mut Value,
        plural: &str,
        single: &str,
        extra: &str,
    ) -> serde_json::Result<Self> {
        let Some(map) = value.as_object_mut() else {
            return Err(Error::custom("原型字段组应为对象"));
        };
        let name = map.remove(single);
        let extra = map.remove(extra);
        if let Some(items) = map.remove(plural) {
            return de_vec_lenient(items).map(Self::Multiple);
        }
        Ok(Self::Single {
            name: name.and_then(|v| String::deserialize(v).ok()),
            extra: extra.and_then(|v| de_int(v).ok()),
        })
    }
}

/// 使用 serde 的 remote 派生保留字段默认值和现有的平铺格式。
macro_rules! alternatives {
    // Factorio's result/count is shorthand for one fixed item product.
    // Keep the distinction between "no results field" and "empty results".
    (@single MinableProperties, $parsed:ident, $name:ident, $count:ident, $single:ident, $extra:ident) => {
        if let Some(name) = $name {
            let count: Option<u16> = $count;
            $parsed.results.push(crate::types::Product::Item(crate::types::ItemProduct {
                name,
                amount: Some(count.unwrap_or(1)),
                affected_by_quality: true,
                ..Default::default()
            }));
        }
    };
    (@single $ty:ident, $parsed:ident, $name:ident, $value:ident, $single:ident, $extra:ident) => {
        $parsed.$single = $name;
        $parsed.$extra = $value;
    };
    ($ty:ident, $plural:ident, $single:ident, $extra:ident) => {
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let mut value = serde_json::Value::deserialize(d)?;
                use crate::lenient::Alternative;
                let variant = Alternative::take(
                    &mut value,
                    stringify!($plural),
                    stringify!($single),
                    stringify!($extra),
                )
                .map_err(serde::de::Error::custom)?;
                let mut parsed = Self::deserialize(value).map_err(serde::de::Error::custom)?;
                match variant {
                    Alternative::Multiple(items) => parsed.$plural = items,
                    Alternative::Single { name, extra } => {
                        crate::lenient::alternatives!(@single $ty, parsed, name, extra, $single, $extra);
                    }
                }
                Ok(parsed)
            }
        }
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                Self::serialize(self, s)
            }
        }
    };
}
pub(crate) use alternatives;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_truncates_toward_zero() {
        assert_eq!(de_int::<u16, _>(serde_json::Value::from(2.75)).unwrap(), 2);
        assert_eq!(de_int::<u16, _>(serde_json::Value::from(-2.75)).unwrap(), 0);
        assert_eq!(
            de_int::<i16, _>(serde_json::Value::from(-2.75)).unwrap(),
            -2
        );
        assert_eq!(de_int::<u16, _>(serde_json::Value::from(7)).unwrap(), 7);
    }

    #[test]
    fn integer_accepts_plain_and_float() {
        assert_eq!(
            de_int::<u32, _>(serde_json::Value::from(15u32)).unwrap(),
            15
        );
        assert_eq!(de_int::<u32, _>(serde_json::Value::from(15.0)).unwrap(), 15);
        // 15/4 = 3.75（mod 常见的不规范写法）
        assert_eq!(de_int::<u32, _>(serde_json::Value::from(3.75)).unwrap(), 3);
    }

    #[test]
    fn opt_handles_null() {
        assert_eq!(de_opt_int::<u16, _>(serde_json::Value::Null).unwrap(), None);
        assert_eq!(
            de_opt_int::<u16, _>(serde_json::Value::from(2.75)).unwrap(),
            Some(2)
        );
    }

    #[test]
    fn empty_map_becomes_empty_vec() {
        assert_eq!(
            de_vec_lenient::<u16, _>(serde_json::Value::Object(Default::default())).unwrap(),
            Vec::<u16>::new()
        );
        assert_eq!(
            de_opt_vec_lenient::<u16, _>(serde_json::Value::Object(Default::default())).unwrap(),
            Some(Vec::new())
        );
        assert_eq!(
            de_opt_vec_lenient::<u16, _>(serde_json::Value::Null).unwrap(),
            None
        );
    }

    #[test]
    fn vec_lenient_parses_sequence() {
        assert_eq!(
            de_vec_lenient::<String, _>(serde_json::Value::Array(vec!["a".into(), "b".into()]))
                .unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn vec_int_truncates_elements() {
        assert_eq!(
            de_vec_int::<u16, _>(serde_json::Value::Array(vec![1.0.into(), 2.75.into()])).unwrap(),
            vec![1, 2]
        );
        // 空 map → 空 Vec（整数元素同样兼容 Lua 空表）
        assert_eq!(
            de_vec_int::<u16, _>(serde_json::Value::Object(Default::default())).unwrap(),
            Vec::<u16>::new()
        );
    }

    /// 验证 serde `deserialize_with` 字面量可填裸泛型函数路径
    /// （泛型参数由字段类型统一化推断，无需 turbofish）。
    #[test]
    fn serde_deserialize_with_generic_path() {
        #[derive(serde::Deserialize, Debug)]
        struct Sample {
            #[serde(deserialize_with = "crate::lenient::de_int")]
            count: u16,
            #[serde(deserialize_with = "crate::lenient::de_opt_vec_lenient")]
            names: Option<Vec<String>>,
            #[serde(deserialize_with = "crate::lenient::de_vec_int")]
            amounts: Vec<i32>,
            #[serde(deserialize_with = "crate::lenient::de_opt_struct_lenient")]
            limits: Option<Limits>,
        }
        let s: Sample = serde_json::from_str(
            r#"{"count": 3.75, "names": {}, "amounts": [1.9, -2.9], "limits": 0}"#,
        )
        .unwrap();
        assert_eq!(s.count, 3);
        assert_eq!(s.names, Some(vec![]));
        assert_eq!(s.amounts, vec![1, -2]);
        assert!(s.limits.is_none());
    }

    #[derive(serde::Deserialize, Debug, Default)]
    #[serde(default)]
    struct Limits {
        low: f64,
        high: f64,
    }

    fn parse_limits(json: &str) -> Result<Option<Limits>, serde_json::Error> {
        #[derive(serde::Deserialize, Debug, Default)]
        #[serde(default)]
        struct Holder {
            #[serde(deserialize_with = "crate::lenient::de_opt_struct_lenient")]
            limits: Option<Limits>,
        }
        serde_json::from_str::<Holder>(json).map(|h| h.limits)
    }

    /// 真实样本：mod 写 `effect_receiver = 0` 表示「关掉这个可选表」。
    #[test]
    fn zero_false_and_null_all_mean_unset() {
        assert!(parse_limits(r#"{"limits": 0}"#).unwrap().is_none());
        assert!(parse_limits(r#"{"limits": 0.0}"#).unwrap().is_none());
        assert!(parse_limits(r#"{"limits": false}"#).unwrap().is_none());
        assert!(parse_limits(r#"{"limits": null}"#).unwrap().is_none());
        assert!(parse_limits(r#"{}"#).unwrap().is_none());
        // 空表是「设置了一个空表」，不是「未设置」
        let empty = parse_limits(r#"{"limits": {}}"#).unwrap().unwrap();
        assert_eq!((empty.low, empty.high), (0.0, 0.0));
    }

    #[test]
    fn real_table_is_still_parsed() {
        let limits = parse_limits(r#"{"limits": {"low": -0.8, "high": 1000}}"#)
            .unwrap()
            .expect("表应被解析为 Some");
        assert_eq!((limits.low, limits.high), (-0.8, 1000.0));
    }

    #[test]
    fn non_table_values_are_unset() {
        for json in [
            r#"{"limits": 5}"#,
            r#"{"limits": true}"#,
            r#"{"limits": "x"}"#,
            r#"{"limits": [1, 2]}"#,
        ] {
            assert!(parse_limits(json).unwrap().is_none(), "{json}");
        }
    }
}
