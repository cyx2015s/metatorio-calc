//! Factorio operating points and their frozen physical evidence.
//!
//! A unit is one device at its declared continuous duty or one unit of
//! a machine-free operation. The fixed ports and optional item movement
//! specify rates per second. Working power is in W. Area and ambient
//! heating belong to the host and cannot be priced independently by a
//! provider. Lanes, idle loads on rounded equipment, start-up inventory
//! and discrete scheduling are outside this steady-state model.
//!
//! Only the identity is serialized. A file cannot inject a free column,
//! resume an uninstalled producer, or borrow a same-named mode from a
//! different family. Each catalog is validated before its World is shared.

use crate::dimensions::DimensionValue;
use crate::dual_var::role;
use crate::{
    AIndexMap, Accessibility, Accessible, DualVar, Flow, IdWithQuality, Location, NORMAL_QUALITY,
    Resource, ResourceId,
};
use metatorio_data::{
    ContainerComponent, EntityComponent, SimpleEntityWithForceComponent,
    SimpleEntityWithOwnerComponent, StorageTankComponent, TechnologyComponent, TileComponent,
    store::{
        Annotation, CatalogBuilder, Projection, PrototypeCatalog, PrototypeGroup, PrototypeStore,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

mod parameters;
use parameters::Parameters;
pub use parameters::ProcessPort;
mod binding;
pub use binding::{PortBinding, parameter_values};
mod connections;
pub use connections::{Connection, Connections, Relation};
mod inventory;
pub mod offshore;
mod terrain;
pub use inventory::{Inventory, Place, Worksite};
use terrain::Sources;
pub use terrain::{Alternatives, TileOutput, TileProducts};
mod registry;
mod route;
pub use registry::{Declaration, Family, Manifest, standard};
pub use route::{
    FixedPair, ItemRoute, RouteCharges, RouteEnd, RoutePort, orbital_drop, orbital_export,
};

/// Define templates with author-owned keys. The saved key selects a
/// template. Its terrain, edge, item and temperature are separate bindings.
/// Use `Mechanism<Resource>` or `Mechanism<ProcessPort>` for placed ports.
pub trait Mechanism<P = DualVar>: Send + Sync + 'static {
    type Choice: Serialize + serde::de::DeserializeOwned + PartialEq;

    fn inventory(&self, _catalog: &PrototypeCatalog) -> Result<Inventory, String> {
        Ok(Inventory::default())
    }

    fn generate(&self, catalog: &PrototypeCatalog) -> Result<Vec<Self::Choice>, String>;
    fn expand(
        &self,
        catalog: &PrototypeCatalog,
        choice: &Self::Choice,
    ) -> Result<Process<P>, String>;

    /// Short, human-readable mode name. It never participates in identity.
    fn title(&self, _choice: &Self::Choice) -> Option<String> {
        None
    }

    /// Describes this exact choice. The host never constructs the product
    /// of independent settings or derives an identity from their labels.
    fn facets(&self, _choice: &Self::Choice) -> Vec<Facet> {
        Vec::new()
    }
}

/// One selectable attribute of an already expanded operating point.
/// Both key and value are opaque strings scoped to the provider revision.
/// Labels are display data. Missing attributes do not imply a default.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Facet {
    pub key: String,
    pub label: String,
    pub value: String,
    pub text: String,
    /// When present the value names a prototype in this namespace.
    /// Localize it like any other selector, without inspecting the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature="specta",specta(type=Option<String>))]
    pub catalog: Option<PrototypeGroup>,
}

/// Checked operating basis. A mod can reuse a real device model with its
/// own generation policy, or declare an exclusive scripted device.
/// Unsupported is a deliberate, named exclusion, visible both in automated
/// coverage and when an existing document requests this precise selection.
/// Err still invalidates the complete import, including other providers.
enum Support {
    Ready(FrozenProcess),
    Unsupported { device: String, reason: String },
}

// An explicit null must never erase a placement or lift requirement.
// The wire fields are optional but non-null. Qualify the omission predicate:
// specta-serde 0.0.13 special-cases the short spelling by taking a nullable
// type from the field. For a non-null override it drops the field entirely.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// Family imports can refer to coordinates declared by another provider.
pub fn check_site(catalog: &PrototypeCatalog, site: &Location) -> Result<(), String> {
    inventory::body(catalog, site).map(|_| ())
}

/// Stable identity owned by one installed family. A revision change
/// requires an explicit new selection in an existing document.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ProcessKey {
    pub provider: String,
    #[serde(deserialize_with = "read_choice_id")]
    #[schemars(with = "String")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pub id: String,
    pub revision: u32,
}

// A family may use nested, typed values as choices. JSON has two
// spellings for floating zero, despite their equality in both Rust and
// serde_json::Value. Do not coerce integer IDs or numeric-looking text.
fn canonical_choice(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            map.sort_keys();
            map.values_mut().for_each(canonical_choice);
        }
        Value::Array(items) => items.iter_mut().for_each(canonical_choice),
        Value::Number(n) if n.is_f64() && n.as_f64() == Some(0.) => {
            *value = Value::from(0.0);
        }
        _ => {}
    }
}

/// Old typed keys were canonical JSON except for the sign of zero. Migrate
/// only an exact encoding produced by that writer. Others are opaque names
/// or invalid selections and must not silently select a different process.
fn read_choice_id<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let id = String::deserialize(input)?;
    if id.contains("-0.0")
        && let Ok(mut choice) = serde_json::from_str::<serde_json::Value>(&id)
    {
        choice.sort_all_objects();
        if serde_json::to_string(&choice).is_ok_and(|old| old == id) {
            canonical_choice(&mut choice);
            return serde_json::to_string(&choice).map_err(serde::de::Error::custom);
        }
    }
    Ok(id)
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
        canonical_choice(&mut value);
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

/// A menu or meter selects a definition and its physical arguments.
/// In World these live in separate process and tile columns.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProcessPick {
    #[serde(flatten)]
    pub key: ProcessKey,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature="specta",specta(type=Option<String>))]
    pub tile: Option<String>,
}
impl From<ProcessKey> for ProcessPick {
    fn from(key: ProcessKey) -> Self {
        Self { key, tile: None }
    }
}
impl ProcessPick {
    pub fn get<'s>(&self, store: &'s PrototypeStore) -> Result<&'s FrozenProcess, String> {
        let mode = self.key.get(store)?;
        mode.bind_tile(store, self.tile.as_deref())?;
        Ok(mode)
    }
}

/// Concrete role values only. Equipment belongs to a device declaration.
/// A route instead identifies an item with quality and a second endpoint.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMechanic {
    pub process: ProcessKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<IdWithQuality>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature="specta",specta(type=Option<String>))]
    pub tile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<IdWithQuality>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<Location>,
    /// Absence of the component differs from an editor draft with no value.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = Option<Option<crate::Temperature>>))]
    pub input: Option<Option<crate::Temperature>>,
}

/// One operating point, with optional equipment and item transfer.
/// A catalyst can occur on both sides, once on each. All fixed ports,
/// power and base cost apply per unit of activity, independently of the
/// number of items moved at that operating point.
///
/// Use `Process<Resource>` for per-port placement or settlement dimensions.
/// A plain `DualVar` always refers to the device's own location.
#[derive(Debug)]
pub struct Process<P = DualVar> {
    pub machine: Option<IdWithQuality>,
    /// Installation point for power, equipment and all relative ports.
    pub required_site: Option<Location>,
    /// Unlocks discovery. An existing manual selection remains replayable.
    pub required_technology: Option<String>,
    /// A terrain prerequisite for discovery and automatic planning. Like
    /// other surface conditions it can be relaxed by the planner. A tile
    /// does not imply a particular fluid, product or ranking policy.
    pub required_tile: Option<String>,
    /// A local fluid port whose resource is read from the bound terrain.
    pub tile_output: Option<TileOutput>,
    pub watts: f64,
    pub base_cost: f64,
    /// Duration of one complete operation at unit load. Optional for
    /// continuous activity. Ports are still per second, never per cycle.
    pub cycle_seconds: Option<f64>,
    pub ports: Vec<(P, f64)>,
    /// Select one directed edge of this relation in the active factory.
    pub connection: Option<ResourceId>,
    pub route: Option<ItemRoute>,
}

impl<P> Default for Process<P> {
    fn default() -> Self {
        Self {
            machine: None,
            required_site: None,
            required_technology: None,
            required_tile: None,
            tile_output: None,
            watts: 0.,
            base_cost: 0.,
            cycle_seconds: None,
            ports: Vec::new(),
            connection: None,
            route: None,
        }
    }
}

/// At the authoring boundary, never silently round a declared integer
/// when converting a rate, charge or temperature to a physical coefficient.
pub fn exact_amount(n: serde_json::Number) -> Result<f64, String> {
    let x = n.as_f64().filter(|x| x.is_finite()).ok_or("需要有限数值")?;
    if n.as_i64().is_some_and(|i| i128::from(i) != x as i128)
        || n.as_u64().is_some_and(|i| i128::from(i) != x as i128)
    {
        return Err(format!("整数 {n} 无法精确表示为 f64"));
    }
    Ok(x)
}

/// A checked resource contract is a declaration, not a prototype reference.
/// An outlet has exactly one temperature. An inlet may allow an interval.
fn check_port(store: &PrototypeCatalog, key: &DualVar, rate: f64) -> Result<(), String> {
    if !rate.is_finite() || rate == 0. {
        return Err(format!("端口 {key:?} 的速率必须有限且非零"));
    }
    if !key.device_port(store, rate) || key.internal() {
        return Err(format!(
            "不能声明未知或不支持的端口 {key:?}，请核对物品品质、流体温区与排放类型"
        ));
    }
    Ok(())
}

pub(crate) fn quality(store: &PrototypeCatalog, q: &str) -> bool {
    if store.quality_order().is_empty() {
        q == NORMAL_QUALITY
    } else {
        store.quality_order().iter().any(|x| x == q)
    }
}

/// Read-only physical inputs to recommendations and other extensions.
/// Local and addressed ports remain separate until the device is placed.
/// Gross input rates are negative, outputs positive.
#[non_exhaustive]
#[derive(Debug)]
pub struct FrozenProcess {
    pub(crate) title: String,
    facets: Box<[Arc<Facet>]>,
    required_tile: Option<String>,
    tile_output: Option<f64>,
    required_site: Option<Location>,
    // Borrow the same typed node for every site. Never rebuild a technology
    // name inside the planning or pricing loops.
    research: Option<Accessible>,
    pub(crate) machine: Option<IdWithQuality>,
    base_cost: f64,
    cycle_seconds: Option<f64>,
    // Only parameterized points retain a template. No item/grade product.
    route: Option<Box<ItemRoute>>,
    parameters: Option<Box<Parameters>>,
    net: Arc<Flow>,
    pub(crate) items_per_second: f64,
    // Net coefficients already encode every single-direction port. Store
    // only the exceptions, with the original rates (never reconstruct a
    // small return by subtracting two almost equal gross quantities).
    pub(crate) returns: Box<[(DualVar, f64, f64)]>,
    addressed: Box<[(Resource, f64, f64)]>,
}

impl FrozenProcess {
    fn with_net(net: Flow) -> Self {
        Self {
            title: String::new(),
            facets: Box::new([]),
            required_tile: None,
            tile_output: None,
            required_site: None,
            research: None,
            machine: None,
            base_cost: 0.,
            cycle_seconds: None,
            route: None,
            parameters: None,
            net: net.into(),
            items_per_second: 0.,
            returns: Box::new([]),
            addressed: Box::new([]),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }
    /// Attributes in the order supplied for this particular choice.
    pub fn facets(&self) -> impl ExactSizeIterator<Item = &Facet> {
        self.facets.iter().map(Arc::as_ref)
    }

    pub fn caption(&self) -> String {
        use std::fmt::Write;
        let mut result = self.title.clone();
        for f in self.facets() {
            write!(&mut result, " · {} {}", f.label, f.text).unwrap();
        }
        result
    }

    pub fn machine(&self) -> Option<&IdWithQuality> {
        self.machine.as_ref()
    }
    pub fn route(&self) -> Option<&ItemRoute> {
        self.route.as_deref()
    }
    pub fn base_cost(&self) -> f64 {
        self.base_cost
    }

    /// Only relative ports without dimensions, including the device load.
    pub fn net(&self) -> &Flow {
        &self.net
    }
    /// One entry per other declared address. Missing directions are zero.
    /// Bind relative locations before combining with [`Self::net`].
    pub fn addressed_ports(&self) -> &[(Resource, f64, f64)] {
        &self.addressed
    }

    pub fn required_site(&self) -> Option<&Location> {
        self.required_site
            .as_ref()
            .or_else(|| self.route()?.fixed.as_ref().map(|pair| &pair.host))
    }

    /// The fixed host and every absolute inventory endpoint. Relative
    /// ports follow placement. Repeated sites are yielded without a scratch set.
    pub fn declared_sites(&self) -> impl Iterator<Item = &Location> {
        self.required_site()
            .into_iter()
            .chain(self.route().and_then(|r| r.fixed.as_ref()).map(|p| &p.peer))
            .chain(
                self.addressed_ports()
                    .iter()
                    .filter_map(|(key, ..)| key.location.as_ref()),
            )
            .chain(
                self.parameter_ports()
                    .filter_map(|(p, _)| p.resource.location.as_ref()),
            )
    }

    /// Includes the inventory of a capacity debit, even if neither item
    /// endpoint uses that inventory.
    pub fn declared_dimensions(&self) -> impl Iterator<Item = &DimensionValue> {
        self.addressed_ports()
            .iter()
            .flat_map(|(r, ..)| r.dimensions.iter())
            .chain(
                self.parameter_ports()
                    .flat_map(|(p, _)| p.resource.dimensions.iter()),
            )
            .chain(
                self.route()
                    .into_iter()
                    .flat_map(ItemRoute::ports)
                    .flat_map(|p| p.dimensions.iter()),
            )
    }

    /// Gross item traffic per device, including both legs of each return.
    pub fn items_per_second(&self) -> f64 {
        self.items_per_second
    }
    pub fn required_tile(&self) -> Option<&str> {
        self.required_tile.as_deref()
    }

    pub(crate) fn research_node(&self) -> Option<&Accessible> {
        self.research.as_ref()
    }

    pub fn required_technology(&self) -> Option<&str> {
        self.research_node()?.name_in(PrototypeGroup::Technology)
    }

    pub fn research_met(&self, access: &Accessibility) -> bool {
        self.research_node()
            .is_none_or(|node| access.is_accessible(node))
    }

    /// One flow per declared coordinate, including balanced returns.
    /// The same item can occur at several sites or on different axes.
    pub fn port_keys(&self) -> impl Iterator<Item = &DualVar> {
        self.net
            .keys()
            .chain(
                self.returns
                    .iter()
                    .map(|(k, ..)| k)
                    .filter(|&k| !self.net.contains_key(k)),
            )
            .chain(self.addressed_ports().iter().map(|(key, ..)| &key.flow))
            .chain(self.parameter_ports().map(|(port, _)| &port.resource.flow))
    }

    /// Only items and fluids participate in material dependencies.
    pub fn materials(&self) -> impl Iterator<Item = &DualVar> {
        self.port_keys().filter(|k| k.is_material())
    }
    /// Both legs of relative, unqualified ports present in both directions.
    pub fn returns(&self) -> &[(DualVar, f64, f64)] {
        &self.returns
    }

    /// Include item grades that disappear from the balance after netting.
    pub fn grades(&self) -> impl Iterator<Item = &str> {
        self.machine()
            .map(|m| m.quality.as_str())
            .into_iter()
            .chain(
                self.port_keys()
                    .filter_map(DualVar::item_id)
                    .map(|item| item.quality.as_str()),
            )
    }
}

impl<P: Into<ProcessPort>> Process<P> {
    fn freeze(self, store: &PrototypeCatalog) -> Result<Support, String> {
        if let Some(tile) = self.required_tile.as_deref()
            && (tile.trim().is_empty()
                || store
                    .get(PrototypeGroup::Tile, tile)
                    .and_then(|r| r.component::<TileComponent>())
                    .is_none())
        {
            return Err(format!("工作点要求的地格 {tile:?} 不存在"));
        }
        if !self.watts.is_finite() || self.watts < 0. {
            return Err("工作功率必须有限且非负".into());
        }
        if self
            .cycle_seconds
            .is_some_and(|t| !t.is_finite() || t <= 0. || !t.recip().is_finite())
        {
            return Err("工作周期须为有限正秒数，且频率可表示".into());
        }
        if !self.base_cost.is_finite() || self.base_cost < 0. {
            return Err("工作点基础费用必须有限且非负".into());
        }
        if let Some(route) = &self.route {
            route.check(store)?;
        }
        let mut device_flows = Flow::default();
        let mut pump = None;
        if let Some(device) = &self.machine {
            if let Some(proto) = store
                .entity(&device.id)
                .and_then(|p| p.component::<metatorio_data::OffshorePumpComponent>())
            {
                if !quality(store, &device.quality) {
                    return Err("抽取设备品质不存在".into());
                }
                if self.tile_output.is_none()
                    && self
                        .required_tile
                        .as_deref()
                        .and_then(|tile| terrain::fluid_at(store, tile))
                        .is_none()
                {
                    return Err("海上泵需要指定有流体的地格或绑定地格输出".into());
                }
                let load = match offshore::load(store, device, proto) {
                    Ok(load) => load,
                    Err(reason) => {
                        return Ok(Support::Unsupported {
                            device: device.id.clone(),
                            reason: format!("海上泵 {} 未参与自动规划，{reason}。", device.id),
                        });
                    }
                };
                load.add_energy(&mut device_flows);
                pump = Some(load);
            } else {
                check_device(store, device)?;
            }
        }
        let mut open = None;
        if let Some(output) = self.tile_output {
            let rate = output.resolve(pump)?;
            if let Some(name) = &self.required_tile {
                let flow =
                    terrain::fluid_at(store, name).ok_or("找不到地格流体或其默认温度无效")?;
                device_flows.insert(flow, rate);
            } else {
                open = Some(rate);
            }
        }
        let mut point = FrozenProcess::from_ports(
            store,
            self.ports,
            self.route,
            self.connection,
            device_flows,
            self.tile_output.is_some(),
        )?;
        if open.is_some() && point.route().is_some() {
            return Err("按货物稀疏定价的物品路线需要固定地格，请指定 required_tile".into());
        }
        point.tile_output = open;
        point.required_tile = self.required_tile;
        point.machine = self.machine;
        if self.watts > 0. {
            use crate::temp_flow::FlowSink;
            Arc::make_mut(&mut point.net).add(DualVar::electricity(), -self.watts);
            if !point.net[&DualVar::electricity()].is_finite() {
                return Err("设备负载溢出".into());
            }
        }
        point.base_cost = self.base_cost;
        point.cycle_seconds = self.cycle_seconds;
        if let Some(site) = self.required_site {
            check_site(store, &site)?;
            if let Some(route) = point.route() {
                let pair = route
                    .fixed
                    .as_ref()
                    .ok_or("开放轨道路线不能指定固定安装地点")?;
                if pair.host != site {
                    return Err("工作点安装地点与路线起点设备位置不符".into());
                }
            } else {
                point.required_site = Some(site);
            }
        }
        if let Some(name) = self.required_technology {
            if name.trim().is_empty()
                || store
                    .get(PrototypeGroup::Technology, &name)
                    .and_then(|r| r.component::<TechnologyComponent>())
                    .is_none()
            {
                return Err(format!("工作点要求的科技 {name:?} 不存在"));
            }
            point.research = Some(Accessible::technology(name));
        }
        Ok(Support::Ready(point))
    }
}

fn check_device(store: &PrototypeCatalog, machine: &IdWithQuality) -> Result<(), String> {
    let device = store
        .entity(&machine.id)
        .filter(|_| quality(store, &machine.quality))
        .ok_or_else(|| format!("找不到设备或品质 {machine:?}"))?;
    // These entity classes have no native active power, modules or fuel.
    // A script may charge a separate electrical draw while operating.
    // Reject active devices rather than losing their underlying behavior.
    let passive = device.is_exact::<ContainerComponent>()
        || device.is_exact::<SimpleEntityWithOwnerComponent>()
        || device.is_exact::<SimpleEntityWithForceComponent>()
        || device.is_exact::<StorageTankComponent>();
    if !passive || store.scripted_beacon_module(&machine.id).is_some() {
        return Err(format!(
            "设备 {} 不支持脚本独占工作方式，不能省略原生负载",
            machine.id
        ));
    }
    let entity = device
        .component::<EntityComponent>()
        .ok_or_else(|| format!("找不到实体 {}", machine.id))?;
    if entity.tile_footprint().is_none() {
        return Err(format!("设备 {} 缺少有效占地", machine.id));
    }
    let heat = crate::expand::entity_heating(device);
    if !heat.is_finite() || heat < 0. {
        return Err(format!("设备 {} 的供暖无效", machine.id));
    }
    Ok(())
}

impl FrozenProcess {
    fn from_ports<P: Into<ProcessPort>>(
        store: &PrototypeCatalog,
        ports: Vec<(P, f64)>,
        route: Option<ItemRoute>,
        connection: Option<ResourceId>,
        device_flows: Flow,
        has_output: bool,
    ) -> Result<Self, String> {
        let mut parameters = Parameters::new(connection);
        let mut gross = AIndexMap::<Resource, [f64; 2]>::default();
        for (key, rate) in ports {
            let port = key.into();
            if !port.fixed() {
                parameters.push(store, port, rate)?;
                continue;
            }
            let key = port.resource;
            check_port(store, &key.flow, rate)?;
            if let Some(site) = &key.location {
                check_site(store, site)?;
            }
            let previous = &mut gross.entry(key.clone()).or_default()[usize::from(rate > 0.)];
            if *previous != 0. {
                return Err(format!("重复指定同一方向的端口 {key:?}"));
            }
            *previous = rate;
        }
        let parameters = parameters.finish()?;
        if parameters.is_some() && route.is_some() {
            return Err("同一工作点不能同时选择物品路线与按工程参数绑定的端口".into());
        }
        if !has_output
            && route.is_none()
            && parameters.as_ref().is_none_or(|p| !p.has_ports())
            && !gross.values().any(|[i, o]| i + o != 0.)
        {
            return Err("生产方式没有物料、资源或排放净变化".into());
        }
        // Combine implicit ports before netting. A drain can also be an explicit
        // return and emissions can offset a negative pollution port.
        for (key, rate) in device_flows {
            let amount = &mut gross.entry(key.into()).or_default()[usize::from(rate > 0.)];
            *amount += rate;
            if !amount.is_finite() {
                return Err("设备负载溢出".into());
            }
        }
        let mut net = Flow::default();
        let mut returns = Vec::new();
        let mut addressed = Vec::new();
        let mut items_per_second = 0.;
        for (key, [input, output]) in gross {
            if key.flow.item_id().is_some() {
                items_per_second += output - input;
            }
            if !key.local_only() {
                addressed.push((key, input, output));
                continue;
            }
            let key = key.flow;
            if input != 0. && output != 0. {
                returns.push((key.clone(), input, output));
            }
            if input + output != 0. {
                net.insert(key, input + output);
            }
        }
        if let Some(params) = &parameters {
            items_per_second += params.items_per_second();
        }
        if !items_per_second.is_finite() {
            return Err("工作点的物品总周转量溢出".into());
        }
        Ok(Self {
            route: route.map(Box::new),
            parameters,
            addressed: addressed.into_boxed_slice(),
            items_per_second,
            returns: returns.into_boxed_slice(),
            ..Self::with_net(net)
        })
    }
}

/// A single immutable ECS resource. Every advertised mode must have a
/// physical implementation. No per-candidate callback runs in the LP.
#[derive(Default, Clone)]
pub struct Processes {
    modes: AIndexMap<ProcessKey, Arc<FrozenProcess>>,
    // Disjoint placement indexes. Offsets preserve declaration order.
    anchors: AIndexMap<Location, Vec<usize>>,
    portable: Vec<usize>,
    routes: Vec<usize>,
    by_relation: AIndexMap<ResourceId, Vec<usize>>,
    independent_ports: bool,
    remote_fluids: bool,
    project_sites: metatorio_sparse::AIndexSet<Location>,
    unavailable: AIndexMap<ProcessKey, (String, String)>,
    sources: Sources,
    resources: metatorio_sparse::AIndexSet<ResourceId>,
    sites: AIndexMap<ResourceId, Option<Place>>,
    worksites: AIndexMap<Location, Worksite>,
    relations: AIndexMap<ResourceId, Relation>,
    dimensions: metatorio_sparse::AIndexSet<DimensionValue>,
}

impl Annotation for Processes {}

/// The stock composition used by pure core callers of PrototypeStore::load.
/// Explicit installations (including an empty selection) always win.
struct Stock(Processes);
impl Projection for Stock {
    fn build(store: &PrototypeStore) -> Self {
        let mut modes = Processes::default();
        for (_, family) in standard() {
            modes = family
                .bind(store, modes, || Ok(()))
                .expect("checked standard mechanism manifest");
        }
        Stock(modes)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessOption {
    pub process: ProcessKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<IdWithQuality>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<ItemRoute>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<ResourceId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inlet: Option<Resource>,
    pub title: String,
    pub tile: Option<String>,
    /// Choose a tile when instantiating this mode.
    pub needs_tile: bool,
    /// Technology checked by automatic discovery, independent of the machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_technology: Option<String>,
    /// Fixed device location, regardless of the locations of its ports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_site: Option<Location>,
    /// Fixed inventories on other ports. A row also participates at its
    /// placement and bound peer. One mode can have more than two endpoints.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub port_locations: Box<[Location]>,
    /// Localized search uses actual ports. An item's grade is independent
    /// of the device, and two grades of a single item can both be present.
    /// Rates and temperature intervals stay in the keyed physical preview.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub items: Box<[IdWithQuality]>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub fluids: Box<[String]>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub pollutants: Box<[String]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<Facet>,
}

impl From<(&ProcessKey, &FrozenProcess)> for ProcessOption {
    fn from((process, def): (&ProcessKey, &FrozenProcess)) -> Self {
        let mut items = std::collections::BTreeSet::new();
        let mut fluids = std::collections::BTreeSet::new();
        let mut pollutants = std::collections::BTreeSet::new();
        for key in def.port_keys() {
            if let Some(item) = key.item_id() {
                items.insert((&item.id, &item.quality));
            } else if let Some(fluid) = key.get::<role::Fluid>() {
                fluids.insert(&fluid.name);
            } else if let Some(pollutant) = key.get::<role::Pollution>() {
                pollutants.insert(&pollutant.name);
            }
        }
        ProcessOption {
            process: process.clone(),
            cycle_seconds: def.cycle_seconds,
            machine: def.machine.clone(),
            route: def.route().cloned(),
            connection: def.connection().cloned(),
            inlet: def.inlet().cloned(),
            title: def.title.clone(),
            facets: def.facets().cloned().collect(),
            tile: def.required_tile().map(str::to_owned),
            needs_tile: def.needs_tile(),
            required_technology: def.required_technology().map(str::to_owned),
            required_site: def.required_site().cloned(),
            port_locations: def
                .declared_sites()
                .filter(|site| Some(*site) != def.required_site())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .cloned()
                .collect(),
            items: items
                .into_iter()
                .map(|(id, quality)| IdWithQuality::new(id, quality))
                .collect(),
            fluids: fluids.into_iter().cloned().collect(),
            pollutants: pollutants.into_iter().cloned().collect(),
        }
    }
}

impl Processes {
    pub fn active(store: &PrototypeStore) -> &Self {
        store
            .resource::<Self>()
            .unwrap_or_else(|| &store.projection::<Stock>().0)
    }

    /// An empty compiled installation and a detached raw catalog can
    /// interoperate only when neither contributes choices, limitations or stock addresses.
    pub fn is_empty(&self) -> bool {
        self.modes.is_empty()
            && self.unavailable.is_empty()
            && self.sites.is_empty()
            && self.relations.is_empty()
            && self.dimensions.is_empty()
    }

    pub fn limitations(&self) -> impl Iterator<Item = (&str, &str)> {
        self.unavailable
            .values()
            .map(|(name, reason)| (name.as_str(), reason.as_str()))
    }

    /// Both a producer and an independently installed consumer can declare
    /// the contract. A consumer alone can still use an explicit purchase.
    pub fn resources(&self) -> impl ExactSizeIterator<Item = &ResourceId> {
        self.resources.iter()
    }

    pub fn knows_resource(&self, id: &ResourceId) -> bool {
        self.resources.contains(id)
    }

    pub fn dimensions(&self) -> impl ExactSizeIterator<Item = &DimensionValue> {
        self.dimensions.iter()
    }

    pub fn knows_dimension(&self, value: &DimensionValue) -> bool {
        self.dimensions.contains(value)
    }

    pub fn options(store: &PrototypeStore) -> impl ExactSizeIterator<Item = ProcessOption> + '_ {
        Self::modes(store).map(ProcessOption::from)
    }

    /// Catalog-local offsets are valid only with this exact installation.
    /// Persist, edit and preview by ProcessKey, never by position.
    pub fn at(&self, row: usize) -> Option<(&ProcessKey, &FrozenProcess)> {
        self.modes
            .get_index(row)
            .map(|(key, mode)| (key, mode.as_ref()))
    }

    /// Inspect a reference without requesting diagnostics for absent names.
    /// Use ProcessKey::get for an actual edit or expansion.
    pub fn by_key(&self, key: &ProcessKey) -> Option<&FrozenProcess> {
        self.modes.get(key).map(Arc::as_ref)
    }

    pub fn position(&self, key: &ProcessKey) -> Option<usize> {
        self.modes.get_index_of(key)
    }

    fn insert(
        &mut self,
        catalog: &PrototypeCatalog,
        key: ProcessKey,
        title: String,
        facets: Vec<Arc<Facet>>,
        support: Support,
    ) -> Result<(), String> {
        if key.provider.is_empty()
            || key.id.is_empty()
            || key.id.trim() != key.id
            || key.id.contains(char::is_control)
            || key.revision == 0
        {
            return Err(format!("无效的生产方式标识 {key:?}"));
        }
        if self.modes.contains_key(&key) || self.unavailable.contains_key(&key) {
            return Err(format!("生产方式 {key} 重复"));
        }
        let mut mode = match support {
            Support::Ready(mode) => mode,
            Support::Unsupported { device, reason } => {
                if device.trim().is_empty() || reason.trim().is_empty() {
                    return Err(format!("生产方式 {key} 缺少不支持设备或原因"));
                }
                self.unavailable.insert(key, (device, reason));
                return Ok(());
            }
        };
        mode.title = title;
        mode.facets = facets.into_boxed_slice();
        self.resources
            .extend(mode.port_keys().filter_map(DualVar::resource_id).cloned());
        for id in mode.declared_sites().filter_map(Location::custom_id) {
            self.sites.entry(id.clone()).or_default();
        }
        self.dimensions.extend(mode.declared_dimensions().cloned());
        self.remote_fluids |= mode.addressed_ports().iter().any(|(resource, ..)| {
            resource.location.is_some()
                && resource.dimensions.is_empty()
                && resource.flow.is::<role::Fluid>()
        });
        let row = self.modes.len();
        self.independent_ports |= mode.has_project_ports() && mode.connection().is_none();
        if let Some(relation) = mode.connection() {
            if self.relation(relation).is_none() {
                return Err(format!("生产方式 {key} 使用未声明的有向连接 {relation:?}"));
            }
            self.by_relation
                .entry(relation.clone())
                .or_default()
                .push(row);
        } else if mode.route().is_some() {
            self.routes.push(row);
        } else if !self.sources.index(catalog, &key, &mode, row) {
            if let Some(site) = mode.required_site() {
                self.anchors.entry(site.clone()).or_default().push(row);
            } else {
                self.portable.push(row);
            }
        }
        self.modes.insert(key, Arc::new(mode));
        Ok(())
    }

    pub fn project_sites(&self) -> impl Iterator<Item = &Location> {
        self.project_sites.iter()
    }

    pub fn publish(self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        builder.attach_resource(self)
    }

    pub fn modes(
        store: &PrototypeStore,
    ) -> impl ExactSizeIterator<Item = (&ProcessKey, &FrozenProcess)> {
        Self::active(store)
            .modes
            .iter()
            .map(|(key, mode)| (key, mode.as_ref()))
    }

    /// One entry per route declaration, independent of items and placement.
    pub fn routes(&self) -> impl ExactSizeIterator<Item = (&ProcessKey, &FrozenProcess)> {
        self.routes
            .iter()
            .map(|&row| self.at(row).expect("bound route index"))
    }

    /// Rows with no edge or equipment shortlist to join. The caller binds
    /// any remaining ports (including a device-free terrain output).
    pub fn at_host<'a>(&'a self, site: Option<&Location>) -> impl Iterator<Item = usize> + use<'a> {
        let portable = !self.depot(site);
        let mut mobile = portable
            .then_some(&self.portable)
            .into_iter()
            .flatten()
            .copied()
            .peekable();
        let mut fixed = site
            .and_then(|s| self.anchors.get(s))
            .into_iter()
            .flatten()
            .copied()
            .peekable();
        std::iter::from_fn(move || match (mobile.peek(), fixed.peek()) {
            (Some(i), Some(j)) if i < j => mobile.next(),
            (_, Some(_)) => fixed.next(),
            _ => mobile.next(),
        })
    }

    /// A prepass is needed only when a remote port can affect the
    /// operating temperatures of a vanilla device.
    pub fn has_remote_fluids(&self) -> bool {
        self.remote_fluids
    }

    /// Only start project parameter discovery for a free inlet or an
    /// installed family that can bind one of the project's actual edges.
    pub fn needs_bindings(&self, links: &Connections) -> bool {
        self.independent_ports
            || (!self.by_relation.is_empty()
                && links
                    .iter()
                    .any(|e| self.by_relation.contains_key(&e.relation)))
    }

    /// Probe the templates of an actual edge. No non-existent pair is enumerated.
    pub fn connected(&self, relation: &ResourceId) -> impl Iterator<Item = usize> + '_ {
        self.by_relation
            .get(relation)
            .into_iter()
            .flatten()
            .copied()
    }

    pub fn choices(store: &PrototypeStore) -> impl Iterator<Item = ProcessMechanic> + '_ {
        Self::selectable(store, |_| true)
    }

    /// A fixed declaration has no rule for downgrading a locked product.
    /// Omit the complete choice when one of its concrete grades is blocked.
    pub fn selectable<'a>(
        store: &'a PrototypeStore,
        allowed: impl Fn(&str) -> bool + 'a,
    ) -> impl Iterator<Item = ProcessMechanic> + 'a {
        Self::active(store)
            .modes
            .iter()
            .filter(move |(_, def)| {
                def.route().is_none() && !def.has_project_ports() && def.grades().all(&allowed)
            })
            .flat_map(move |(process, def)| {
                def.tile_choices(store).map(move |tile| ProcessMechanic {
                    process: process.clone(),
                    machine: def.machine.clone(),
                    tile: tile.cloned(),
                    ..Default::default()
                })
            })
    }
}

impl ProcessKey {
    pub fn get<'a>(&self, store: &'a PrototypeStore) -> Result<&'a FrozenProcess, String> {
        let active = Processes::active(store);
        active
            .by_key(self)
            .ok_or_else(|| match active.unavailable.get(self) {
                Some((_, reason)) => reason.clone(),
                None => format!("找不到生产方式 {self}，请核对已安装的扩展、版本及游戏数据"),
            })
    }

    pub fn machine<'a>(
        &self,
        store: &'a PrototypeStore,
    ) -> Result<Option<&'a IdWithQuality>, String> {
        Ok(self.get(store)?.machine())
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
        let restored: Value = serde_json::from_str(&a.id).unwrap();
        assert_eq!(restored["id"].as_u64(), Some(large));
        assert_eq!(key(json!(-0.0)), key(json!(0.0)));
        assert_ne!(key(json!(0)), key(json!(0.0)));
        assert_ne!(key(json!("-0.0")), key(json!("0.0")));
        let old = |id: &str| {
            serde_json::from_value::<ProcessKey>(json!({"provider":"dial","id":id,"revision":2}))
                .unwrap()
        };
        let zero = key(json!({"modes":[0.0,"-0.0",large]}));
        assert_eq!(zero, key(json!({"modes":[-0.0,"-0.0",large]})));
        assert_eq!(zero, old(r#"{"modes":[-0.0,"-0.0",9007199254740993]}"#));
        assert_ne!(key(json!([0.0])), old("[-0.000]"));
        assert_eq!(old("manual-0.0"), key(json!("manual-0.0")));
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
