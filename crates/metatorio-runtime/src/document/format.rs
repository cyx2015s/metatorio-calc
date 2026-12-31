//! File-only identity. A released reader expects an integer at
//! `schema_version`. Writing the contract at the same key makes that reader
//! reject a new document even if it ignores all other unknown fields.
use super::{
    AppDocument, DualVar, ExternalInput, FactoryDocument, FlowTarget, LocatedMechanic,
    PlanningPreferences, ProjectDocument, ProjectId, ProjectSettings, SavedRowAnnotation,
    StoredScope, TargetExpression, UniverseDocument, default_project_name, fields,
};
use crate::{
    analysis::{Budget, Indicator, Measure},
    flow::FlowKey,
};
use metatorio_games::{FileContract, FileFeatures};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Kept only until import, so an old file can warn about changed semantics
/// even when passed through `ProjectImport::into_document`. Never saved.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FileOrigin {
    released: Option<u8>,
    pub(crate) ordered_fuels: bool,
}

impl FileOrigin {
    pub(crate) const LEGACY: Self = Self {
        released: Some(2),
        ordered_fuels: true,
    };
    pub(crate) fn first(self) -> bool {
        self.released == Some(1)
    }
    pub fn is_legacy(self) -> bool {
        self.released.is_some()
    }
}

// Only the legacy reader knows about numeric versions. The absence of the
// field has the same meaning as in the released typed editor.
enum Header {
    Released(u8),
    Declared(FileContract),
}
impl Default for Header {
    fn default() -> Self {
        Self::Released(2)
    }
}

impl<'de> Deserialize<'de> for Header {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Header;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("工程能力声明或已发布的旧格式编号")
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Header, E> {
                match n {
                    1 | 2 => Ok(Header::Released(n as u8)),
                    _ => Err(E::custom(format!(
                        "不支持数字工程格式 {n}。仅可导入正式旧格式 1、2 或带能力声明的工程"
                    ))),
                }
            }
            fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<Header, M::Error> {
                FileContract::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(Header::Declared)
            }
        }
        de.deserialize_any(Visitor)
    }
}

// Preserve the released positional layout. The new field comes after every
// old slot, so it can only be supplied by name without mixing both layouts.
// Decode directly into the typed rows to retain unknown-field diagnostics.
#[derive(Deserialize, Default)]
#[serde(default)]
struct IncomingProject {
    id: ProjectId,
    #[serde(default = "default_project_name")]
    name: String,
    settings: ProjectSettings,
    planning: PlanningPreferences,
    context_id: Option<String>,
    #[serde(deserialize_with = "present")]
    factories: Option<Vec<FactoryDocument>>,
    #[serde(deserialize_with = "present")]
    universes: Option<Vec<UniverseDocument>>,
    row_annotations: Vec<SavedRowAnnotation>,
    inspection_settings: crate::settings::InspectionSettings,
    #[serde(deserialize_with = "present")]
    scopes: Option<Vec<StoredScope>>,
}

// Missing and explicitly empty lists have different wire contracts. A
// supplied null is not a list, including in a positional project.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

impl IncomingProject {
    fn finish<E: de::Error>(self, ordered: bool) -> Result<ProjectDocument, E> {
        if ordered && (self.factories.is_some() || self.universes.is_some()) {
            return Err(E::custom(
                "同一工程文件不能混用 scopes 和 factories、universes",
            ));
        }
        // Released documents displayed every factory before every universe.
        let scopes = self.scopes.unwrap_or_else(|| {
            self.factories
                .unwrap_or_default()
                .into_iter()
                .map(StoredScope::Factory)
                .chain(
                    self.universes
                        .unwrap_or_default()
                        .into_iter()
                        .map(StoredScope::Universe),
                )
                .collect()
        });
        Ok(ProjectDocument {
            id: self.id,
            name: self.name,
            settings: self.settings,
            planning: self.planning,
            context_id: self.context_id,
            scopes,
            row_annotations: self.row_annotations,
            inspection_settings: self.inspection_settings,
        })
    }
}

impl<'de> Deserialize<'de> for ProjectDocument {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let project = IncomingProject::deserialize(de)?;
        let ordered = project.scopes.is_some();
        project.finish(ordered)
    }
}

fn local_rows(p: &ProjectDocument) -> impl Iterator<Item = &metatorio_core::LocalActivity> {
    p.factories()
        .flat_map(|f| f.mechanics.iter().map(|r| &r.mechanic))
        .chain(p.universes().flat_map(|u| {
            u.mechanics.iter().filter_map(|r| match &r.mechanic {
                LocatedMechanic::Local(r) => Some(&r.mechanic),
                LocatedMechanic::Cargo(_) => None,
            })
        }))
}

impl ProjectDocument {
    pub(crate) fn rate_scopes(&self) -> impl Iterator<Item = &'static str> {
        let local = |layer: &crate::LocalSettings| {
            layer
                .value::<fields::OrbitalTransportCosts>()
                .is_some_and(|c| c.item_flow_penalty_per_sec > 0.)
        };
        [
            (
                "项目默认值",
                self.settings
                    .orbital_transport_costs
                    .item_flow_penalty_per_sec
                    > 0.,
            ),
            (
                "普通工厂覆盖",
                self.factories().any(|f| local(&f.overrides)),
            ),
            (
                "宇宙工厂覆盖",
                self.universes().any(|u| local(&u.overrides)),
            ),
        ]
        .into_iter()
        .filter_map(|(label, active)| active.then_some(label))
    }

    fn uses_mode_limits(&self) -> bool {
        self.scopes.iter().flat_map(StoredScope::budgets).any(|b| {
            matches!(&b.metric, Indicator::Linear(d)
                if d.terms.iter().any(|t| matches!(t.measure, Measure::Mode(_))))
        })
    }

    // Include *saved* terms, even if a zero coefficient keeps them out
    // of the current LP. A device alone persists only its ProcessKey.
    fn any_saved_flow(&self, matches: fn(&DualVar) -> bool) -> bool {
        fn table<F: FlowKey>(
            matches: fn(&DualVar) -> bool,
            targets: &[FlowTarget<F>],
            inputs: &[ExternalInput<F>],
            expressions: &[TargetExpression<F>],
            budgets: &[Budget],
        ) -> bool {
            targets
                .iter()
                .map(|row| &row.flow)
                .chain(inputs.iter().map(|row| &row.flow))
                .chain(
                    expressions
                        .iter()
                        .flat_map(|row| row.terms.iter().map(|term| &term.flow)),
                )
                .any(|key| matches(key.flow()))
                || budgets.iter().any(|budget| match &budget.metric {
                    Indicator::Supply(r) => matches(&r.flow),
                    Indicator::Linear(d) => d.terms.iter().any(|t| match &t.measure {
                        Measure::Supply(flow)
                        | Measure::NetInput(flow)
                        | Measure::NetOutput(flow) => matches(flow),
                        _ => false,
                    }),
                    _ => false,
                })
        }
        self.scopes.iter().any(|scope| match scope {
            StoredScope::Factory(f) => table(
                matches,
                &f.targets,
                &f.external_inputs,
                &f.target_expressions,
                &f.budgets,
            ),
            StoredScope::Universe(u) => table(
                matches,
                &u.targets,
                &u.external_inputs,
                &u.target_expressions,
                &u.budgets,
            ),
        })
    }

    fn milestones(&self) -> impl Iterator<Item = &super::Milestone> {
        self.settings.milestones.iter().chain(
            self.scopes
                .iter()
                .filter_map(|scope| scope.overrides().value::<fields::Milestones>())
                .flatten(),
        )
    }

    fn uses_resources(&self) -> bool {
        self.milestones().any(|m| m.node.resource_id().is_some())
            || self.any_saved_flow(|flow| flow.resource_id().is_some())
    }

    pub(crate) fn uses_fuel_ports(&self) -> bool {
        self.any_saved_flow(|flow| flow.fuel_categories().is_some())
    }

    fn uses_sites(&self) -> bool {
        self.planning.orbital_links.is_some()
            || self
                .scopes
                .iter()
                .any(|s| s.overrides().value::<fields::OrbitalLinks>().is_some())
            || self.universes().any(|u| {
                u.mechanics
                    .iter()
                    .flat_map(|r| r.mechanic.sites())
                    .chain(u.targets.iter().map(|r| &r.flow.location))
                    .chain(u.external_inputs.iter().map(|r| &r.flow.location))
                    .chain(
                        u.target_expressions
                            .iter()
                            .flat_map(|r| r.terms.iter().map(|t| &t.flow.location)),
                    )
                    .chain(u.budgets.iter().flat_map(|b| b.metric.locations()))
                    .any(metatorio_core::Location::is_specific)
            })
    }

    fn uses_filters(&self) -> bool {
        !self.planning.process_filters.is_empty()
            || self.scopes.iter().map(StoredScope::overrides).any(|l| {
                l.value::<fields::ProcessFilters>()
                    .is_some_and(|v| !v.is_empty())
            })
    }

    fn extensions(&self) -> bool {
        !self.row_annotations.is_empty()
            || !self.inspection_settings.is_empty()
            || self.scopes.iter().any(|scope| match scope {
                StoredScope::Factory(f) => !f.inspection_settings.is_empty(),
                StoredScope::Universe(u) => !u.inspection_settings.is_empty(),
            })
    }
}

/// Only project data may use the old per-kind spelling. A loaded node
/// immediately shares the same address as a new editor command.
pub(super) fn milestone_address<'de, D: Deserializer<'de>>(
    de: D,
) -> Result<metatorio_core::Accessible, D::Error> {
    use metatorio_core::Accessible;
    #[derive(Deserialize)]
    enum Released {
        Tech(String),
        Recipe(String),
        Quality(String),
        Space(String),
        Item(String),
        Fluid(String),
        Entity(String),
        Planet(String),
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Address(Accessible),
        Legacy(Released),
    }
    Ok(match Stored::deserialize(de)? {
        Stored::Address(node) => node,
        Stored::Legacy(old) => match old {
            Released::Tech(name) => Accessible::technology(name),
            Released::Recipe(name) => Accessible::recipe(name),
            Released::Quality(name) => Accessible::quality(name),
            Released::Space(name) => Accessible::space(name),
            Released::Item(name) => Accessible::item(name),
            Released::Fluid(name) => Accessible::fluid(name),
            Released::Entity(name) => Accessible::entity(name),
            Released::Planet(name) => Accessible::planet(name),
        },
    })
}

const FUEL_SETS: &str = "fuel-category-sets";

fn features(projects: &[ProjectDocument], ordered: bool, origin: FileOrigin) -> FileFeatures {
    let mut launch = false;
    let mut process = false;
    for row in projects.iter().flat_map(local_rows) {
        let c = row.components();
        launch |= c.launch.is_some();
        process |= c.process.is_some();
        if launch && process {
            break;
        }
    }
    FileFeatures::new(crate::factorio::ID)
        .uses(
            "scoped-settings",
            projects.iter().any(ProjectDocument::has_local_settings),
        )
        .uses(
            "extension-records",
            projects.iter().any(ProjectDocument::extensions),
        )
        .uses(
            "inactive-zero-terms",
            projects.iter().any(ProjectDocument::has_zero_terms),
        )
        .uses(
            "inventory-sites",
            projects.iter().any(ProjectDocument::uses_sites),
        )
        .uses("launch-selection", launch)
        .uses("process-keys", process)
        .uses(
            "prototype-milestones",
            projects
                .iter()
                .flat_map(ProjectDocument::milestones)
                .any(|m| m.node.prototype().is_some()),
        )
        .uses(
            "resource-keys",
            projects.iter().any(ProjectDocument::uses_resources),
        )
        .uses(
            "process-measures",
            projects.iter().any(ProjectDocument::uses_mode_limits),
        )
        .uses(
            "process-filters",
            projects.iter().any(ProjectDocument::uses_filters),
        )
        .uses(
            "gross-item-flow",
            projects.iter().any(|p| p.rate_scopes().next().is_some()),
        )
        .uses("ordered-scopes", ordered)
        .uses(
            FUEL_SETS,
            !origin.ordered_fuels && projects.iter().any(ProjectDocument::uses_fuel_ports),
        )
}

impl<'de> Deserialize<'de> for AppDocument {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct File {
            schema_version: Header,
            projects: Vec<IncomingProject>,
        }
        let File {
            schema_version,
            projects,
        } = File::deserialize(de)?;
        let ordered = projects.iter().any(|p| p.scopes.is_some());
        let projects = projects
            .into_iter()
            .map(|p| p.finish(ordered))
            .collect::<Result<Vec<_>, D::Error>>()?;
        let origin = match schema_version {
            Header::Released(n) => {
                if ordered {
                    return Err(de::Error::custom("scopes 需要工程能力声明 ordered-scopes"));
                }
                if projects.iter().any(|p| {
                    p.has_local_settings()
                        || p.extensions()
                        || p.uses_filters()
                        || p.uses_mode_limits()
                        || p.uses_resources()
                }) {
                    return Err(de::Error::custom(
                        "本地设置 overrides、扩展记录、资源契约、工作点限制或计量需要工程能力声明",
                    ));
                }
                FileOrigin {
                    released: Some(n),
                    ..FileOrigin::LEGACY
                }
            }
            Header::Declared(header) => {
                // Earlier writers gave each permutation its own balance. A
                // missing declaration is an import with a protected source,
                // never permission to overwrite under the new semantics.
                let origin = FileOrigin {
                    ordered_fuels: !header.requires.iter().any(|id| id == FUEL_SETS)
                        && projects.iter().any(ProjectDocument::uses_fuel_ports),
                    ..FileOrigin::default()
                };
                features(&projects, ordered, origin)
                    .check(&header)
                    .map_err(de::Error::custom)?;
                origin
            }
        };
        Ok(Self { projects, origin })
    }
}

impl Serialize for AppDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct File<'a> {
            schema_version: FileContract,
            projects: &'a [ProjectDocument],
        }
        // Never reuse a header saved at decode time. Detached callers may
        // edit the payload before serializing it again.
        if self
            .check_legacy_quality()
            .map_err(serde::ser::Error::custom)?
        {
            let mut migrated = self.clone();
            migrated.migrate_legacy_major_quality();
            return migrated.serialize(serializer);
        }
        File {
            schema_version: features(
                &self.projects,
                !self.projects.is_empty(),
                FileOrigin::default(),
            )
            .contract(),
            projects: &self.projects,
        }
        .serialize(serializer)
    }
}
