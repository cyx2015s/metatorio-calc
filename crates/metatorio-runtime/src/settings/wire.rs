//! Wire IDs are stable field names. No type IDs, registration indexes or
//! World handles leak into a file or command. V3 files know only the
//! built-in registry. Hosts with more fields must opt in to their registry.
use super::*;
use serde::{de::Error as _, ser::SerializeStruct};
use std::borrow::Cow;

impl Serialize for SettingKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}
impl<'de> Deserialize<'de> for SettingKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        builtin_settings()
            .find(&name)
            .ok_or_else(|| D::Error::custom(format!("未知设置：{name}")))
    }
}
impl JsonSchema for SettingKey {
    fn schema_name() -> Cow<'static, str> {
        "SettingKey".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({"type":"string","enum":SettingKey::ALL})
    }
}

metatorio_json::json_record! {
    struct Record {
        field: String,
        #[serde(deserialize_with = "metatorio_json::unique_value")]
        value: serde_json::Value,
    }
}

impl Record {
    fn checked(&self, registry: &SettingRegistry) -> Result<SettingValue, RuntimeError> {
        let key = registry
            .binding(&self.field)
            .ok_or_else(|| RuntimeError::DataLoad(format!("未知设置：{}", self.field)))?;
        let entry = key
            .0
            .decode(&self.value)
            .map_err(|e| RuntimeError::DataLoad(format!("设置 {}：{e}", self.field)))?;
        let saved = entry
            .field
            .0
            .json(&entry)
            .map_err(|e| RuntimeError::DataLoad(e.to_string()))?;
        crate::solve::check_setting_fields(&self.value, &saved, &self.field)?;
        Ok(entry)
    }
}

impl Serialize for SettingValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("SettingValue", 2)?;
        record.serialize_field("field", &self.key())?;
        let value = self.payload().map_err(serde::ser::Error::custom)?;
        record.serialize_field("value", &value)?;
        record.end()
    }
}
impl<'de> Deserialize<'de> for SettingValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Validate the supplied shape while this record still holds its input.
        // Once the sparse layer is sorted and installed, ignored fields are lost.
        Record::deserialize(d)?
            .checked(builtin_settings())
            .map_err(|e| match e {
                RuntimeError::DataLoad(message) => D::Error::custom(message),
                other => D::Error::custom(other),
            })
    }
}
impl<'de> Deserialize<'de> for LocalSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let entries = Vec::<SettingValue>::deserialize(d)?;
        LocalSettings::checked(entries).map_err(D::Error::custom)
    }
}
impl LocalSettings {
    pub(crate) fn checked(mut entries: Vec<SettingValue>) -> Result<Self, RuntimeError> {
        entries.sort_by_key(SettingValue::key);
        if entries.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(RuntimeError::InvalidOperation(
                "同一工厂重复指定了一个本地设置",
            ));
        }
        let layer = Self(entries);
        layer.validate()?;
        Ok(layer)
    }
}

impl SettingRegistry {
    /// A host may round-trip an extension layer apart from the v3 envelope.
    /// Refuse duplicate JSON keys and unknown providers, even in offline mode.
    pub fn parse_layer(&self, input: &str) -> Result<LocalSettings, RuntimeError> {
        let records: Vec<Record> = crate::solve::setting_input(input)?;
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            entries.push(record.checked(self)?);
        }
        LocalSettings::checked(entries)
    }
}

pub(crate) fn deserialize_edit<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<SettingValue, D::Error> {
    let value = SettingValue::deserialize(d)?;
    value.direct().map_err(D::Error::custom)?;
    Ok(value)
}

pub(crate) fn edit_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let edits: Vec<_> = fields::CATALOG
        .iter()
        .filter_map(|entry| {
            let schema = (entry.direct.as_ref()?.schema)(g);
            Some(schemars::json_schema!({
                "type": "object",
                "required": ["field", "value"],
                "additionalProperties": false,
                "properties": {
                    "field": { "const": entry.field.name() },
                    "value": schema
                }
            }))
        })
        .collect();
    schemars::json_schema!({ "oneOf": edits })
}

// Export the exact built-in union from the same descriptors. There is no
// second list of variants for Specta, and plugins need no UI dependency.
#[cfg(not(feature = "specta"))]
pub(super) trait BuiltinType {}
#[cfg(not(feature = "specta"))]
impl<T> BuiltinType for T {}
#[cfg(feature = "specta")]
pub(super) use specta::Type as BuiltinType;

#[cfg(feature = "specta")]
pub(super) struct Keys;
#[cfg(feature = "specta")]
pub(crate) struct Values<const DIRECT: bool = false>;

#[cfg(feature = "specta")]
impl specta::Type for Keys {
    fn definition(_: &mut specta::Types) -> specta::datatype::DataType {
        let mut shape = specta::datatype::Enum::default();
        for key in SettingKey::ALL {
            shape
                .variants
                .push((key.name().into(), specta::datatype::Variant::unit()));
        }
        shape.into()
    }
}
#[cfg(feature = "specta")]
impl<const DIRECT: bool> specta::Type for Values<DIRECT> {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        use specta::datatype::{Enum, Field, Variant};
        let mut shape = Enum::default();
        // Same adjacent tagging as the persisted { field, value } records.
        shape
            .attributes
            .insert("serde:container:tag", "field".to_owned());
        shape
            .attributes
            .insert("serde:container:content", "value".to_owned());
        for entry in fields::CATALOG {
            if DIRECT && entry.direct.is_none() {
                continue;
            }
            let payload = Field::new(entry.binding.0.shape(types));
            shape.variants.push((
                entry.field.name().into(),
                Variant::unnamed().field(payload).build(),
            ));
        }
        shape.into()
    }
}
