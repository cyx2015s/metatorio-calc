//! A generated class owns its namespace and typed column decoders.
//! Names survive for inspection and error messages only.
use super::{Entity, PrototypeGroup, Value, World};
use serde::de::DeserializeOwned;
use std::any::TypeId;

pub struct PrototypeSpec {
    pub name: &'static str,
    pub group: PrototypeGroup,
    pub columns: &'static [Column],
}

type Decode = fn(&mut World, Entity, &Value) -> Result<(), serde_json::Error>;

pub struct Column {
    pub name: &'static str,
    id: TypeId,
    pub(super) decode: Decode,
}

impl Column {
    pub(crate) const fn of<T: Clone + Send + Sync + DeserializeOwned + 'static>(
        name: &'static str,
    ) -> Self {
        Self {
            name,
            id: TypeId::of::<T>(),
            decode: |world, id, value| {
                // A remote derive can also expose an inherent deserialize().
                // Only the trait handles the single/plural alternatives.
                world.insert(id, <T as serde::Deserialize>::deserialize(value)?);
                Ok(())
            },
        }
    }

    pub fn is<T: 'static>(&self) -> bool {
        self.id == TypeId::of::<T>()
    }
}

impl PrototypeGroup {
    pub fn classes(self) -> impl Iterator<Item = &'static str> {
        crate::PROTOTYPES
            .iter()
            .filter(move |spec| spec.group == self)
            .map(|s| s.name)
    }

    pub fn named(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|group| group.key() == key)
    }
}

impl serde::Serialize for PrototypeGroup {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(self.key())
    }
}

impl<'de> serde::Deserialize<'de> for PrototypeGroup {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let key = <String as serde::Deserialize>::deserialize(input)?;
        Self::named(&key).ok_or_else(|| serde::de::Error::custom(format!("未知原型类别 {key}")))
    }
}
