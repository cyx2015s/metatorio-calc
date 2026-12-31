//! File-only identity. A released reader expects an integer at
//! `schema_version`. Writing the contract at the same key makes that reader
//! reject a new document even if it ignores all other unknown fields.
use super::{
    AppDocument, DualVar, ExternalInput, FlowTarget, LocatedMechanic, ProjectDocument,
    TargetExpression, fields,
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
}

impl FileOrigin {
    pub(crate) const LEGACY: Self = Self { released: Some(2) };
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

fn local_rows(p: &ProjectDocument) -> impl Iterator<Item = &metatorio_core::LocalActivity> {
    p.factories
        .iter()
        .flat_map(|f| f.mechanics.iter().map(|r| &r.mechanic))
        .chain(p.universes.iter().flat_map(|u| {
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
                self.factories.iter().any(|f| local(&f.overrides)),
            ),
            (
                "宇宙工厂覆盖",
                self.universes.iter().any(|u| local(&u.overrides)),
            ),
        ]
        .into_iter()
        .filter_map(|(label, active)| active.then_some(label))
    }

    fn uses_mode_limits(&self) -> bool {
        self.factories.iter().flat_map(|f| &f.budgets)
            .chain(self.universes.iter().flat_map(|u| &u.budgets))
            .any(|b|matches!(&b.metric,Indicator::Linear(d) if d.terms.iter().any(|t|matches!(t.measure, Measure::Mode(_)))))
    }

    // Include *saved* terms, even if a zero coefficient keeps them out
    // of the current LP. A device alone persists only its ProcessKey.
    fn uses_resources(&self) -> bool {
        fn table<F: FlowKey>(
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
                .any(|key| matches!(key.flow(), DualVar::Resource(_)))
                || budgets.iter().any(|budget| match &budget.metric {
                    Indicator::Supply(r) => matches!(r.flow, DualVar::Resource(_)),
                    Indicator::Linear(d) => d.terms.iter().any(|t| {
                        matches!(
                            &t.measure,
                            Measure::Supply(DualVar::Resource(_))
                                | Measure::NetInput(DualVar::Resource(_))
                                | Measure::NetOutput(DualVar::Resource(_))
                        )
                    }),
                    _ => false,
                })
        }
        self.factories.iter().any(|f| {
            table(
                &f.targets,
                &f.external_inputs,
                &f.target_expressions,
                &f.budgets,
            )
        }) || self.universes.iter().any(|u| {
            table(
                &u.targets,
                &u.external_inputs,
                &u.target_expressions,
                &u.budgets,
            )
        })
    }

    fn uses_filters(&self) -> bool {
        !self.planning.process_filters.is_empty()
            || self
                .factories
                .iter()
                .map(|f| &f.overrides)
                .chain(self.universes.iter().map(|u| &u.overrides))
                .any(|l| {
                    l.value::<fields::ProcessFilters>()
                        .is_some_and(|v| !v.is_empty())
                })
    }

    fn extensions(&self) -> bool {
        !self.row_annotations.is_empty()
            || !self.inspection_settings.is_empty()
            || self
                .factories
                .iter()
                .any(|f| !f.inspection_settings.is_empty())
            || self
                .universes
                .iter()
                .any(|u| !u.inspection_settings.is_empty())
    }
}

fn features(projects: &[ProjectDocument]) -> FileFeatures {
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
        .uses("launch-selection", launch)
        .uses("process-keys", process)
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
}

impl<'de> Deserialize<'de> for AppDocument {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct File {
            schema_version: Header,
            projects: Vec<ProjectDocument>,
        }
        let File {
            schema_version,
            projects,
        } = File::deserialize(de)?;
        let origin = match schema_version {
            Header::Released(n) => {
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
                FileOrigin { released: Some(n) }
            }
            Header::Declared(header) => {
                features(&projects)
                    .check(&header)
                    .map_err(de::Error::custom)?;
                FileOrigin::default()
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
            schema_version: features(&self.projects).contract(),
            projects: &self.projects,
        }
        .serialize(serializer)
    }
}
