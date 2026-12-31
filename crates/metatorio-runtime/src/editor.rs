//! Read-only, component-shaped publication for production editors.
//! This boundary has no deserializer. Edits must use checked commands,
//! including edits initiated by a host with an older component snapshot.
pub use crate::{ActivityKind, PrototypeRole};
use crate::{
    ExternalInput, FactoryId, FlowTarget, MechanicAction as Edit, MechanicId, MechanicKind,
    SelectionEdit, TargetExpressionId, TargetTerm,
    document::ProjectContent,
    state::{
        mechanism::Transport,
        read::{ReadContent, ReadRow},
    },
    validate::MechanicPicker as Pick,
};
use metatorio_core::{IdWithQuality, Location, dimensions::Dimensions, mechanic::ComponentValues};
use metatorio_data::store::PrototypeGroup as Group;
use serde::Serialize;

mod preview;
pub use preview::{MechanicColumn, MechanicPreview, PreviewRows, UnitExpansion};
mod site;
pub use site::ProcessSite;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct EditorDocument {
    pub projects: Vec<ProjectContent<ProductionTable>>,
}

/// Raw row coordinates are editable independently of the resolved default.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProductionTable {
    pub id: FactoryId,
    pub name: String,
    pub settings: crate::FactoryEnvironment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_location: Option<Location>,
    pub discover_sites: bool,
    pub mechanics: Vec<ProductionRow>,
    pub targets: Vec<SiteRow<FlowTarget>>,
    pub target_expressions: Vec<ExpressionRow>,
    pub external_inputs: Vec<SiteRow<ExternalInput>>,
    pub strict_source: bool,
    pub strict_sink: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<crate::analysis::Budget>,
    #[serde(skip_serializing_if = "crate::LocalSettings::is_empty")]
    pub overrides: crate::LocalSettings,
    #[serde(skip_serializing_if = "crate::settings::InspectionSettings::is_empty")]
    pub inspection_settings: crate::settings::InspectionSettings,
}

/// The optional site belongs to one editable resource. Terms in the
/// same expression can refer to different places.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SiteRow<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(skip_serializing_if = "Dimensions::is_empty")]
    pub dimensions: Dimensions,
    #[serde(flatten)]
    pub row: T,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExpressionRow {
    pub id: TargetExpressionId,
    pub constant: f64,
    pub terms: Vec<SiteRow<TargetTerm>>,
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
            Self::Cargo(direction, ..) => ActivityKind::Cargo(direction),
        }
    }

    pub fn editor_components(self) -> ComponentValues<ActivityKind> {
        match self {
            Self::Local(fields) => fields.values(),
            Self::Cargo(_, item, platform) => ComponentValues {
                platform: Some(platform.clone()),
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
macro_rules! selector_roles {
    (
        graded { $( $g:ident: $graded:ident, )+ }
        named { $( $n:ident: $named:ident, )+ }
        $($rest:tt)*
    ) => {
        impl PrototypeRole {
            fn graded(self) -> bool {
                matches!(self, $( Self::$graded )|+)
            }

            // A provider owns the device and its quality as a tuple.
            fn offered(self, row: metatorio_core::mechanic::MechanicComponents<'_>) -> bool {
                self != Self::Machine || row.process.is_none()
            }

            pub(crate) fn on(row: metatorio_core::mechanic::MechanicComponents<'_>) -> impl Iterator<Item = Self> {
                [
                    $( row.$g.map(|_| Self::$graded), )+
                    $( row.$n.map(|_| Self::$named), )+
                    row.process.map(|_| Self::Process),
                ]
                .into_iter()
                .flatten()
                .filter(move |role| role.offered(row))
            }
        }

        impl SelectionEdit {
            /// Borrow the selected catalog name and optional quality without
            /// applying a draft to a dummy entity. A mode owns a whole tuple.
            pub fn prototype(&self) -> Option<(&str, Option<&str>)> {
                match self {
                    $( Self::$graded(v) => Some((&v.id, Some(&v.quality))), )+
                    $( Self::$named(v) => Some((v, None)), )+
                    Self::Process(_) => None,
                }
            }
        }

        impl Selector {
            pub fn reference<'a>(&self, content: ReadContent<'a>) -> Option<Reference<'a>> {
                use Reference::*;
                use PrototypeRole::*;
                Some(match content {
                    ReadContent::Local(m) if self.role.offered(m) => match self.role {
                        $( $graded => Graded(m.$g?, |v| Edit::Select(SelectionEdit::$graded(v))), )+
                        $( $named => Name(m.$n?, |v| Edit::Select(SelectionEdit::$named(v))), )+
                        Process => return None,
                    },
                    ReadContent::Cargo(_, item,_)
                        if self.role == Item => Graded(item, |v| Edit::Select(SelectionEdit::Item(v))),
                    _ => return None,
                })
            }
        }
    };
}

metatorio_core::production_roles!(selector_roles);

#[derive(Debug, Serialize)]
pub struct Selector {
    pub role: PrototypeRole,
    pub graded: bool,
    /// Missing means the full prototype catalog. Process selectors request
    /// whole operating points, never a list of device names.
    pub picker: Option<Pick>,
    /// The edit may reselect the machine for the chosen work.
    pub selects_work: bool,
    pub catalog: &'static str,
    pub label: &'static str,
    pub title: &'static str,
}

/// A borrowed selection and its matching write. A provider choice must
/// instead be committed as a whole, through the installed provider.
pub enum Reference<'a> {
    Name(&'a str, fn(String) -> Edit),
    Graded(&'a IdWithQuality, fn(IdWithQuality) -> Edit),
}

impl Selector {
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
            Tile => record.component::<TileComponent>().is_some(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Form {
    pub kind: ActivityKind,
    pub label: &'static str,
    pub group: &'static str,
    pub cargo: bool,
    /// All present slots, including launch, fuel, modules and temperatures.
    /// A process owns its machine. Only the selectors below are references
    /// that may be chosen independently.
    pub components: Vec<&'static str>,
    /// The atomic first selection. None allows an empty draft.
    pub required_selection: Option<PrototypeRole>,
    /// A draft without an installed machine still has its layout limits.
    pub allows_fluid_fuel: bool,
    pub default_neighbours: Option<u8>,
    pub selectors: Vec<Selector>,
}

impl PrototypeRole {
    pub(crate) fn selects_work(self) -> bool {
        matches!(self, Self::Recipe | Self::Resource)
    }
}

impl Form {
    fn select(&mut self, role: PrototypeRole, caption: &'static str) {
        use PrototypeRole::*;
        let query = Some(Pick::Prototype(role));
        let (label, title, catalog, picker) = match role {
            Machine => {
                let ActivityKind::Local(kind) = self.kind else {
                    unreachable!()
                };
                let device =
                    crate::prototype::equipment(kind).expect("device selector needs a catalog");
                (device.label, device.title, device.catalog, query)
            }
            Process => ("生产方式", caption, "entity", query),
            Recipe => ("配方", caption, "recipe", None),
            Resource => ("资源", caption, "resource", query),
            Item => (
                "物品",
                caption,
                "item",
                if self.cargo { None } else { query },
            ),
            Fluid => {
                let title = if self.selectors.is_empty() {
                    caption
                } else {
                    "选择流体"
                };
                ("流体", title, "fluid", query)
            }
            Tile if self.kind == ActivityKind::Local(MechanicKind::TileDispose) => {
                ("地格", "选择可销毁物品的地格", "tile", query)
            }
            Tile => ("地格", "选择地格", "tile", None),
            Accumulator => ("蓄电器", "选择蓄电器", "accumulator", None),
        };
        self.selectors.push(Selector {
            role,
            graded: role.graded(),
            picker,
            selects_work: role.selects_work(),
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
            Process => (MAKE, "生产方式", "选择生产方式"),
            _ => (POWER, machine?.label, machine?.title),
        };
        let kind = ActivityKind::Local(kind);
        let mut f = Form {
            kind,
            components: fields.values::<ActivityKind>().component_names().collect(),
            required_selection: kind.required_selection(),
            label,
            group,
            cargo: false,
            allows_fluid_fuel: fields.allows_fluid_fuel(),
            default_neighbours: fields
                .neighbours
                .map(|_| metatorio_data::fusion::DEFAULT_REACTOR_NEIGHBOURS),
            selectors: vec![],
        };
        // Layout controls presence, the game's presentation policy controls
        // ordering. Prefer the work over the machine and its auxiliary ports.
        let mut roles: Vec<_> = PrototypeRole::on(fields).collect();
        roles.sort_by_key(|role| {
            use PrototypeRole as R;
            match role {
                required if Some(*required) == f.required_selection => 0,
                R::Recipe | R::Resource | R::Item | R::Process => 1,
                R::Machine => 2,
                R::Fluid | R::Tile | R::Accumulator => 3,
            }
        });
        for role in roles {
            f.select(role, caption);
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
        let kind = ActivityKind::Cargo(direction);
        let mut f = Form {
            kind,
            components: kind
                .initial()
                .expect("cargo roles")
                .editor_components()
                .component_names()
                .collect(),
            required_selection: kind.required_selection(),
            label,
            group: "太空物流",
            cargo: true,
            allows_fluid_fuel: false,
            default_neighbours: None,
            selectors: vec![],
        };
        f.select(PrototypeRole::Item, title);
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
