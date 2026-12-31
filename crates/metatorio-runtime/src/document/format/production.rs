//! A production row is stored with its original activity, not the editor
//! projection exposed by a plan. Keep the shared row buffer borrowed on save.
use crate::document::{MechanicRows, ProductionEntry};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
#[serde(remote = "ProductionEntry", default = "ProductionEntry::default")]
struct Entry {
    id: crate::MechanicId,
    enabled: bool,
    #[serde(with = "crate::analysis::saved")]
    mechanic: crate::analysis::PlanColumn,
}

pub(crate) fn serialize<S: Serializer>(
    rows: &MechanicRows<ProductionEntry>,
    s: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Row<'a>(#[serde(serialize_with = "Entry::serialize")] &'a ProductionEntry);
    s.collect_seq(rows.iter().map(Row))
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<MechanicRows<ProductionEntry>, D::Error> {
    #[derive(Deserialize)]
    struct Row(#[serde(deserialize_with = "Entry::deserialize")] ProductionEntry);
    Ok(Vec::<Row>::deserialize(d)?
        .into_iter()
        .map(|row| row.0)
        .collect())
}
