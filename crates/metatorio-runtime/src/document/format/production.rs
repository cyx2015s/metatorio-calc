//! Keep track of legacy shipments only while checking the input contract.
//! They gain a ProcessKey during migration, but the old writer never used one.
use crate::document::{MechanicRows, ProductionEntry};
use metatorio_core::PlanColumn;
use serde::{Deserialize, Deserializer, de};

#[derive(Deserialize)]
#[serde(default)]
struct Entry {
    id: crate::MechanicId,
    enabled: bool,
    #[serde(deserialize_with = "PlanColumn::read_archived")]
    mechanic: (PlanColumn, bool),
}

impl Default for Entry {
    fn default() -> Self {
        let row = ProductionEntry::default();
        Self {
            id: row.id,
            enabled: row.enabled,
            mechanic: (row.mechanic, false),
        }
    }
}

#[derive(Default)]
pub(super) struct Rows {
    pub(super) entries: MechanicRows<ProductionEntry>,
    pub(super) shipments: usize,
}

impl<'de> Deserialize<'de> for Rows {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> de::Visitor<'de> for Read {
            type Value = Rows;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("生产行列表")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut rows: A) -> Result<Rows, A::Error> {
                let mut entries = Vec::new();
                let mut shipments = 0;
                while let Some(row) = rows.next_element::<Entry>()? {
                    let (mechanic, old) = row.mechanic;
                    shipments += usize::from(old);
                    entries.push(ProductionEntry {
                        id: row.id,
                        enabled: row.enabled,
                        mechanic,
                    });
                }
                Ok(Rows {
                    entries: entries.into(),
                    shipments,
                })
            }
        }
        d.deserialize_seq(Read)
    }
}
