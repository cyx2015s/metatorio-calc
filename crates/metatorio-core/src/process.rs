//! Finite scripted activities bound to a passive Factorio entity.
//!
//! A unit is one device at its declared continuous duty. Material and
//! emissions rates are per second. Working power is in W. Area and ambient
//! heating belong to the host and cannot be priced independently by a
//! provider. Lanes, idle loads on rounded equipment, start-up inventory
//! and discrete scheduling are outside this steady-state model.
//!
//! Only the identity is serialized. A file cannot inject a free column,
//! resume an uninstalled producer, or borrow a same-named mode from a
//! different family. Each catalog is validated before its World is shared.

use crate::{AIndexMap, DualVar, Flow, IdWithQuality, NORMAL_QUALITY};
use metatorio_data::{
    EntityComponent, FluidComponent,
    store::{Annotation, CatalogBuilder, PrototypeCatalog, PrototypeGroup},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Stable identity owned by one installed family. A revision change
/// requires an explicit new selection in an existing document.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProcessKey {
    pub provider: String,
    pub id: String,
    pub revision: u32,
}

impl ProcessKey {
    /// Compact keys for named modes, canonical JSON for typed selections.
    /// A named mode with a leading '{', digit, etc. must never alias an
    /// object/number in an untagged choice. Use JSON for all such strings.
    /// No JS Number conversion of an author's 64-bit identifiers.
    pub fn new<T>(provider: &str, revision: u32, choice: &T) -> Result<Self, String>
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq,
    {
        let mut value = serde_json::to_value(choice).map_err(|e| e.to_string())?;
        value.sort_all_objects();
        let canonical = serde_json::to_string(&value).map_err(|e| e.to_string())?;
        let round_trip: T = serde_json::from_str(&canonical).map_err(|e| e.to_string())?;
        if &round_trip != choice {
            return Err(format!("生产方式 {provider} 的标识无法无损保存"));
        }
        let id = match value {
            serde_json::Value::String(name)
                if !name.starts_with('"')
                    && serde_json::from_str::<serde_json::Value>(&name).is_err() =>
            {
                name
            }
            _ => canonical,
        };
        Ok(Self {
            provider: provider.to_owned(),
            revision,
            id,
        })
    }
}

impl std::fmt::Display for ProcessKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}@{}", self.provider, self.id, self.revision)
    }
}

/// The machine is a normal World role. On replay, require the same
/// equipment the author associated with this mode.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMechanic {
    pub process: ProcessKey,
    pub machine: IdWithQuality,
}

/// The author's complete per-device declaration, before netting. A
/// catalyst can occur on both sides, once on each. Working power must
/// be specified even for a passive script (0 W). Additional costs or
/// internally priced fuels cannot be smuggled into material ports.
#[derive(Debug)]
pub struct Process {
    pub machine: IdWithQuality,
    pub watts: f64,
    pub ports: Vec<(DualVar, f64)>,
}

/// Only public material, temperature and emission keys can be declared.
/// An outlet has exactly one temperature. An inlet may allow an interval.
fn check_port(store: &PrototypeCatalog, key: &DualVar, rate: f64) -> Result<(), String> {
    if !rate.is_finite() || rate == 0. {
        return Err(format!("端口 {key:?} 的速率必须有限且非零"));
    }
    match key {
        DualVar::Item(item) if store.item(&item.id).is_some() && quality(store, &item.quality) => {
            Ok(())
        }
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } if lo <= hi
            && (rate < 0. || lo == hi)
            && store
                .get(PrototypeGroup::Fluid, name)
                .and_then(|p| p.component::<FluidComponent>())
                .is_some_and(|f| {
                    f64::from(*lo) >= f.default_temperature && f64::from(*hi) <= f.max_temperature()
                }) =>
        {
            Ok(())
        }
        DualVar::Pollution { name } if store.knows_pollutant(name) => Ok(()),
        _ => Err(format!(
            "不能声明未知或不支持的端口 {key:?}，请核对物品品质、流体温区与排放类型"
        )),
    }
}

fn quality(store: &PrototypeCatalog, q: &str) -> bool {
    if store.quality_order().is_empty() {
        q == NORMAL_QUALITY
    } else {
        store.quality_order().iter().any(|x| x == q)
    }
}

/// Read-only physical inputs to recommendations and other extensions.
/// A returned port occurs once in returns (input negative, output positive).
/// Both the solver and diagnostics use the per-device net balance.
pub struct FrozenProcess {
    pub machine: IdWithQuality,
    pub net: Flow,
    // Net coefficients already encode every single-direction port. Store
    // only the exceptions, with the original rates (never reconstruct a
    // small return by subtracting two almost equal gross quantities).
    pub returns: Box<[(DualVar, f64, f64)]>,
}

impl FrozenProcess {
    /// Include item grades that disappear from the balance after netting.
    pub(crate) fn grades(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.machine.quality.as_str()).chain(
            self.net
                .keys()
                .chain(self.returns.iter().map(|(flow, ..)| flow))
                .filter_map(|flow| match flow {
                    DualVar::Item(item) => Some(item.quality.as_str()),
                    _ => None,
                }),
        )
    }

    fn compile(store: &PrototypeCatalog, declaration: Process) -> Result<Self, String> {
        let Process {
            machine,
            watts,
            ports,
        } = declaration;
        let device = store
            .entity(&machine.id)
            .filter(|_| quality(store, &machine.quality))
            .ok_or_else(|| format!("找不到设备或品质 {machine:?}"))?;
        // These entity classes have no native active power, modules or fuel.
        // A script may charge a separate electrical draw while operating.
        // Reject active devices rather than losing their underlying behavior.
        if !matches!(
            device.type_.as_str(),
            "container" | "simple-entity-with-owner" | "simple-entity-with-force" | "storage-tank"
        ) || store.scripted_beacon_effect(&machine.id).is_some()
        {
            return Err(format!(
                "设备 {} 不支持脚本独占工作方式，不能省略原生负载",
                machine.id
            ));
        }
        let entity = device
            .component::<EntityComponent>()
            .ok_or_else(|| format!("找不到实体 {}", machine.id))?;
        if !entity
            .collision_box
            .as_ref()
            .is_some_and(|b| b.0.0 < b.1.0 && b.0.1 < b.1.1)
        {
            return Err(format!("设备 {} 缺少有效占地", machine.id));
        }
        let area = crate::expand::entity_area(store, &machine.id).unwrap_or(0.);
        let heat = entity.heating_energy().amount * 60.;
        if !area.is_finite() || area <= 0. || !heat.is_finite() || heat < 0. {
            return Err(format!("设备 {} 的占地或供暖无效", machine.id));
        }
        if !watts.is_finite() || watts < 0. {
            return Err("工作功率必须有限且非负".into());
        }
        let mut gross = AIndexMap::<DualVar, [f64; 2]>::default();
        for (key, rate) in ports {
            check_port(store, &key, rate)?;
            let previous = &mut gross.entry(key.clone()).or_default()[usize::from(rate > 0.)];
            if *previous != 0. {
                return Err(format!("重复指定同一方向的端口 {key:?}"));
            }
            *previous = rate;
        }
        let mut net = Flow::default();
        let mut returns = Vec::new();
        for (key, [input, output]) in gross {
            if input != 0. && output != 0. {
                returns.push((key.clone(), input, output));
            }
            if input + output != 0. {
                net.insert(key, input + output);
            }
        }
        if net.is_empty() {
            return Err("生产方式没有物料或排放净变化".into());
        }
        if watts > 0. {
            net.insert(DualVar::Electricity, -watts);
        }
        Ok(Self {
            machine,
            net,
            returns: returns.into_boxed_slice(),
        })
    }
}

/// A single immutable ECS resource. Every advertised mode must have a
/// physical implementation. No per-candidate callback runs in the LP.
#[derive(Default)]
pub struct Processes(AIndexMap<ProcessKey, FrozenProcess>);
impl Annotation for Processes {}

impl Processes {
    pub fn insert(
        &mut self,
        store: &PrototypeCatalog,
        key: ProcessKey,
        process: Process,
    ) -> Result<(), String> {
        if key.provider.is_empty()
            || key.id.is_empty()
            || key.id.trim() != key.id
            || key.id.contains(char::is_control)
            || key.revision == 0
        {
            return Err(format!("无效的生产方式标识 {key:?}"));
        }
        if self.0.contains_key(&key) {
            return Err(format!("生产方式 {key} 重复"));
        }
        let mode =
            FrozenProcess::compile(store, process).map_err(|e| format!("生产方式 {key}：{e}"))?;
        self.0.insert(key, mode);
        Ok(())
    }

    pub fn publish(self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        builder.attach_resource(self)
    }

    pub fn modes(store: &PrototypeCatalog) -> impl Iterator<Item = (&ProcessKey, &FrozenProcess)> {
        store
            .resource::<Self>()
            .into_iter()
            .flat_map(|c| c.0.iter())
    }

    pub fn choices(store: &PrototypeCatalog) -> impl Iterator<Item = ProcessMechanic> + '_ {
        store
            .resource::<Self>()
            .into_iter()
            .flat_map(|c| c.selectable(|_| true))
    }

    /// A fixed declaration has no rule for downgrading a locked product.
    /// Omit the complete choice when one of its concrete grades is blocked.
    pub fn selectable<'a>(
        &'a self,
        allowed: impl Fn(&str) -> bool + 'a,
    ) -> impl Iterator<Item = ProcessMechanic> + 'a {
        self.0
            .iter()
            .filter(move |(_, def)| def.grades().all(&allowed))
            .map(|(process, def)| ProcessMechanic {
                process: process.clone(),
                machine: def.machine.clone(),
            })
    }
}

impl ProcessKey {
    fn get<'a>(&self, store: &'a PrototypeCatalog) -> Result<&'a FrozenProcess, String> {
        store
            .resource::<Processes>()
            .and_then(|c| c.0.get(self))
            .ok_or_else(|| format!("找不到生产方式 {self}，请核对已安装的扩展、版本及游戏数据"))
    }

    pub fn machine<'a>(&self, store: &'a PrototypeCatalog) -> Result<&'a IdWithQuality, String> {
        Ok(&self.get(store)?.machine)
    }

    pub fn check(&self, store: &PrototypeCatalog, machine: &IdWithQuality) -> Result<(), String> {
        let required = self.machine(store)?;
        if required != machine {
            return Err(format!(
                "生产方式 {self} 需要设备 {required:?}，不能使用 {machine:?}"
            ));
        }
        Ok(())
    }
}

impl ProcessMechanic {
    fn resolve<'a>(&self, store: &'a PrototypeCatalog) -> Option<&'a FrozenProcess> {
        let mode = self.process.get(store).ok()?;
        (mode.machine == self.machine).then_some(mode)
    }

    pub(crate) fn net(&self, store: &PrototypeCatalog) -> Option<Flow> {
        Some(self.resolve(store)?.net.clone())
    }

    pub(crate) fn ports(&self, store: &PrototypeCatalog) -> Option<(Flow, Flow)> {
        let mode = self.resolve(store)?;
        let (mut inputs, mut outputs): (Flow, Flow) = mode
            .net
            .iter()
            .map(|(key, rate)| (key.clone(), *rate))
            .partition(|(_, rate)| *rate < 0.);
        for (key, input, output) in &mode.returns {
            inputs.insert(key.clone(), *input);
            outputs.insert(key.clone(), *output);
        }
        Some((inputs, outputs))
    }
}

#[cfg(test)]
mod selector_tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn choice_identity_is_type_sensitive_order_independent_and_lossless() {
        let key = |choice: Value| ProcessKey::new("dial", 2, &choice).unwrap();
        for value in [
            json!(null),
            json!(true),
            json!(4),
            json!({"speed":4}),
            json!([4]),
        ] {
            assert_ne!(key(value.clone()), key(json!(value.to_string())));
        }
        assert_ne!(key(json!("fast")), key(json!("\"fast\"")));
        let large = 9_007_199_254_740_993_u64;
        let a = key(json!({"id":large,"speed":3}));
        assert_eq!(a, key(json!({"speed":3,"id":large})));
        assert_ne!(a, key(json!({"id":large-1,"speed":3})));
        assert_eq!(
            a,
            serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap()
        );
        assert!(a.id.contains(&large.to_string()));
    }

    #[test]
    fn rejects_a_choice_with_unsaved_operating_state() {
        #[derive(PartialEq, Serialize, Deserialize)]
        struct Lossy {
            name: String,
            #[serde(skip)]
            speed: u8,
        }
        assert!(
            ProcessKey::new(
                "dial",
                2,
                &Lossy {
                    name: "high".into(),
                    speed: 2
                }
            )
            .is_err()
        );
    }
}
