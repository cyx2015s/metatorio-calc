//! Read-only, component-shaped publication for production editors.
//! This boundary has no deserializer. Edits must use checked commands,
//! including edits initiated by a host with an older component snapshot.
use crate::{
    MechanicAction as Edit, MechanicId, MechanicKind,
    document::Workspace,
    state::{
        mechanism::Transport,
        read::{ReadContent, ReadRow},
    },
    validate::MechanicPicker as Pick,
};
use metatorio_core::{IdWithQuality, Location, mechanic::ComponentValues};
use metatorio_data::store::PrototypeGroup as Group;
use serde::Serialize;

pub type EditorDocument = Workspace<ProductionRow, ProductionRow>;

/// Identity for captions, group headings and constructing a *new* row.
/// Existing controls bind to components, not a file-format variant.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ActivityKind {
    Local(MechanicKind),
    Cargo(Transport),
}

impl From<MechanicKind> for ActivityKind {
    fn from(kind: MechanicKind) -> Self {
        Self::Local(kind)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProductionRow {
    pub id: MechanicId,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    pub mechanic: ComponentValues<ActivityKind>,
}

impl ReadRow<'_> {
    /// Both full publication and one-row deltas read the same roles. A
    /// cargo's planet is its row location, never an implicit second scope.
    pub fn editor_row(self) -> ProductionRow {
        ProductionRow {
            id: self.id,
            enabled: self.enabled,
            location: self.location.cloned(),
            mechanic: self.content.editor_components(),
        }
    }
}

impl ReadContent<'_> {
    pub fn activity_kind(self) -> ActivityKind {
        match self {
            Self::Local(fields) => fields.kind.into(),
            Self::RocketExport(_) => ActivityKind::Cargo(Transport::RocketExport),
            Self::OrbitalDrop(_) => ActivityKind::Cargo(Transport::OrbitalDrop),
        }
    }

    pub fn editor_components(self) -> ComponentValues<ActivityKind> {
        match self {
            Self::Local(fields) => fields.values(),
            Self::RocketExport(item) | Self::OrbitalDrop(item) => ComponentValues {
                item: Some(item.clone()),
                ..ComponentValues::empty(self.activity_kind())
            },
        }
    }
}

/// An analysis result has a selection, but is not yet a document entity.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize)]
pub struct PlanSelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    pub mechanic: ComponentValues<ActivityKind>,
}

// Presentation belongs to the game adapter. A host uses a selection's
// *role* to issue an edit, and its catalog only for names, icons and
// browsing. For instance, a steam turbine and a fusion generator both
// write Machine, but do not share a prototype picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PrototypeRole {
    Process,
    Recipe,
    Resource,
    Item,
    Machine,
    Fluid,
    Tile,
    Accumulator,
}

#[derive(Debug, Serialize)]
pub struct Selector {
    pub role: PrototypeRole,
    /// Only these slots have row-specific eligibility. A missing result
    /// means unrestricted. A present result with no names means none.
    pub picker: Option<Pick>,
    pub catalog: &'static str,
    pub label: &'static str,
    pub title: &'static str,
}

/// A borrowed selection and its matching write. Plain names (tiles,
/// resources and fluids) cannot silently acquire a quality. A provider
/// choice owns its machine and must be committed as a whole instead.
pub enum Reference<'a> {
    Name(&'a str, fn(String) -> Edit),
    Graded(&'a IdWithQuality, fn(IdWithQuality) -> Edit),
}

impl Selector {
    pub fn reference<'a>(&self, row: ReadRow<'a>) -> Option<Reference<'a>> {
        use PrototypeRole::*;
        use Reference::*;
        Some(match self.role {
            Recipe => Graded(row.local()?.recipe?, Edit::SetRecipe),
            Resource => Name(row.local()?.resource?, Edit::SetResource),
            Machine => Graded(row.local()?.machine?, Edit::SetMachine),
            Fluid => Name(row.local()?.fluid?, Edit::SetFluid),
            Tile => Name(row.local()?.tile?, Edit::SetTile),
            Accumulator => Graded(row.local()?.accumulator?, Edit::SetAccumulator),
            Item => Graded(
                match row.content {
                    ReadContent::Local(m) => m.item?,
                    ReadContent::RocketExport(v) | ReadContent::OrbitalDrop(v) => v,
                },
                Edit::SetItem,
            ),
            Process => return None,
        })
    }

    pub fn group(&self) -> Group {
        use PrototypeRole::*;
        match self.role {
            Recipe => Group::Recipe,
            Item => Group::Item,
            Fluid => Group::Fluid,
            Tile => Group::Tile,
            Resource | Accumulator | Machine | Process => Group::Entity,
        }
    }

    /// Static membership for hosts reading a native catalog. Intersections
    /// with the other selections on a row come from the declared picker.
    pub fn accepts(&self, record: metatorio_data::store::PrototypeRecord<'_>) -> bool {
        use PrototypeRole::*;
        use metatorio_data::{AccumulatorComponent, ResourceEntityComponent, TileComponent};
        if record.group != self.group() {
            return false;
        }
        match self.role {
            Process => false,
            Recipe | Item | Fluid | Machine => true,
            Resource => record.component::<ResourceEntityComponent>().is_some(),
            Accumulator => record.component::<AccumulatorComponent>().is_some(),
            Tile => record.component::<TileComponent>().is_some_and(|tile| {
                metatorio_core::planet::tile_disposal(&record.name, tile).is_some()
            }),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Form {
    pub kind: ActivityKind,
    pub label: &'static str,
    pub group: &'static str,
    pub cargo: bool,
    pub selectors: Vec<Selector>,
}

impl Form {
    fn select(&mut self, role: PrototypeRole, catalog: &'static str, title: &'static str) {
        use PrototypeRole::*;
        let label = match role {
            Machine => match self.kind {
                ActivityKind::Local(kind) => {
                    crate::prototype::equipment(kind).map_or("设备", |d| d.label)
                }
                ActivityKind::Cargo(_) => "设备",
            },
            Process => "生产方式",
            Recipe => "配方",
            Resource => "资源",
            Item => "物品",
            Fluid => "流体",
            Tile => "地格",
            Accumulator => "蓄电器",
        };
        self.selectors.push(Selector {
            role,
            picker: match role {
                Machine => Some(Pick::Machine),
                Resource => Some(Pick::Resource),
                Item => Some(Pick::Item),
                Fluid => Some(Pick::WorkingFluid),
                Recipe | Tile | Accumulator | Process => None,
            },
            catalog,
            label,
            title,
        });
    }

    /// One template per native layout. A user binds many rows to it.
    /// The list does not contain data from the prototype catalog. The
    /// actual role values and active inlet restrictions remain dynamic.
    fn local(kind: MechanicKind) -> Option<Self> {
        use MechanicKind::*;
        let fields = kind.defaults()?;
        // Captions and browsing categories only. The presence of a
        // control comes from the same declaration as initial World writes.
        const MAKE: &str = "生产加工";
        const POWER: &str = "能源与热力";
        let machine = crate::prototype::equipment(kind);
        let (group, label, caption) = match kind {
            Recipe => (MAKE, "配方", "选择配方"),
            Mining => (MAKE, "采矿", "选择资源"),
            Spoil => (MAKE, "变质", "选择会变质的物品"),
            Plant => (MAKE, "种植", "选择种子"),
            ItemFuel => (POWER, "物品燃料", "选择燃料"),
            ItemLaunch => ("太空物流", "火箭发射", "选择发射物品"),
            Solar => (POWER, "太阳能", "选择太阳能板"),
            FluidFuel => (POWER, "流体燃料", "选择热值流体（燃料）"),
            FluidHeat => (POWER, "流体热", "选择提热流体"),
            TileDispose => ("地格处理", "地格销毁", "选择物品"),
            VirtualScience => (MAKE, "虚拟科研", "选择科研包"),
            Process => ("", "生产方式", "选择生产方式"),
            _ => (POWER, machine?.label, machine?.title),
        };
        let mut f = Form {
            kind: kind.into(),
            label,
            group,
            cargo: false,
            selectors: vec![],
        };
        if fields.process.is_some() {
            // A single choice owns the equipment, its grade, and all
            // provider-private parameters. No separate machine mutation.
            f.select(PrototypeRole::Process, "entity", caption);
        }
        if fields.recipe.is_some() {
            f.select(PrototypeRole::Recipe, "recipe", caption);
        }
        if fields.resource.is_some() {
            f.select(PrototypeRole::Resource, "resource", caption);
        }
        if fields.item.is_some() {
            f.select(PrototypeRole::Item, "item", caption);
        }
        if let Some(device) = machine {
            f.select(PrototypeRole::Machine, device.catalog, device.title);
        }
        if fields.fluid.is_some() {
            f.select(
                PrototypeRole::Fluid,
                "fluid",
                if fields.machine.is_some() {
                    "选择流体"
                } else {
                    caption
                },
            );
        }
        if fields.tile.is_some() {
            f.select(PrototypeRole::Tile, "tile", "选择可销毁物品的地格");
        }
        if fields.accumulator.is_some() {
            f.select(PrototypeRole::Accumulator, "accumulator", "选择蓄电器");
        }
        Some(f)
    }
}

/// Sent once through the generated desktop contract, never repeated per
/// row. Native and external clients may also inspect the same definitions.
fn build_forms() -> Vec<Form> {
    let mut forms: Vec<_> = MechanicKind::ALL
        .into_iter()
        .filter_map(Form::local)
        .collect();
    for (direction, label, title) in [
        (Transport::RocketExport, "火箭发运", "选择火箭发运物品"),
        (Transport::OrbitalDrop, "轨道投送", "选择轨道投送物品"),
    ] {
        let mut f = Form {
            kind: ActivityKind::Cargo(direction),
            label,
            group: "太空物流",
            cargo: true,
            selectors: vec![],
        };
        f.select(PrototypeRole::Item, "item", title);
        forms.push(f);
    }
    forms
}

pub fn forms() -> &'static [Form] {
    static FORMS: std::sync::LazyLock<Vec<Form>> = std::sync::LazyLock::new(build_forms);
    &FORMS
}

pub fn form(kind: ActivityKind) -> Option<&'static Form> {
    forms().iter().find(|f| f.kind == kind)
}

#[cfg(test)]
mod tests;
