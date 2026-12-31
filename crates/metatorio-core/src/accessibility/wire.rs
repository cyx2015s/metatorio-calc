//! The complete external vocabulary. All prototype groups share one shape.
//! Numeric-version compatibility belongs to the project reader.
use super::Accessible as Address;
use crate::ResourceId;
use metatorio_data::store::PrototypeGroup;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
enum Accessible {
    Prototype { group: String, name: String },
    Resource(ResourceId),
    Electricity,
    Heat,
}

impl Serialize for Address {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = if let Some((group, name)) = self.prototype() {
            Accessible::Prototype {
                group: group.key().to_owned(),
                name: name.to_owned(),
            }
        } else if let Some(id) = self.resource_id() {
            Accessible::Resource(id.clone())
        } else if self.is_electricity() {
            Accessible::Electricity
        } else if self.is_heat() {
            Accessible::Heat
        } else {
            return Err(serde::ser::Error::custom("计算局部的原型引用不能保存"));
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Accessible::deserialize(d)? {
            Accessible::Prototype { group, name } => {
                let resolved = PrototypeGroup::ALL
                    .iter()
                    .copied()
                    .find(|g| g.key() == group)
                    .ok_or_else(|| serde::de::Error::custom(format!("未知的原型组 {group}")))?;
                Address::for_prototype(resolved, name)
            }
            Accessible::Resource(id) => Address::resource(id),
            Accessible::Electricity => Address::electricity(),
            Accessible::Heat => Address::heat(),
        })
    }
}
impl JsonSchema for Address {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        Accessible::schema_name()
    }
    fn json_schema(gen_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Accessible::json_schema(gen_)
    }
}
#[cfg(feature = "specta")]
impl specta::Type for Address {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        Accessible::definition(types)
    }
}
