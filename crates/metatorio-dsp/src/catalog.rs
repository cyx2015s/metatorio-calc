//! Frozen companion format and native prototype World. Equipment traits are
//! components of item entities. A machine may have more than one role.
//! No mandatory column in a universal "recipe" table for sites or return loops.
mod facilities;
pub use facilities::{Inserter, Piler, Placement, Splitter, Station, Tank};

use metatorio_ecs::{Entity, World};
use metatorio_reachability::{Nodes, Program, Requirement};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

// This is a regenerated installation export, independent of saved orders.
// A v1 station flag cannot describe native station capabilities or say
// which other construction items were omitted by that reader.
pub const FORMAT: &str = "metatorio.dsp.catalog/2";
pub const TICKS_PER_SECOND: f64 = 60.0;
/// Items on one belt cargo, independent of an item's inventory stack.
pub const MAX_CARGO_STACK: u8 = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: i32,
    pub name: String,
    pub stack: i32,
    pub fluid: bool,
    pub productive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Department {
    Smelt,
    Chemical,
    Refine,
    Assemble,
    Particle,
    Matrix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Extraction {
    Vein,
    Water,
    Oil,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assembler {
    pub department: Department,
    pub speed: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Miner {
    pub source: Extraction,
    /// Ticks per baseline extraction cycle, before coverage and upgrades.
    pub period_ticks: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Belt {
    pub cargo_per_second: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fractionator {
    pub feed_buffer: i32,
    pub product_buffer: i32,
    pub return_buffer: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Power {
    // Portable catalogs that declare just the two rates describe a grid
    // load. Native PowerDesc also belongs to generators and gas collectors.
    #[serde(default = "grid_load")]
    pub consumer: bool,
    #[serde(default)]
    pub charger: bool,
    pub work_j_per_tick: i64,
    pub idle_j_per_tick: i64,
}

fn grid_load() -> bool {
    true
}

impl Power {
    /// The orbital collector, for example, has positive work energy but
    /// does not declare grid consumption. Don't bill it as an assembler.
    pub fn grid_kw(&self) -> Option<(f64, f64)> {
        self.consumer.then(|| {
            let kw = |v: i64| v as f64 * TICKS_PER_SECOND / 1000.;
            (kw(self.work_j_per_tick), kw(self.idle_j_per_tick))
        })
    }
}

/// Energy transferred to or from *items*. A placed accumulator does not
/// process items and therefore has no such component. The transferred
/// energy is separate from the machine's own electrical consumption.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchanger {
    pub empty: i32,
    pub full: i32,
    pub joules: i64,
    pub joules_per_tick: i64,
}

/// These counts come from item metadata *only* for consumables explicitly
/// accepted by a coater. Ammunition also has HP and ability fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proliferator {
    pub item: i32,
    pub points: u8,
    pub charges: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coater {
    pub buffer: i32,
    pub agents: Vec<i32>,
}

/// Physical connection sites on one device, not a routing certificate.
/// A station, if present, has its own [Station] component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connections {
    pub direct: u32,
    pub inserters: u32,
    /// Add-on anchors with local offsets. They never increase generic
    /// throughput. A coater mounts over cargo and a separate agent belt.
    #[serde(default)]
    pub attachments: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vein {
    pub id: i32,
    pub name: String,
    pub product: i32,
    /// Hand mining time in prototype ticks, not a drill speed multiplier.
    pub mining_ticks: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stack {
    pub item: i32,
    pub units: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub id: i32,
    pub name: String,
    pub department: Department,
    pub ticks: i32,
    pub inputs: Vec<Stack>,
    pub outputs: Vec<Stack>,
    pub non_productive: bool,
}

/// A successful pass converts one feed item. All failed passes return it.
/// There is no crafting cycle time here.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fractionation {
    pub id: i32,
    pub name: String,
    pub feed: i32,
    pub product: i32,
    pub successes: i32,
    pub trials: i32,
}

/// Native progression records. A level range is one definition, not
/// thousands of candidate technologies. Explicit and implicit dependencies
/// describe the game tree. A project snapshot lists the active IDs directly.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Technology {
    pub id: i32,
    pub name: String,
    pub published: bool,
    pub hidden: bool,
    pub obsolete: bool,
    pub level: i32,
    pub max_level: i32,
    pub prerequisites: Vec<i32>,
    pub implicit: Vec<i32>,
    pub discovery_items: Vec<i32>,
    pub unlocks: Vec<i32>,
}

impl Technology {
    /// Hidden discoveries can be part of a real progress snapshot.
    pub(crate) fn can_record(&self) -> bool {
        self.published && !self.obsolete
    }
}

/// Inverse indices belong to the method and equipment entities. Two
/// methods with the same product may have entirely different requirements.
#[derive(Clone, Debug)]
pub struct UnlockedBy(pub Vec<i32>);

#[derive(Clone, Debug)]
pub struct BuiltBy(pub Vec<i32>);

// One declaration of native *wire fields*. Generate the owned input,
// attachment and borrowed view together. There is no role discriminator:
// a miner and a station on the same entity remain independent queries.
// Mechanisms, constraints and transport algorithms don't register here.
macro_rules! equipment_fields {
    ($($field:ident : $component:ty),* $(,)?) => {
        /// Portable item components. Consumed when creating the catalog.
        #[derive(Default, Debug, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct Equipment {
            pub item: i32,
            $(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<$component>,
            )*
        }

        impl Equipment {
            fn attach(self, world: &mut World, entity: Entity) {
                $(
                    if let Some(value) = self.$field {
                        world.insert(entity, value);
                    }
                )*
            }
        }

        #[cfg(feature = "browser")]
        #[derive(Serialize)]
        pub struct EquipmentView<'a> {
            pub item: &'a Item,
            $(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<&'a $component>,
            )*
        }

        #[cfg(feature = "browser")]
        impl<'a> EquipmentView<'a> {
            pub(crate) fn inspect(world: &'a World, entity: Entity, item: &'a Item) -> Self {
                Self { item, $($field: world.get(entity),)* }
            }
        }
    }
}

equipment_fields! {
    placement: Placement,
    inserter: Inserter,
    splitter: Splitter,
    piler: Piler,
    tank: Tank,
    station: Station,
    assembler: Assembler,
    miner: Miner,
    belt: Belt,
    fractionator: Fractionator,
    coater: Coater,
    power: Power,
    exchanger: Exchanger,
    connections: Connections,
}

impl Equipment {
    fn check(&self, catalog: &Catalog) -> Result<(), String> {
        let id = self.item;
        if self.production() && self.power.is_none() {
            return Err(format!("设备 {id} 缺少功耗"));
        }
        if let Some(c) = self.connections {
            if self.coater.is_some() && c.attachments < 2 {
                return Err(format!("喷涂机 {id} 缺少货物或增产剂挂接点"));
            }
            if self.requires_ports() && c.direct == 0 && c.inserters == 0 && self.station.is_none()
            {
                return Err(format!("设备 {id} 没有可用的物料接口"));
            }
        }
        if let Some(a) = &self.assembler
            && !positive(a.speed)
        {
            return Err(format!("设备 {id} 生产倍率无效"));
        }
        if let Some(m) = &self.miner
            && m.period_ticks <= 0
        {
            return Err(format!("设备 {id} 采集周期无效"));
        }
        if let Some(b) = &self.belt
            && !positive(b.cargo_per_second)
        {
            return Err(format!("传送带 {id} 运力无效"));
        }
        if let Some(coater) = &self.coater {
            let mut seen = BTreeSet::new();
            if coater.buffer <= 0
                || coater.agents.is_empty()
                || coater.agents.iter().any(|&a| {
                    !seen.insert(a) || catalog.item_component::<Proliferator>(a).is_none()
                })
            {
                return Err(format!("喷涂机 {id} 的缓存或增产剂清单无效"));
            }
        }
        if let Some(f) = &self.fractionator {
            if f.feed_buffer <= 0 || f.product_buffer <= 0 || f.return_buffer <= 0 {
                return Err(format!("分馏塔 {id} 缓冲区无效"));
            }
        }
        if let Some(e) = self.exchanger {
            catalog.item_entity(e.empty)?;
            catalog.item_entity(e.full)?;
            if e.empty == e.full
                || e.empty == id
                || e.full == id
                || e.joules <= 0
                || e.joules_per_tick <= 0
            {
                return Err(format!("能量枢纽 {id} 的蓄电器或交换参数无效"));
            }
        }
        if let Some(p) = &self.power {
            if p.idle_j_per_tick < 0
                || p.idle_j_per_tick > p.work_j_per_tick
                || (p.consumer && p.work_j_per_tick == 0 && self.exchanger.is_none())
            {
                return Err(format!("设备 {id} 功耗无效"));
            }
        }
        Ok(())
    }

    fn production(&self) -> bool {
        self.requires_ports() || self.coater.is_some()
    }

    fn requires_ports(&self) -> bool {
        self.assembler.is_some()
            || self.miner.is_some()
            || self.fractionator.is_some()
            || self.exchanger.is_some()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    pub format: String,
    pub technologies: Vec<Technology>,
    pub items: Vec<Item>,
    pub equipment: Vec<Equipment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proliferators: Vec<Proliferator>,
    pub recipes: Vec<Recipe>,
    pub fractionation: Vec<Fractionation>,
    pub veins: Vec<Vein>,
}

/// A catalog-local projection of the selected authorizations. An
/// unrestricted order never builds the graph or allocates this set.
pub(crate) type Grants = Option<Arc<Nodes<Entity>>>;

pub struct Catalog {
    world: World,
    access: OnceLock<Program<Entity, i32>>,
    items: BTreeMap<i32, Entity>,
    technologies: BTreeMap<i32, Entity>,
    processes: BTreeMap<i32, Entity>,
    veins: BTreeMap<i32, Entity>,
}

fn insert<T: Clone + Send + Sync + 'static>(
    world: &mut World,
    index: &mut BTreeMap<i32, Entity>,
    id: i32,
    name: &str,
    value: T,
) -> Result<(), String> {
    if id <= 0 || index.contains_key(&id) {
        return Err(format!("{name} 编号 {id} 无效或重复"));
    }
    let entity = world.spawn();
    world.insert(entity, value);
    index.insert(id, entity);
    Ok(())
}

fn positive(x: f64) -> bool {
    x.is_finite() && x > 0.0
}

impl Catalog {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "原型数据需要 UTF-8 格式")?;
        let data = metatorio_json::parse_record(text).map_err(|e| {
            format!("戴森球计划配套数据无效，{e}。需要 {FORMAT}，旧目录请从游戏安装重新导出")
        })?;
        Self::from_data(data)
    }

    pub fn from_data(data: Data) -> Result<Self, String> {
        if data.format != FORMAT || data.items.is_empty() {
            return Err(format!(
                "需要非空的 {FORMAT} 配套数据，旧目录请从游戏安装重新导出"
            ));
        }
        let mut catalog = Self {
            world: World::packed(),
            access: OnceLock::new(),
            items: BTreeMap::new(),
            technologies: BTreeMap::new(),
            processes: BTreeMap::new(),
            veins: BTreeMap::new(),
        };
        for item in data.items {
            if item.stack <= 0 || item.name.trim().is_empty() {
                return Err(format!("物品 {} 堆叠或名称无效", item.id));
            }
            insert(
                &mut catalog.world,
                &mut catalog.items,
                item.id,
                "物品",
                item,
            )?;
        }
        for agent in data.proliferators {
            let entity = catalog.item_entity(agent.item)?;
            if !(1..=4).contains(&agent.points)
                || agent.charges <= 0
                || catalog.world.get::<Proliferator>(entity).is_some()
            {
                return Err(format!("增产剂 {} 点数、次数无效或重复定义", agent.item));
            }
            catalog.world.insert(entity, agent);
        }
        let mut equipped = BTreeSet::new();
        for spec in data.equipment {
            let id = spec.item;
            let entity = catalog.item_entity(id)?;
            if !equipped.insert(id) {
                return Err(format!("重复设备 {id}"));
            }
            spec.check(&catalog)?;
            spec.attach(&mut catalog.world, entity);
        }
        let mut builds = BTreeMap::<i32, Vec<i32>>::new();
        for recipe in data.recipes {
            if recipe.ticks <= 0 || recipe.name.trim().is_empty() {
                return Err(format!("配方 {} 周期或名称无效", recipe.id));
            }
            for side in [&recipe.inputs, &recipe.outputs] {
                if side.is_empty() {
                    return Err(format!("配方 {} 缺少输入或产出", recipe.id));
                }
                let mut seen = BTreeSet::new();
                for stack in side {
                    catalog.item_entity(stack.item)?;
                    if stack.units <= 0 || !seen.insert(stack.item) {
                        return Err(format!("配方 {} 物品数量无效或同侧重复", recipe.id));
                    }
                }
            }
            for output in &recipe.outputs {
                if equipped.contains(&output.item) {
                    builds.entry(output.item).or_default().push(recipe.id);
                }
            }
            insert(
                &mut catalog.world,
                &mut catalog.processes,
                recipe.id,
                "工艺",
                recipe,
            )?;
        }
        for frac in data.fractionation {
            catalog.item_entity(frac.feed)?;
            catalog.item_entity(frac.product)?;
            if frac.feed == frac.product
                || frac.successes <= 0
                || frac.successes >= frac.trials
                || frac.name.trim().is_empty()
            {
                return Err(format!("分馏 {} 转换参数无效", frac.id));
            }
            insert(
                &mut catalog.world,
                &mut catalog.processes,
                frac.id,
                "工艺",
                frac,
            )?;
        }
        for vein in data.veins {
            catalog.item_entity(vein.product)?;
            if vein.mining_ticks <= 0 || vein.name.trim().is_empty() {
                return Err(format!("矿脉 {} 无效", vein.id));
            }
            insert(
                &mut catalog.world,
                &mut catalog.veins,
                vein.id,
                "矿脉",
                vein,
            )?;
        }
        for id in equipped {
            let entity = catalog.item_entity(id)?;
            catalog
                .world
                .insert(entity, BuiltBy(builds.remove(&id).unwrap_or_default()));
        }
        let mut gates = BTreeMap::<i32, Vec<i32>>::new();
        for tech in data.technologies {
            if tech.name.trim().is_empty() || tech.level < 0 || tech.max_level < tech.level {
                return Err(format!("科技 {} 名称或等级无效", tech.id));
            }
            let mut seen = BTreeSet::new();
            for &id in &tech.unlocks {
                if !catalog.has_process(id) || !seen.insert(id) {
                    return Err(format!("科技 {} 解锁工艺 {id} 无效或重复", tech.id));
                }
                gates.entry(id).or_default().push(tech.id);
            }
            for &id in &tech.discovery_items {
                catalog.item_entity(id)?;
            }
            insert(
                &mut catalog.world,
                &mut catalog.technologies,
                tech.id,
                "科技",
                tech,
            )?;
        }
        for (_, tech) in catalog.world.iter::<Technology>() {
            for &id in tech.prerequisites.iter().chain(&tech.implicit) {
                catalog.technology(id)?;
            }
        }
        for (id, techs) in gates {
            catalog
                .world
                .insert(catalog.processes[&id], UnlockedBy(techs));
        }
        Ok(catalog)
    }

    pub fn world(&self) -> &World {
        &self.world
    }
    pub fn item_entity(&self, id: i32) -> Result<Entity, String> {
        self.items
            .get(&id)
            .copied()
            .ok_or_else(|| format!("未知物品 {id}"))
    }
    pub fn item(&self, id: i32) -> Result<&Item, String> {
        Ok(self.world.get(self.item_entity(id)?).expect("item index"))
    }
    pub fn item_component<T: Send + Sync + 'static>(&self, item: i32) -> Option<&T> {
        self.world.get(*self.items.get(&item)?)
    }
    pub fn technology_entity(&self, id: i32) -> Result<Entity, String> {
        self.technologies
            .get(&id)
            .copied()
            .ok_or_else(|| format!("未知科技 {id}"))
    }
    pub fn technology(&self, id: i32) -> Result<&Technology, String> {
        Ok(self
            .world
            .get(self.technology_entity(id)?)
            .expect("technology index"))
    }
    /// A grant authorizes a method. Any permitted *construction*
    /// method authorizes its equipment. Research prerequisites are history,
    /// not implicit additional grants. Planning exclusions are independent.
    pub(crate) fn grants(&self, selected: &BTreeSet<i32>) -> Arc<Nodes<Entity>> {
        use Requirement::{All, Any, Fact, Node};
        let program = self.access.get_or_init(|| {
            let outputs = self
                .processes
                .values()
                .copied()
                .chain(self.world.iter::<BuiltBy>().map(|(e, _)| e))
                .collect();
            Program::compile(outputs, &[], |&e| {
                if let Some(build) = self.world.get::<BuiltBy>(e) {
                    Any(build.0.iter().map(|id| Node(self.processes[id])).collect())
                } else if let Some(techs) = self.world.get::<UnlockedBy>(e) {
                    Any(techs.0.iter().copied().map(Fact).collect())
                } else {
                    All(Vec::new())
                }
            })
        });
        Arc::new(program.resolve(&Nodes::default(), |tech| selected.contains(tech), |_| {}))
    }

    pub(crate) fn process_entity(&self, id: i32) -> Option<Entity> {
        self.processes.get(&id).copied()
    }

    pub fn has_process(&self, id: i32) -> bool {
        self.processes.contains_key(&id)
    }
    pub fn process<T: Send + Sync + 'static>(&self, id: i32) -> Option<&T> {
        self.world.get(*self.processes.get(&id)?)
    }
    pub fn vein(&self, id: i32) -> Result<&Vein, String> {
        self.veins
            .get(&id)
            .and_then(|&e| self.world.get(e))
            .ok_or_else(|| format!("未知矿脉 {id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_power_and_machine_overhead_are_distinct() {
        let load = |exchanger: Option<Exchanger>, work| {
            Catalog::from_data(Data {
                format: FORMAT.into(),
                items: (1..=3)
                    .map(|id| Item {
                        id,
                        name: id.to_string(),
                        stack: 10,
                        fluid: false,
                        productive: false,
                    })
                    .collect(),
                equipment: vec![Equipment {
                    item: 3,
                    exchanger,
                    power: Some(Power {
                        consumer: true,
                        charger: false,
                        work_j_per_tick: work,
                        idle_j_per_tick: 0,
                    }),
                    ..Default::default()
                }],
                technologies: vec![],
                proliferators: vec![],
                recipes: vec![],
                fractionation: vec![],
                veins: vec![],
            })
        };
        let e = Exchanger {
            empty: 1,
            full: 2,
            joules: 120,
            joules_per_tick: 2,
        };
        let c = load(Some(e), 0).unwrap();
        assert_eq!(c.item_component::<Exchanger>(3), Some(&e));
        assert_eq!(c.item_component::<Power>(3).unwrap().work_j_per_tick, 0);
        assert!(c.item_component::<Connections>(3).is_none());
        assert!(load(None, 0).is_err());
        assert!(load(Some(e), -1).is_err());
        for invalid in [
            Exchanger { empty: 2, ..e },
            Exchanger { full: 3, ..e },
            Exchanger { full: 4, ..e },
            Exchanger { joules: 0, ..e },
            Exchanger {
                joules_per_tick: -1,
                ..e
            },
        ] {
            assert!(load(Some(invalid), 0).is_err(), "{invalid:?}");
        }
    }
}
