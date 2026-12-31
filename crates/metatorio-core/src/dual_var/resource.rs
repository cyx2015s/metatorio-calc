//! A public, local balance shared by independent production families.
//! The contract revision is independent of a device's choice revision.
//! A change of unit or physical meaning requires a new contract.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, sync::Arc};

// Keep both strings shared when a port is copied into many physical
// columns. Two Arc<str> and a revision fit inside an ordinary item key.
mod text {
    use super::*;

    pub(super) fn checked(value: &str) -> Result<Arc<str>, String> {
        if value.is_empty() || value.trim() != value || value.contains(char::is_control) {
            return Err(format!("无效的资源命名空间或本地标识 {value:?}"));
        }
        Ok(Arc::from(value))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Arc<str>, D::Error> {
        checked(&String::deserialize(de)?).map_err(serde::de::Error::custom)
    }

    pub fn serialize<S: serde::Serializer>(value: &str, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceNamespace(#[serde(with = "text")] Arc<str>);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceName(#[serde(with = "text")] Arc<str>);

metatorio_json::json_record! {
    /// The same local key in two namespaces denotes two different resources.
    /// Names are opaque, including punctuation, case and non-ASCII characters.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, JsonSchema)]
    pub struct ResourceId {
        #[schemars(with = "String")]
        #[cfg_attr(feature = "specta", specta(type = String))]
        pub namespace: ResourceNamespace,
        #[schemars(with = "String")]
        #[cfg_attr(feature = "specta", specta(type = String))]
        pub id: ResourceName,
        pub revision: NonZeroU32,
    }
}

impl ResourceId {
    pub fn new(namespace: &str, revision: u32, id: &str) -> Result<Self, String> {
        Ok(Self {
            namespace: ResourceNamespace(text::checked(namespace)?),
            id: ResourceName(text::checked(id)?),
            revision: NonZeroU32::new(revision).ok_or("资源契约版本必须大于零")?,
        })
    }

    pub fn namespace(&self) -> &str {
        &self.namespace.0
    }

    pub fn id(&self) -> &str {
        &self.id.0
    }
}

impl std::fmt::Display for ResourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} · {} · v{}",
            self.namespace(),
            self.id(),
            self.revision
        )
    }
}

#[test]
fn contracts_require_exact_named_coordinates() {
    use crate::DualVar;
    use serde_json::json;
    assert!(size_of::<ResourceId>() <= size_of::<crate::IdWithQuality>());
    let key = ResourceId::new("甲/乙", 2, "检验@1").unwrap();
    assert_ne!(key, ResourceId::new("甲", 2, "乙/检验@1").unwrap());
    let saved = json!({"namespace":"甲/乙","revision":2,"id":"检验@1"});
    assert_eq!(json!(key), saved);
    assert_eq!(serde_json::from_value::<ResourceId>(saved).unwrap(), key);
    for malformed in [
        json!(["甲/乙", "检验@1", 2]),
        json!({"namespace":"甲","id":"检验","revision":0}),
        json!({"namespace":"甲","id":"检验","revision":1,"quality":"rare"}),
        json!({"namespace":"甲","id":"检验"}),
        json!({"namespace":"","id":"检验","revision":1}),
        json!({"namespace":"甲","id":"检验 ","revision":1}),
        json!({"namespace":"甲","id":"检\n验","revision":1}),
    ] {
        assert!(serde_json::from_value::<DualVar>(json!({"Resource":malformed})).is_err());
    }
}
