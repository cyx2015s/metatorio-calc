//! Read-only inspection parameters. A version belongs to a field, not to
//! the installed set of inspectors. The payload crosses JS as JSON text:
//! unknown providers and large integers survive a round trip without a VM.
use super::*;
use std::{collections::BTreeMap, sync::OnceLock};

/// File and wire view. Only a host registry can bind these strings to
/// columns. Missing inspectors cannot affect any mathematical input.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct InspectionSettings {
    #[cfg_attr(feature = "specta", specta(type = BTreeMap<String, String>))]
    values: BTreeMap<String, Entry>,
}

// Keep this cache on the detached view, never on an entity. A solve needs
// the typed inputs but need not serialize every inspector to produce them.
#[derive(Clone, Debug)]
enum Entry {
    Opaque(Arc<str>),
    Typed(SettingValue, OnceLock<String>),
}

impl Entry {
    fn value(&self) -> Option<&SettingValue> {
        match self {
            Self::Opaque(_) => None,
            Self::Typed(value, _) => Some(value),
        }
    }

    // Unknown text is already the canonical data for this host. Share it
    // with snapshots instead of copying an entire missing plugin's payload.
    fn opaque(&self) -> Arc<str> {
        match self {
            Self::Opaque(raw) => raw.clone(),
            Self::Typed(..) => self.raw().into(),
        }
    }

    fn raw(&self) -> &str {
        match self {
            Self::Opaque(raw) => raw,
            Self::Typed(value, text) => {
                text.get_or_init(|| encoded(value).expect("validated inspector value"))
            }
        }
    }
}

impl Serialize for Entry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.raw())
    }
}

impl PartialEq for InspectionSettings {
    fn eq(&self, other: &Self) -> bool {
        self.entries().eq(other.entries())
    }
}

fn invalid(name: &str, reason: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::InvalidValue(format!("分析设置 {name}：{reason}"))
}

pub(crate) fn versioned_name(name: &str) -> bool {
    name.rsplit_once('@').is_some_and(|(key, version)| {
        key.contains('.')
            && key.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            && !version.starts_with('0')
            && version.bytes().all(|b| b.is_ascii_digit())
            && version.parse::<u32>().is_ok()
    })
}

fn check_id(name: &str) -> Result<(), RuntimeError> {
    if !versioned_name(name) {
        return Err(invalid(
            name,
            "标识应包含命名空间、字段名和正整数版本，如 equipment.details@1",
        ));
    }
    Ok(())
}

impl<'de> Deserialize<'de> for InspectionSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, Visitor};
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = InspectionSettings;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object mapping inspection fields to JSON text")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut settings = InspectionSettings::default();
                while let Some((name, raw)) = map.next_entry::<String, String>()? {
                    check_id(&name).map_err(A::Error::custom)?;
                    crate::solve::strict_input::<serde_json::Value>(&raw)
                        .map_err(A::Error::custom)?;
                    if settings
                        .values
                        .insert(name.clone(), Entry::Opaque(raw.into()))
                        .is_some()
                    {
                        return Err(A::Error::custom(invalid(&name, "重复指定")));
                    }
                }
                Ok(settings)
            }
        }
        d.deserialize_map(Entries)
    }
}

impl InspectionSettings {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    pub fn raw(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(Entry::raw)
    }
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(name, entry)| (name.as_str(), entry.raw()))
    }
    /// Only available for fields bound by the current host.
    pub fn get<F: SettingField>(&self) -> Option<&F::Value> {
        self.bound(SettingKey::of::<F>())?.get::<F>()
    }
    fn bound(&self, key: SettingKey) -> Option<&SettingValue> {
        self.values.get(key.name())?.value()
    }
    /// Resolved by RuntimeState from the active host. Preserve the same wire
    /// representation used in files and by display editors, including u64.
    pub fn effective(settings: &ResolvedSettings) -> Self {
        Self::capture(settings.extensions.clone())
    }
    pub(crate) fn capture(layer: LocalSettings) -> Self {
        let mut result = Self::default();
        for value in layer.0 {
            result.snapshot(value);
        }
        result
    }
    fn snapshot(&mut self, value: SettingValue) {
        self.values.insert(
            value.key().name().to_owned(),
            Entry::Typed(value, OnceLock::new()),
        );
    }
}

impl LocalSettings {
    /// Reports also see serialized display data which an inspector's
    /// PartialEq may intentionally omit. Solvers never need this comparison.
    pub(crate) fn same_inspections(&self, other: &Self) -> bool {
        self == other
            && self.iter().zip(other.iter()).all(|(left, right)| {
                Arc::ptr_eq(&left.value, &right.value)
                    || matches!((encoded(left), encoded(right)), (Ok(a), Ok(b)) if a == b)
            })
    }
}

fn encoded(value: &SettingValue) -> Result<String, RuntimeError> {
    value
        .field
        .0
        .json(value)
        .map(|json| json.to_string())
        .map_err(|e| invalid(value.key().name(), e))
}

/// Neutral controls for a frozen host registry. JSON stays text across the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct InspectionControl {
    pub field: String,
    pub label: String,
    pub default_json: String,
    pub editor: InspectionEditor,
}

/// The field's type determines whether two states are enough. A preset
/// is a shortcut to a checked value, never an exhaustive domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum InspectionEditor {
    Toggle,
    Json { presets: Vec<InspectionPreset> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct InspectionPreset {
    pub label: String,
    pub json: String,
}

/// Register an inspector's ordinary typed fields before creating the
/// workspace. A setting consumed by the planner cannot be installed here.
#[derive(Clone, Default, Debug)]
pub struct InspectionRegistry {
    fields: SettingRegistry,
    defaults: LocalSettings,
    controls: Vec<InspectionControl>,
}

/// Game services can install the same display-only fields in native
/// documents and long-lived workspaces. Only the owner assembles a registry.
impl ecs_app::Slot for InspectionRegistry {
    type Item = Box<dyn FnOnce(&mut InspectionRegistry) -> Result<(), RuntimeError>>;
}

impl InspectionRegistry {
    /// Use with Service::prepare or Provider::prepare. For custom presets
    /// provide a closure directly in the InspectionRegistry slot.
    pub fn declare<F: SettingField>(slots: &mut ecs_app::Slots<'_>) -> Result<(), String> {
        slots.provide::<Self>(Box::new(Self::register::<F>))
    }
}

// Payloads are shared by Arc. Count actual projection calls separately from
// user-defined Clone/PartialEq callbacks in the lock-boundary tests.
#[cfg(test)]
thread_local! {
    static INSPECTION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl InspectionRegistry {
    #[cfg(test)]
    pub(crate) fn take_reads() -> usize {
        INSPECTION_READS.replace(0)
    }
    pub fn register<F: SettingField>(&mut self) -> Result<(), RuntimeError> {
        self.register_with_presets::<F>(std::iter::empty::<(&str, F::Value)>())
    }

    /// Declare shortcuts using the field's own value type. Validate them
    /// before publishing anything. An explicit null is different from an
    /// absent local value (inheritance), and integers cross IPC as text.
    pub fn register_with_presets<F: SettingField>(
        &mut self,
        presets: impl IntoIterator<Item = (impl Into<String>, F::Value)>,
    ) -> Result<(), RuntimeError> {
        let key = SettingKey::of::<F>();
        check_id(key.name())?;
        let Origin::Extension(default) = F::DEFINITION.origin else {
            return Err(invalid(key.name(), "只接受外部分析设置"));
        };
        if key.impact() != SettingImpact::Display {
            return Err(invalid(key.name(), "分析设置不能参与计算或规划"));
        }
        let v = SettingValue::new::<F>(default());
        let checked = |value: &SettingValue| {
            let text = encoded(value)?;
            if &decode(value.field, &text)? != value {
                return Err(invalid(key.name(), "控件值无法无损保存"));
            }
            Ok(text)
        };
        let default_json = checked(&v)?;
        let mut choices = Vec::<InspectionPreset>::new();
        for (label, option) in presets {
            let label = label.into();
            let json = checked(&SettingValue::new::<F>(option))?;
            if label.trim().is_empty()
                || label.trim() != label
                || label.contains(char::is_control)
                || choices.iter().any(|p| p.label == label || p.json == json)
            {
                return Err(invalid(key.name(), "预设名称无效或预设重复"));
            }
            choices.push(InspectionPreset { label, json });
        }
        let editor = if choices.is_empty()
            && TypeId::of::<F::Value>() == TypeId::of::<bool>()
            && decode(
                v.field,
                if default_json == "true" {
                    "false"
                } else {
                    "true"
                },
            )
            .is_ok()
        {
            InspectionEditor::Toggle
        } else {
            InspectionEditor::Json { presets: choices }
        };
        self.fields.register::<F>()?;
        self.controls.push(InspectionControl {
            field: key.name().to_owned(),
            label: key.label().to_owned(),
            default_json,
            editor,
        });
        self.defaults.set(v);
        Ok(())
    }
    pub fn defaults(&self) -> &LocalSettings {
        &self.defaults
    }
    pub fn controls(&self) -> &[InspectionControl] {
        &self.controls
    }
    pub(crate) fn equivalent(&self, other: &Self) -> bool {
        self.defaults == other.defaults && self.controls == other.controls
    }
    pub fn keys(&self) -> impl Iterator<Item = SettingKey> + '_ {
        self.fields.keys()
    }
    pub(crate) fn resolve(&self, w: &World, entity: Entity) -> Result<LocalSettings, RuntimeError> {
        if self.fields.keys.is_empty() {
            return Ok(LocalSettings::default());
        }
        #[cfg(test)]
        INSPECTION_READS.set(INSPECTION_READS.get() + 1);
        let mut resolved = LocalSettings::default();
        for field in &self.fields.keys {
            resolved.0.push(field.0.snapshot(w, entity)?);
        }
        Ok(resolved)
    }
    pub(crate) fn bind(&self, layer: &mut InspectionSettings) -> Result<(), RuntimeError> {
        for (name, entry) in &mut layer.values {
            if let Some(field) = self.fields.binding(name) {
                let value = decode(field, entry.raw())?;
                *entry = Entry::Typed(value, OnceLock::new());
            } else if entry.value().is_some() {
                // An imported in-memory view may come from another host.
                *entry = Entry::Opaque(entry.opaque());
            }
        }
        Ok(())
    }
    pub(crate) fn bind_project(&self, project: &mut ProjectDocument) -> Result<(), RuntimeError> {
        self.bind(&mut project.inspection_settings)?;
        for scope in &mut project.scopes {
            self.bind(match scope {
                crate::document::StoredScope::Factory(f) => &mut f.inspection_settings,
                crate::document::StoredScope::Universe(u) => &mut u.inspection_settings,
            })?;
        }
        Ok(())
    }
}

fn decode(field: Binding, raw: &str) -> Result<SettingValue, RuntimeError> {
    let name = field.1.name();
    let json: serde_json::Value = crate::solve::setting_input(raw).map_err(|e| invalid(name, e))?;
    let read = |source| {
        let value = field.0.decode(source).map_err(|e| invalid(name, e))?;
        field.0.validate(&value)?;
        Ok::<_, RuntimeError>(value)
    };
    let value = read(&json)?;
    let saved = field.0.json(&value).map_err(|e| invalid(name, e))?;
    crate::solve::check_setting_fields(&json, &saved, name)?;
    // A struct may fill omitted fields with a value that it cannot
    // deserialize (e.g. a non-finite default encoded as null). Check the
    // actual persisted shape before publishing either an edit or a binding.
    // Canonical inputs already passed this exact reader above.
    if saved != json {
        let stored =
            crate::solve::strict_input(&saved.to_string()).map_err(|e| invalid(name, e))?;
        let restored = read(&stored)?;
        if restored != value || field.0.json(&restored).map_err(|e| invalid(name, e))? != saved {
            return Err(invalid(name, "补全默认值后无法无损保存"));
        }
    }
    Ok(value)
}

// Only the explicit keys and unavailable values need independent storage.
// Known payloads live exclusively in Setting<F>, just like built-in values.
#[derive(Clone, Default)]
struct Layout {
    explicit: Vec<Binding>,
    unavailable: BTreeMap<String, Arc<str>>,
}

impl InspectionRegistry {
    /// Edit only the selected column. Presence is independent of the value:
    /// an explicit project default and a localized inherited value both persist.
    pub(crate) fn edit(
        &self,
        w: &mut World,
        id: Entity,
        parent: Option<Entity>,
        name: &str,
        action: crate::message::InspectionAction,
    ) -> Result<bool, RuntimeError> {
        use crate::message::InspectionAction;
        let field = self
            .fields
            .binding(name)
            .ok_or_else(|| invalid(name, "没有安装此版本的分析插件"))?;
        let at = w
            .get::<Layout>(id)
            .and_then(|layout| layout.explicit.iter().position(|f| f.1 == field.1));
        let next = match action {
            InspectionAction::Set { json } => {
                let value = decode(field, &json)?;
                // Compare canonical payloads, including -0.0 and labels that
                // a provider may choose to ignore in its PartialEq.
                if at.is_some() && encoded(&field.0.snapshot(w, id)?)? == encoded(&value)? {
                    return Ok(false);
                }
                Some(value)
            }
            InspectionAction::Localize => {
                if parent.is_none() {
                    return Err(RuntimeError::InvalidOperation("本地化需要指定工厂"));
                }
                if at.is_some() {
                    return Ok(false);
                }
                Some(field.0.snapshot(w, id)?)
            }
            InspectionAction::Reset if at.is_none() => return Ok(false),
            InspectionAction::Reset => None,
        };
        self.write_field(w, id, parent, field, next.as_ref());
        if at.is_some() != next.is_some() {
            if w.get::<Layout>(id).is_none() {
                w.insert(id, Layout::default());
            }
            let layout = w.get_mut::<Layout>(id).unwrap();
            if let Some(i) = at {
                layout.explicit.remove(i);
                if layout.explicit.is_empty() && layout.unavailable.is_empty() {
                    w.remove::<Layout>(id);
                }
            } else {
                layout.explicit.push(field);
            }
        }
        Ok(true)
    }

    fn write_field(
        &self,
        w: &mut World,
        id: Entity,
        parent: Option<Entity>,
        field: Binding,
        value: Option<&SettingValue>,
    ) {
        if let Some(p) = parent {
            field.0.write_scope(w, id, p, value);
        } else {
            let v = value.unwrap_or_else(|| self.defaults.get(field.1).unwrap());
            field.0.write_scope(w, id, id, Some(v));
        }
    }

    pub(crate) fn write(
        &self,
        w: &mut World,
        id: Entity,
        parent: Option<Entity>,
        layer: &InspectionSettings,
    ) {
        // All parsing and user validation completed before publication.
        for &field in &self.fields.keys {
            self.write_field(w, id, parent, field, layer.bound(field.1));
        }
        if layer.is_empty() {
            w.remove::<Layout>(id);
            return;
        }
        let mut layout = Layout::default();
        for (name, entry) in &layer.values {
            match self.fields.binding(name) {
                Some(field) => layout.explicit.push(field),
                None => {
                    layout.unavailable.insert(name.clone(), entry.opaque());
                }
            }
        }
        w.insert(id, layout);
    }
}

impl InspectionSettings {
    pub(crate) fn read(w: &World, id: Entity) -> Self {
        let Some(layout) = w.get::<Layout>(id) else {
            return Self::default();
        };
        let mut result = Self::default();
        for (name, text) in &layout.unavailable {
            result
                .values
                .insert(name.clone(), Entry::Opaque(text.clone()));
        }
        for field in &layout.explicit {
            let v = field
                .0
                .snapshot(w, id)
                .expect("explicit inspector component");
            result.snapshot(v);
        }
        result
    }
}
