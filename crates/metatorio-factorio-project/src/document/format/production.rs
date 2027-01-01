//! Keep track of legacy shipments only while checking the input contract.
//! They gain a ProcessKey during migration, but the old writer never used one.
use metatorio_core::{
    IdWithQuality, LocalActivity, Location, PlanColumn, ProcessMechanic, process,
};
use metatorio_factorio_model::{MechanicRows, ProductionEntry};
use serde::{Deserialize, Deserializer, de};

#[derive(Deserialize)]
#[serde(default)]
struct Entry {
    id: metatorio_factorio_model::MechanicId,
    enabled: bool,
    #[serde(deserialize_with = "read_column")]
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

// Decode each placement once. Retrying an untagged row would hide errors
// inside the selected activity and buffer every module configuration.
pub(super) struct Placed {
    pub(super) column: PlanColumn,
    pub(super) shipment: bool,
}

impl From<Placed> for PlanColumn {
    fn from(old: Placed) -> Self {
        old.column
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl<'de> Deserialize<'de> for Placed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use de::Error;
        #[derive(serde::Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum Kind {
            Local,
            RocketExport,
            OrbitalDrop,
        }
        metatorio_json::json_record! {
            struct Record {
                #[serde(rename = "type")]
                kind: Kind,
                #[serde(default = "Location::space")]
                location: Location,
                #[serde(default, deserialize_with = "present")]
                mechanic: Option<LocalActivity>,
                #[serde(default, deserialize_with = "present")]
                platform: Option<Location>,
                #[serde(default, deserialize_with = "present")]
                item: Option<IdWithQuality>,
            }
        }
        let Record {
            kind,
            location,
            mechanic,
            platform,
            item,
        } = Record::deserialize(d)?;
        let process = match kind {
            Kind::Local => {
                if platform.is_some() {
                    return Err(D::Error::unknown_field(
                        "platform",
                        &["location", "mechanic"],
                    ));
                }
                if item.is_some() {
                    return Err(D::Error::unknown_field("item", &["location", "mechanic"]));
                }
                let activity =
                    mechanic.unwrap_or_else(|| LocalActivity::recipe(Default::default()));
                return Ok(Self {
                    column: PlanColumn::placed(activity, Some(location)),
                    shipment: false,
                });
            }
            Kind::RocketExport => process::orbital_export(),
            Kind::OrbitalDrop => process::orbital_drop(),
        };
        if mechanic.is_some() {
            return Err(D::Error::unknown_field(
                "mechanic",
                &["location", "platform", "item"],
            ));
        }
        let activity = LocalActivity::process(ProcessMechanic {
            process,
            item: Some(item.unwrap_or_default()),
            peer: Some(platform.unwrap_or_else(Location::space)),
            ..Default::default()
        });
        Ok(Self {
            column: PlanColumn::placed(activity, Some(location)),
            shipment: true,
        })
    }
}

fn read_column<'de, D: Deserializer<'de>>(d: D) -> Result<(PlanColumn, bool), D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Wrapper {
        Local,
        Cargo,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        #[serde(rename = "type", default, deserialize_with = "present")]
        old: Option<Wrapper>,
        location: Option<Location>,
        #[serde(default, deserialize_with = "present")]
        activity: Option<LocalActivity>,
        #[serde(default, deserialize_with = "present")]
        shipment: Option<Placed>,
    }
    let row = Row::deserialize(d)?;
    match (row.old, row.activity, row.shipment) {
        (None | Some(Wrapper::Local), Some(activity), None) => {
            Ok((PlanColumn::placed(activity, row.location), false))
        }
        (
            Some(Wrapper::Cargo),
            None,
            Some(Placed {
                column,
                shipment: true,
            }),
        ) if row.location.is_none() => Ok((column, true)),
        _ => Err(de::Error::custom("生产行缺少活动或混用了不兼容的旧字段")),
    }
}

pub(super) fn migrate_intakes<E: de::Error>(
    projects: &mut [super::ProjectDocument],
) -> Result<(), E> {
    for scope in projects.iter_mut().flat_map(|p| &mut p.scopes) {
        for entry in scope.mechanics.iter_mut() {
            let row = entry.mechanic.components();
            let Some(choice) = row.process.and_then(process::offshore::Choice::from_key) else {
                continue;
            };
            if row.machine != Some(&choice.machine)
                || row.tile.is_some()
                || row.peer.is_some()
                || row.item.is_some()
                || row.input.is_some()
            {
                return Err(E::custom("旧抽取工作点与设备、地格或参数冲突"));
            }
            entry.mechanic.activity = choice.into();
        }
    }
    Ok(())
}
