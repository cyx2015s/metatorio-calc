//! Read-only inspection parameters. A version belongs to a field, not to
//! the installed set of inspectors. The payload crosses JS as JSON text:
//! unknown providers and large integers survive a round trip without a VM.
use super::*;
use std::collections::BTreeMap;

/// File and wire view. Only a host registry can bind these strings to
/// columns. Missing inspectors cannot affect any mathematical input.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct InspectionSettings {
    values: BTreeMap<String, String>,
    #[serde(skip)]
    bound: LocalSettings,
}

impl PartialEq for InspectionSettings {
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values
    }
}

fn invalid(name: &str, reason: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::InvalidValue(format!("分析设置 {name}：{reason}"))
}

fn check_id(name: &str) -> Result<(), RuntimeError> {
    let valid = name.rsplit_once('@').is_some_and(|(key, version)| {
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
    });
    if !valid {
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
                    if settings.values.insert(name.clone(), raw).is_some() {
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
        self.values.get(name).map(String::as_str)
    }
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(name, raw)| (name.as_str(), raw.as_str()))
    }
    /// Only available for fields bound by the current host.
    pub fn get<F: SettingField>(&self) -> Option<&F::Value> {
        self.bound.value::<F>()
    }
    pub(crate) fn same_values(&self, layer: &LocalSettings) -> bool {
        // A report also depends on serialized display data that a
        // provider's PartialEq may intentionally leave out.
        &self.bound == layer
            && layer.iter().all(|entry| {
                encoded(entry).is_ok_and(|json| self.raw(entry.key().name()) == Some(json.as_str()))
            })
    }
    /// Resolved by RuntimeState from the active host. Preserve the same wire
    /// representation used in files and by display editors, including u64.
    pub fn effective(settings: &ResolvedSettings) -> Self {
        Self::capture(settings.extensions.clone())
    }
    pub(crate) fn capture(layer: LocalSettings) -> Self {
        let mut result = Self::default();
        for entry in layer.iter() {
            result.values.insert(
                entry.key().name().to_owned(),
                encoded(entry).expect("validated inspector value"),
            );
        }
        result.bound = layer;
        result
    }
    pub(crate) fn forget(&mut self, name: &str) -> bool {
        self.bound.0.retain(|v| v.key().name() != name);
        self.values.remove(name).is_some()
    }
    fn install(&mut self, value: SettingValue) -> Result<bool, RuntimeError> {
        let text = encoded(&value)?;
        let key = value.key().name();
        let changed = self.values.get(key) != Some(&text);
        self.values.insert(key.to_string(), text);
        self.bound.set(value);
        Ok(changed)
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
}

/// Register an inspector's ordinary typed fields before creating the
/// workspace. A setting consumed by the planner cannot be installed here.
#[derive(Clone, Default, Debug)]
pub struct InspectionRegistry {
    fields: SettingRegistry,
    defaults: LocalSettings,
    controls: Vec<InspectionControl>,
}

impl InspectionRegistry {
    pub fn register<F: SettingField>(&mut self) -> Result<(), RuntimeError> {
        let key = SettingKey::of::<F>();
        check_id(key.name())?;
        let Origin::Extension(default) = F::DEFINITION.origin else {
            return Err(invalid(key.name(), "只接受外部分析设置"));
        };
        if key.impact() != SettingImpact::Display {
            return Err(invalid(key.name(), "分析设置不能参与计算或规划"));
        }
        let v = SettingValue::new::<F>(default());
        let typed = decode(v.field, &encoded(&v)?)?;
        if typed != v {
            return Err(invalid(key.name(), "默认值无法无损保存"));
        }
        self.fields.register::<F>()?;
        self.controls.push(InspectionControl {
            field: key.name().to_owned(),
            label: key.label().to_owned(),
            default_json: encoded(&v)?,
        });
        self.defaults.set(v);
        Ok(())
    }
    pub fn defaults(&self) -> InspectionSettings {
        InspectionSettings::capture(self.defaults.clone())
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
        let mut resolved = LocalSettings::default();
        for field in &self.fields.keys {
            resolved.0.push(field.0.snapshot(w, entity)?);
        }
        Ok(resolved)
    }
    pub(crate) fn key(&self, name: &str) -> Result<SettingKey, RuntimeError> {
        self.fields
            .find(name)
            .ok_or_else(|| invalid(name, "没有安装此版本的分析插件"))
    }
    pub(crate) fn edit(
        &self,
        layer: &mut InspectionSettings,
        name: &str,
        raw: &str,
    ) -> Result<bool, RuntimeError> {
        let field = self
            .fields
            .binding(name)
            .ok_or_else(|| invalid(name, "没有安装此版本的分析插件"))?;
        layer.install(decode(field, raw)?)
    }
    pub(crate) fn localize(
        &self,
        layer: &mut InspectionSettings,
        name: &str,
        w: &World,
        target: Entity,
    ) -> Result<bool, RuntimeError> {
        let field = self
            .fields
            .binding(name)
            .ok_or_else(|| invalid(name, "没有安装此版本的分析插件"))?;
        layer.install(field.0.snapshot(w, target)?)
    }
    pub(crate) fn bind(&self, layer: &mut InspectionSettings) -> Result<(), RuntimeError> {
        layer.bound = LocalSettings::default();
        for (name, raw) in &mut layer.values {
            if let Some(field) = self.fields.binding(name) {
                let value = decode(field, raw)?;
                *raw = encoded(&value)?;
                layer.bound.set(value);
            }
        }
        Ok(())
    }
    pub(crate) fn bind_project(&self, project: &mut ProjectDocument) -> Result<(), RuntimeError> {
        self.bind(&mut project.inspection_settings)?;
        for f in &mut project.factories {
            self.bind(&mut f.inspection_settings)?;
        }
        for u in &mut project.universes {
            self.bind(&mut u.inspection_settings)?;
        }
        Ok(())
    }
}

fn decode(field: Binding, raw: &str) -> Result<SettingValue, RuntimeError> {
    let name = field.1.name();
    let json: serde_json::Value = crate::solve::strict_input(raw).map_err(|e| invalid(name, e))?;
    let value = field.0.decode(&json).map_err(|e| invalid(name, e))?;
    field.0.validate(&value)?;
    let saved = field.0.json(&value).map_err(|e| invalid(name, e))?;
    crate::solve::check_setting_fields(&json, &saved, name)?;
    Ok(value)
}

// Only the explicit keys and unavailable values need independent storage.
// Known payloads live exclusively in Setting<F>, just like built-in values.
#[derive(Clone, Default)]
struct Layout {
    explicit: Vec<Binding>,
    unavailable: BTreeMap<String, String>,
}

impl InspectionRegistry {
    pub(crate) fn write(
        &self,
        w: &mut World,
        id: Entity,
        parent: Option<Entity>,
        layer: &InspectionSettings,
    ) {
        // All parsing and user validation completed before publication.
        for &field in &self.fields.keys {
            if let Some(p) = parent {
                field.0.write_scope(w, id, p, layer.bound.get(field.1));
            } else {
                // Absence restores the inspector's registered default on undo.
                let v = layer
                    .bound
                    .get(field.1)
                    .unwrap_or_else(|| self.defaults.get(field.1).unwrap());
                field.0.write_scope(w, id, id, Some(v));
            }
        }
        if layer.is_empty() {
            w.remove::<Layout>(id);
            return;
        }
        let mut layout = Layout::default();
        for (name, raw) in &layer.values {
            match self.fields.binding(name) {
                Some(field) => layout.explicit.push(field),
                None => {
                    layout.unavailable.insert(name.clone(), raw.clone());
                }
            }
        }
        w.insert(id, layout);
    }
}

impl InspectionSettings {
    pub(crate) fn present(world: &World) -> bool {
        world.iter::<Layout>().next().is_some()
    }
    pub(crate) fn read(w: &World, id: Entity) -> Self {
        let Some(layout) = w.get::<Layout>(id) else {
            return Self::default();
        };
        let mut result = Self {
            values: layout.unavailable.clone(),
            ..Self::default()
        };
        for field in &layout.explicit {
            let v = field
                .0
                .snapshot(w, id)
                .expect("explicit inspector component");
            result.install(v).expect("validated inspector value");
        }
        result
    }
}
