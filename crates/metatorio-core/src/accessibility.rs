//! 可达性（accessibility）：科技/配方/物品/流体/实体/品质/空间位置等
//! 原型从游戏起点是否可达。
//!
//! 模型为纯 ADT（不用继承体系）：
//! - [`Accessible`]：可达性对象（原型级——无品质/温度，可达性是原型属性）
//! - [`Requirement`]：依赖声明（`All` = 全部满足 / `Any` = 任一满足 / `Node` = 叶子）
//!
//! 规则按对象类型 `match` 分发（编译器保证穷尽），正向 BFS 从根种子传播：
//! child 可达 ⟺ 其依赖声明全部满足（对应 yafc 的 `WalkAccessibilityGraph`）。
//!
//! 两层语义：
//! 1. **自动层**：`enabled` 配方/科技（游戏开始可用）与无依赖对象作为根种子，
//!    递归传播到"前置依赖全部可达"的对象（用户要求的"从没有前置依赖的
//!    科技开始递归传播可达性，直到遇到不可达科技"）。
//! 2. **用户层**：[`AccessibilityOptions::forced_accessible`]（显式可达，配方仍须获得制造授权）
//!    / [`AccessibilityOptions::forced_inaccessible`]（显式剪枝，永不可达）
//!    / [`AccessibilityOptions::all_accessible`]（无视一切，全可达）。

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{BoilerMode, Ingredient, Modifier, Product, TriggerEffect};
use metatorio_data::{
    AsteroidChunkComponent, BoilerComponent, EnemySpawnerComponent, EntityComponent,
    EntityWithHealthComponent, ItemComponent, PlantComponent, PrototypeBaseComponent,
    RecipeComponent, SpaceConnectionComponent, SpaceLocationComponent, TechnologyComponent,
    TileComponent,
};

use crate::dual_var::DualVar;
use crate::id::NORMAL_QUALITY;

mod research;

/// 保序哈希集合（与 core 其余部分一致）。
pub use metatorio_reachability::Nodes as AIndexSet;

/// 可达性对象。原型级：物品/实体不携带品质、流体不携带温度——
/// 可达性是原型属性（品质解锁由 `UnlockQuality` 科技经 [`Accessible::Quality`] 表达）。
///
/// serde 采用外部标签（默认）：`{"Tech":"automation-science-pack"}`、
/// 单元变体 `"Electricity"`。runtime 文档持久化与前端消息共用此格式。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub enum Accessible {
    Tech(String),
    Recipe(String),
    Quality(String),
    Space(String),
    Item(String),
    Fluid(String),
    Entity(String),
    /// 星球：由 unlock-space-location 效果解锁，不推测科技名称。
    /// 未声明解锁效果的 Nauvis 作为默认起点；其他起点可通过里程碑覆盖。
    Planet(String),
    /// A registered contract retains its namespace and revision. Keep the
    /// uncommon, larger key out of ordinary prototype nodes.
    Resource(Box<crate::ResourceId>),
    Electricity,
    Heat,
}

impl Accessible {
    /// Possible grants for a disabled recipe, in dependency propagation order.
    /// Keep the prototype group: a machine and a technology may share a name.
    pub fn recipe_grants(recipe: PrototypeRecord<'_>) -> impl ExactSizeIterator<Item = Self> {
        recipe.recipe_unlocks().map(|source| {
            let name = source.name.clone();
            if source.group == PrototypeGroup::Technology {
                Self::Tech(name)
            } else {
                Self::Entity(name)
            }
        })
    }

    /// 从流标识提取可达性对象（虚拟流如燃料/污染/火箭容量不参与可达性）。
    pub fn from_flow(flow: &DualVar) -> Option<Accessible> {
        match flow {
            DualVar::Item(id) => Some(Accessible::Item(id.id.clone())),
            DualVar::Fluid { name, .. } => Some(Accessible::Fluid(name.clone())),
            DualVar::Entity(id) => Some(Accessible::Entity(id.id.clone())),
            DualVar::Resource(key) => Some(Accessible::Resource(Box::new(key.clone()))),
            DualVar::Electricity => Some(Accessible::Electricity),
            DualVar::Heat | DualVar::HeatAt { .. } | DualVar::HeatSupply => Some(Accessible::Heat),
            _ => None,
        }
    }
}

impl std::fmt::Display for Accessible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, name) = match self {
            Accessible::Tech(name) => ("technology", name),
            Accessible::Recipe(name) => ("recipe", name),
            Accessible::Quality(name) => ("quality", name),
            Accessible::Space(name) => ("space-location", name),
            Accessible::Item(name) => ("item", name),
            Accessible::Fluid(name) => ("fluid", name),
            Accessible::Entity(name) => ("entity", name),
            Accessible::Planet(name) => ("planet", name),
            Accessible::Resource(key) => return write!(f, "资源 · {key}"),
            Accessible::Electricity => return f.write_str("electricity"),
            Accessible::Heat => return f.write_str("heat"),
        };
        write!(f, "{kind} · {name}")
    }
}

/// Conditions evaluated per query, independently of the shared catalog.
#[derive(Clone, Debug)]
pub enum AccessFact {
    /// The machine, its grade and initial material remain prerequisites.
    RelaxPlacement,
    /// An explicit ban also rules out an action, even when it has its
    /// own route to a placement item or depends on an unmodelled script.
    NotBanned(Accessible),
}
pub type Requirement = metatorio_reachability::Requirement<Accessible, AccessFact>;
type Program = metatorio_reachability::Program<Accessible, AccessFact>;

/// 用户层可达性选项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessibilityOptions {
    /// **强制可达**的对象（里程碑 `unlocked = true`）。配方可以显式可见，
    /// 制造和研究仍需配方自身启用、科技解锁或固定配方设备。
    pub forced_accessible: AIndexSet<Accessible>,
    /// **强制不可达**的对象（里程碑 `unlocked = false`）：剪枝（阻断依赖它的
    /// 对象），且**最终结果保证不可达**——自动解析不能覆盖。
    pub forced_inaccessible: AIndexSet<Accessible>,
    /// 地格流体与种植物不受地点/地格闭包限制，仍服从显式里程碑与科技依赖。
    pub ignore_surface_conditions: bool,
    /// 无视一切可达性限制（全可达）。
    pub all_accessible: bool,
}

/// 可达性计算结果。
#[derive(Debug, Clone, Default)]
pub struct Accessibility {
    // A solved reachability set is immutable. Share it with concurrent
    // queries and snapshots instead of cloning all of its prototype names.
    accessible: std::sync::Arc<AIndexSet<Accessible>>,
    // A data set may provide usable grades but no unlock rule for them.
    // Only an explicit machine selection may use this fallback.
    // Automatic discovery still requires an unlocked grade.
    ungated_grades: std::sync::Arc<[String]>,
    // Keep only direct module bans. A graph can omit all equipment supply
    // recipes while a planner still has modules in stock.
    locked_modules: std::sync::Arc<[String]>,
}

impl Accessibility {
    pub fn is_accessible(&self, node: &Accessible) -> bool {
        self.accessible.contains(node)
    }

    /// Preserve an authored grade when the dump declares no technology
    /// for it. A locked technology or an explicit ban remains binding.
    pub fn allows_preferred_quality(&self, name: &str) -> bool {
        self.is_accessible(&Accessible::Quality(name.to_owned()))
            || self.ungated_grades.iter().any(|q| q == name)
    }

    /// The player explicitly disabled this module item. An unavailable
    /// source alone does not forbid using previously selected equipment.
    pub fn module_locked(&self, name: &str) -> bool {
        self.locked_modules
            .binary_search_by(|n| n.as_str().cmp(name))
            .is_ok()
    }

    pub fn accessible(&self) -> &AIndexSet<Accessible> {
        &self.accessible
    }

    /// 便捷查询：物品名。
    pub fn is_item_accessible(&self, name: &str) -> bool {
        self.accessible
            .contains(&Accessible::Item(name.to_string()))
    }

    /// 便捷查询：流是否可达（虚拟流默认视为可达——燃料/污染等不参与科技链）。
    pub fn is_flow_accessible(&self, flow: &DualVar) -> bool {
        match Accessible::from_flow(flow) {
            Some(node) => self.is_accessible(&node),
            None => true,
        }
    }
}

/// An enabled recipe needs no grant. A disabled recipe with no live
/// sources cannot run, even when its name is visible in the catalog.
fn required_grants<'a>(
    record: PrototypeRecord<'a>,
    recipe: &RecipeComponent,
) -> Option<impl ExactSizeIterator<Item = Accessible> + use<'a>> {
    (!recipe.enabled).then(|| Accessible::recipe_grants(record))
}

fn recipe_gate<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Option<impl ExactSizeIterator<Item = Accessible> + use<'a>> {
    let row = store.get(PrototypeGroup::Recipe, name)?;
    required_grants(row, row.component()?)
}

/// Use the same grant edges as the dependency graph. The catalog also
/// exposes explicit milestones and the unrestricted view to the picker.
pub fn recipe_available(
    access: &Accessibility,
    record: PrototypeRecord<'_>,
    recipe: &RecipeComponent,
) -> bool {
    access.is_accessible(&Accessible::Recipe(record.name.clone()))
        && required_grants(record, recipe)
            .is_none_or(|mut grants| grants.any(|source| access.is_accessible(&source)))
}

/// All handles to one sealed catalog share compilation, including readers
/// that do not own a runtime. Never retain the owning store in its projection.
#[derive(Debug, Default)]
struct GraphIndex {
    index: OnceLock<Index>,
    all: OnceLock<Accessibility>,
}

impl metatorio_data::store::Projection for GraphIndex {
    fn build(_: &PrototypeStore) -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GraphData<'a> {
    store: &'a PrototypeStore,
    shared: &'a GraphIndex,
}

#[derive(Debug)]
struct Index {
    rules: Program,
    unguarded: Vec<Accessible>,
}

impl Index {
    fn compile(store: &PrototypeStore, extra: &[Accessible]) -> Self {
        let sources = sources(store);
        let rules = Program::compile(collect_nodes(store), extra, |node| {
            requirements(store, &sources, node)
        });
        let unguarded = store
            .quality_order()
            .iter()
            .cloned()
            .map(Accessible::Quality)
            .filter(|node| !sources.techs_by_unlock.contains_key(node))
            .collect();
        // The reverse maps and temporary Requirement trees can now be dropped.
        Self { rules, unguarded }
    }
}

/// Borrow the prototype index. Neither view is built until first use.
pub fn build_graph(store: &PrototypeStore) -> GraphData<'_> {
    GraphData {
        store,
        shared: store.projection(),
    }
}

impl GraphData<'_> {
    pub fn shares_index(self, other: Self) -> bool {
        std::ptr::eq(self.shared, other.shared)
    }

    fn index(&self) -> &Index {
        self.shared
            .index
            .get_or_init(|| Index::compile(self.store, &[]))
    }

    /// Has an unrestricted catalog view or a first propagation been requested?
    pub fn is_initialized(&self) -> bool {
        self.shared.index.get().is_some() || self.shared.all.get().is_some()
    }

    pub fn compute(&self, options: &AccessibilityOptions) -> Accessibility {
        let store = self.store;
        if options.all_accessible {
            return self
                .shared
                .all
                .get_or_init(|| Accessibility {
                    accessible: collect_nodes(store)
                        .into_iter()
                        .collect::<AIndexSet<_>>()
                        .into(),
                    ..Default::default()
                })
                .clone();
        }
        let index = self.index();
        let mut visible_recipes = Vec::new();
        let mut accessible = index.rules.resolve(
            &options.forced_inaccessible,
            |fact| match fact {
                AccessFact::RelaxPlacement => options.ignore_surface_conditions,
                AccessFact::NotBanned(target) => !options.forced_inaccessible.contains(target),
            },
            |seed| {
                initial_inputs(store, options, seed, &mut visible_recipes);
            },
        );
        // Only a live grant can propagate through a disabled recipe to
        // its products or to a craft trigger. Keep one gate per recipe.
        accessible.extend(visible_recipes);
        let ungated_grades = index
            .unguarded
            .iter()
            .filter_map(|node| {
                let Accessible::Quality(name) = node else {
                    return None;
                };
                (!accessible.contains(node) && !options.forced_inaccessible.contains(node))
                    .then(|| name.clone())
            })
            .collect();
        let mut locked_modules = Vec::new();
        for node in &options.forced_inaccessible {
            if let Accessible::Item(name) = node
                && store
                    .item(name)
                    .is_some_and(|r| r.component::<metatorio_data::ModuleComponent>().is_some())
            {
                locked_modules.push(name.clone());
            }
        }
        locked_modules.sort_unstable();
        Accessibility {
            accessible: accessible.into(),
            ungated_grades,
            locked_modules: locked_modules.into(),
        }
    }

    pub fn milestone_order(&self, milestones: &[Accessible]) -> Vec<Accessible> {
        if milestones.len() < 2 {
            return milestones.to_vec();
        }
        let rules = &self.index().rules;
        let extra;
        // An old file may name an undeclared result (for example a spoil
        // product). Expand missing origins in a throwaway graph only for
        // that request. Never add them to the shared propagation domain.
        let rules = if milestones.iter().all(|node| rules.knows(node)) {
            rules
        } else {
            extra = Index::compile(self.store, milestones);
            &extra.rules
        };
        ordered(milestones, rules)
    }
}

/// 依赖图构建的辅助反向表（一次遍历缓存，避免每次查询全量扫描）。
#[derive(Debug)]
struct Sources<'a> {
    devices: DeviceOutputs,
    mined_outputs: HashMap<Accessible, Vec<Requirement>>,
    /// Borrow the resolved recipe entity while compiling. Identical names in
    /// two material groups are different products, even in a single recipe.
    recipes_by_product: HashMap<Accessible, Vec<(&'a str, &'a RecipeComponent)>>,
    /// 变质产物名 → 可变质成它的物品名（`item.spoil_result`，隐含 `"spoil.<item>"` 配方）。
    spoil_sources: HashMap<String, Vec<String>>,
    /// 燃烧产物 → 可燃烧成它的燃料物品（ItemFuel 机制）。
    burnt_sources: HashMap<String, Vec<String>>,
    /// 实体名 → 放置后成为该实体的物品名（`item.place_result`）。
    items_by_place_result: HashMap<String, Vec<String>>,
    /// 科技名 → 科技依赖的物品。
    tech_units: HashMap<String, Vec<String>>,
    /// 带类别的品质/地点节点 → 解锁科技；不同原型类别允许同名。
    techs_by_unlock: HashMap<Accessible, Vec<String>>,
    /// 自动生成的实体或掉落物品 → 所在星球。
    resource_planets: HashMap<Accessible, Vec<String>>,
    /// 实体名 → 会产生它的触发实体（反查生成的实体）。如星岩碎片 ← 小星岩。
    generated_by: HashMap<String, Vec<String>>,
    /// 星岩/小行星实体名 → 生成它的空间地点（SpaceLocation 自带星岩：
    /// 停靠该地点即可得，如深空地带 solar-system-edge / shattered-planet）。
    asteroid_locations: HashMap<String, Vec<Accessible>>,
    /// 星岩/小行星实体名 → 生成它的空间连接 (from, to)。SpaceConnection 星岩
    /// 只在飞船**飞行**时沿途生成，需两端地点都可达才飞得过去。
    asteroid_connections: HashMap<String, Vec<(String, String)>>,
    /// 物品名 → 发射出它的物品（某物品可通过把另一个物品发射上太空得到）。
    /// 逆向表：产物 → 发射它的基物品（`item.rocket_launch_products`）。
    launch_sources: HashMap<String, Vec<String>>,
    /// 输出流体名 → [(锅炉实体, 输入流体名)]（输入流体为空串 = 不限定）。
    /// `OutputToSeparatePipe` 锅炉把输入流体加热成输出流体（如 water→steam）；
    /// 该流体可达 ⟸ 锅炉实体可达 + 输入流体（若限定）可达。复刻
    /// `expand_boiler` 的 `OutputToSeparatePipe` 分支。
    boiler_outputs: HashMap<String, Vec<(String, String)>>,
}

/// 生成实体或掉落物品 → 所在星球。
/// 收集**所有**在该星球自动放置的可采集实体（不限 resource 类）：
/// - 可挖掘实体（矿藏/岩石/卵筏等），采掘产物另由实体和所需流体推导；
/// - 击杀掉落（loot）实体 → 实体本身 + loot 产物；
/// - 虫巢（unit-spawner）→ 捕获产物（captured_spawner_entity 产卵器）；
/// - 植物（seed_available_on_planet）。
///
/// 星球解锁（[`Accessible::Planet`] 节点可达）后资源可自由移动到任何星球。
fn build_resource_planets(store: &PrototypeStore) -> HashMap<Accessible, Vec<String>> {
    let mut map: HashMap<Accessible, Vec<String>> = HashMap::new();
    for planet_record in store.group(PrototypeGroup::Planet) {
        let planet = &planet_record.name;
        let map_gen = crate::planet::planet_map_gen(store, planet);
        // 所有自动放置实体（autoplace 命中该星球）的可采集内容
        if let Some(map_gen) = &map_gen {
            let entity_settings: std::collections::HashSet<String> = map_gen
                .autoplace_settings
                .get("entity")
                .map(|settings| settings.settings.keys().cloned().collect())
                .unwrap_or_default();
            for record in store.group(PrototypeGroup::Entity) {
                let Some(entity) = record.component::<EntityComponent>() else {
                    continue;
                };
                let autoplaced = entity.autoplace.as_ref().is_some_and(|autoplace| {
                    autoplace
                        .control
                        .as_ref()
                        .is_some_and(|control| map_gen.autoplace_controls.contains_key(control))
                        || entity_settings.contains(&record.name)
                });
                if !autoplaced {
                    continue;
                }
                // 可采集内容：可挖掘 / 击杀掉落 / 可捕获虫巢
                let loot_items = record
                    .component::<EntityWithHealthComponent>()
                    .map(|health| health.loot.as_slice())
                    .unwrap_or_default();
                let spawner = record.component::<EnemySpawnerComponent>();
                if entity.minable().is_some() || !loot_items.is_empty() || spawner.is_some() {
                    map.entry(Accessible::Entity(record.name.clone()))
                        .or_default()
                        .push(planet.clone());
                }
                for loot in loot_items {
                    map.entry(Accessible::Item(loot.name.clone()))
                        .or_default()
                        .push(planet.clone());
                }
                // 捕获虫巢 → 产卵器实体（biter-egg 获取途径）
                if let Some(captured) = spawner.and_then(|s| s.captured_spawner_entity.as_ref()) {
                    map.entry(Accessible::Entity(captured.clone()))
                        .or_default()
                        .push(planet.clone());
                }
            }
        }
        // 植物实体：存在种子且该星球可种（seed_available_on_planet）
        for record in store.group(PrototypeGroup::Entity) {
            if record.component::<PlantComponent>().is_none() {
                continue;
            }
            let plant_entity = &record.name;
            let seed_available = store.group(PrototypeGroup::Item).any(|item| {
                item.component::<ItemComponent>().is_some_and(|item| {
                    item.plant_result.as_deref() == Some(plant_entity.as_str())
                        && crate::planet::seed_available_on_planet(
                            store,
                            item,
                            plant_entity,
                            Some(planet),
                        )
                })
            });
            if seed_available {
                map.entry(Accessible::Entity(plant_entity.clone()))
                    .or_default()
                    .push(planet.clone());
            }
        }
    }
    map
}

/// Match the tile and machine at the same reachable site. An orbital
/// platform can serve several locations, but its tiles never become
/// ground tiles on the planet below. Only build this for devices with a
/// placement restriction, once during construction of the shared graph.
struct Sites<'s> {
    store: &'s PrototypeStore,
    platforms: Vec<crate::planet::BuildSite<'s>>,
    ground_surfaces: Vec<&'s metatorio_data::SurfaceComponent>,
    locations: Vec<(Accessible, Option<crate::planet::BuildSite<'s>>)>,
}

impl<'s> Sites<'s> {
    fn new(store: &'s PrototypeStore) -> Self {
        use crate::planet::BuildSite;
        // Do not union the tiles of distinct platforms. The operating
        // point must fit *one* surface, including all of its placement rules.
        let names = crate::planet::platform_surfaces(store);
        // SetSurface can apply an ordinary surface to any planet. It
        // replaces the property map only, never terrain or accessibility.
        let ground_surfaces = store
            .group(PrototypeGroup::Surface)
            .filter(|r| !names.contains(r.name.as_str()))
            .filter_map(|r| r.component::<metatorio_data::SurfaceComponent>())
            .collect();
        let platforms = names
            .into_iter()
            .map(|name| BuildSite::new(store, None, Some(name), false))
            .collect();
        let mut locations = vec![];
        for p in store.group(PrototypeGroup::Planet) {
            locations.push((
                Accessible::Planet(p.name.clone()),
                Some(BuildSite::new(store, Some(&p.name), None, false)),
            ));
        }
        for site in store.group(PrototypeGroup::SpaceLocation) {
            locations.push((space_node(store, &site.name), None));
        }
        Self {
            store,
            platforms,
            ground_surfaces,
            locations,
        }
    }

    fn for_device(&self, machine: PrototypeRecord<'_>, tile: Option<&str>) -> Requirement {
        let orbit = self
            .platforms
            .iter()
            .any(|site| site.allows_on(machine, tile));
        // A single surface must meet all conditions. Check this once, not
        // for every combination of planet terrain and property override.
        let overridden = machine.component::<EntityComponent>().filter(|entity| {
            !orbit
                && !entity.surface_conditions.is_empty()
                && self.ground_surfaces.iter().any(|surface| {
                    crate::planet::surface_condition_satisfied(
                        self.store,
                        &entity.surface_conditions,
                        &surface.surface_properties,
                    )
                })
        });
        let supports = |site: &crate::planet::BuildSite| match overridden {
            Some(entity) => site.allows_terrain(entity, tile),
            None => site.allows_on(machine, tile),
        };
        Requirement::Any(
            self.locations
                .iter()
                .filter(|(_, surface)| orbit || surface.as_ref().is_some_and(supports))
                .map(|(location, _)| Requirement::Node(location.clone()))
                .chain([Requirement::Fact(AccessFact::RelaxPlacement)])
                .collect(),
        )
    }
}

/// Several products can share a startup rule. Keep the first occurrence of
/// each alternative per product, even when later modes list ports in a
/// different order. These indices never replace the physical process keys.
#[derive(Debug, Default)]
struct DeviceOutputs {
    placement: Vec<Requirement>,
    inputs: Vec<Accessible>,
    startup: Vec<(usize, Vec<usize>)>,
    producers: HashMap<Accessible, AIndexSet<usize>>,
}

impl DeviceOutputs {
    fn routes(&self, node: &Accessible) -> Vec<Requirement> {
        let mut any = Vec::new();
        if let Some(routes) = self.producers.get(node) {
            for &id in routes {
                let (machine, inputs) = &self.startup[id];
                let mut needs = Vec::with_capacity(1 + inputs.len());
                needs.push(self.placement[*machine].clone());
                needs.extend(
                    inputs
                        .iter()
                        .map(|&i| Requirement::Node(self.inputs[i].clone())),
                );
                any.push(Requirement::All(needs));
            }
        }
        any
    }

    fn compile(store: &PrototypeStore) -> Self {
        let mut devices = DeviceOutputs::default();
        let mut nodes = AIndexSet::default();
        let mut devices_at_sites = AIndexSet::default();
        let mut routes = AIndexSet::default();
        let mut products = Vec::new();
        for (_, mode) in crate::Processes::modes(store) {
            // Compare typed prototype identities, independent of port order,
            // throughput and outlet temperature. Qualities are separate unlocks.
            let mut needs = Vec::new();
            let mut index = |node| nodes.insert_full(node).0;
            needs.extend(mode.research_node().cloned().map(&mut index));
            if !store.quality_order().is_empty() {
                needs.extend(
                    mode.grades()
                        .map(|q| index(Accessible::Quality(q.to_owned()))),
                );
            }
            for (flow, &rate) in mode.net() {
                if let Some(node) = Accessible::from_flow(flow) {
                    if rate > 0. {
                        products.push(node);
                    } else {
                        needs.push(index(node));
                    }
                }
            }
            if products.is_empty() {
                continue;
            }
            // Even a net producer needs its first charge. A balanced return
            // requires the same seed but supplies no downstream product.
            needs.extend(
                mode.returns
                    .iter()
                    .filter_map(|(flow, ..)| Accessible::from_flow(flow))
                    .map(index),
            );
            needs.sort_unstable();
            needs.dedup();
            let (machine, _) =
                devices_at_sites.insert_full((mode.machine.id.as_str(), mode.required_tile()));
            let (route, _) = routes.insert_full((machine, needs));
            for product in products.drain(..) {
                devices.producers.entry(product).or_default().insert(route);
            }
        }
        // Store compact references, even when every mode needs different
        // starting materials. Expand only the product being wired by Program.
        devices.inputs = nodes.into_iter().collect();
        devices.startup = routes.into_iter().collect();
        let sites = std::cell::OnceCell::new();
        for (device, tile) in devices_at_sites {
            let node = Requirement::Node(Accessible::Entity(device.to_owned()));
            let gate = if let Some(machine) = store.entity(device)
                && (tile.is_some() || crate::planet::BuildSite::constrained(machine))
            {
                let site = sites
                    .get_or_init(|| Sites::new(store))
                    .for_device(machine, tile);
                Requirement::All(vec![node, site])
            } else {
                node
            };
            devices.placement.push(gate);
        }
        devices
    }
}

fn product_node(product: &Product) -> Accessible {
    match product {
        Product::Item(item) => Accessible::Item(item.name.clone()),
        Product::Fluid(fluid) => Accessible::Fluid(fluid.name.clone()),
    }
}

fn minable_sources(
    store: &PrototypeStore,
) -> impl Iterator<Item = (&str, &metatorio_data::MinableProperties)> {
    store
        .query::<EntityComponent>()
        .filter_map(|(r, entity)| Some((r.identity().name.as_str(), entity.minable()?)))
        .chain(
            store
                .query::<AsteroidChunkComponent>()
                .filter_map(|(r, chunk)| {
                    Some((r.identity().name.as_str(), chunk.minable.as_ref()?))
                }),
        )
}

fn mining_route(source: &str, mine: &metatorio_data::MinableProperties) -> Requirement {
    let entity = Requirement::Node(Accessible::Entity(source.to_owned()));
    if mine.fluid_amount > 0.
        && let Some(fluid) = &mine.required_fluid
    {
        Requirement::All(vec![
            entity,
            Requirement::Node(Accessible::Fluid(fluid.clone())),
        ])
    } else {
        entity
    }
}

fn sources(store: &PrototypeStore) -> Sources<'_> {
    let mut recipes_by_product: HashMap<Accessible, Vec<_>> = HashMap::new();
    let mut mined_outputs = HashMap::<Accessible, Vec<Requirement>>::new();
    let mut spoil_sources: HashMap<String, Vec<String>> = HashMap::new();
    let mut burnt_sources: HashMap<String, Vec<String>> = HashMap::new();
    let mut items_by_place_result: HashMap<String, Vec<String>> = HashMap::new();
    let mut techs_by_unlock: HashMap<Accessible, Vec<String>> = HashMap::new();
    let mut tech_units: HashMap<String, Vec<String>> = HashMap::new();
    let mut launch_sources: HashMap<String, Vec<String>> = HashMap::new();
    let mut boiler_outputs: HashMap<String, Vec<(String, String)>> = HashMap::new();

    for record in store.group(PrototypeGroup::Item) {
        if let Some(item) = record.component::<ItemComponent>() {
            if let Some(result) = fuel_burnt_result(item) {
                burnt_sources
                    .entry(result.to_owned())
                    .or_default()
                    .push(record.name.clone());
            }
            if !item.place_result.is_empty() {
                items_by_place_result
                    .entry(item.place_result.clone())
                    .or_default()
                    .push(record.name.clone());
            }
            if let Some(spoil) = &item.spoil_result
                && item.spoilage().is_some()
                && !spoil.is_empty()
            {
                spoil_sources
                    .entry(spoil.clone())
                    .or_default()
                    .push(record.name.clone());
            }
            // 发射产物：把该物品发射上太空（ItemLaunch 机制）可得到的物品。
            for product in item
                .rocket_launch_products
                .iter()
                .filter(|p| p.normalized_output().base > 0.)
            {
                launch_sources
                    .entry(product.name.clone())
                    .or_default()
                    .push(record.name.clone());
            }
        }
    }
    for (record, recipe) in store.query::<RecipeComponent>() {
        for result in recipe.results.iter().filter(|p| p.has_output()) {
            recipes_by_product
                .entry(product_node(result))
                .or_default()
                .push((record.identity().name.as_str(), recipe));
        }
    }
    for (source, mine) in minable_sources(store) {
        for product in mine
            .results
            .iter()
            .filter(|p| p.has_output())
            .map(product_node)
        {
            mined_outputs
                .entry(product)
                .or_default()
                .push(mining_route(source, mine));
        }
    }
    for record in store.group(PrototypeGroup::Technology) {
        let Some(tech) = record.component::<TechnologyComponent>() else {
            continue;
        };
        for effect in &tech.effects {
            match effect {
                Modifier::UnlockQuality(unlock) => techs_by_unlock
                    .entry(Accessible::Quality(unlock.quality.clone()))
                    .or_default()
                    .push(record.name.clone()),
                Modifier::UnlockSpaceLocation(unlock) => techs_by_unlock
                    .entry(space_node(store, &unlock.space_location))
                    .or_default()
                    .push(record.name.clone()),
                _ => {}
            }
        }
        if let Some(unit) = &tech.unit {
            for ingredient in &unit.ingredients {
                if let Some(item) = store.item(&ingredient.0)
                    && let Some(base) = item.component::<PrototypeBaseComponent>()
                    && !base.hidden
                {
                    tech_units
                        .entry(record.name.clone())
                        .or_default()
                        .push(item.name.clone());
                }
            }
        }
    }
    // 死亡触发效果：`dying_trigger_effect` 中 create-asteroid-chunk /
    // create-entity 生成的实体。小星岩死亡 → 小一号星岩碎片（碎片链）。
    // 只保留反查表 generated_by（实体 → 生成它的触发实体）。
    let mut generated_by: HashMap<String, Vec<String>> = HashMap::new();
    for record in store.group(PrototypeGroup::Entity) {
        let Some(health) = record.component::<EntityWithHealthComponent>() else {
            continue;
        };
        let Some(effects) = &health.dying_trigger_effect else {
            continue;
        };
        for effect in &effects.0 {
            let generated = match effect {
                TriggerEffect::CreateAsteroidChunk { asteroid_name } => asteroid_name.clone(),
                TriggerEffect::CreateEntity { entity_name } => entity_name.clone(),
                _ => None,
            };
            if let Some(generated) = generated {
                generated_by
                    .entry(generated)
                    .or_default()
                    .push(record.name.clone());
            }
        }
    }
    // 星岩/小行星的空间地点生成：SpaceLocation / Planet（星球 orbit）的
    // asteroid_spawn_definitions。深空地点（solar-system-edge / shattered-planet）
    // 生成对应星岩；星球（nauvis 等，Planet 可达）的 orbit 也生成基础星岩。
    // 星岩在该地点可达后（Accessible::Space / Accessible::Planet）才可得。
    let mut asteroid_locations: HashMap<String, Vec<Accessible>> = HashMap::new();
    for record in store.group(PrototypeGroup::SpaceLocation) {
        let Some(location) = record.component::<SpaceLocationComponent>() else {
            continue;
        };
        for definition in &location.asteroid_spawn_definitions {
            let Some(asteroid) = &definition.asteroid else {
                continue;
            };
            asteroid_locations
                .entry(asteroid.clone())
                .or_default()
                .push(Accessible::Space(record.name.clone()));
        }
    }
    // 星球 orbit：planet 继承 space-location，其 asteroid_spawn_definitions
    // 是**星球轨道**的星岩（如 nauvis orbit 初始就有基础星岩）。按星球地点
    // 推断（Planet 可达，nauvis 恒解锁）。
    for record in store.group(PrototypeGroup::Planet) {
        let Some(location) = record.component::<SpaceLocationComponent>() else {
            continue;
        };
        for definition in &location.asteroid_spawn_definitions {
            let Some(asteroid) = &definition.asteroid else {
                continue;
            };
            asteroid_locations
                .entry(asteroid.clone())
                .or_default()
                .push(Accessible::Planet(record.name.clone()));
        }
    }
    // 星岩的空间连接生成：SpaceConnection.asteroid_spawn_definitions。
    // 该星岩只在飞船飞行沿途生成，需两端地点都可达（导航通过）。
    let mut asteroid_connections: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for record in store.group(PrototypeGroup::SpaceConnection) {
        let Some(connection) = record.component::<SpaceConnectionComponent>() else {
            continue;
        };
        for definition in &connection.asteroid_spawn_definitions {
            let Some(asteroid) = &definition.asteroid else {
                continue;
            };
            asteroid_connections
                .entry(asteroid.clone())
                .or_default()
                .push((connection.from.clone(), connection.to.clone()));
        }
    }

    // 输出流体 → [(锅炉实体, 输入流体)]。
    // `OutputToSeparatePipe` 锅炉把输入流体加热成输出流体(如 water→steam)；
    // steam 这类流体单纯靠配方产出会被科技链卡死,须考虑锅炉机制这一
    // 基础产能路径(复刻 expand_boiler 的 OutputToSeparatePipe 分支)。
    for record in store.group(PrototypeGroup::Entity) {
        let Some(boiler) = record.component::<BoilerComponent>() else {
            continue;
        };
        if boiler.mode() != BoilerMode::OutputToSeparatePipe {
            continue;
        }
        let Some(output) = boiler.output_fluid_box.filter.as_deref() else {
            continue;
        };
        if output.is_empty() {
            continue;
        }
        // 输入流体名(可能为空 = 不限定,即加热任意送入流体)。
        let input = boiler.fluid_box.filter.clone().unwrap_or_default();
        boiler_outputs
            .entry(output.to_string())
            .or_default()
            .push((record.name.clone(), input));
    }

    Sources {
        devices: DeviceOutputs::compile(store),
        mined_outputs,
        recipes_by_product,
        spoil_sources,
        burnt_sources,
        items_by_place_result,
        tech_units,
        techs_by_unlock,
        resource_planets: build_resource_planets(store),
        generated_by,
        asteroid_locations,
        asteroid_connections,
        launch_sources,
        boiler_outputs,
    }
}

/// 与 ItemFuel 展开一致：无热值或无燃料类别的物品不会产生燃烧产物。
fn fuel_burnt_result(item: &ItemComponent) -> Option<&str> {
    (item.fuel_value().amount > 0.0
        && !item.fuel_categories.is_empty()
        && !item.burnt_result.is_empty())
    .then_some(item.burnt_result.as_str())
}

/// 空间地点名 → 可达性节点：星球（planet，planet 是 space-location 子类）
/// 归 Planet 组；深空地点归 Space。两类都按 unlock-space-location 效果解锁。
fn space_node(store: &PrototypeStore, name: &str) -> Accessible {
    if store.get(PrototypeGroup::Planet, name).is_some() {
        Accessible::Planet(name.to_string())
    } else {
        Accessible::Space(name.to_string())
    }
}

/// 里程碑节点按依赖关系**拓扑排序**（依赖在前）。
///
/// 不特设任何具体类型/链路——按 `Requirements` **递归展开**实际依赖图：对每个
/// 里程碑节点，BFS 展开其依赖叶（`item → recipe → 解锁科技 → tech_units 物品 →
/// …`，visited 去重防环），收集它**传递依赖**的其它里程碑，再 Kahn 排序。
/// 依赖环内节点按原序附加（UI 不崩）。
pub fn milestone_order(store: &PrototypeStore, milestones: &[Accessible]) -> Vec<Accessible> {
    build_graph(store).milestone_order(milestones)
}

fn ordered(milestones: &[Accessible], rules: &Program) -> Vec<Accessible> {
    // 依赖图本身存在环：`Any` 节点只需满足其中一支，但闭包会把两支都当作
    // 依赖，于是同一对里程碑可能互相"依赖"。不过真实的解锁链是**更短**的那
    // 条（例如 logistic→automation 直接可达，而 automation→logistic 要绕行整
    // 个星球科技树，路径长得多）。因此对每对里程碑，以最短路径（BFS 跳数）判
    // 定方向：较短的即为真实依赖，据此有向即可打破环。
    let dist = rules.distances(milestones);

    // 有向边：前置 → 后置；indeg = 该节点"必须先满足"的里程碑数（去重）。
    let mut adj: HashMap<Accessible, Vec<Accessible>> = HashMap::new();
    let mut indeg: HashMap<Accessible, usize> = HashMap::new();
    for m in milestones {
        indeg.entry(m.clone()).or_insert(0);
    }
    for a in milestones {
        for b in milestones {
            if a == b {
                continue;
            }
            // a 依赖 b（b 更短即真实前置）→ b 排在 a 前。
            let d_ab = dist
                .get(a)
                .and_then(|m| m.get(b))
                .copied()
                .unwrap_or(usize::MAX);
            let d_ba = dist
                .get(b)
                .and_then(|m| m.get(a))
                .copied()
                .unwrap_or(usize::MAX);
            match d_ab.cmp(&d_ba) {
                // a→b 更短：a 依赖 b。
                std::cmp::Ordering::Less => {
                    adj.entry(b.clone()).or_default().push(a.clone());
                    *indeg.entry(a.clone()).or_insert(0) += 1;
                }
                // b→a 更短：b 依赖 a。
                std::cmp::Ordering::Greater => {
                    adj.entry(a.clone()).or_default().push(b.clone());
                    *indeg.entry(b.clone()).or_insert(0) += 1;
                }
                // 等距（真 Any 互相或无关）：不建边，维持原序。
                std::cmp::Ordering::Equal => {}
            }
        }
    }

    // Kahn：无里程碑依赖（入度 0）的先出队；按里程碑原序稳定排序保证确定性。
    let mut queue: VecDeque<Accessible> = milestones
        .iter()
        .filter(|node| indeg.get(*node).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    let mut out: Vec<Accessible> = Vec::new();
    while let Some(node) = queue.pop_front() {
        out.push(node.clone());
        if let Some(dependents) = adj.get(&node) {
            for dependent in dependents {
                if let Some(deg) = indeg.get_mut(dependent) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(dependent.clone());
                    }
                }
            }
        }
    }
    // 残余环（等距互依）按原序补在后面。
    for node in milestones {
        if !out.contains(node) {
            out.push(node.clone());
        }
    }
    out
}

impl Sources<'_> {
    fn placement_routes(&self, store: &PrototypeStore, name: &str) -> Vec<Requirement> {
        let record = store.entity(name);
        // Placement items from both directions:
        //   a) place_result 是该实体的物品（放置后成为该实体），
        //   b) entity.placeable_by 中的物品（机器人/蓝图放置物），
        let mut any: Vec<Requirement> = Vec::new();
        if let Some(items) = self.items_by_place_result.get(name) {
            any.extend(
                items
                    .iter()
                    .map(|item| Requirement::Node(Accessible::Item(item.clone()))),
            );
        }
        if let Some(placeable) = record
            .and_then(|r| r.component::<EntityComponent>())
            .and_then(|e| e.placeable_by.as_ref())
        {
            any.extend(
                placeable
                    .items
                    .iter()
                    .map(|item| Requirement::Node(Accessible::Item(item.clone()))),
            );
        }
        any
    }

    fn material_routes(&self, node: &Accessible) -> Vec<Requirement> {
        let mut any = self.devices.routes(node);
        if let Some(mined) = self.mined_outputs.get(node) {
            any.extend_from_slice(mined);
        }
        self.append_recipe_routes(node, &mut any);
        any
    }

    // Recipe grants control unlocks. A route to a material additionally
    // requires all of its ingredients, including a returned catalyst.
    fn append_recipe_routes(&self, node: &Accessible, any: &mut Vec<Requirement>) {
        for &(name, recipe) in self.recipes_by_product.get(node).into_iter().flatten() {
            let inputs = &recipe.ingredients;
            let mut needs = Vec::with_capacity(inputs.len() + 1);
            needs.push(Requirement::Node(Accessible::Recipe(name.to_owned())));
            needs.extend(inputs.iter().map(|input| {
                Requirement::Node(match input {
                    Ingredient::Item(item) => Accessible::Item(item.name.clone()),
                    Ingredient::Fluid(fluid) => Accessible::Fluid(fluid.name.clone()),
                })
            }));
            any.push(Requirement::All(needs));
        }
    }
}

/// 对象 → 依赖声明（按类型 match 分发）。
fn requirements(store: &PrototypeStore, graph: &Sources<'_>, node: &Accessible) -> Requirement {
    match node {
        Accessible::Tech(name) => {
            let tech = store
                .get(PrototypeGroup::Technology, name)
                .and_then(|record| record.component::<TechnologyComponent>());

            match tech {
                // 科技的初始 enabled 不代表已研究。自动进度需要前置科技、
                // 非隐藏研究原料和可推断的触发条件。显式科技授权直接入队。
                Some(tech) => {
                    let mut all: Vec<Requirement> = Vec::new();
                    for prereq in &tech.prerequisites {
                        all.push(Requirement::Node(Accessible::Tech(prereq.clone())));
                    }
                    if let Some(items) = graph.tech_units.get(name) {
                        for item in items {
                            all.push(Requirement::Node(Accessible::Item(item.clone())));
                        }
                    }
                    if let Some(trigger) = &tech.research_trigger {
                        all.extend(graph.trigger_requirement(store, trigger));
                    }
                    Requirement::All(all)
                }
                // 缺失科技（不会作为节点，也不会被 seed）。
                None => Requirement::Any(Vec::new()),
            }
        }
        Accessible::Recipe(name) => {
            let Some(grants) = recipe_gate(store, name) else {
                // 原料限制物品生产，不限制配方解锁。已启用的配方（包括隐藏配方）是根。
                return Requirement::All(Vec::new());
            };
            // 科技或固定配方建筑均能解锁配方。Py 的 bioport 可解锁 guano。
            Requirement::Any(grants.map(Requirement::Node).collect())
        }
        Accessible::Item(name) => {
            let mut any = graph.material_routes(node);
            if let Some(spoils) = graph.spoil_sources.get(name) {
                // 变质来源：可变质成该物品的任一物品（隐含 spoil.<item> 配方）
                any.extend(
                    spoils
                        .iter()
                        .map(|source| Requirement::Node(Accessible::Item(source.clone()))),
                );
            }
            if let Some(fuels) = graph.burnt_sources.get(name) {
                any.extend(
                    fuels
                        .iter()
                        .map(|fuel| Requirement::Node(Accessible::Item(fuel.clone()))),
                );
            }
            // 击杀掉落。矿藏产物须通过对应矿藏实体的采掘路径。
            if let Some(planets) = graph.resource_planets.get(node) {
                any.extend(
                    planets
                        .iter()
                        .map(|planet| Requirement::Node(Accessible::Planet(planet.clone()))),
                );
            }
            // 发射产物：把其它物品发射上太空可得到该物品（ItemLaunch 机制）。
            // 物品可通过发射另一物品得到——发射的基物品可达即可。
            if let Some(bases) = graph.launch_sources.get(name) {
                any.extend(
                    bases
                        .iter()
                        .map(|base| Requirement::Node(Accessible::Item(base.clone()))),
                );
            }
            Requirement::Any(any)
        }
        Accessible::Fluid(name) => {
            let mut any = graph.material_routes(node);
            // 锅炉产流体：能产出该流体的锅炉实体可达 + 其输入流体（若限定）可达。
            if let Some(sources) = graph.boiler_outputs.get(name) {
                for (boiler, input) in sources {
                    let mut all = vec![Requirement::Node(Accessible::Entity(boiler.clone()))];
                    if !input.is_empty() {
                        all.push(Requirement::Node(Accessible::Fluid(input.clone())));
                    }
                    any.push(Requirement::All(all));
                }
            }
            Requirement::Any(any)
        }
        Accessible::Entity(name) => {
            // 星岩/小行星（含星岩碎片 chunk）：来源 = 生成它的空间地点
            // （SpaceLocation 自带 / SpaceConnection 飞行沿途）+ 死亡 trigger
            // 产物（大星岩 dying_trigger_effect → create-asteroid-chunk）。
            // 不从名称或"碎片"特判为根——都按星球地点 / 死亡链推断。
            let mut sources: Vec<Requirement> = Vec::new();
            if let Some(locations) = graph.asteroid_locations.get(name) {
                sources.extend(locations.iter().map(|loc| Requirement::Node(loc.clone())));
            }
            if let Some(connections) = graph.asteroid_connections.get(name) {
                for (from, to) in connections {
                    // space-connection 星岩：飞船飞行沿途生成，需两端地点都可达。
                    sources.push(Requirement::All(vec![
                        Requirement::Node(space_node(store, from)),
                        Requirement::Node(space_node(store, to)),
                    ]));
                }
            }
            if let Some(parents) = graph.generated_by.get(name) {
                sources.extend(
                    parents
                        .iter()
                        .map(|parent| Requirement::Node(Accessible::Entity(parent.clone()))),
                );
            }
            if !sources.is_empty() {
                return Requirement::Any(sources);
            }
            // 无地点/连接/死亡来源：星岩严格按数据来源判定，无来源 → 不可达
            // （不引入"初始轨道恒有"等额外假设）。以下是普通实体的原逻辑。
            if let Some(planets) = graph.resource_planets.get(node) {
                // 星球刷新的可采集实体（矿藏/植物/可挖掘/loot/产卵器）：
                // 任一生成星球解锁即可采集（星球解锁后资源可自由移动）。
                Requirement::Any(
                    planets
                        .iter()
                        .cloned()
                        .map(|planet| Requirement::Node(Accessible::Planet(planet)))
                        .collect(),
                )
            } else {
                Requirement::Any(graph.placement_routes(store, name))
            }
        }
        Accessible::Quality(name) => {
            if name == NORMAL_QUALITY {
                Requirement::All(Vec::new())
            } else {
                let any: Vec<Requirement> = graph
                    .techs_by_unlock
                    .get(node)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tech| Requirement::Node(Accessible::Tech(tech)))
                    .collect();
                Requirement::Any(any)
            }
        }
        Accessible::Space(_) | Accessible::Planet(_) => {
            if let Some(techs) = graph.techs_by_unlock.get(node) {
                Requirement::Any(
                    techs
                        .iter()
                        .cloned()
                        .map(|tech| Requirement::Node(Accessible::Tech(tech)))
                        .collect(),
                )
            } else if matches!(node, Accessible::Planet(name) if name == "nauvis") {
                // 产品默认起点，而非游戏引擎内置的通用出生点：
                // 原型 dump 不包含场景或玩家力量的初始解锁状态；若显式声明了解锁效果，以效果为准。
                Requirement::All(Vec::new())
            } else {
                Requirement::Any(Vec::new())
            }
        }
        // A purchasing option is a price, not a starting stock. Only a
        // reachable issuer or an explicit milestone grants a contract.
        Accessible::Resource(_) => Requirement::Any(graph.devices.routes(node)),
        Accessible::Electricity | Accessible::Heat => Requirement::All(Vec::new()),
    }
}

/// 收集全部可达性节点（科技/配方/物品/流体/实体/品质/空间/星球）。
/// 物品/流体以**配方引用**为准（原料+产物）——某些物品类型不在
/// Item 组（如 rail-planner 的 rail），但它们可经配方获得，必须入图。
fn collect_nodes(store: &PrototypeStore) -> Vec<Accessible> {
    let mut out = Vec::new();
    for group in [
        PrototypeGroup::Technology,
        PrototypeGroup::Recipe,
        PrototypeGroup::Entity,
        PrototypeGroup::AsteroidChunk,
        PrototypeGroup::Quality,
        PrototypeGroup::SpaceLocation,
        PrototypeGroup::Planet,
    ] {
        for record in store.group(group) {
            let node = match group {
                PrototypeGroup::Technology => Accessible::Tech(record.name.clone()),
                PrototypeGroup::Recipe => Accessible::Recipe(record.name.clone()),
                PrototypeGroup::Entity | PrototypeGroup::AsteroidChunk => {
                    Accessible::Entity(record.name.clone())
                }
                PrototypeGroup::Quality => Accessible::Quality(record.name.clone()),
                PrototypeGroup::SpaceLocation => Accessible::Space(record.name.clone()),
                PrototypeGroup::Planet => Accessible::Planet(record.name.clone()),
                _ => continue,
            };
            out.push(node);
        }
    }
    // 物品/流体：Item/Fluid 组 ∪ 全部配方的原料与产物。
    let mut items: AIndexSet<String> = store
        .group(PrototypeGroup::Item)
        .map(|record| record.name.clone())
        .collect();
    let mut fluids: AIndexSet<String> = store
        .group(PrototypeGroup::Fluid)
        .map(|record| record.name.clone())
        .collect();
    // 非配方机制的产物也必须入图（含关注类型之外、仅通过名称引用的物品）。
    for record in store.group(PrototypeGroup::Item) {
        if let Some(result) = record
            .component::<ItemComponent>()
            .and_then(fuel_burnt_result)
        {
            items.insert(result.to_owned());
        }
    }
    for record in store.group(PrototypeGroup::Tile) {
        if let Some(fluid) = record
            .component::<TileComponent>()
            .and_then(|tile| tile.fluid.as_ref())
            && !fluid.is_empty()
        {
            fluids.insert(fluid.clone());
        }
    }
    for record in store.group(PrototypeGroup::Recipe) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        for ingredient in &recipe.ingredients {
            match ingredient {
                Ingredient::Item(item) => {
                    items.insert(item.name.clone());
                }
                Ingredient::Fluid(fluid) => {
                    fluids.insert(fluid.name.clone());
                }
            }
        }
        for result in &recipe.results {
            match result {
                Product::Item(product) => {
                    items.insert(product.name.clone());
                }
                Product::Fluid(product) => {
                    fluids.insert(product.name.clone());
                }
            }
        }
    }
    out.extend(items.into_iter().map(Accessible::Item));
    out.extend(fluids.into_iter().map(Accessible::Fluid));
    out.extend(
        crate::Processes::active(store)
            .resources()
            .map(|id| Accessible::Resource(Box::new(id.clone()))),
    );
    out
}

/// 计算可达性：正向 BFS 从根种子传播，child 可达 ⟺ 依赖声明全部满足。
pub fn compute_accessibility(
    store: &PrototypeStore,
    options: &AccessibilityOptions,
) -> Accessibility {
    build_graph(store).compute(options)
}

fn initial_inputs(
    store: &PrototypeStore,
    options: &AccessibilityOptions,
    seed: &mut dyn FnMut(Accessible),
    visible_recipes: &mut Vec<Accessible>,
) {
    // 强制可达（里程碑 unlocked=true）：并入根种子。
    for node in &options.forced_accessible {
        // Force-specific exclusions outrank milestones. Unknown sources
        // without such a restriction are still valid user-supplied roots.
        if match node {
            Accessible::Recipe(name) => store.recipe_retired(name),
            Accessible::Entity(name) => store.retired(PrototypeGroup::Entity, name).is_some(),
            Accessible::Item(name) => store.retired(PrototypeGroup::Item, name).is_some(),
            _ => false,
        } {
            continue;
        }
        if let Accessible::Recipe(name) = node
            && recipe_gate(store, name).is_some()
        {
            if !options.forced_inaccessible.contains(node) {
                visible_recipes.push(node.clone());
            }
        } else {
            seed(node.clone());
        }
    }
    // 恒真根：电/热
    seed(Accessible::Electricity);
    seed(Accessible::Heat);
    // Terrain-bound devices activate the placement clause in the compiled
    // graph. Only the plant source itself still needs an initial seed.
    if options.ignore_surface_conditions {
        for item in store.group(PrototypeGroup::Item) {
            if let Some(plant) = item
                .component::<ItemComponent>()
                .and_then(|item| item.plant_result.as_ref())
                .filter(|name| {
                    store
                        .entity(name)
                        .is_some_and(|entity| entity.component::<PlantComponent>().is_some())
                })
            {
                seed(Accessible::Entity(plant.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compute_productivity, factorio::VANILLA};
    use serde_json::json;
    use std::sync::LazyLock;

    static REACHABLE: LazyLock<Accessibility> =
        LazyLock::new(|| compute_accessibility(&VANILLA, &AccessibilityOptions::default()));

    fn load(dump: serde_json::Value) -> PrototypeStore {
        PrototypeStore::load(&dump).expect("dump 加载失败")
    }

    fn tech(name: &str, prerequisites: Vec<&str>, enabled: bool) -> serde_json::Value {
        json!({
            "type": "technology", "name": name,
            "prerequisites": prerequisites,
            "enabled": enabled,
            "effects": [],
            "unit": { "count": 10, "time": 10, "ingredients": [] }
        })
    }

    fn recipe(
        name: &str,
        ingredients: Vec<&str>,
        results: Vec<&str>,
        enabled: bool,
        unlock_techs: Vec<&str>,
    ) -> serde_json::Value {
        let mut recipe = json!({
            "type": "recipe", "name": name,
            "energy_required": 1,
            "ingredients": ingredients.iter().map(|ing| json!({ "type": "item", "name": ing, "amount": 1 })).collect::<Vec<_>>(),
            "results": results.iter().map(|res| json!({ "type": "item", "name": res, "amount": 1 })).collect::<Vec<_>>(),
            "categories": ["crafting"],
            "enabled": enabled,
        });
        if !unlock_techs.is_empty() {
            recipe["unlock_techs"] = serde_json::Value::Null; // 占位，未用
        }
        recipe
    }

    /// 完整合成 dump：科技链 + 配方链 + 机器。
    fn chain_dump() -> serde_json::Value {
        let mut dump = json!({
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore" },
                "iron-plate": { "type": "item", "name": "iron-plate" },
                "steel-plate": { "type": "item", "name": "steel-plate" },
                "engine-unit": { "type": "item", "name": "engine-unit" },
                "magic-item": { "type": "item", "name": "magic-item" },
                "rail": { "type": "item", "name": "rail" },
                "fish-food": { "type": "item", "name": "fish-food", "spoil_ticks": 60, "spoil_result": "spoilage-fish" },
                "spoilage-fish": { "type": "item", "name": "spoilage-fish" },
                "assembling-machine-1": { "type": "item", "name": "assembling-machine-1", "place_result": "assembling-machine-1" }
            },
            "fluid": {},
            "technology": {},
            "recipe": {
                "iron-ore": recipe("iron-ore", vec![], vec!["iron-ore"], true, vec![]),
                "iron-plate": recipe("iron-plate", vec!["iron-ore"], vec!["iron-plate"], true, vec![]),
                "steel-plate": recipe("steel-plate", vec!["iron-plate"], vec!["steel-plate"], false, vec!["tech-steel"]),
                "engine-unit": recipe("engine-unit", vec!["iron-plate", "steel-plate"], vec!["engine-unit"], false, vec!["tech-engine"]),
                "rail": recipe("rail", vec!["iron-plate"], vec!["rail"], true, vec![]),
                "fish-food": recipe("fish-food", vec!["iron-plate"], vec!["fish-food"], true, vec![]),
                "assembling-machine-1": recipe("assembling-machine-1", vec!["iron-plate"], vec!["assembling-machine-1"], true, vec![])
            },
            "assembling-machine": {
                "assembling-machine-1": {
                    "type": "assembling-machine", "name": "assembling-machine-1",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "module_slots": 0, "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" }
                },
                "test-entity-b": {
                    "type": "assembling-machine", "name": "test-entity-b",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "module_slots": 0, "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "placeable_by": { "item": "rail", "count": 1 }
                },
                "test-entity-dead": {
                    "type": "assembling-machine", "name": "test-entity-dead",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "module_slots": 0, "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "placeable_by": { "item": "magic-item", "count": 1 }
                }
            }
        });
        // 科技：根（enabled）+ 链 + 死胡同（前置不存在）
        let techs = json!({
            "tech-base": tech("tech-base", vec![], true),
            "tech-iron": tech("tech-iron", vec!["tech-base"], false),
            "tech-steel": tech("tech-steel", vec!["tech-iron"], false),
            "tech-engine": tech("tech-engine", vec!["tech-steel"], false),
            "tech-void": tech("tech-void", vec!["missing-tech"], false),
        });
        dump["technology"] = techs;
        // 配方解锁：steel-plate ← tech-steel；engine-unit ← tech-engine
        dump["technology"]["tech-steel"]["effects"] =
            json!([{ "type": "unlock-recipe", "recipe": "steel-plate" }]);
        dump["technology"]["tech-engine"]["effects"] =
            json!([{ "type": "unlock-recipe", "recipe": "engine-unit" }]);
        dump
    }

    #[test]
    fn forward_propagation_from_enabled_roots() {
        let store = load(chain_dump());
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        // enabled 配方产物：iron-ore、iron-plate、assembling-machine-1 可达
        assert!(
            result.is_item_accessible("iron-plate"),
            "enabled 配方产物应可达"
        );
        assert!(
            result.is_item_accessible("assembling-machine-1"),
            "机器（enabled 配方产出）应可达"
        );
        // 科技链：tech-base(enabled) → tech-iron → tech-steel → tech-engine 全部可达
        assert!(result.is_accessible(&Accessible::Tech("tech-base".into())));
        assert!(result.is_accessible(&Accessible::Tech("tech-iron".into())));
        assert!(result.is_accessible(&Accessible::Tech("tech-steel".into())));
        assert!(result.is_accessible(&Accessible::Tech("tech-engine".into())));
        // 死胡同科技（前置不存在）不可达
        assert!(!result.is_accessible(&Accessible::Tech("tech-void".into())));
        // steel-plate：原料 iron-plate + 机器 + 解锁科技 tech-steel 全可达 → 可达
        assert!(result.is_item_accessible("steel-plate"));
        // engine-unit：需要 tech-engine（可达）→ 可达
        assert!(result.is_item_accessible("engine-unit"));
        // 无产出配方的物品不可达
        assert!(!result.is_item_accessible("magic-item"));
        // 实体解锁：place_result 反查（机器由同名 item 放置）→ 可达
        assert!(
            result.is_accessible(&Accessible::Entity("assembling-machine-1".to_string())),
            "机器实体应通过 place_result 物品可达"
        );
        // 实体解锁：placeable_by（b 分支）——rail 可达 → 实体可达；
        // magic-item 不可达 → 实体不可达
        assert!(
            result.is_accessible(&Accessible::Entity("test-entity-b".to_string())),
            "placeable_by 指向可达物品时应可达"
        );
        assert!(
            !result.is_accessible(&Accessible::Entity("test-entity-dead".to_string())),
            "placeable_by 指向不可达物品时应不可达"
        );
        // 变质来源：fish-food（enabled 配方产物）变质为 spoilage-fish → 后者可达
        assert!(
            result.is_item_accessible("spoilage-fish"),
            "仅靠变质来源获得的物品应可达（spoil_result 链）"
        );
    }

    #[test]
    fn user_forced_inaccessible_prunes_descendants() {
        let store = load(chain_dump());
        let options = AccessibilityOptions {
            forced_inaccessible: [Accessible::Item("iron-plate".to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let result = compute_accessibility(&store, &options);
        assert!(!result.is_item_accessible("iron-plate"), "显式剪枝应生效");
        assert!(
            !result.is_item_accessible("steel-plate"),
            "剪掉原料后下游配方产物应不可达"
        );
        assert!(!result.is_item_accessible("engine-unit"));
    }

    #[test]
    fn user_forced_accessible_overrides_missing_sources() {
        let store = load(chain_dump());
        let options = AccessibilityOptions {
            forced_accessible: [Accessible::Item("magic-item".to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let result = compute_accessibility(&store, &options);
        assert!(
            result.is_item_accessible("magic-item"),
            "显式可达应覆盖无产出配方的物品"
        );
    }

    #[test]
    fn all_accessible_ignores_everything() {
        let store = load(chain_dump());
        let options = AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        };
        let result = compute_accessibility(&store, &options);
        assert!(result.is_item_accessible("magic-item"));
        assert!(result.is_accessible(&Accessible::Tech("tech-void".into())));
    }

    /// 锅炉机制：`OutputToSeparatePipe` 锅炉把输入流体(water)加热成输出流体
    /// (steam)。steam 单纯靠配方产出会因科技链卡死——可达性必须考虑锅炉
    /// 这一基础产能路径：锅炉实体可达 + 输入流体可达 ⟹ 输出流体可达。
    /// 回归：此前只按配方/矿藏/星球推断流体来源，导致 py 上下文下 steam
    /// 不可达、下游科技包与大量内容被连锁锁死。
    #[test]
    fn boiler_produces_output_fluid_as_reachability_source() {
        let dump = serde_json::json!({
            "fluid": {
                "water": { "type": "fluid", "name": "water" },
                "steam": { "type": "fluid", "name": "steam" }
            },
            "item": {
                "boiler": { "type": "item", "name": "boiler", "place_result": "boiler" }
            },
            "recipe": {
                "boiler": {
                    "type": "recipe", "name": "boiler", "enabled": true,
                    "ingredients": [], "energy_required": 1,
                    "results": [{ "type": "item", "name": "boiler", "amount": 1 }]
                },
                "water": {
                    "type": "recipe", "name": "water", "enabled": true,
                    "ingredients": [], "energy_required": 1,
                    "results": [{ "type": "fluid", "name": "water", "amount": 1 }]
                }
            },
            "boiler": {
                "boiler": {
                    "type": "boiler", "name": "boiler",
                    "energy_consumption": "1MW",
                    "mode": "output-to-separate-pipe",
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" },
                    "target_temperature": 165
                }
            }
        });
        let store = load(dump);
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        assert!(
            result.is_accessible(&Accessible::Entity("boiler".to_string())),
            "锅炉实体应可达(enabled 配方产出 place_result 物品)"
        );
        assert!(
            result.is_accessible(&Accessible::Fluid("water".to_string())),
            "水应可达"
        );
        assert!(
            result.is_accessible(&Accessible::Fluid("steam".to_string())),
            "蒸汽应经锅炉机制可达(锅炉实体可达 + 输入水可达)"
        );
    }

    /// 固定配方建筑：某配方是建筑（AssemblingMachineComponent.fixed_recipe）的
    /// 固定配方且该建筑可达时，即使配方 enabled=false 且无解锁科技也应可达
    /// （py 的 bioport→guano 等 hidden+enabled=false 配方属此类）。
    #[test]
    fn fixed_recipe_building_unlocks_recipe() {
        let dump = serde_json::json!({
            "item": {
                "bioport": { "type": "item", "name": "bioport", "place_result": "bioport" }
            },
            "recipe": {
                "bioport": {
                    "type": "recipe", "name": "bioport", "enabled": true,
                    "ingredients": [], "energy_required": 1,
                    "results": [{ "type": "item", "name": "bioport", "amount": 1 }]
                },
                "bioport-hidden-recipe": {
                    "type": "recipe", "name": "bioport-hidden-recipe", "enabled": false,
                    "ingredients": [], "energy_required": 1,
                    "results": [{ "type": "item", "name": "guano", "amount": 1 }]
                }
            },
            "assembling-machine": {
                "bioport": {
                    "type": "assembling-machine", "name": "bioport",
                    "fixed_recipe": "bioport-hidden-recipe"
                }
            }
        });
        let store = load(dump);
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        assert!(
            result.is_accessible(&Accessible::Entity("bioport".to_string())),
            "bioport 建筑应可达(其 place_result 物品由 enabled 配方产出)"
        );
        assert!(
            result.is_accessible(&Accessible::Recipe("bioport-hidden-recipe".to_string())),
            "建筑 fixed_recipe 应视为解锁该配方(无需 enabled/解锁科技)"
        );
        assert!(
            result.is_item_accessible("guano"),
            "guano 应经 bioport 的固定配方可达"
        );
    }

    #[test]
    fn real_dump_basic_accessibility_chains() {
        for item in [
            "iron-ore",
            "iron-plate",
            "steel-plate",
            "copper-cable",
            "coal",
            "chemical-plant",
            "oil-refinery",
            "sulfur",
            "plastic-bar",
            "uranium-235",
            "spoilage",
        ] {
            assert!(REACHABLE.is_item_accessible(item), "物品应可达: {item}");
        }
        for node in [
            Accessible::Fluid("crude-oil".into()),
            Accessible::Fluid("petroleum-gas".into()),
            Accessible::Tech("oil-processing".into()),
            Accessible::Tech("plastics".into()),
            Accessible::Recipe("plastic-bar".into()),
        ] {
            assert!(REACHABLE.is_accessible(&node), "石油链应可达: {node:?}");
        }
    }

    /// 真实 dump：不显式禁用科技时，原版所有科技瓶都应可达（可解锁）。
    /// 科技瓶链覆盖基础/石油/军事/生产/物流/空间/冶金/电磁/农业/低温/普罗米修斯，
    /// 是可达性传播完备性的关键验证。
    #[test]
    fn real_dump_all_vanilla_science_packs_reachable() {
        let packs = [
            "automation-science-pack",
            "logistic-science-pack",
            "military-science-pack",
            "chemical-science-pack",
            "production-science-pack",
            "utility-science-pack",
            "space-science-pack",
            "metallurgic-science-pack",
            "electromagnetic-science-pack",
            "agricultural-science-pack",
            "cryogenic-science-pack",
            "promethium-science-pack",
        ];
        for pack in packs {
            assert!(REACHABLE.is_item_accessible(pack), "科技瓶应可达: {pack}");
        }
    }

    #[test]
    fn real_dump_rail_supply_restores_science_and_productivity_without_unlocking_the_recipe() {
        // rail 是 rail-planner 子类，同时有同名配方。禁止制造后仍可外供物品。
        let rail = VANILLA.item("rail").expect("铁轨应归入物品组");
        assert_eq!(rail.type_, "rail-planner");
        assert_eq!(
            rail.component_required::<ItemComponent>().place_result,
            "straight-rail"
        );

        let graph = build_graph(&VANILLA);
        let recipe = Accessible::Recipe("rail".into());
        let mut options = AccessibilityOptions::default();
        options.forced_inaccessible.insert(recipe.clone());
        let blocked = graph.compute(&options);
        options
            .forced_accessible
            .insert(Accessible::Item("rail".into()));
        let supplied = graph.compute(&options);

        assert!(REACHABLE.is_accessible(&recipe));
        assert!(!blocked.is_accessible(&recipe));
        assert!(!supplied.is_accessible(&recipe));
        // 解锁科技仍有效，但没有铁轨就做不出生产科技瓶。回收环也不能自举。
        assert!(blocked.is_accessible(&Accessible::Recipe("production-science-pack".into())));
        for node in [
            Accessible::Item("rail".into()),
            Accessible::Entity("straight-rail".into()),
            Accessible::Item("production-science-pack".into()),
            Accessible::Tech("mining-productivity-3".into()),
            Accessible::Tech("steel-plate-productivity".into()),
        ] {
            assert!(REACHABLE.is_accessible(&node), "默认应可达: {node:?}");
            assert!(!blocked.is_accessible(&node), "铁轨断供应阻断: {node:?}");
            assert!(supplied.is_accessible(&node), "外供铁轨应恢复: {node:?}");
        }
        let before = compute_productivity(&VANILLA, &blocked, &[], false);
        let after = compute_productivity(&VANILLA, &supplied, &[], false);
        assert!((before.mining_productivity - 0.2).abs() < 1e-9);
        assert!(!before.recipe_productivity.contains_key("steel-plate"));
        assert!((after.mining_productivity - 0.3).abs() < 1e-9);
        assert!((after.recipe_productivity["steel-plate"] - 0.1).abs() < 1e-9);
    }

    /// enabled 但 hidden 的配方视为可达（注册/默认配方常是 hidden 且 enabled）；
    /// 只有"未 enabled 且无解锁科技"的配方才不可达（孤儿）。
    #[test]
    fn hidden_enabled_recipe_is_reachable() {
        let dump = json!({
            "item": {
                "visible-item": { "type": "item", "name": "visible-item" },
                "secret-item": { "type": "item", "name": "secret-item" },
                "orphan-item": { "type": "item", "name": "orphan-item" }
            },
            "fluid": {},
            "technology": {
                "tech-secret": {
                    "type": "technology", "name": "tech-secret",
                    "prerequisites": [], "enabled": true,
                    "effects": [{ "type": "unlock-recipe", "recipe": "secret-unlocked" }],
                    "unit": { "count": 10, "time": 10, "ingredients": [] }
                }
            },
            "recipe": {
                "visible": {
                    "type": "recipe", "name": "visible",
                    "energy_required": 1, "ingredients": [],
                    "results": [{ "type": "item", "name": "visible-item", "amount": 1 }],
                    "categories": ["crafting"], "enabled": true, "hidden": false
                },
                "secret": {
                    "type": "recipe", "name": "secret",
                    "energy_required": 1, "ingredients": [],
                    "results": [{ "type": "item", "name": "secret-item", "amount": 1 }],
                    "categories": ["crafting"], "enabled": true, "hidden": true
                },
                "secret-unlocked": {
                    "type": "recipe", "name": "secret-unlocked",
                    "energy_required": 1, "ingredients": [],
                    "results": [{ "type": "item", "name": "secret-item", "amount": 1 }],
                    "categories": ["crafting"], "enabled": false, "hidden": true
                },
                "secret-orphan": {
                    "type": "recipe", "name": "secret-orphan",
                    "energy_required": 1, "ingredients": [],
                    "results": [{ "type": "item", "name": "orphan-item", "amount": 1 }],
                    "categories": ["crafting"], "enabled": false, "hidden": true
                }
            }
        });
        let store = load(dump);
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        assert!(
            result.is_item_accessible("visible-item"),
            "未 hidden 的 enabled 配方产物应可达（根）"
        );
        assert!(
            result.is_item_accessible("secret-item"),
            "enabled 但 hidden 的配方产物应可达（hidden+enabled 视为可达）"
        );
        assert!(
            !result.is_item_accessible("orphan-item"),
            "未 enabled 且无解锁科技的隐藏配方产物应不可达（孤儿）"
        );
    }

    /// 物品可达 = （配方可用 + 全部原料可用），不是"配方解锁即能制造"。
    /// 回归：配方原料需求从配方自身移到物品（R: A+B→C，C 需 R+A+B）。
    #[test]
    fn item_requires_recipe_and_all_ingredients() {
        let dump = json!({
            "item": {
                "ing-avail": { "type": "item", "name": "ing-avail" },
                "ing-unavailable": { "type": "item", "name": "ing-unavailable" },
                "product": { "type": "item", "name": "product" }
            },
            "fluid": {},
            "recipe": {
                "make-product": {
                    "type": "recipe", "name": "make-product",
                    "energy_required": 1, "enabled": true,
                    "ingredients": [
                        { "type": "item", "name": "ing-avail", "amount": 1 },
                        { "type": "item", "name": "ing-unavailable", "amount": 1 }
                    ],
                    "results": [{ "type": "item", "name": "product", "amount": 1 }],
                    "categories": ["crafting"]
                },
                "make-ing-avail": {
                    "type": "recipe", "name": "make-ing-avail",
                    "energy_required": 1, "enabled": true,
                    "ingredients": [],
                    "results": [{ "type": "item", "name": "ing-avail", "amount": 1 }],
                    "categories": ["crafting"]
                }
            }
        });
        let store = load(dump);
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        assert!(result.is_item_accessible("ing-avail"));
        assert!(
            !result.is_item_accessible("ing-unavailable"),
            "无生产来源的原料不可达"
        );
        assert!(
            !result.is_item_accessible("product"),
            "配方启用但某原料不可达 → 产物不可达（并非解锁就能制造）"
        );
    }

    /// 星岩按空间地点判定：基础三色星岩（初始轨道）可达；promethium 星岩
    /// 经 shattered-planet（深空地点，promethium-science-pack 科技可达）与
    /// 死亡生成链可递推到星岩碎片。
    #[test]
    fn real_dump_asteroid_locations() {
        let result = &*REACHABLE;
        for e in [
            "metallic-asteroid-chunk",
            "carbonic-asteroid-chunk",
            "oxide-asteroid-chunk",
        ] {
            assert!(
                result.is_accessible(&Accessible::Entity(e.to_string())),
                "基础星岩（初始轨道）应可达: {e}"
            );
        }
        // promethium 星岩：huge（深空地点生成）→ small → chunk，且碎片可采集为物品。
        assert!(
            result.is_accessible(&Accessible::Entity("huge-promethium-asteroid".to_string())),
            "promethium 大星岩应可达（shattered-planet 地点）"
        );
        assert!(
            result.is_accessible(&Accessible::Entity("promethium-asteroid-chunk".to_string())),
            "promethium 星岩碎片应可达（死亡链）"
        );
        assert!(
            result.is_item_accessible("promethium-asteroid-chunk"),
            "promethium 星岩碎片物品应可达（星岩收集器采集）"
        );
        // promethium **大星岩**仅由 shattered-planet 深空地点生成——锁定该地点后
        // 大星岩不可达（地点判定生效）。星岩碎片（AsteroidChunk 组）初始可采集，
        // 不受地点锁定影响。
        let mut locked = AccessibilityOptions::default();
        locked.forced_inaccessible = [Accessible::Space("shattered-planet".to_string())]
            .into_iter()
            .collect();
        let locked_result = compute_accessibility(&VANILLA, &locked);
        assert!(
            !locked_result
                .is_accessible(&Accessible::Entity("huge-promethium-asteroid".to_string())),
            "锁定 shattered-planet 后 promethium 大星岩应不可达（地点判定生效）"
        );
        assert!(
            locked_result.is_item_accessible("metallic-asteroid-chunk"),
            "锁定深空地点不应影响基础星岩"
        );
    }

    /// 新里程碑（强制覆盖）行为：禁用 automation-science-pack 物品后，大量依赖
    /// 科技瓶的科技不可达——至少一半（科技依赖 = 前置科技 + 科技原料物品）。
    #[test]
    fn real_dump_disabling_automation_pack_blocks_half_the_techs() {
        let mut options = AccessibilityOptions::default();
        options
            .forced_inaccessible
            .insert(Accessible::Item("automation-science-pack".into()));
        let result = compute_accessibility(&VANILLA, &options);
        assert!(result.is_item_accessible("iron-plate"));
        assert!(!result.is_item_accessible("logistic-science-pack"));

        let technologies = VANILLA.group(PrototypeGroup::Technology);
        let mut total = 0;
        let mut blocked = 0;
        for record in technologies {
            let node = Accessible::Tech(record.name.clone());
            total += 1;
            if REACHABLE.is_accessible(&node) && !result.is_accessible(&node) {
                blocked += 1;
            }
        }
        assert!(
            total > 0 && blocked * 2 >= total,
            "禁用 automation-science-pack 后至少一半科技应从可达变为不可达（实际 {blocked}/{total}）"
        );
    }

    /// 里程碑拓扑排序：科技瓶按依赖序（非字母序）——automation-science-pack
    /// 依赖最少（无其它科技瓶依赖它），logistics/military 等传递依赖它，应靠后。
    #[test]
    fn milestone_order_follows_transitive_dependencies() {
        let nodes = [
            Accessible::Item("logistic-science-pack".to_string()),
            Accessible::Item("automation-science-pack".to_string()),
            Accessible::Item("military-science-pack".to_string()),
        ];
        let order = milestone_order(&VANILLA, &nodes);
        let pos = |name: &str| {
            order
                .iter()
                .position(|n| n == &Accessible::Item(name.to_string()))
                .expect("节点应在排序结果中")
        };
        assert!(
            pos("automation-science-pack") < pos("logistic-science-pack"),
            "automation-science-pack 应排在 logistic-science-pack 前（logistics 依赖它）"
        );
        assert!(
            pos("automation-science-pack") < pos("military-science-pack"),
            "automation-science-pack 应排在 military-science-pack 前"
        );
    }

    /// 发射产物可达：某物品可经把另一物品发射上太空得到，基物品可达即可。
    /// 回归：此前可达性未考虑 rocket_launch_products，发射专属物品（无配方/矿藏）
    /// 被误判为不可达。
    #[test]
    fn launch_products_reachable_from_base_item() {
        let store = load(json!({
            "item": {
                "satellite": {
                    "type": "item", "name": "satellite", "stack_size": 1,
                    "rocket_launch_products": [
                        { "type": "item", "name": "space-item", "amount": 100 }
                    ]
                },
                "space-item": { "type": "item", "name": "space-item", "stack_size": 1 }
            },
            "recipe": {
                "satellite": {
                    "type": "recipe", "name": "satellite",
                    "energy_required": 1, "enabled": true,
                    "ingredients": [],
                    "results": [{ "type": "item", "name": "satellite", "amount": 1 }]
                }
            }
        }));
        let result = compute_accessibility(&store, &AccessibilityOptions::default());
        assert!(
            result.is_item_accessible("satellite"),
            "卫星应可达（enabled 配方）"
        );
        assert!(
            result.is_item_accessible("space-item"),
            "space-item 应经发射卫星（rocket_launch_products）可达"
        );
    }
}
