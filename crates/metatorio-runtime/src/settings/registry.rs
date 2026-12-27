//! Type erasure is confined to registration, world projection and file I/O.
//! Looking up a particular component in a calculation needs none of it.
use super::*;
use std::{marker::PhantomData, sync::LazyLock};

pub fn builtin_settings() -> &'static SettingRegistry {
    static REGISTRY: LazyLock<SettingRegistry> = LazyLock::new(|| {
        let mut registry = SettingRegistry::default();
        for entry in fields::CATALOG {
            registry
                .add(entry.binding)
                .expect("duplicate built-in setting");
        }
        registry
    });
    &REGISTRY
}

/// Clone the built-ins before installing host-specific fields. No process-wide
/// mutable registry, and no input file can cause a plugin to be installed.
#[derive(Debug, Clone, Default)]
pub struct SettingRegistry {
    pub(super) keys: Vec<Binding>,
}

impl SettingRegistry {
    pub fn register<F: SettingField>(&mut self) -> Result<(), RuntimeError> {
        if let Origin::Extension(default) = F::DEFINITION.origin {
            validate::<F>(&default())?;
        }
        self.add(Binding::of::<F>())
    }
    fn add(&mut self, binding: Binding) -> Result<(), RuntimeError> {
        let key = binding.1;
        if key.name().is_empty()
            || key.name().contains(char::is_whitespace)
            || key.name().contains(char::is_control)
            || key.label().trim().is_empty()
            || self.find(key.name()).is_some()
        {
            return Err(RuntimeError::InvalidValue(format!(
                "无效或重复的设置标识：{}",
                key.name()
            )));
        }
        self.keys
            .insert(self.keys.partition_point(|k| k.1 < key), binding);
        Ok(())
    }
    pub fn keys(&self) -> impl ExactSizeIterator<Item = SettingKey> + '_ {
        self.keys.iter().map(|b| b.1)
    }
    pub fn find(&self, name: &str) -> Option<SettingKey> {
        self.binding(name).map(|b| b.1)
    }
    pub(super) fn binding(&self, name: &str) -> Option<Binding> {
        self.keys
            .binary_search_by(|key| key.1.name().cmp(name))
            .ok()
            .map(|i| self.keys[i])
    }

    fn require(&self, field: Binding) -> Result<(), RuntimeError> {
        if !self
            .binding(field.1.name())
            .is_some_and(|v| v.0.marker() == field.0.marker())
        {
            return Err(unknown(field.1));
        }
        Ok(())
    }

    fn registered(&self, key: SettingKey) -> Result<&'static dyn Column, RuntimeError> {
        self.binding(key.name())
            .filter(|v| v.1 == key)
            .map(|v| v.0)
            .ok_or_else(|| unknown(key))
    }

    /// Only a newly detached field needs a value. A scope already owning
    /// the field keeps its own copy, including an explicit null or empty list.
    pub(crate) fn inherited_snapshot(
        &self,
        w: &World,
        id: Entity,
        key: SettingKey,
    ) -> Result<Option<SettingValue>, RuntimeError> {
        let field = self.registered(key)?;
        if field.owns(w, id) {
            return Ok(None);
        }
        field.snapshot(w, id).map(Some)
    }

    /// A committed scope and its parent are already linked. Resetting
    /// selected fields neither copies nor rewrites other owned lists.
    pub(crate) fn inherit(
        &self,
        w: &mut World,
        id: Entity,
        keys: &[SettingKey],
    ) -> Result<(), RuntimeError> {
        let Some(Owner::Scope(parent)) = w.get::<Owner>(id).cloned() else {
            return Err(invalid_owner());
        };
        for &key in keys {
            self.registered(key)?.write_scope(w, id, parent, None);
        }
        Ok(())
    }

    pub(crate) fn validate_layer(&self, layer: &LocalSettings) -> Result<(), RuntimeError> {
        for v in layer.iter() {
            self.require(v.field)?;
            v.field.0.validate(v)?;
        }
        Ok(())
    }

    /// Existing files predate some edit constraints. Preserve repairable
    /// values, but never let an in-memory NaN/inf become JSON null.
    pub(crate) fn check_persisted_defaults(
        &self,
        project: &ProjectDocument,
    ) -> Result<(), RuntimeError> {
        for field in &self.keys {
            field
                .0
                .check_default(&project.settings, &project.planning, true)?;
        }
        Ok(())
    }

    /// Register or update the defaults. The 18 legacy fields have a direct
    /// projection; installed extensions without one keep their own defaults.
    pub fn write_project(
        &self,
        world: &mut World,
        project: Entity,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
    ) -> Result<(), RuntimeError> {
        for field in &self.keys {
            field.0.check_default(settings, planning, false)?;
        }
        self.install_project(world, project, settings, planning)
    }

    /// Internal publication of a validated transaction or history frame.
    pub(crate) fn install_project(
        &self,
        world: &mut World,
        project: Entity,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
    ) -> Result<(), RuntimeError> {
        if !world.contains(project) || matches!(world.get::<Owner>(project), Some(Owner::Scope(_)))
        {
            return Err(invalid_owner());
        }
        if world.get::<Owner>(project).is_none() {
            world.insert_linked(project, Owner::Project);
        }
        for &key in &self.keys {
            key.0.write_default(world, project, settings, planning);
        }
        Ok(())
    }

    /// A sparse layer has no internal entity IDs. Bind every missing field
    /// to this scope's project, even when the two values currently coincide.
    pub fn write_scope(
        &self,
        world: &mut World,
        entity: Entity,
        parent: Entity,
        overrides: &LocalSettings,
    ) -> Result<(), RuntimeError> {
        if !world.contains(entity)
            || world.get::<Owner>(parent) != Some(&Owner::Project)
            || self.keys.iter().any(|k| !k.0.owns(world, parent))
        {
            return Err(invalid_owner());
        }
        self.validate_layer(overrides)?;
        match world.get::<Owner>(entity) {
            Some(Owner::Project) => return Err(invalid_owner()),
            Some(Owner::Scope(p)) if *p == parent => {}
            Some(Owner::Scope(p)) if world.contains(*p) => return Err(invalid_owner()),
            _ => {
                world.insert_linked(entity, Owner::Scope(parent));
            }
        }
        let mut local = overrides.iter().peekable();
        for &key in &self.keys {
            let value = local.next_if(|v| v.key() == key.1);
            key.0.write_scope(world, entity, parent, value);
        }
        Ok(())
    }

    /// A typed write can be used by a plugin that has no ProjectAction.
    /// Validation completes before updating the existing project or scope.
    pub fn set<F: SettingField>(
        &self,
        world: &mut World,
        entity: Entity,
        value: F::Value,
    ) -> Result<bool, RuntimeError> {
        self.require(Binding::of::<F>())?;
        check_owner(world, entity)?;
        validate::<F>(&value)?;
        if world.get::<Setting<F>>(entity).is_none() {
            return Err(missing::<F>());
        }
        if owns_value::<F>(world, entity, &value) {
            return Ok(false);
        }
        world.insert_linked(entity, Setting::<F>::own(value));
        Ok(true)
    }

    pub fn project(&self, world: &World, entity: Entity) -> Result<ResolvedSettings, RuntimeError> {
        if world.get::<Owner>(entity) != Some(&Owner::Project)
            || self.keys.iter().any(|k| !k.0.owns(world, entity))
        {
            return Err(invalid_owner());
        }
        self.resolve(world, entity)
    }
    pub fn resolve(&self, world: &World, entity: Entity) -> Result<ResolvedSettings, RuntimeError> {
        check_owner(world, entity)?;
        let mut out = ResolvedSettings::default();
        for &key in &self.keys {
            key.0.resolve(world, entity, &mut out)?;
        }
        Ok(out)
    }
    pub fn overrides(&self, world: &World, entity: Entity) -> Result<LocalSettings, RuntimeError> {
        check_owner(world, entity)?;
        let mut out = LocalSettings::default();
        for &key in &self.keys {
            if key.0.owns(world, entity) {
                out.0.push(key.0.snapshot(world, entity)?);
            } else {
                key.0.check_link(world, entity)?;
            }
        }
        Ok(out)
    }

    /// The committed owner is already validated. A field list should never
    /// have to clone every owned value just to discover its key.
    pub(crate) fn owned_keys<'a>(
        &'a self,
        w: &'a World,
        entity: Entity,
    ) -> impl Iterator<Item = SettingKey> + 'a {
        self.keys
            .iter()
            .filter(move |key| key.0.owns(w, entity))
            .map(|key| key.1)
    }

    pub(crate) fn has_overrides(&self, w: &World) -> bool {
        w.iter::<Owner>().any(|(id, role)| {
            matches!(role, Owner::Scope(_)) && self.keys.iter().any(|k| k.0.owns(w, id))
        })
    }

    pub(crate) fn write_value(
        &self,
        w: &mut World,
        owner: Entity,
        value: &SettingValue,
    ) -> Result<bool, RuntimeError> {
        self.require(value.field)?;
        check_owner(w, owner)?;
        let field = value.field.0;
        field.validate(value)?;
        if field.owns(w, owner) && field.equal(&field.snapshot(w, owner)?, value) {
            return Ok(false);
        }
        // Explicit writes always own the value, even when equal to a parent.
        field.write_scope(w, owner, owner, Some(value));
        Ok(true)
    }

    /// Compare linked components directly. Equal values can still change
    /// ownership and invalidate an open editor without changing a solve.
    /// Compare the same entity in two World snapshots. The flag means a
    /// local component changed, as opposed to a new inherited value only.
    pub fn component_changes(
        &self,
        a: &World,
        b: &World,
        id: Entity,
    ) -> Result<(bool, Vec<SettingChange>), RuntimeError> {
        self.changes(a, b, id, false, None)
    }

    fn changes(
        &self,
        a: &World,
        b: &World,
        id: Entity,
        live: bool,
        inherited: Option<&[SettingChange]>,
    ) -> Result<(bool, Vec<SettingChange>), RuntimeError> {
        let mut stored = false;
        let mut changes = Vec::new();
        for &Binding(field, key) in &self.keys {
            let owns = field.owns(b, id);
            let ownership_changed = field.owns(a, id) != owns;
            // Both links must resolve to the very same pair of project
            // payloads we already compared. An ownership transition may
            // still have an equal value, so always compare it directly.
            let value_changed = if !owns
                && !ownership_changed
                && let Some(defaults) = inherited
            {
                defaults
                    .iter()
                    .any(|change| change.key == key && change.value_changed)
            } else {
                field.different(a, b, id, live)?
            };
            if ownership_changed || value_changed {
                stored |= ownership_changed || owns;
                changes.push(SettingChange {
                    key,
                    ownership_changed,
                    value_changed,
                    impact: key.impact(),
                });
            }
        }
        Ok((stored, changes))
    }

    /// A saved override and an inherited value can have the same effect now
    /// but different ownership. Check the saved planning layer as well.
    pub(crate) fn same_plan_layer(&self, w: &World, owner: Entity, saved: &LocalSettings) -> bool {
        let mut values = saved.iter().filter(|v| v.key().impact().planning());
        for &Binding(field, key) in &self.keys {
            if key.impact().planning()
                && field.owns(w, owner)
                && !values
                    .next()
                    .is_some_and(|v| v.key() == key && field.matches_owned(w, owner, v))
            {
                return false;
            }
        }
        values.next().is_none()
    }

    /// A detached plan can be edited by its caller. Compare every registered
    /// planning dependency even when the document's revision is unchanged.
    pub(crate) fn same_plan(&self, a: &ResolvedSettings, b: &ResolvedSettings) -> bool {
        self.keys
            .iter()
            .all(|Binding(field, key)| !key.impact().planning() || field.same_resolved(a, b))
    }
}

/// Only the editor's validated built-ins are immutable and reflexive.
/// Raw Worlds and extension values (e.g. NaN or a custom PartialEq) use
/// the public component_changes comparison, including on shared payloads.
pub(crate) fn live_changes(
    a: &World,
    b: &World,
    id: Entity,
    defaults: Option<(Entity, &[SettingChange])>,
) -> Result<(bool, Vec<SettingChange>), RuntimeError> {
    // A live scope inherits every non-owned field from its one project.
    // Only the final publication pass has computed that project's diff.
    let inherited = defaults.and_then(|(parent, changes)| {
        let source = Owner::Scope(parent);
        (a.get::<Owner>(id) == Some(&source) && b.get::<Owner>(id) == Some(&source))
            .then_some(changes)
    });
    builtin_settings().changes(a, b, id, true, inherited)
}

fn unknown(key: SettingKey) -> RuntimeError {
    RuntimeError::InvalidValue(format!("未注册设置：{}", key.name()))
}

// A fully localized scope is still a scope, never a valid parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Owner {
    Project,
    Scope(Entity),
}

impl metatorio_ecs::EntityLinks for Owner {
    fn remap(&self, map: &metatorio_ecs::EntityMap) -> Option<Self> {
        match self {
            Self::Project => None,
            Self::Scope(parent) => map.get(*parent).map(Self::Scope),
        }
    }
}
impl<F: SettingField> metatorio_ecs::EntityLinks for Setting<F> {
    fn remap(&self, map: &metatorio_ecs::EntityMap) -> Option<Self> {
        match self {
            Self::Own(_) => None,
            Self::Inherit(parent) => map.get(*parent).map(Self::Inherit),
        }
    }
}

fn check_owner(world: &World, entity: Entity) -> Result<(), RuntimeError> {
    match world.get::<Owner>(entity) {
        Some(Owner::Project) => Ok(()),
        Some(Owner::Scope(p)) if world.get::<Owner>(*p) == Some(&Owner::Project) => Ok(()),
        _ => Err(invalid_owner()),
    }
}

fn invalid_owner() -> RuntimeError {
    RuntimeError::InvalidOperation("设置的实体或项目来源无效")
}
pub(crate) fn validate<F: SettingField>(value: &F::Value) -> Result<(), RuntimeError> {
    if (F::DEFINITION.check)(value) {
        return Ok(());
    }
    Err(RuntimeError::InvalidValue(format!(
        "设置 {} 的值无效或包含重复项",
        F::DEFINITION.name
    )))
}
fn owns_value<F: SettingField>(world: &World, entity: Entity, value: &F::Value) -> bool {
    matches!(world.get::<Setting<F>>(entity),Some(Setting::Own(v)) if v.as_ref()==value)
}

// This is the sole dynamic boundary. A field can only decode, compare,
// validate or write values of its own associated type.
pub(super) trait Column: Sync + Send {
    fn marker(&self) -> TypeId;
    fn decode(&self, value: &serde_json::Value) -> Result<SettingValue, serde_json::Error>;
    fn json(&self, value: &SettingValue) -> Result<serde_json::Value, serde_json::Error>;
    fn validate(&self, v: &SettingValue) -> Result<(), RuntimeError>;
    fn check_default(
        &self,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
        persisted: bool,
    ) -> Result<(), RuntimeError>;
    fn equal(&self, a: &SettingValue, b: &SettingValue) -> bool;
    fn matches_owned(&self, world: &World, entity: Entity, value: &SettingValue) -> bool;
    fn different(&self, a: &World, b: &World, id: Entity, live: bool)
    -> Result<bool, RuntimeError>;
    fn same_resolved(&self, a: &ResolvedSettings, b: &ResolvedSettings) -> bool;
    fn apply(&self, v: &SettingValue, out: &mut ResolvedSettings);
    fn owns(&self, world: &World, entity: Entity) -> bool;
    fn write_default(
        &self,
        world: &mut World,
        entity: Entity,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
    );
    fn write_scope(
        &self,
        world: &mut World,
        entity: Entity,
        parent: Entity,
        value: Option<&SettingValue>,
    );
    fn resolve(
        &self,
        world: &World,
        entity: Entity,
        out: &mut ResolvedSettings,
    ) -> Result<(), RuntimeError>;
    fn check_link(&self, world: &World, entity: Entity) -> Result<(), RuntimeError>;
    fn snapshot(&self, world: &World, entity: Entity) -> Result<SettingValue, RuntimeError>;
    #[cfg(feature = "specta")]
    fn shape(&self, types: &mut specta::Types) -> specta::datatype::DataType;
}

pub(super) struct Typed<F>(pub(super) PhantomData<F>);

impl<F: SettingField> Typed<F> {
    fn project(
        value: &F::Value,
        extension: impl FnOnce() -> SettingValue,
        out: &mut ResolvedSettings,
    ) {
        match F::DEFINITION.origin {
            Origin::Builtin { write, .. } => {
                write(&mut out.settings, &mut out.planning).clone_from(value)
            }
            Origin::Extension(_) => out.extensions.set(extension()),
        }
    }
}

impl<F: SettingField> Column for Typed<F> {
    fn marker(&self) -> TypeId {
        TypeId::of::<F>()
    }
    fn decode(&self, value: &serde_json::Value) -> Result<SettingValue, serde_json::Error> {
        F::Value::deserialize(value).map(SettingValue::new::<F>)
    }
    fn json(&self, value: &SettingValue) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::to_value(value.typed::<F>())
    }
    fn validate(&self, v: &SettingValue) -> Result<(), RuntimeError> {
        validate::<F>(v.typed::<F>())
    }
    fn check_default(
        &self,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
        persisted: bool,
    ) -> Result<(), RuntimeError> {
        let Origin::Builtin { read, .. } = F::DEFINITION.origin else {
            return Ok(());
        };
        let value = read(settings, planning);
        let check = validate::<F>(value);
        // Only legacy values outside today's edit domain need a round trip.
        if persisted
            && check.is_err()
            && serde_json::to_value(value)
                .and_then(F::Value::deserialize)
                .is_ok_and(|saved| saved == *value)
        {
            return Ok(());
        }
        check
    }
    fn different(
        &self,
        a: &World,
        b: &World,
        id: Entity,
        live: bool,
    ) -> Result<bool, RuntimeError> {
        let before = Setting::<F>::shared(a, id)?;
        let after = Setting::<F>::shared(b, id)?;
        Ok(!(live && Arc::ptr_eq(before, after)) && before.as_ref() != after.as_ref())
    }
    fn equal(&self, a: &SettingValue, b: &SettingValue) -> bool {
        a.typed::<F>() == b.typed::<F>()
    }
    fn matches_owned(&self, world: &World, entity: Entity, value: &SettingValue) -> bool {
        value
            .get::<F>()
            .is_some_and(|v| owns_value::<F>(world, entity, v))
    }
    fn same_resolved(&self, a: &ResolvedSettings, b: &ResolvedSettings) -> bool {
        match F::DEFINITION.origin {
            Origin::Builtin { read, .. } => {
                read(&a.settings, &a.planning) == read(&b.settings, &b.planning)
            }
            Origin::Extension(_) => {
                let key = SettingKey::of::<F>();
                a.extensions.get(key) == b.extensions.get(key)
            }
        }
    }
    fn apply(&self, v: &SettingValue, out: &mut ResolvedSettings) {
        Self::project(v.typed::<F>(), || v.clone(), out)
    }
    fn owns(&self, world: &World, entity: Entity) -> bool {
        matches!(world.get::<Setting<F>>(entity), Some(Setting::Own(_)))
    }
    fn write_default(
        &self,
        world: &mut World,
        entity: Entity,
        settings: &ProjectSettings,
        planning: &PlanningPreferences,
    ) {
        match F::DEFINITION.origin {
            Origin::Builtin { read, .. } => {
                let value = read(settings, planning);
                if !owns_value::<F>(world, entity, value) {
                    world.insert_linked(entity, Setting::<F>::own(value.clone()));
                }
            }
            Origin::Extension(default) if !self.owns(world, entity) => {
                world.insert_linked(entity, Setting::<F>::own(default()));
            }
            _ => {}
        }
    }
    fn write_scope(
        &self,
        world: &mut World,
        entity: Entity,
        parent: Entity,
        value: Option<&SettingValue>,
    ) {
        if let Some(value) = value {
            // Inspection edits compare canonical JSON. An extension's
            // PartialEq may ignore a label, or equate -0.0 with 0.0.
            if matches!(F::DEFINITION.origin, Origin::Extension(_))
                || !self.matches_owned(world, entity, value)
            {
                world.insert_linked(entity, Setting::<F>::Own(value.shared::<F>()));
            }
        } else if !matches!(world.get::<Setting<F>>(entity), Some(Setting::Inherit(p)) if *p==parent)
        {
            world.insert_linked(entity, Setting::<F>::Inherit(parent));
        }
    }
    fn resolve(
        &self,
        world: &World,
        entity: Entity,
        out: &mut ResolvedSettings,
    ) -> Result<(), RuntimeError> {
        let value = Setting::<F>::shared(world, entity)?;
        Self::project(value, || SettingValue::from_shared::<F>(value.clone()), out);
        Ok(())
    }
    fn check_link(&self, world: &World, entity: Entity) -> Result<(), RuntimeError> {
        Setting::<F>::resolve(world, entity).map(|_| ())
    }
    fn snapshot(&self, world: &World, entity: Entity) -> Result<SettingValue, RuntimeError> {
        Ok(SettingValue::from_shared::<F>(
            Setting::<F>::shared(world, entity)?.clone(),
        ))
    }
    #[cfg(feature = "specta")]
    fn shape(&self, types: &mut specta::Types) -> specta::datatype::DataType {
        match F::DEFINITION.origin {
            Origin::Builtin { shape, .. } => shape(types),
            Origin::Extension(_) => <serde_json::Value as specta::Type>::definition(types),
        }
    }
}
