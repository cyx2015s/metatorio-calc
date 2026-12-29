//! JSON commands use named records. Serde normally also accepts the fields
//! of a struct as a positional array, e.g. [true,null] for an authorization
//! flag and an optional solver. Only change deserialize_struct, including
//! inside containers. Keep the plugin's own tuple, map key and enum decoders.
use serde::de::{
    DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};
use std::{convert::identity, fmt};

/// Decode named records without accepting positional structs or silently
/// dropping fields unknown to a plugin. Native integer widths are preserved.
pub fn parse_record<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    let value = crate::parse_native(raw).map_err(|e| e.to_string())?;
    from_record(value)
}

/// Apply the same rules to a deferred extension payload in a checked document.
pub fn from_record<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, String> {
    crate::reject_unknown(Named(value)).map_err(|e| e.to_string())
}

struct Named<T>(T);

macro_rules! delegate {
    ($wrap:ident; $($method:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, $($arg: $ty,)* v: V) -> Result<V::Value, D::Error> {
                self.0.$method($($arg,)* $wrap(v))
            }
        )*
    };
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Named<D> {
    type Error = D::Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.deserialize_map(Named(visitor))
    }

    // Untagged/opaque data requested via deserialize_any is interpreted by
    // the plugin itself. Never infer a record from an array's contents.
    delegate!(identity;
        deserialize_any(), deserialize_bool(), deserialize_char(), deserialize_str(),
        deserialize_string(), deserialize_bytes(), deserialize_byte_buf(), deserialize_i8(),
        deserialize_i16(), deserialize_i32(), deserialize_i64(), deserialize_i128(),
        deserialize_u8(), deserialize_u16(), deserialize_u32(), deserialize_u64(),
        deserialize_u128(), deserialize_f32(), deserialize_f64(), deserialize_unit(),
        deserialize_unit_struct(name: &'static str), deserialize_identifier(), deserialize_ignored_any(),
    );
    delegate!(Named;
        deserialize_option(), deserialize_seq(), deserialize_map(), deserialize_tuple(len: usize),
        deserialize_tuple_struct(name: &'static str, len: usize),
        deserialize_newtype_struct(name: &'static str),
        deserialize_enum(name: &'static str, variants: &'static [&'static str]),
    );
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Named<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_some(Named(d))
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_newtype_struct(Named(d))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<V::Value, A::Error> {
        self.0.visit_seq(Named(seq))
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(Named(map))
    }
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<V::Value, A::Error> {
        self.0.visit_enum(Named(data))
    }
}

impl<'de, T: DeserializeSeed<'de>> DeserializeSeed<'de> for Named<T> {
    type Value = T::Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        self.0.deserialize(Named(d))
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Named<A> {
    type Error = A::Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        self.0.next_element_seed(Named(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Named<A> {
    type Error = A::Error;
    fn next_key_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        self.0.next_key_seed(seed)
    }
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, A::Error> {
        self.0.next_value_seed(Named(seed))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for Named<A> {
    type Error = A::Error;
    type Variant = Named<A::Variant>;
    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, Self::Variant), A::Error> {
        self.0
            .variant_seed(seed)
            .map(|(id, variant)| (id, Named(variant)))
    }
}

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for Named<A> {
    type Error = A::Error;
    fn unit_variant(self) -> Result<(), A::Error> {
        self.0.unit_variant()
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, A::Error> {
        self.0.newtype_variant_seed(Named(seed))
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, A::Error> {
        self.0.tuple_variant(len, Named(v))
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, A::Error> {
        self.0.struct_variant(fields, Named(v))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_record as arguments;
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Debug, Deserialize, Serialize)]
    struct Fee {
        amount: u64,
    }

    #[derive(Debug, Deserialize, Serialize)]
    #[serde(untagged)]
    enum Selector {
        Name(String),
        Bounds([u16; 2]),
    }

    #[derive(Debug, Deserialize, Serialize)]
    enum Request {
        Quote(Option<Fee>),
        Batch(BTreeMap<u16, Vec<(Selector, Fee)>>),
        Fixed { fee: Fee },
        Pair(u8, Fee),
    }

    #[test]
    fn nested_records_use_names_even_inside_a_positional_container() {
        for bad in [
            r#"{"Quote":[2]}"#,
            r#"{"Batch":{"3":[["red",[5]]]}}"#,
            r#"{"Fixed":{"fee":[2]}}"#,
            r#"{"Pair":[3,[5]]}"#,
            r#"{"Pair":[3,{"amount":5,"unknown":6}]}"#,
        ] {
            assert!(arguments::<Request>(bad).is_err(), "{bad}");
        }
        // Preserve numeric map keys, newtypes, nulls, tuples and untagged
        // alternatives, including a legitimate array alongside a record.
        let valid = r#"[{"Quote":null},{"Batch":{"3":[["red",{"amount":5}],[[0,2],{"amount":3}]]}},{"Fixed":{"fee":{"amount":4}}},{"Pair":[3,{"amount":7}]}]"#;
        let parsed: Vec<Request> = arguments(valid).unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), valid);
    }
}
