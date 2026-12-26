//! Derive named JSON records without Serde's positional
//! struct or externally tagged unit-variant alternatives.
//!
//! The private remote derive sees the original map access or a single string.
//! This keeps the usual field checks (including duplicates), borrowed numeric
//! tokens and error positions. No intermediate JSON tree is constructed.

/// Declare an owned, named JSON record. The record accepts objects only and
/// rejects unknown fields. List ordinary derives other than Serialize and
/// Deserialize on the declaration. Field-level Serde attributes still apply.
#[macro_export]
macro_rules! json_record {
    ($(#[$attr:meta])* $vis:vis struct $name:ident $fields:tt) => {
        #[derive(::serde::Serialize)]
        $(#[$attr])*
        $vis struct $name $fields

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                use $name as Target;
                struct Object;
                impl<'de> ::serde::de::Visitor<'de> for Object {
                    type Value = Target;

                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str(concat!(stringify!($name), " object"))
                    }

                    fn visit_map<M: ::serde::de::MapAccess<'de>>(self, map: M) -> ::core::result::Result<Target, M::Error> {
                        #[derive(::serde::Deserialize)]
                        #[serde(remote = "Target", deny_unknown_fields)]
                        $(#[$attr])*
                        struct Fields $fields

                        Fields::deserialize(::serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                d.deserialize_map(Object)
            }
        }
    };
}

/// Declare a unit enum encoded as a single kebab-case JSON string.
#[macro_export]
macro_rules! json_string_enum {
    ($(#[$attr:meta])* $vis:vis enum $name:ident $variants:tt) => {
        #[derive(::serde::Serialize)]
        #[serde(rename_all = "kebab-case")]
        $(#[$attr])*
        $vis enum $name $variants

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                use $name as Target;
                struct Name;
                impl<'de> ::serde::de::Visitor<'de> for Name {
                    type Value = Target;

                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str(concat!(stringify!($name), " string"))
                    }

                    fn visit_str<E: ::serde::de::Error>(self, name: &str) -> ::core::result::Result<Target, E> {
                        #[derive(::serde::Deserialize)]
                        #[serde(remote = "Target", rename_all = "kebab-case")]
                        enum Variants $variants

                        Variants::deserialize(::serde::de::value::StrDeserializer::new(name))
                    }
                }
                d.deserialize_str(Name)
            }
        }
    };
}
