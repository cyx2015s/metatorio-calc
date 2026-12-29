//! Read-only, component-shaped publication for production editors.
//! This boundary has no deserializer. Edits must use checked commands,
//! including edits initiated by a host with an older component snapshot.
use crate::{
    MechanicId, MechanicKind,
    document::Workspace,
    state::{
        mechanism::Transport,
        read::{ReadContent, ReadRow},
    },
};
use metatorio_core::{Location, mechanic::ComponentValues};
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
    pub fn editor_components(self) -> ComponentValues<ActivityKind> {
        let cargo = |direction, item: &metatorio_core::IdWithQuality| ComponentValues {
            item: Some(item.clone()),
            ..ComponentValues::empty(ActivityKind::Cargo(direction))
        };
        match self {
            Self::Local(fields) => fields.values(),
            Self::RocketExport(item) => cargo(Transport::RocketExport, item),
            Self::OrbitalDrop(item) => cargo(Transport::OrbitalDrop, item),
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
#[derive(Debug, Serialize)]
pub struct Selector {
    pub role: &'static str,
    pub catalog: &'static str,
    pub title: &'static str,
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
    fn select(&mut self, role: &'static str, catalog: &'static str, title: &'static str) {
        self.selectors.push(Selector {
            role,
            catalog,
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
        let (group, label, caption, device) = match kind {
            Recipe => (MAKE, "配方", "选择配方", Some(("machine", "选择机器"))),
            Mining => (
                MAKE,
                "采矿",
                "选择资源",
                Some(("mining-machine", "选择采矿机")),
            ),
            Spoil => (MAKE, "变质", "选择会变质的物品", None),
            Plant => (MAKE, "种植", "选择种子", None),
            ItemFuel => (POWER, "物品燃料", "选择燃料", None),
            ItemLaunch => ("太空物流", "火箭发射", "选择发射物品", None),
            Generator => (
                POWER,
                "发电机",
                "选择发电机",
                Some(("generator", "选择发电机")),
            ),
            Boiler => (POWER, "锅炉", "选择锅炉", Some(("boiler", "选择锅炉"))),
            Reactor => (
                POWER,
                "反应堆",
                "选择反应堆",
                Some(("reactor", "选择反应堆")),
            ),
            FusionReactor => (
                POWER,
                "聚变反应堆",
                "选择聚变反应堆",
                Some(("fusion-reactor", "选择聚变反应堆")),
            ),
            FusionGenerator => (
                POWER,
                "聚变发电机",
                "选择聚变发电机",
                Some(("fusion-generator", "选择聚变发电机")),
            ),
            Solar => (
                POWER,
                "太阳能",
                "选择太阳能板",
                Some(("solar-panel", "选择太阳能板")),
            ),
            FluidFuel => (POWER, "流体燃料", "选择热值流体（燃料）", None),
            FluidHeat => (POWER, "流体热", "选择提热流体", None),
            TileDispose => ("地格处理", "地格销毁", "选择物品", None),
            VirtualScience => (MAKE, "虚拟科研", "选择科研包", None),
            Process => ("", "生产方式", "选择生产方式", None),
            Unsupported => return None,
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
            f.select("process", "entity", caption);
        }
        if fields.recipe.is_some() {
            f.select("recipe", "recipe", caption);
        }
        if fields.resource.is_some() {
            f.select("resource", "resource", caption);
        }
        if fields.item.is_some() {
            f.select("item", "item", caption);
        }
        if fields.machine.is_some() && fields.process.is_none() {
            let (catalog, title) = device.expect("a selectable machine needs a catalog");
            f.select("machine", catalog, title);
        }
        if fields.fluid.is_some() {
            f.select(
                "fluid",
                "fluid",
                if fields.machine.is_some() {
                    "选择流体"
                } else {
                    caption
                },
            );
        }
        if fields.tile.is_some() {
            f.select("tile", "tile", "选择可销毁物品的地格");
        }
        if fields.accumulator.is_some() {
            f.select("accumulator", "accumulator", "选择蓄电器");
        }
        Some(f)
    }
}

/// Sent once through the generated desktop contract, never repeated per
/// row. Native and external clients may also inspect the same definitions.
pub fn forms() -> Vec<Form> {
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
        f.select("item", "item", title);
        forms.push(f);
    }
    forms
}

pub(crate) fn device_kind(catalog: &str) -> Option<MechanicKind> {
    // Only editor facts need the reverse lookup. Many rows can share a
    // device. Build this table once, independent of any loaded prototype.
    static MAP: std::sync::LazyLock<Vec<(&'static str, MechanicKind)>> =
        std::sync::LazyLock::new(|| {
            forms()
                .into_iter()
                .filter_map(|f| {
                    let ActivityKind::Local(kind) = f.kind else {
                        return None;
                    };
                    let field = f.selectors.iter().find(|p| p.role == "machine")?;
                    Some((field.catalog, kind))
                })
                .collect()
        });
    MAP.iter()
        .find_map(|&(id, kind)| (id == catalog).then_some(kind))
}
