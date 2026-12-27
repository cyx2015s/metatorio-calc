//! Settings live on project and scope entities. A scope points to its project
//! independently for each inherited field. Its sparse file representation
//! contains only explicitly owned values, including null and empty lists.
//!
//! The registry links a component to its stable name, validation, projection
//! and invalidation policy. Entity handles are never serialized. Solver input
//! and legacy project files use the typed projections below, not dynamic JSON.
use crate::analysis::AnalysisScope;
use crate::document::{PlanningPreferences, ProjectDocument, ProjectSettings};
use crate::{ProjectAction, RuntimeError};
use metatorio_ecs::{Entity, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    any::{Any, TypeId},
    fmt,
    sync::Arc,
};

pub mod fields;
mod inspection;
pub use inspection::{InspectionControl, InspectionRegistry, InspectionSettings};
mod registry;
pub(crate) mod wire;
pub(crate) use registry::validate as validate_field;
pub use registry::{SettingRegistry, builtin_settings};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResolvedSettings {
    pub settings: ProjectSettings,
    pub planning: PlanningPreferences,
    /// Fields without a legacy Factorio projection. A host with additional
    /// providers must persist these alongside the built-in project defaults.
    #[serde(skip_serializing_if = "LocalSettings::is_empty")]
    pub extensions: LocalSettings,
}

/// Distinct markers are distinct columns, even for identical payload types.
pub trait SettingField: Sized + Send + Sync + 'static {
    const KEY: SettingKey = SettingKey::of::<Self>();
    type Value: Clone
        + fmt::Debug
        + PartialEq
        + Serialize
        + serde::de::DeserializeOwned
        + Send
        + Sync
        + 'static;
    const DEFINITION: Definition<Self::Value>;
}

#[derive(Debug)]
pub enum Setting<F: SettingField> {
    /// Published values are immutable. A history page, an inherited effective
    /// value and a detached calculation can point at the same payload.
    Own(Arc<F::Value>),
    Inherit(Entity),
}
impl<F: SettingField> Clone for Setting<F> {
    fn clone(&self) -> Self {
        match self {
            Self::Own(value) => Self::Own(value.clone()),
            Self::Inherit(owner) => Self::Inherit(*owner),
        }
    }
}

impl<F: SettingField> Setting<F> {
    pub fn own(value: F::Value) -> Self {
        Self::Own(Arc::new(value))
    }

    /// The only valid parent is an owner. This makes malformed links, cycles
    /// and attempts to follow a deleted entity explicit errors.
    pub fn resolve(world: &World, entity: Entity) -> Result<&F::Value, RuntimeError> {
        Self::shared(world, entity).map(Arc::as_ref)
    }

    fn shared(world: &World, entity: Entity) -> Result<&Arc<F::Value>, RuntimeError> {
        match world.get::<Self>(entity) {
            Some(Self::Own(v)) => Ok(v),
            Some(Self::Inherit(parent))
                if world.get::<registry::Owner>(entity)
                    == Some(&registry::Owner::Scope(*parent))
                    && world.get::<registry::Owner>(*parent) == Some(&registry::Owner::Project) =>
            {
                match world.get::<Self>(*parent) {
                    Some(Self::Own(v)) => Ok(v),
                    _ => Err(missing::<F>()),
                }
            }
            _ => Err(missing::<F>()),
        }
    }
}

fn missing<F: SettingField>() -> RuntimeError {
    RuntimeError::InvalidValue(format!("设置 {} 缺少值或继承来源失效", F::DEFINITION.name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingImpact {
    Display,
    Planning,
    Solve,
    Accessibility,
}

impl SettingImpact {
    pub fn solve(self) -> bool {
        matches!(self, Self::Solve | Self::Accessibility)
    }
    pub fn planning(self) -> bool {
        self != Self::Display
    }
    pub fn accessibility(self) -> bool {
        self == Self::Accessibility
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct SettingChange {
    pub key: SettingKey,
    pub ownership_changed: bool,
    pub value_changed: bool,
    pub impact: SettingImpact,
}

type Read<T> = for<'a> fn(&'a ProjectSettings, &'a PlanningPreferences) -> &'a T;
type Write<T> = for<'a> fn(&'a mut ProjectSettings, &'a mut PlanningPreferences) -> &'a mut T;

pub struct Definition<T> {
    name: &'static str,
    label: &'static str,
    impact: SettingImpact,
    origin: Origin<T>,
    check: fn(&T) -> bool,
}

enum Origin<T> {
    Builtin {
        read: Read<T>,
        write: Write<T>,
        #[cfg(feature = "specta")]
        shape: fn(&mut specta::Types) -> specta::datatype::DataType,
    },
    Extension(fn() -> T),
}

impl<T> Definition<T> {
    pub const fn new(
        name: &'static str,
        label: &'static str,
        impact: SettingImpact,
        default: fn() -> T,
    ) -> Self {
        Self {
            name,
            label,
            impact,
            origin: Origin::Extension(default),
            check: |_| true,
        }
    }

    const fn builtin(
        name: &'static str,
        label: &'static str,
        impact: SettingImpact,
        read: Read<T>,
        write: Write<T>,
    ) -> Self
    where
        T: wire::BuiltinType,
    {
        Self {
            name,
            label,
            impact,
            origin: Origin::Builtin {
                read,
                write,
                #[cfg(feature = "specta")]
                shape: <T as specta::Type>::definition,
            },
            check: |_| true,
        }
    }

    pub(crate) fn project<'a>(&self, project: &'a ProjectDocument) -> &'a T {
        let Origin::Builtin { read, .. } = self.origin else {
            unreachable!("only built-in edits use a legacy projection")
        };
        read(&project.settings, &project.planning)
    }
    pub const fn validate(mut self, check: fn(&T) -> bool) -> Self {
        self.check = check;
        self
    }
}

/// Only the stable name appears on the wire. Other metadata is provided
/// by the host, never by an incoming message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "specta", derive(specta::Type), specta(type = wire::Keys))]
pub struct SettingKey {
    name: &'static str,
    label: &'static str,
    impact: SettingImpact,
}
impl SettingKey {
    pub const fn of<F: SettingField>() -> Self {
        Self {
            name: F::DEFINITION.name,
            label: F::DEFINITION.label,
            impact: F::DEFINITION.impact,
        }
    }
    pub fn name(self) -> &'static str {
        self.name
    }
    pub fn label(self) -> &'static str {
        self.label
    }
    pub fn impact(self) -> SettingImpact {
        self.impact
    }
}

#[derive(Clone, Copy)]
struct Binding(&'static dyn registry::Column, SettingKey);
impl Binding {
    const fn of<F: SettingField>() -> Self {
        Self(
            &registry::Typed::<F>(std::marker::PhantomData),
            SettingKey::of::<F>(),
        )
    }
}
impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.1.name())
    }
}

/// Detached frozen value. The type-erased boundary is private; all writes
/// pair the component with its own concrete payload before erasure.
#[derive(Clone)]
#[cfg_attr(feature = "specta", derive(specta::Type), specta(type = wire::Values))]
pub struct SettingValue {
    field: Binding,
    value: Arc<dyn Any + Send + Sync>,
}

impl SettingValue {
    pub fn new<F: SettingField>(value: F::Value) -> Self {
        Self::from_shared::<F>(Arc::new(value))
    }
    fn from_shared<F: SettingField>(value: Arc<F::Value>) -> Self {
        Self {
            field: Binding::of::<F>(),
            value,
        }
    }
    fn shared<F: SettingField>(&self) -> Arc<F::Value> {
        debug_assert_eq!(self.field.0.marker(), TypeId::of::<F>());
        self.value
            .clone()
            .downcast()
            .expect("the registered component owns its value")
    }
    pub fn key(&self) -> SettingKey {
        self.field.1
    }
    pub fn get<F: SettingField>(&self) -> Option<&F::Value> {
        (self.field.0.marker() == TypeId::of::<F>()).then(|| self.typed::<F>())
    }
    fn typed<F: SettingField>(&self) -> &F::Value {
        self.value
            .downcast_ref()
            .expect("the registered component owns its value")
    }
    /// The registry opts fields in to whole-value replacement. A matching
    /// name from a different provider must not grant access to a built-in slot.
    pub(crate) fn direct(&self) -> Result<&'static fields::Direct, RuntimeError> {
        let direct = fields::CATALOG
            .iter()
            .find(|e| e.field == self.key() && e.binding.0.marker() == self.field.0.marker())
            .and_then(|e| e.direct.as_ref())
            .ok_or_else(|| {
                RuntimeError::InvalidValue(format!(
                    "设置 {} 不支持整体赋值，请使用专用编辑操作",
                    self.key().name()
                ))
            })?;
        self.field.0.validate(self)?;
        Ok(direct)
    }

    pub(crate) fn apply(&self, to: &mut ResolvedSettings) {
        self.field.0.apply(self, to);
    }
}

impl ProjectAction {
    pub fn replace<F: SettingField>(value: F::Value) -> Self {
        Self::SetValue(SettingValue::new::<F>(value))
    }
}

impl fmt::Debug for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple(self.key().name())
            .field(&self.field.0.json(self))
            .finish()
    }
}
impl PartialEq for SettingValue {
    fn eq(&self, other: &Self) -> bool {
        self.field.0.marker() == other.field.0.marker() && self.field.0.equal(self, other)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(transparent)]
pub struct LocalSettings(Vec<SettingValue>);

impl LocalSettings {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &SettingValue> {
        self.0.iter()
    }
    pub fn get(&self, key: SettingKey) -> Option<&SettingValue> {
        self.0
            .binary_search_by_key(&key, SettingValue::key)
            .ok()
            .map(|i| &self.0[i])
    }
    pub fn value<F: SettingField>(&self) -> Option<&F::Value> {
        self.get(SettingKey::of::<F>())
            .and_then(SettingValue::get::<F>)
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
            extensions: Self::default(),
        };
        for value in &self.0 {
            value.apply(&mut result);
        }
        result
    }
    pub fn validate(&self) -> Result<(), RuntimeError> {
        for entry in &self.0 {
            entry.field.0.validate(entry)?;
        }
        Ok(())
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
    Set(Box<ProjectAction>),
}
