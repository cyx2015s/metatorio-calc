//! Typed row presets can be produced from a catalog without opening a project.
//! A preset has no row identity or placement. The editor owns both.
use metatorio_core::{
    BeaconConfig, Fuel, IdWithQuality, Location, ModuleConfig, Temperature, mechanic::MechanicKind,
};
use metatorio_json::named_input;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod suggestion;
pub use suggestion::{Suggestion, Suggestions};
/// Optional access to the active factory's concrete points. Catalog-only
/// clients and providers do not need a project, solver or runtime dependency.
pub type ProjectBindings<'a> = dyn Fn(
        &metatorio_core::Resource,
        &mut dyn FnMut(&metatorio_core::ProcessKey, metatorio_core::process::PortBinding<'_>),
    ) -> Result<(), String>
    + 'a;

#[derive(Clone, Copy)]
pub struct RecommendationSource<'a> {
    pub store: &'a metatorio_data::store::PrototypeStore,
    pub bindings: Option<&'a ProjectBindings<'a>>,
}

impl<'a> From<&'a metatorio_data::store::PrototypeStore> for RecommendationSource<'a> {
    fn from(store: &'a metatorio_data::store::PrototypeStore) -> Self {
        Self {
            store,
            bindings: None,
        }
    }
}

pub type Recommender = dyn Fn(
        RecommendationSource<'_>,
        metatorio_core::Resource,
        &mut dyn Suggestions,
    ) -> Result<(), String>
    + Send
    + Sync;

/// 还未放置的行模板，可用于新增或原位替换。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct NewMechanic {
    pub kind: MechanicKind,
    /// A process selects its declared roles before the remaining edits.
    /// Routes require a payload and can supply their own peer by default.
    #[serde(default)]
    pub fields: Vec<MechanicAction>,
}

impl NewMechanic {
    pub fn new(kind: MechanicKind) -> Self {
        Self {
            kind,
            fields: Vec::new(),
        }
    }

    pub fn with(mut self, field: MechanicAction) -> Self {
        self.fields.push(field);
        self
    }
}
/// 温度（℃）。传 null 恢复该字段的默认行为，不得省略要编辑的字段。
/// 流体温度保留有限小数，−0 ℃ 与 0 ℃ 对应同一档。
/// - Input 选择输入流体或等离子体温度，默认按原型决定。
/// - Output 选择连续加热的输出流体温度，默认使用最高温度。
/// - Fuel 锁定供能流体的温度。清空后化学燃烧接受整个入口温区，显热按原型默认温度计算。
/// - Heat 限制热源的可用温度，默认按额定负荷运行。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TemperatureEdit {
    Input(Option<Temperature>),
    Output(Option<Temperature>),
    Fuel(Option<Temperature>),
    Heat(Option<f64>),
}

// Fuel is internally tagged. Serde buffers those variants, hiding ignored
// fields from the surrounding map visitor. Keep the stricter decoder local
// to edit requests so that historical files keep their original defaults.
fn requested_fuel<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Fuel>, D::Error> {
    #[derive(Deserialize)]
    #[serde(
        remote = "Fuel",
        tag = "kind",
        rename_all = "kebab-case",
        deny_unknown_fields
    )]
    enum Choice {
        Item {
            #[serde(deserialize_with = "named_input")]
            item: IdWithQuality,
        },
        Fluid {
            fluid: String,
            temperature: Option<Temperature>,
        },
    }
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Requested(#[serde(with = "Choice")] Fuel);
    Ok(Option::<Requested>::deserialize(d)?.map(|value| value.0))
}

// The only two encodings for individual prototype references are a
// graded id and a name. A provider selection owns a whole tuple, including
// its device. None of these edits accepts a client-supplied role type.
macro_rules! selection_edits {
    (
        graded { $( $gfield:ident: $graded:ident, )+ }
        named { $( $nfield:ident: $named:ident, )+ }
        $($other:tt)*
    ) => {
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "role", content = "value", rename_all = "snake_case", deny_unknown_fields)]
        pub enum SelectionEdit {
            $(
                $graded(
                    #[serde(deserialize_with = "named_input")]
                    #[cfg_attr(feature = "specta", specta(type = IdWithQuality))]
                    IdWithQuality,
                ),
            )+
            $( $named(String), )+
            /// 同时选择目录中的生产方式及其设备。流量与功率由本次安装的扩展冻结。
            Process(
                #[serde(deserialize_with = "named_input")]
                #[cfg_attr(feature = "specta", specta(type = metatorio_core::process::ProcessPick))]
                metatorio_core::process::ProcessPick,
            ),
        }

        /// Component address shared by the form, eligibility query and edit.
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum PrototypeRole {
            $( $graded, )+
            $( $named, )+
            Process,
        }

        impl PrototypeRole {
            pub fn graded(self) -> bool {
                matches!(self, $( Self::$graded )|+)
            }

            // A provider owns the device and its quality as a tuple.
            pub fn offered(self, row: metatorio_core::mechanic::MechanicComponents<'_>) -> bool {
                self != Self::Machine || row.process.is_none()
            }

            pub fn on(row: metatorio_core::mechanic::MechanicComponents<'_>) -> impl Iterator<Item = Self> {
                [
                    $( row.$gfield.map(|_| Self::$graded), )+
                    $( row.$nfield.map(|_| Self::$named), )+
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

        impl SelectionEdit {
            pub fn role(&self) -> PrototypeRole {
                match self {
                    $( Self::$graded(_) => PrototypeRole::$graded, )+
                    $( Self::$named(_) => PrototypeRole::$named, )+
                    Self::Process(_) => PrototypeRole::Process,
                }
            }
        }
    };
}

metatorio_core::production_roles!(selection_edits);

/// 修改行上已有的字段。由当前 World 校验字段是否存在及原型限制。
/// 普通生产、带地点的生产和轨道货运共用这组操作。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum MechanicAction {
    /// 恢复从设备继承。仅当相应选择器提供有效的默认原型时可用。
    Inherit(PrototypeRole),
    SetTemperature(TemperatureEdit),
    Select(
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = SelectionEdit))]
        SelectionEdit,
    ),
    SetFuel(
        #[serde(deserialize_with = "requested_fuel")]
        #[cfg_attr(feature = "specta", specta(type = Option<Fuel>))]
        Option<Fuel>,
    ),
    Module(ModuleAction),
    SetNeighbours(Option<u8>),
    SetLaunch(metatorio_core::LaunchChoice),
    SetPeer(Location),
}

/// 整组替换必须明确给出两列及每座塔的所有字段。存档里的默认值仅适用于迁移，
/// 不能让命令中漏写或拼错的字段清空已有配置。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleConfigInput {
    pub modules: Vec<IdWithQuality>,
    pub beacons: Vec<BeaconConfigInput>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BeaconConfigInput {
    pub modules: Vec<(IdWithQuality, usize)>,
    pub beacon: IdWithQuality,
    pub count: usize,
    pub share: f64,
}

impl From<ModuleConfig> for ModuleConfigInput {
    fn from(config: ModuleConfig) -> Self {
        let ModuleConfig { modules, beacons } = config;
        let beacons = beacons
            .into_iter()
            .map(|b| BeaconConfigInput {
                modules: b.modules,
                beacon: b.beacon,
                count: b.count,
                share: b.share,
            })
            .collect();
        Self { modules, beacons }
    }
}

impl From<ModuleConfigInput> for ModuleConfig {
    fn from(input: ModuleConfigInput) -> Self {
        let ModuleConfigInput { modules, beacons } = input;
        let beacons = beacons
            .into_iter()
            .map(|b| BeaconConfig {
                modules: b.modules,
                beacon: b.beacon,
                count: b.count,
                share: b.share,
            })
            .collect();
        Self { modules, beacons }
    }
}

/// ReplaceConfig 以一次编辑替换整套插件和插件塔，其余操作按槽位或列表下标编辑。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ModuleAction {
    ReplaceConfig {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = ModuleConfigInput))]
        config: ModuleConfigInput,
    },
    SetModuleSlot {
        slot: usize,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<IdWithQuality>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<IdWithQuality>))]
        module: Option<IdWithQuality>,
    },
    ClearModules,
    /// 添加一组插件塔。每组分别记录数量、共享比例和装填，仍受设备及频道约束。
    AddBeacon {
        beacon: IdWithQuality,
    },
    RemoveBeacon {
        beacon: usize,
    },
    SetBeacon {
        beacon: usize,
        value: IdWithQuality,
    },
    SetBeaconCount {
        beacon: usize,
        count: usize,
    },
    SetBeaconShare {
        beacon: usize,
        share: f64,
    },
    AddBeaconModule {
        beacon: usize,
        module: IdWithQuality,
    },
    RemoveBeaconModule {
        beacon: usize,
        module: usize,
    },
    SetBeaconModule {
        beacon: usize,
        module: usize,
        value: IdWithQuality,
    },
    SetBeaconModuleCount {
        beacon: usize,
        module: usize,
        count: usize,
    },
}

impl PrototypeRole {
    /// Only a fixed working inlet has an unbound, resolved form. Missing
    /// prototypes, conversion inputs and open ports cannot supply a default.
    pub fn inherited_name<'s>(
        self,
        store: &'s metatorio_data::store::PrototypeStore,
        row: metatorio_core::mechanic::MechanicComponents<'_>,
    ) -> Option<&'s str> {
        if self != Self::Fluid || row.fluid.is_none() {
            return None;
        }
        let name = row.inlet_filter(store)?;
        row.accepts_working_fluid(store, name).then_some(name)
    }

    pub fn selects_work(self) -> bool {
        matches!(self, Self::Recipe | Self::Resource)
    }
}
