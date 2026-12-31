//! Only this file knows the historical external tags. A payload is the
//! typed component itself. Encoding borrows it even for large fuel sets.
//! A model-only role has neither a public name nor a default file codec.
use super::{DualVar as Address, ResourceId, role};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{any::TypeId, borrow::Cow};

// One bidirectional schema. Payload definitions, validation and physical
// behavior never get duplicated in the read and write directions.
macro_rules! wire {
    (units [$($unit:ident),*], records [$($tag:ident : $data:ty),*]) => {
        #[cfg_attr(feature="specta",derive(specta::Type))]
        #[derive(Serialize,Deserialize,JsonSchema)]
        #[serde(deny_unknown_fields)]
        enum DualVar<'a> {
            $($unit,)*
            $($tag(Cow<'a,$data>),)*
        }

        pub(super) fn published<R:'static>()->bool {
            let id=TypeId::of::<R>();
            $(if id==TypeId::of::<role::$unit>(){return true;})*
            $(if id==TypeId::of::<$data>(){return true;})*
            false
        }
        impl<'de> Deserialize<'de> for Address {
            fn deserialize<D:serde::Deserializer<'de>>(d:D)->Result<Self,D::Error>{
                Ok(match DualVar::deserialize(d)? {
                    $(DualVar::$unit => Self::new(role::$unit),)*
                    $(DualVar::$tag(value) => Self::new(value.into_owned()),)*
                })
            }
        }
        impl Serialize for Address {
            fn serialize<S:serde::Serializer>(&self,s:S)->Result<S::Ok,S::Error>{
                $(if let Some(value)=self.get::<$data>() {
                    return DualVar::$tag(Cow::Borrowed(value)).serialize(s);
                })*
                $(if self.is::<role::$unit>() {
                    return DualVar::$unit.serialize(s);
                })*
                Err(serde::ser::Error::custom(format!("计算局部流不能保存 {self:?}")))
            }
        }
    }
}

wire! {
    units [Unknown, Electricity, Heat, HeatSupply, RocketSlotCapacity, RocketWeightCapacity],
    records [
        Item:role::Item, Fluid:role::Fluid, Entity:role::Entity, Pollution:role::Pollution,
        Resource:ResourceId, HeatAt:role::HeatAt, FluidHeat:role::FluidHeat,
        FluidFuel:role::FluidFuel, ItemFuel:role::ItemFuel, ItemFuelSupply:role::ItemFuelSupply,
        Custom:role::Custom, VirtualScience:role::VirtualScience
    ]
}

impl JsonSchema for Address {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        DualVar::schema_name()
    }
    fn json_schema(gen_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        DualVar::json_schema(gen_)
    }
}
#[cfg(feature = "specta")]
impl specta::Type for Address {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        DualVar::definition(types)
    }
}
