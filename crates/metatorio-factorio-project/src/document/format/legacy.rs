//! Decode the two historical table layouts directly from the source tokens.
//! Old positional factories and universes have different field orders and
//! defaults. They stop being different types before entering the World.
use super::super::{
    AnnotationRow, FactoryDocument, FactorySettings, RowAnnotationKind, SavedRowAnnotation,
};
use super::production::Placed;
use metatorio_core::resource::Resource;
use metatorio_core::{DualVar, Location};
use metatorio_factorio_model::{ExternalInput, FlowTarget, TargetExpression, TargetTerm};
use metatorio_factorio_model::{ExternalInputId, FactoryId, MechanicId, budget::Budget};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess},
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Deserialize)]
#[serde(
    default,
    bound(deserialize = "M: Deserialize<'de>, LegacyRow<M>: Default")
)]
struct LegacyRow<M = metatorio_core::LocalActivity> {
    id: MechanicId,
    enabled: bool,
    mechanic: M,
}

impl Default for LegacyRow {
    fn default() -> Self {
        let row = metatorio_factorio_model::ProductionEntry::default();
        Self {
            id: row.id,
            enabled: row.enabled,
            mechanic: row.mechanic.activity,
        }
    }
}

pub(super) type ArchivedIds = BTreeMap<usize, FactoryId>;

// The strict settings reader compares each stored value with the re-encoded
// one. Translate only the old node address in the two retired scope formats.
// Every surrounding field still goes through the lossless settings check.
fn overrides<'de, D: Deserializer<'de>>(d: D) -> Result<crate::LocalSettings, D::Error> {
    // Decode within the sequence so a failed migration names the original row.
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Entry(#[serde(deserialize_with = "read")] crate::SettingValue);
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<crate::SettingValue, D::Error> {
        use crate::settings::SettingField;
        use serde_json::Value;
        let mut entry = metatorio_json::unique_value(d)?;
        if entry.get("field").and_then(Value::as_str) == Some(super::fields::Milestones::KEY.name())
        {
            for node in entry
                .get_mut("value")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
                .filter_map(|m| m.get_mut("node"))
            {
                if node
                    .as_object()
                    .is_some_and(|m| m.len() == 1 && m.values().all(Value::is_string))
                {
                    let key = super::milestone_address(&*node).map_err(de::Error::custom)?;
                    *node = serde_json::to_value(key).map_err(de::Error::custom)?;
                }
            }
        }
        crate::SettingValue::deserialize(entry).map_err(de::Error::custom)
    }
    let entries = Vec::<Entry>::deserialize(d)?;
    crate::LocalSettings::checked(entries.into_iter().map(|e| e.0).collect())
        .map_err(de::Error::custom)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Factory {
    id: FactoryId,
    #[serde(default = "factory_name")]
    name: String,
    settings: FactorySettings,
    targets: Vec<FlowTarget>,
    target_expressions: Vec<TargetExpression>,
    external_inputs: Vec<Price>,
    mechanics: Vec<LegacyRow>,
    strict_source: bool,
    strict_sink: bool,
    budgets: Vec<Budget>,
    #[serde(deserialize_with = "overrides")]
    overrides: crate::LocalSettings,
    inspection_settings: crate::settings::InspectionSettings,
}

fn factory_name() -> String {
    "Unnamed factory".into()
}
fn universe_name() -> String {
    "Unnamed universe".into()
}

// Local prices defaulted missing fields. The old universe required the
// price, ID and coordinate record, but fields inside the record could default.
#[derive(Deserialize)]
struct Price {
    #[serde(default)]
    id: ExternalInputId,
    #[serde(default)]
    flow: DualVar,
    #[serde(default = "unit_price")]
    penalty: f64,
}
fn unit_price() -> f64 {
    1.
}

#[derive(Deserialize)]
#[serde(default)]
struct Coordinate {
    location: Location,
    flow: DualVar,
}
impl Default for Coordinate {
    fn default() -> Self {
        Self {
            location: Location::space(),
            flow: DualVar::default(),
        }
    }
}
impl From<Coordinate> for Resource {
    fn from(c: Coordinate) -> Self {
        Self::new(c.location, c.flow)
    }
}

impl Default for LegacyRow<Placed> {
    fn default() -> Self {
        Self {
            id: MechanicId::default(),
            enabled: true,
            mechanic: Placed {
                column: metatorio_core::PlanColumn::placed(
                    metatorio_factorio_model::ProductionEntry::default()
                        .mechanic
                        .activity,
                    Some(Location::space()),
                ),
                shipment: false,
            },
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Universe {
    id: FactoryId,
    #[serde(default = "universe_name")]
    name: String,
    mechanics: Vec<LegacyRow<Placed>>,
    targets: Vec<FlowTarget<Coordinate>>,
    target_expressions: Vec<TargetExpression<Coordinate>>,
    external_inputs: Vec<ExternalInput<Coordinate>>,
    strict_source: bool,
    strict_sink: bool,
    budgets: Vec<Budget>,
    #[serde(deserialize_with = "overrides")]
    overrides: crate::LocalSettings,
    inspection_settings: crate::settings::InspectionSettings,
}

fn targets<F: Into<Resource>>(rows: Vec<FlowTarget<F>>) -> Vec<FlowTarget<Resource>> {
    rows.into_iter()
        .map(|r| FlowTarget {
            id: r.id,
            amount: r.amount,
            flow: r.flow.into(),
        })
        .collect()
}
fn expressions<F: Into<Resource>>(
    rows: Vec<TargetExpression<F>>,
) -> Vec<TargetExpression<Resource>> {
    rows.into_iter()
        .map(|e| TargetExpression {
            id: e.id,
            constant: e.constant,
            terms: e
                .terms
                .into_iter()
                .map(|t| TargetTerm {
                    id: t.id,
                    flow: t.flow.into(),
                    coefficient: t.coefficient,
                })
                .collect(),
        })
        .collect()
}
fn entries<M: Into<metatorio_core::PlanColumn>>(
    rows: Vec<LegacyRow<M>>,
) -> metatorio_factorio_model::MechanicRows<metatorio_factorio_model::ProductionEntry> {
    rows.into_iter()
        .map(|r| metatorio_factorio_model::ProductionEntry {
            id: r.id,
            enabled: r.enabled,
            mechanic: r.mechanic.into(),
        })
        .collect()
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
enum Address {
    Factory(FactoryId),
    Universe(FactoryId),
}

pub(super) struct Table {
    original: Option<Address>,
    table: FactoryDocument,
    pub(super) shipments: usize,
}

impl From<Factory> for Table {
    fn from(f: Factory) -> Self {
        Self {
            original: Some(Address::Factory(f.id)),
            shipments: 0,
            table: FactoryDocument {
                id: f.id,
                name: f.name,
                settings: f.settings,
                discover_sites: false,
                targets: targets(f.targets),
                target_expressions: expressions(f.target_expressions),
                external_inputs: f
                    .external_inputs
                    .into_iter()
                    .map(|p| ExternalInput {
                        id: p.id,
                        flow: p.flow.into(),
                        penalty: p.penalty,
                    })
                    .collect(),
                mechanics: entries(f.mechanics),
                strict_source: f.strict_source,
                strict_sink: f.strict_sink,
                budgets: f.budgets,
                overrides: f.overrides,
                inspection_settings: f.inspection_settings,
            },
        }
    }
}
impl From<Universe> for Table {
    fn from(u: Universe) -> Self {
        Self {
            original: Some(Address::Universe(u.id)),
            shipments: u.mechanics.iter().filter(|r| r.mechanic.shipment).count(),
            table: FactoryDocument {
                id: u.id,
                name: u.name,
                settings: Default::default(),
                discover_sites: true,
                targets: targets(u.targets),
                target_expressions: expressions(u.target_expressions),
                external_inputs: u
                    .external_inputs
                    .into_iter()
                    .map(|p| ExternalInput {
                        id: p.id,
                        flow: p.flow.into(),
                        penalty: p.penalty,
                    })
                    .collect(),
                mechanics: entries(u.mechanics),
                strict_source: u.strict_source,
                strict_sink: u.strict_sink,
                budgets: u.budgets,
                overrides: u.overrides,
                inspection_settings: u.inspection_settings,
            },
        }
    }
}

// Replay the first field used to detect an old table wrapper. Decode
// production once, with source information for capability checks. Other
// fields go straight through the ordinary typed factory reader.
struct Fields<'a, M> {
    first: Option<String>,
    rest: M,
    rows: &'a mut Option<super::production::Rows>,
}
impl<'de, M: MapAccess<'de>> MapAccess<'de> for Fields<'_, M> {
    type Error = M::Error;
    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, M::Error> {
        loop {
            let key = match self.first.take() {
                Some(first) => first,
                None => match self.rest.next_key::<String>()? {
                    Some(key) => key,
                    None => return Ok(None),
                },
            };
            if key != "mechanics" {
                return seed
                    .deserialize(de::value::StringDeserializer::new(key))
                    .map(Some);
            }
            if self.rows.is_some() {
                return Err(de::Error::duplicate_field("mechanics"));
            }
            *self.rows = Some(self.rest.next_value()?);
        }
    }
    fn next_value_seed<V: de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, M::Error> {
        self.rest.next_value_seed(seed)
    }
}
impl<'de> Deserialize<'de> for Table {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> de::Visitor<'de> for Read {
            type Value = Table;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("工厂对象")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Table, M::Error> {
                let Some(first) = map.next_key::<String>()? else {
                    return Ok(Table {
                        original: None,
                        shipments: 0,
                        table: FactoryDocument::default(),
                    });
                };
                let old = match first.as_str() {
                    "factory" => Table::from(map.next_value::<Factory>()?),
                    "universe" => Table::from(map.next_value::<Universe>()?),
                    "" => return Err(de::Error::custom("工厂字段名不能为空")),
                    _ => {
                        let mut rows = None;
                        let fields = Fields {
                            first: Some(first),
                            rest: map,
                            rows: &mut rows,
                        };
                        let mut table = FactoryDocument::deserialize(
                            de::value::MapAccessDeserializer::new(fields),
                        )?;
                        let mut shipments = 0;
                        if let Some(rows) = rows {
                            table.mechanics = rows.entries;
                            shipments = rows.shipments;
                        }
                        return Ok(Table {
                            original: None,
                            table,
                            shipments,
                        });
                    }
                };
                if map.next_key::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::custom("旧工厂包装不能混用其他字段"));
                }
                Ok(old)
            }
        }
        d.deserialize_map(Read)
    }
}
impl Table {
    pub(super) fn unified(&self) -> bool {
        self.original.is_none()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum InputTarget {
    Id(FactoryId),
    Old(Address),
}

metatorio_json::json_record! {
    struct Row {target:InputTarget, mechanic:MechanicId, occurrence:u32}
}
metatorio_json::json_record! {
    pub(super) struct Annotation {
        kind:RowAnnotationKind,
        owner:Row,
        key:String,
        json:String,
        links:Vec<Option<Row>>,
    }
}

/// The first table keeps its old number. Reserve all authored numbers
/// before moving a later collision so a migration cannot steal a future ID.
/// Ambiguous addresses within one former namespace must still be rejected.
pub(super) fn collect<E: de::Error>(
    tables: Vec<Table>,
    notes: Vec<Annotation>,
    unified: bool,
) -> Result<(Vec<FactoryDocument>, Vec<SavedRowAnnotation>, ArchivedIds), E> {
    let mut remapped = ArchivedIds::new();
    let mut addresses = HashMap::new();
    let mut used = HashSet::new();
    let mut reserved = HashSet::new();
    if !unified {
        reserved.extend(tables.iter().map(|s| s.table.id));
    }
    let mut next = 1;
    let mut scopes = Vec::with_capacity(tables.len());
    for Table {
        original,
        mut table,
        ..
    } in tables
    {
        if original.is_none() != unified {
            return Err(E::custom("同一工程文件不能混用旧工厂包装和统一工厂"));
        }
        if let Some(old) = original {
            if !used.insert(table.id) {
                while reserved.contains(&FactoryId(next)) {
                    next += 1;
                }
                remapped.insert(scopes.len(), table.id);
                table.id = FactoryId(next);
                next += 1;
            }
            if !notes.is_empty() && addresses.insert(old, Some(table.id)).is_some() {
                addresses.insert(old, None);
            }
        } else {
            table.check_unique_resources().map_err(E::custom)?;
        }
        scopes.push(table);
    }
    let resolve = |row: Row| -> Result<AnnotationRow, E> {
        let target = match row.target {
            InputTarget::Id(id) if unified => id,
            InputTarget::Old(old) if !unified => addresses
                .get(&old)
                .copied()
                .flatten()
                .ok_or_else(|| E::custom("行标记引用的旧工厂不存在或同类编号重复"))?,
            _ => return Err(E::custom("行标记与工厂编号格式不一致")),
        };
        Ok(AnnotationRow {
            target,
            mechanic: row.mechanic,
            occurrence: row.occurrence,
        })
    };
    let notes = notes
        .into_iter()
        .map(|n| {
            Ok(SavedRowAnnotation {
                kind: n.kind,
                owner: resolve(n.owner)?,
                key: n.key,
                json: n.json,
                links: n
                    .links
                    .into_iter()
                    .map(|l| l.map(resolve).transpose())
                    .collect::<Result<_, E>>()?,
            })
        })
        .collect::<Result<_, E>>()?;
    Ok((scopes, notes, remapped))
}
