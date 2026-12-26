//! A scope owns only the settings that it has explicitly detached.
//! Lists are ordered resources, not sets of per-item patches. A local empty
//! list and a local null limit both differ from inheritance.
//!
//! The declaration below is shared by persistence, message validation and
//! projection. The solver and candidate search only see resolved values.
use crate::analysis::AnalysisScope;
use crate::document::*;
use crate::{LpSolver, PlanningAction as Plan, ProjectAction as Edit, RuntimeError};
use metatorio_core::IdWithQuality;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedSettings {
    pub settings: ProjectSettings,
    pub planning: PlanningPreferences,
}

macro_rules! scoped_fields {
    ($($key:ident : $section:ident . $field:ident : $ty:ty => $edit:pat),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[serde(rename_all = "snake_case")]
        pub enum SettingKey { $($key),+ }

        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[serde(tag = "field", content = "value", rename_all = "snake_case", deny_unknown_fields)]
        pub enum SettingValue { $($key($ty)),+ }

        impl SettingKey {
            pub const ALL: &'static [Self] = &[$(Self::$key),+];

            pub(crate) fn for_edit(edit: &Edit) -> Result<Self, RuntimeError> {
                match edit {
                    $($edit => Ok(Self::$key),)+
                    _ => Err(RuntimeError::InvalidOperation("此操作不是可单独覆盖的工厂设置")),
                }
            }

            pub(crate) fn changed(self, before: &ProjectDocument, after: &ProjectDocument) -> bool {
                match self {
                    $(Self::$key => before.$section.$field != after.$section.$field),+
                }
            }

            pub(crate) fn capture(self, from: &ResolvedSettings) -> SettingValue {
                match self {
                    $(Self::$key => SettingValue::$key(from.$section.$field.clone())),+
                }
            }
        }

        impl SettingValue {
            pub fn key(&self) -> SettingKey {
                match self { $(Self::$key(_) => SettingKey::$key),+ }
            }
            fn apply(&self, to: &mut ResolvedSettings) {
                match self {
                    $(Self::$key(value) => to.$section.$field.clone_from(value)),+
                }
            }
        }
    };
}

scoped_fields! {
    AllAccessible: settings.all_accessible: bool => Edit::SetAllAccessible { .. },
    Milestones: settings.milestones: Vec<Milestone> =>
        Edit::AddMilestone { .. } | Edit::SetMilestoneUnlocked { .. } |
        Edit::RemoveMilestone { .. } | Edit::SetDefaultMilestones,
    InfiniteLevels: settings.infinite_levels: Vec<InfiniteTechLevel> =>
        Edit::SetInfiniteTechLevel { .. } | Edit::RemoveInfiniteTechLevel { .. },
    IgnoreProductivity: settings.ignore_productivity: bool => Edit::SetIgnoreProductivity { .. },
    MiningProductivity: settings.mining_productivity: f64 => Edit::SetMiningProductivity { .. },
    RecipeProductivity: settings.recipe_productivity: Vec<RecipeProductivity> =>
        Edit::SetRecipeProductivity { .. } | Edit::RemoveRecipeProductivity { .. },
    MajorQuality: settings.major_quality: String => Edit::SetMajorQuality { .. },
    QualityLimit: settings.quality_limit: Option<String> => Edit::SetQualityLimit { .. },
    TimeScale: settings.time_scale: TimeScale => Edit::SetTimeScale { .. },
    Solver: settings.solver: LpSolver => Edit::SetSolver { .. },
    ReactorNeighbours: settings.reactor_neighbours: BTreeMap<String, u8> =>
        Edit::SetReactorNeighbours { .. },
    OrbitalTransportCosts: settings.orbital_transport_costs: OrbitalTransportCosts =>
        Edit::SetOrbitalTransportCosts { .. },
    PreserveExistingMechanics: planning.preserve_existing_mechanics: bool =>
        Edit::Planning(Plan::SetPreserveExistingMechanics { .. }),
    IgnoreSurfaceConditions: planning.ignore_surface_conditions: bool =>
        Edit::Planning(Plan::SetIgnoreSurfaceConditions { .. }),
    AlternativeCount: planning.alternative_count: usize =>
        Edit::Planning(Plan::SetAlternativeCount { .. }),
    MachinePreferences: planning.machine_preferences: Vec<IdWithQuality> =>
        Edit::Planning(Plan::AddMachinePreference { .. } | Plan::RemoveMachinePreference { .. }
            | Plan::ReorderMachinePreference { .. }),
    EnumerateModules: planning.enumerate_modules: Vec<IdWithQuality> =>
        Edit::Planning(Plan::AddEnumeratedModule { .. } | Plan::RemoveEnumeratedModule { .. }
            | Plan::UseBestModules { .. }),
    EnumerateBeacons: planning.enumerate_beacons: Vec<AutoBeaconPlan> =>
        Edit::Planning(Plan::AddEnumeratedBeacon | Plan::AddEnumeratedBeaconWithPrototype { .. }
            | Plan::RemoveEnumeratedBeacon { .. } | Plan::SetEnumeratedBeacon { .. }
            | Plan::SetEnumeratedBeaconStrategy { .. } | Plan::EnumeratedBeaconModule { .. }),
}

/// Sparse and canonical. There can be at most one value per field, even
/// for user-supplied files. No temporary entity IDs enter the wire format.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(transparent)]
pub struct LocalSettings(Vec<SettingValue>);

impl<'de> Deserialize<'de> for LocalSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut entries = Vec::<SettingValue>::deserialize(deserializer)?;
        entries.sort_by_key(SettingValue::key);
        if entries.windows(2).any(|w| w[0].key() == w[1].key()) {
            return Err(serde::de::Error::custom("同一工厂重复指定了一个本地设置"));
        }
        let layer = Self(entries);
        layer.validate().map_err(serde::de::Error::custom)?;
        Ok(layer)
    }
}

impl LocalSettings {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &SettingValue> {
        self.0.iter()
    }
    pub fn get(&self, key: SettingKey) -> Option<&SettingValue> {
        self.0.iter().find(|entry| entry.key() == key)
    }
    pub fn contains(&self, key: SettingKey) -> bool {
        self.get(key).is_some()
    }
    pub(crate) fn set(&mut self, value: SettingValue) {
        match self.0.binary_search_by_key(&value.key(), SettingValue::key) {
            Ok(index) => self.0[index] = value,
            Err(index) => self.0.insert(index, value),
        }
    }
    pub(crate) fn inherit(&mut self, fields: &[SettingKey]) {
        self.0.retain(|v| !fields.contains(&v.key()));
    }
    pub fn resolve(&self, project: &ProjectDocument) -> ResolvedSettings {
        let mut result = ResolvedSettings {
            settings: project.settings.clone(),
            planning: project.planning.clone(),
        };
        for value in &self.0 {
            value.apply(&mut result);
        }
        result
    }
}

impl ProjectDocument {
    pub fn overrides(&self, target: AnalysisScope) -> Result<&LocalSettings, RuntimeError> {
        let project = self.id;
        match target {
            AnalysisScope::Factory(factory) => self
                .factories
                .iter()
                .find(|f| f.id == factory)
                .map(|f| &f.overrides)
                .ok_or(RuntimeError::FactoryNotFound { project, factory }),
            AnalysisScope::Universe(universe) => self
                .universes
                .iter()
                .find(|u| u.id == universe)
                .map(|u| &u.overrides)
                .ok_or(RuntimeError::UniverseNotFound { project, universe }),
        }
    }
    pub fn has_local_settings(&self) -> bool {
        self.factories.iter().any(|f| !f.overrides.is_empty())
            || self.universes.iter().any(|u| !u.overrides.is_empty())
    }
    pub fn resolved_settings(
        &self,
        target: AnalysisScope,
    ) -> Result<ResolvedSettings, RuntimeError> {
        Ok(self.overrides(target)?.resolve(self))
    }
}

/// Local edits never modify the defaults. Switching to local snapshots the
/// current value once. Following the project drops it, including a null or
/// an empty list. A single command is a single undoable transaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum SettingAction {
    Localize { fields: Vec<SettingKey> },
    Inherit { fields: Vec<SettingKey> },
    Set(Box<Edit>),
}

impl LocalSettings {
    /// Check the same structural invariants when the catalog is offline.
    /// Empty lists intentionally mask populated project lists.
    pub fn validate(&self) -> Result<(), RuntimeError> {
        fn unique<'a, K: Eq + std::hash::Hash + 'a>(
            mut items: impl Iterator<Item = &'a K>,
        ) -> bool {
            let mut seen = std::collections::HashSet::new();
            items.all(|item| seen.insert(item))
        }
        for entry in self.iter() {
            use SettingValue as V;
            let valid = match entry {
                V::MiningProductivity(x) => x.is_finite() && *x >= 0.0,
                V::RecipeProductivity(v) => {
                    v.iter().all(|i| {
                        !i.recipe.is_empty() && i.productivity.is_finite() && i.productivity >= 0.0
                    }) && unique(v.iter().map(|i| &i.recipe))
                }
                V::InfiniteLevels(v) => {
                    v.iter().all(|i| !i.tech.is_empty()) && unique(v.iter().map(|i| &i.tech))
                }
                V::Milestones(v) => unique(v.iter().map(|i| &i.node)),
                V::MajorQuality(q) | V::QualityLimit(Some(q)) => !q.is_empty(),
                V::AlternativeCount(n) => *n != 0,
                V::MachinePreferences(v) | V::EnumerateModules(v) => unique(v.iter()),
                V::OrbitalTransportCosts(costs) => {
                    costs.validate().map_err(RuntimeError::InvalidValue)?;
                    true
                }
                V::EnumerateBeacons(plans) => plans
                    .iter()
                    .flat_map(|p| &p.module_config.beacons)
                    .all(|b| b.share.is_finite() && b.share >= 0.0),
                _ => true,
            };
            if !valid {
                return Err(RuntimeError::InvalidValue(format!(
                    "本地设置 {:?} 的值无效或包含重复项",
                    entry.key()
                )));
            }
        }
        Ok(())
    }
}
