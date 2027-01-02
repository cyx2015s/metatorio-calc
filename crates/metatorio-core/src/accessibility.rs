//! 可达性（accessibility）：科技/配方/物品/流体/实体/品质/空间位置等
//! 原型从游戏起点是否可达。
//!
//! [`Accessible`] 是跨存档、跨进程的地址。一个目录中的静态依赖和每次
//! 求解的覆盖都引用 [`PrototypeWorld`] 中的实体。传播只读共享图。
//!
//! 两层语义：
//! 1. **自动层**：`enabled` 配方/科技（游戏开始可用）与无依赖对象作为根种子，
//!    递归传播到"前置依赖全部可达"的对象（用户要求的"从没有前置依赖的
//!    科技开始递归传播可达性，直到遇到不可达科技"）。
//! 2. **用户层**：[`AccessibilityOptions::forced_accessible`]（显式可达，配方仍须获得制造授权）
//!    / [`AccessibilityOptions::forced_inaccessible`]（显式剪枝，永不可达）
//!    / [`AccessibilityOptions::all_accessible`]（无视一切，全可达）。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use crate::PrototypeWorld;
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{BoilerMode, Modifier};
use metatorio_data::{
    AsteroidChunkComponent, BoilerComponent, EnemySpawnerComponent, EntityComponent,
    EntityWithHealthComponent, ItemComponent, PlanetComponent, PlantComponent,
    PrototypeBaseComponent, RecipeComponent, SpaceConnectionComponent, SpaceLocationComponent,
    TechnologyComponent, TileComponent,
};
use metatorio_ecs::Entity;

use crate::dual_var::DualVar;
use crate::id::NORMAL_QUALITY;

mod research;

/// 保序哈希集合（与 core 其余部分一致）。
pub use metatorio_reachability::Nodes as AIndexSet;

mod address;
mod wire;
pub use address::Accessible;

/// Conditions evaluated per query, independently of the shared catalog.
#[derive(Clone, Debug)]
pub enum AccessFact {
    /// The machine, its grade and initial material remain prerequisites.
    RelaxPlacement,
    /// An explicit ban also rules out an action, even when it has its
    /// own route to a placement item or depends on an unmodelled script.
    NotBanned(Entity),
}
pub type Requirement = metatorio_reachability::Requirement<Entity, AccessFact>;
type Program = metatorio_reachability::Program<Entity, AccessFact>;

/// 用户层可达性选项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessibilityOptions {
    /// Actual edges of this factory. Catalogue graphs are shared across projects.
    pub connections: crate::process::Connections,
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

/// A scope owns only its propagation result and a CoW branch for overrides.
/// The shared prototype catalog is never mutated by a solve.
#[derive(Debug, Clone)]
pub struct Accessibility(Arc<Scope>);

#[derive(Debug)]
struct Scope {
    world: PrototypeWorld,
    declared: Arc<AIndexSet<Entity>>,
    // The unrestricted view uses the declaration set itself.
    reached: Option<AIndexSet<Entity>>,
}

/// Direct milestones differ from a missing production route. In particular,
/// previously owned modules remain usable unless the player explicitly bans them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Override {
    Granted,
    Blocked,
}

#[derive(Clone, Copy)]
struct UngatedQuality;

impl Default for Accessibility {
    fn default() -> Self {
        Self::catalog(
            PrototypeWorld::new(&PrototypeStore::default()),
            AIndexSet::default(),
        )
    }
}

impl Accessibility {
    fn catalog(world: PrototypeWorld, declared: AIndexSet<Entity>) -> Self {
        Self(Arc::new(Scope {
            world,
            declared: Arc::new(declared),
            reached: None,
        }))
    }

    pub fn prototype_world(&self) -> &PrototypeWorld {
        &self.0.world
    }

    pub fn shares_result(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn entities(&self) -> &AIndexSet<Entity> {
        self.0.reached.as_ref().unwrap_or(&self.0.declared)
    }

    /// Include blocked declarations so a client can distinguish an unavailable
    /// group from an unmodelled one. A local milestone never adds a catalog row.
    pub fn declared_prototypes(&self) -> impl Iterator<Item = (Entity, PrototypeGroup, &str)> {
        self.0.declared.iter().filter_map(|&id| {
            let (group, name) = self.0.world.prototype_ref(id)?;
            Some((id, group, name))
        })
    }

    pub fn addresses(&self) -> impl ExactSizeIterator<Item = Accessible> + '_ {
        self.entities()
            .iter()
            .map(|&id| self.0.world.address(id).expect("declared access subject"))
    }

    pub fn contains_entity(&self, id: Entity) -> bool {
        self.entities().contains(&id)
    }

    pub fn is_accessible(&self, node: &Accessible) -> bool {
        self.0
            .world
            .resolve(node)
            .is_some_and(|id| self.contains_entity(id))
    }

    /// An authored grade can have no tech gate. Automatic discovery still
    /// requires actual access, and an explicit ban overrides this fallback.
    pub fn allows_preferred_quality(&self, name: &str) -> bool {
        let world = &self.0.world;
        let Some(id) = world.prototype(PrototypeGroup::Quality, name) else {
            return self.is_accessible(&Accessible::quality(name.into()));
        };
        self.contains_entity(id)
            || world.world().get::<UngatedQuality>(id).is_some()
                && world.world().get::<Override>(id) != Some(&Override::Blocked)
    }

    pub fn module_locked(&self, name: &str) -> bool {
        let world = &self.0.world;
        world
            .prototype(PrototypeGroup::Item, name)
            .is_some_and(|id| {
                world.world().get::<Override>(id) == Some(&Override::Blocked)
                    && world
                        .world()
                        .get::<metatorio_data::ModuleComponent>(id)
                        .is_some()
            })
    }

    pub fn is_prototype_accessible(&self, group: PrototypeGroup, name: &str) -> bool {
        match self.0.world.prototype(group, name) {
            Some(id) => self.contains_entity(id),
            None => self.is_accessible(&Accessible::for_prototype(group, name.into())),
        }
    }

    pub fn is_item_accessible(&self, name: &str) -> bool {
        self.is_prototype_accessible(PrototypeGroup::Item, name)
    }

    pub fn is_flow_accessible(&self, flow: &DualVar) -> bool {
        if let Some((group, name)) = flow.access_prototype() {
            return self.is_prototype_accessible(group, name);
        }
        flow.access_subject()
            .is_none_or(|node| self.is_accessible(&node))
    }
}

/// A manually visible recipe still needs a live grant to run. Read grant
/// entities directly so a recipe from another catalog cannot borrow access.
pub fn recipe_available(
    access: &Accessibility,
    record: PrototypeRecord<'_>,
    recipe: &RecipeComponent,
) -> bool {
    access.contains_entity(record.id())
        && (recipe.enabled
            || record
                .recipe_unlocks()
                .any(|grant| access.contains_entity(grant.id())))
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

/// The same directed relation can be usable on one shore but not another.
/// Join on the terrain prototype here, including on maps with equal fluids.
type ConnectionGates =
    metatorio_sparse::AIndexMap<usize, metatorio_sparse::AIndexMap<Option<Entity>, Entity>>;

#[derive(Debug)]
struct Index {
    world: PrototypeWorld,
    rules: Program,
    power: [Entity; 2],
    relaxed_plants: Vec<Entity>,
    internal: AIndexSet<Entity>,
    connections: ConnectionGates,
}

impl Index {
    fn compile(store: &PrototypeStore, all: &Accessibility) -> Self {
        let mut world = all.prototype_world().clone();
        let mut sources = sources(store, &mut world);
        // A referenced but undeclared output (e.g. spoilage in a partial
        // dump) has edges for milestone ordering, never an automatic rule.
        let extra: Vec<_> = world
            .extra_entities()
            .filter(|&id| !all.contains_entity(id))
            .collect();
        // Each shared disjunction has a private root. Never expand the
        // product of payloads, sites and independently declared by-products.
        let gates = std::mem::take(&mut sources.devices.gates);
        let connections = std::mem::take(&mut sources.devices.connections);
        let internal: AIndexSet<_> = gates
            .values()
            .chain(connections.values().flat_map(|gates| gates.values()))
            .copied()
            .collect();
        let declared = all.entities().iter().chain(&internal).copied().collect();
        let rules = Program::compile(declared, &extra, |&id| {
            if let Some((&group, _)) = gates.iter().find(|&(_, &gate)| gate == id) {
                return Requirement::Any(
                    crate::process::parameter_values(store, group)
                        .map(|r| Requirement::Node(r.id()))
                        .collect(),
                );
            }
            requirements(store, &mut world, &mut sources, id)
        });
        for grade in store.quality_order() {
            if let Some(id) = world.prototype(PrototypeGroup::Quality, grade)
                && !sources.techs_by_unlock.contains_key(&id)
            {
                world.world_mut().insert(id, UngatedQuality);
            }
        }
        let power = [Accessible::electricity(), Accessible::heat()]
            .map(|key| world.resolve(&key).expect("declared energy subject"));
        Self {
            world,
            rules,
            power,
            relaxed_plants: sources.relaxed_plants,
            internal,
            connections,
        }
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
    /// A machine must fit at the source of the same edge whose endpoints
    /// are discovered. Another accessible planet cannot stand in for it.
    fn connection_rules(
        &self,
        index: &Index,
        options: &AccessibilityOptions,
        emit: &mut dyn FnMut(Entity, &[Entity]),
    ) {
        use crate::planet::BuildSite;
        if index.connections.is_empty() {
            return;
        }
        let modes = crate::Processes::active(self.store);
        let mut sites = HashMap::new();
        let mut needs = Vec::new();
        for edge in options.connections.iter() {
            let (Ok(from), Ok(to)) = (
                edge.from.access_node(self.store),
                edge.to.access_node(self.store),
            ) else {
                continue;
            };
            needs.clear();
            needs.extend(from);
            needs.extend(to);
            for row in modes.connected(&edge.relation) {
                let Some(gates) = index.connections.get(&row) else {
                    continue;
                };
                let (_, mode) = modes.at(row).expect("indexed connection");
                if mode.required_site().is_some_and(|site| site != &edge.from) {
                    continue;
                }
                let device = mode.machine().and_then(|d| self.store.entity(&d.id));
                for (&terrain, &gate) in gates {
                    if !options.ignore_surface_conditions
                        && (terrain.is_some() || device.is_some_and(BuildSite::constrained))
                    {
                        let tile = terrain.map(|id| {
                            self.store
                                .record(id)
                                .expect("installed terrain")
                                .identity()
                                .name
                                .as_str()
                        });
                        let site = sites
                            .entry(&edge.from)
                            .or_insert_with(|| BuildSite::at(self.store, &edge.from, false));
                        if !site.permits_installation(device, tile) {
                            continue;
                        }
                    }
                    emit(gate, &needs);
                }
            }
        }
    }

    pub fn shares_index(self, other: Self) -> bool {
        std::ptr::eq(self.shared, other.shared)
    }

    fn index(&self) -> &Index {
        self.shared
            .index
            .get_or_init(|| Index::compile(self.store, self.all()))
    }

    fn all(&self) -> &Accessibility {
        self.shared.all.get_or_init(|| {
            let mut world = PrototypeWorld::new(self.store);
            let declared = collect_nodes(self.store, &mut world);
            Accessibility::catalog(world, declared)
        })
    }

    /// Has an unrestricted catalog view or a first propagation been requested?
    pub fn is_initialized(&self) -> bool {
        self.shared.index.get().is_some() || self.shared.all.get().is_some()
    }

    pub fn compute(&self, options: &AccessibilityOptions) -> Accessibility {
        if options.all_accessible {
            return self.all().clone();
        }
        let index = self.index();
        let mut world = index.world.clone();
        let mut blocked = AIndexSet::default();
        for key in &options.forced_inaccessible {
            let id = bind(&mut world, key);
            world.world_mut().insert(id, Override::Blocked);
            blocked.insert(id);
        }
        let mut visible_recipes = Vec::new();
        let mut reached = index.rules.resolve_with(
            &blocked,
            |fact| match fact {
                AccessFact::RelaxPlacement => options.ignore_surface_conditions,
                AccessFact::NotBanned(id) => !blocked.contains(id),
            },
            |seed| {
                for key in &options.forced_accessible {
                    // A force retirement is not a missing user-supplied root.
                    if key
                        .prototype()
                        .is_some_and(|(g, n)| self.store.retired(g, n).is_some())
                    {
                        continue;
                    }
                    let id = bind(&mut world, key);
                    if blocked.contains(&id) {
                        continue;
                    }
                    world.world_mut().insert(id, Override::Granted);
                    if self
                        .store
                        .record(id)
                        .and_then(|row| row.component::<RecipeComponent>())
                        .is_some_and(|r| !r.enabled)
                    {
                        visible_recipes.push(id);
                    } else {
                        seed(id);
                    }
                }
                for id in index.power {
                    seed(id);
                }
                if options.ignore_surface_conditions {
                    for &plant in &index.relaxed_plants {
                        seed(plant);
                    }
                }
            },
            |emit| self.connection_rules(index, options, emit),
        );
        if index.connections.is_empty() {
            for id in &index.internal {
                reached.shift_remove(id);
            }
        } else {
            reached.retain(|id| !index.internal.contains(id));
        }
        // A disabled recipe is visible to the picker, but only a real grant
        // propagates through its products or a crafting trigger.
        reached.extend(visible_recipes);
        Accessibility(Arc::new(Scope {
            world,
            declared: self.all().0.declared.clone(),
            reached: Some(reached),
        }))
    }

    pub fn milestone_order(&self, milestones: &[Accessible]) -> Vec<Accessible> {
        if milestones.len() < 2 {
            return milestones.to_vec();
        }
        let index = self.index();
        let mut world = index.world.clone();
        let ids: Vec<_> = milestones.iter().map(|k| bind(&mut world, k)).collect();
        ordered(&ids, &index.rules)
            .into_iter()
            .map(|i| milestones[i].clone())
            .collect()
    }
}

fn bind(world: &mut PrototypeWorld, key: &Accessible) -> Entity {
    world
        .resolve(key)
        .unwrap_or_else(|| world.intern(key.clone()))
}

fn flow_subject(world: &mut PrototypeWorld, flow: &DualVar) -> Option<Entity> {
    if let Some((group, name)) = flow.access_prototype() {
        return Some(world.subject_id(group, name));
    }
    flow.access_subject().map(|key| world.intern(key))
}

/// Temporary reverse edges used once while compiling the catalog program.
#[derive(Default)]
struct Sources<'a> {
    devices: DeviceOutputs,
    materials: HashMap<Entity, Vec<Requirement>>,
    recipes_by_product: HashMap<Entity, Vec<(Entity, &'a RecipeComponent)>>,
    placement: HashMap<Entity, Vec<Entity>>,
    techs_by_unlock: HashMap<Entity, Vec<Entity>>,
    resource_planets: HashMap<Entity, Vec<Entity>>,
    relaxed_plants: Vec<Entity>,
    generated: HashMap<Entity, Vec<Requirement>>,
}

/// 生成实体或掉落物品 → 所在星球。
/// 收集**所有**在该星球自动放置的可采集实体（不限 resource 类）：
/// - 可挖掘实体（矿藏/岩石/卵筏等），采掘产物另由实体和所需流体推导；
/// - 击杀掉落（loot）实体 → 实体本身 + loot 产物；
/// - 虫巢（unit-spawner）→ 捕获产物（captured_spawner_entity 产卵器）；
///
/// 星球解锁后资源可自由移动到任何星球。
fn build_resource_planets(
    store: &PrototypeStore,
    world: &mut PrototypeWorld,
) -> HashMap<Entity, Vec<Entity>> {
    let mut map: HashMap<Entity, Vec<Entity>> = HashMap::new();
    for (planet_record, planet) in store.query::<PlanetComponent>() {
        let Some(map_gen) = &planet.map_gen_settings else {
            continue;
        };
        let settings = map_gen.autoplace_settings.get("entity");
        for (record, entity) in store.query::<EntityComponent>() {
            let autoplaced = entity.autoplace.as_ref().is_some_and(|autoplace| {
                autoplace
                    .control
                    .as_ref()
                    .is_some_and(|control| map_gen.autoplace_controls.contains_key(control))
                    || settings.is_some_and(|s| s.settings.contains_key(&record.name))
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
                map.entry(record.id()).or_default().push(planet_record.id());
            }
            for loot in loot_items {
                map.entry(world.subject_id(PrototypeGroup::Item, &loot.name))
                    .or_default()
                    .push(planet_record.id());
            }
            // 捕获虫巢 → 产卵器实体（biter-egg 获取途径）
            if let Some(captured) = spawner.and_then(|s| s.captured_spawner_entity.as_ref()) {
                map.entry(world.subject_id(PrototypeGroup::Entity, captured))
                    .or_default()
                    .push(planet_record.id());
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
    worksites: Vec<(
        Option<metatorio_data::store::PrototypeId>,
        crate::planet::BuildSite<'s>,
    )>,
    platforms: Vec<crate::planet::BuildSite<'s>>,
    ground_surfaces: Vec<&'s metatorio_data::SurfaceComponent>,
    locations: Vec<(Entity, Option<crate::planet::BuildSite<'s>>)>,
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
                p.id(),
                Some(BuildSite::new(store, Some(&p.name), None, false)),
            ));
        }
        for site in store.group(PrototypeGroup::SpaceLocation) {
            locations.push((site.id(), None));
        }
        Self {
            store,
            worksites: crate::Processes::active(store)
                .worksites()
                .filter_map(|s| {
                    Some((
                        s.location.access_node(store).ok()?,
                        BuildSite::at(store, &s.location, false),
                    ))
                })
                .collect(),
            platforms,
            ground_surfaces,
            locations,
        }
    }

    fn placement(&self, machine: Option<PrototypeRecord<'_>>, tile: Option<&str>) -> Requirement {
        let mut possible = Vec::new();
        for (requires, site) in &self.worksites {
            if site.permits_installation(machine, tile) {
                let Some(anchor) = requires else {
                    return Requirement::All(Vec::new());
                };
                possible.push(Requirement::Node(*anchor));
            }
        }
        let orbit = self
            .platforms
            .iter()
            .any(|site| site.permits_installation(machine, tile));
        // A single surface must meet all conditions. Check this once, not
        // for every combination of planet terrain and property override.
        let overridden = machine
            .and_then(|r| r.component::<EntityComponent>())
            .filter(|entity| {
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
            None => site.permits_installation(machine, tile),
        };
        Requirement::Any(
            self.locations
                .iter()
                .filter(|(_, surface)| orbit || surface.as_ref().is_some_and(supports))
                .map(|(location, _)| Requirement::Node(*location))
                .chain(possible)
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
    startup: Vec<(Option<usize>, Vec<Entity>)>,
    producers: HashMap<Entity, AIndexSet<usize>>,
    gates: metatorio_sparse::AIndexMap<PrototypeGroup, Entity>,
    connections: ConnectionGates,
}

impl DeviceOutputs {
    fn routes(&self, node: Entity) -> Vec<Requirement> {
        let mut any = Vec::new();
        if let Some(routes) = self.producers.get(&node) {
            for &id in routes {
                let (machine, inputs) = &self.startup[id];
                let mut needs = Vec::with_capacity(1 + inputs.len());
                if let Some(device) = machine {
                    needs.push(self.placement[*device].clone());
                }
                needs.extend(inputs.iter().copied().map(Requirement::Node));
                any.push(Requirement::All(needs));
            }
        }
        any
    }

    fn compile(store: &PrototypeStore, world: &mut PrototypeWorld) -> Self {
        use crate::planet::BuildSite;
        use metatorio_sparse::{AIndexMap, CompensatedSum};
        use std::borrow::Cow;

        let mut devices = DeviceOutputs::default();
        let mut devices_at_sites = AIndexSet::default();
        let mut routes = AIndexSet::default();
        let mut products = Vec::new();
        let mut totals = AIndexMap::<Cow<'_, DualVar>, CompensatedSum>::default();
        // Rates are affine across the accepted interval. A net gain must
        // occur at an extremum. A zero-rate input there is not a prerequisite.
        // This is a prototype-level possibility, not a supply of hot fluid.
        let samples = crate::Processes::modes(store)
            .enumerate()
            .flat_map(|(row, (_, mode))| {
                let range = mode
                    .inlet()
                    .and_then(|r| r.flow.get::<crate::dual_var::role::Fluid>());
                let first = range.map(|f| f.temperature[0]);
                let last = range.map(|f| f.temperature[1]);
                std::iter::once(first)
                    .chain((first != last).then_some(last))
                    .flat_map(move |input| {
                        mode.tile_choices(store)
                            .map(move |tile| (row, mode, input, tile))
                    })
            });
        for (row, mode, temperature, tile) in samples {
            // A parameter selecting an existing inventory cannot be its
            // own first source. Only an actual net gain introduces stock.
            if tile.is_none()
                && !mode.has_project_ports()
                && mode.net().is_empty()
                && mode.addressed_ports().is_empty()
            {
                continue;
            }
            // Compare typed prototype identities, independent of port order,
            // throughput and outlet temperature. Qualities are separate unlocks.
            let mut needs = Vec::new();
            needs.extend(mode.research_node().map(|key| bind(world, key)));
            // Relaxing terrain cannot grant access to a named planet or orbit.
            let simple =
                tile.is_none() && mode.addressed_ports().is_empty() && !mode.has_project_ports();
            if let Some((flow, amount)) = mode
                .bind_tile(store, tile.map(String::as_str))
                .expect("from installed tile domain")
            {
                totals.entry(Cow::Borrowed(flow)).or_default().add(amount);
            }
            for site in mode.declared_sites() {
                needs.extend(site.access_node(store).expect("validated process location"));
            }
            if !store.quality_order().is_empty() {
                needs.extend(
                    mode.grades()
                        .map(|q| world.subject_id(PrototypeGroup::Quality, q)),
                );
            }
            // Retain every input needed to start. Only net creation
            // across all addressed inventories can unlock a prototype.
            for (port, input, output) in mode.fixed_ports() {
                let flow = port.flow();
                if input < 0. {
                    needs.extend(flow_subject(world, flow));
                }
                if simple {
                    if input + output > 0. {
                        products.extend(flow_subject(world, flow));
                    }
                } else {
                    let sum = totals.entry(Cow::Borrowed(flow)).or_default();
                    sum.add(input);
                    sum.add(output);
                }
            }
            for (port, rate) in mode.bound_ports(None, None, temperature) {
                if rate < 0. {
                    needs.extend(flow_subject(world, &port.flow));
                }
                totals.entry(Cow::Owned(port.flow)).or_default().add(rate);
            }
            for (flow, total) in totals.drain(..) {
                if total.value() > 0. {
                    products.extend(flow_subject(world, &flow));
                }
            }
            if products.is_empty() {
                continue;
            }
            for group in mode.parameter_requirements() {
                needs.push(
                    *devices
                        .gates
                        .entry(group)
                        .or_insert_with(|| world.world_mut().spawn()),
                );
            }
            let device = mode
                .machine()
                .map(|d| world.subject_id(PrototypeGroup::Entity, &d.id));
            needs.extend(device);
            let installation = if mode.connection().is_some() {
                // The project supplies the placement alternatives for this
                // template. Keep equipment access in the shared catalog rule.
                needs.push(
                    *devices
                        .connections
                        .entry(row)
                        .or_default()
                        .entry(mode.placement_tile(tile).map(|name| {
                            store
                                .get(PrototypeGroup::Tile, name)
                                .expect("installed terrain")
                                .id()
                        }))
                        .or_insert_with(|| world.world_mut().spawn()),
                );
                None
            } else {
                let tile = mode.placement_tile(tile);
                (tile.is_some()
                    || device
                        .and_then(|id| store.record(id))
                        .is_some_and(BuildSite::constrained))
                .then(|| {
                    devices_at_sites
                        .insert_full((device, tile, mode.required_site()))
                        .0
                })
            };
            needs.sort_unstable();
            needs.dedup();
            let (route, _) = routes.insert_full((installation, needs));
            for product in products.drain(..) {
                devices.producers.entry(product).or_default().insert(route);
            }
        }
        // Store compact references, even when every mode needs different
        // starting materials. Expand only the product being wired by Program.
        devices.startup = routes.into_iter().collect();
        let sites = std::cell::OnceCell::new();
        for (device, tile, anchor) in devices_at_sites {
            let machine = device.and_then(|id| store.record(id));
            let gate = if let Some(location) = anchor {
                if BuildSite::at(store, location, false).permits_installation(machine, tile) {
                    Requirement::All(Vec::new())
                } else {
                    Requirement::Fact(AccessFact::RelaxPlacement)
                }
            } else {
                sites
                    .get_or_init(|| Sites::new(store))
                    .placement(machine, tile)
            };
            devices.placement.push(gate);
        }
        devices
    }
}

fn minable_sources(
    store: &PrototypeStore,
) -> impl Iterator<Item = (Entity, &metatorio_data::MinableProperties)> {
    store
        .query::<EntityComponent>()
        .filter_map(|(r, entity)| Some((r.id(), entity.minable()?)))
        .chain(
            store
                .query::<AsteroidChunkComponent>()
                .filter_map(|(r, chunk)| Some((r.id(), chunk.minable.as_ref()?))),
        )
}

fn mining_route(
    world: &mut PrototypeWorld,
    source: Entity,
    mine: &metatorio_data::MinableProperties,
) -> Requirement {
    let entity = Requirement::Node(source);
    if mine.fluid_amount > 0.
        && let Some(fluid) = &mine.required_fluid
    {
        Requirement::All(vec![
            entity,
            Requirement::Node(world.subject_id(PrototypeGroup::Fluid, fluid)),
        ])
    } else {
        entity
    }
}

fn sources<'a>(store: &'a PrototypeStore, world: &mut PrototypeWorld) -> Sources<'a> {
    use PrototypeGroup::{Fluid, Item};
    let mut routes = Sources {
        devices: DeviceOutputs::compile(store, world),
        resource_planets: build_resource_planets(store, world),
        ..Default::default()
    };
    for (record, item) in store.query::<ItemComponent>() {
        if let Some(name) = &item.plant_result
            && let Some(plant) = store.entity(name)
            && plant.component::<PlantComponent>().is_some()
        {
            routes.relaxed_plants.push(plant.id());
            for planet in store.group(PrototypeGroup::Planet) {
                if crate::planet::seed_available_on_planet(store, item, name, Some(&planet.name)) {
                    routes
                        .resource_planets
                        .entry(plant.id())
                        .or_default()
                        .push(planet.id());
                }
            }
        }
        if !item.place_result.is_empty() {
            routes
                .placement
                .entry(world.subject_id(PrototypeGroup::Entity, &item.place_result))
                .or_default()
                .push(record.id());
        }
        // Burning, spoilage and launching all require a reachable source item.
        let mut output = |name: &str| {
            routes
                .materials
                .entry(world.subject_id(Item, name))
                .or_default()
                .push(Requirement::Node(record.id()));
        };
        if let Some(result) = fuel_burnt_result(item) {
            output(result);
        }
        if let Some(spoil) = &item.spoil_result
            && item.spoilage().is_some()
            && !spoil.is_empty()
        {
            output(spoil);
        }
        for product in item
            .rocket_launch_products
            .iter()
            .filter(|p| p.normalized_output().base > 0.)
        {
            output(&product.name);
        }
    }
    for (record, entity) in store.query::<EntityComponent>() {
        if let Some(placeable) = &entity.placeable_by {
            for name in &placeable.items {
                routes
                    .placement
                    .entry(record.id())
                    .or_default()
                    .push(world.subject_id(Item, name));
            }
        }
    }
    for (record, recipe) in store.query::<RecipeComponent>() {
        for product in recipe.results.iter().filter(|p| p.has_output()) {
            let (group, name) = product.identity();
            routes
                .recipes_by_product
                .entry(world.subject_id(group, name))
                .or_default()
                .push((record.id(), recipe));
        }
    }
    for (source, mine) in minable_sources(store) {
        for product in mine.results.iter().filter(|p| p.has_output()) {
            let (group, name) = product.identity();
            routes
                .materials
                .entry(world.subject_id(group, name))
                .or_default()
                .push(mining_route(world, source, mine));
        }
    }
    for (record, tech) in store.query::<TechnologyComponent>() {
        for effect in &tech.effects {
            let target = match effect {
                Modifier::UnlockQuality(unlock) => {
                    world.subject_id(PrototypeGroup::Quality, &unlock.quality)
                }
                Modifier::UnlockSpaceLocation(unlock) => space_node(world, &unlock.space_location),
                _ => continue,
            };
            routes
                .techs_by_unlock
                .entry(target)
                .or_default()
                .push(record.id());
        }
    }

    // Share typed, positive spawn and trigger edges with orbital production.
    // Planet inherits SpaceLocation. Flying a connection needs both endpoints.
    for (record, location) in store.query::<SpaceLocationComponent>() {
        for spawned in crate::planet::asteroid_spawns(store, &location.asteroid_spawn_definitions) {
            routes
                .generated
                .entry(spawned.id())
                .or_default()
                .push(Requirement::Node(record.id()));
        }
    }
    for (_, connection) in store.query::<SpaceConnectionComponent>() {
        for spawned in crate::planet::asteroid_spawns(store, &connection.asteroid_spawn_definitions)
        {
            routes
                .generated
                .entry(spawned.id())
                .or_default()
                .push(Requirement::All(vec![
                    Requirement::Node(space_node(world, &connection.from)),
                    Requirement::Node(space_node(world, &connection.to)),
                ]));
        }
    }
    for (record, health) in store.query::<EntityWithHealthComponent>() {
        for child in crate::planet::fragments(store, health) {
            routes
                .generated
                .entry(child.id())
                .or_default()
                .push(Requirement::Node(record.id()));
        }
    }
    // OutputToSeparatePipe boilers require the device and any filtered input.
    for (record, boiler) in store.query::<BoilerComponent>() {
        if boiler.mode() == BoilerMode::OutputToSeparatePipe
            && let Some(output) = boiler.output_fluid_box.filter.as_deref()
            && !output.is_empty()
        {
            let mut all = vec![Requirement::Node(record.id())];
            if let Some(input) = boiler.fluid_box.filter.as_deref()
                && !input.is_empty()
            {
                all.push(Requirement::Node(world.subject_id(Fluid, input)));
            }
            routes
                .materials
                .entry(world.subject_id(Fluid, output))
                .or_default()
                .push(Requirement::All(all));
        }
    }
    routes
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
fn space_node(world: &mut PrototypeWorld, name: &str) -> Entity {
    world
        .prototype(PrototypeGroup::Planet, name)
        .unwrap_or_else(|| world.subject_id(PrototypeGroup::SpaceLocation, name))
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

fn ordered(milestones: &[Entity], rules: &Program) -> Vec<usize> {
    // 依赖图本身存在环：`Any` 节点只需满足其中一支，但闭包会把两支都当作
    // 依赖，于是同一对里程碑可能互相"依赖"。不过真实的解锁链是**更短**的那
    // 条（例如 logistic→automation 直接可达，而 automation→logistic 要绕行整
    // 个星球科技树，路径长得多）。因此对每对里程碑，以最短路径（BFS 跳数）判
    // 定方向：较短的即为真实依赖，据此有向即可打破环。
    let dist = rules.distances(milestones);

    // Sort positions, retaining the caller's addresses (including duplicate
    // references) without round-tripping through prototype names.
    let mut adj = vec![Vec::new(); milestones.len()];
    let mut indeg = vec![0usize; milestones.len()];
    let distance = |from: &Entity, to: &Entity| {
        dist.get(from)
            .and_then(|m| m.get(to))
            .copied()
            .unwrap_or(usize::MAX)
    };
    for (i, a) in milestones.iter().enumerate() {
        for (j, b) in milestones.iter().enumerate().skip(i + 1) {
            let (before, after) = match distance(a, b).cmp(&distance(b, a)) {
                std::cmp::Ordering::Less => (j, i),
                std::cmp::Ordering::Greater => (i, j),
                std::cmp::Ordering::Equal => continue,
            };
            adj[before].push(after);
            indeg[after] += 1;
        }
    }

    // Stable Kahn order, followed by residual cycles in the input order.
    let mut queue: VecDeque<_> = (0..milestones.len()).filter(|&i| indeg[i] == 0).collect();
    let mut out = Vec::with_capacity(milestones.len());
    while let Some(node) = queue.pop_front() {
        out.push(node);
        for &dependent in &adj[node] {
            indeg[dependent] -= 1;
            if indeg[dependent] == 0 {
                queue.push_back(dependent);
            }
        }
    }
    out.extend((0..milestones.len()).filter(|&i| indeg[i] > 0));
    out
}

impl Sources<'_> {
    fn placement_routes(&self, node: Entity) -> Vec<Requirement> {
        self.placement
            .get(&node)
            .into_iter()
            .flatten()
            .copied()
            .map(Requirement::Node)
            .collect()
    }

    // Recipe grants control unlocks. A route to a material additionally
    // requires all of its ingredients, including a returned catalyst.
    fn append_recipe_routes(
        &self,
        world: &mut PrototypeWorld,
        node: Entity,
        any: &mut Vec<Requirement>,
    ) {
        for &(recipe_id, recipe) in self.recipes_by_product.get(&node).into_iter().flatten() {
            let mut needs = Vec::with_capacity(recipe.ingredients.len() + 1);
            needs.push(Requirement::Node(recipe_id));
            needs.extend(recipe.ingredients.iter().map(|input| {
                let (group, name) = input.identity();
                Requirement::Node(world.subject_id(group, name))
            }));
            any.push(Requirement::All(needs));
        }
    }
}

fn requirements(
    store: &PrototypeStore,
    world: &mut PrototypeWorld,
    graph: &mut Sources<'_>,
    node: Entity,
) -> Requirement {
    let Some((group, name)) = world.prototype_ref(node) else {
        // Only a reachable issuer or an explicit milestone grants a contract.
        // Electricity and heat are seeded explicitly, subject to player bans.
        return Requirement::Any(graph.devices.routes(node));
    };
    match group {
        PrototypeGroup::Technology => {
            let Some(tech) = store
                .record(node)
                .and_then(|r| r.component::<TechnologyComponent>())
            else {
                return Requirement::Any(Vec::new());
            };
            // enabled doesn't imply researched. Require real prerequisites,
            // visible research packs and any known action trigger.
            let mut all = Vec::new();
            for prereq in &tech.prerequisites {
                all.push(Requirement::Node(
                    world.subject_id(PrototypeGroup::Technology, prereq),
                ));
            }
            if let Some(unit) = &tech.unit {
                for ingredient in &unit.ingredients {
                    if let Some(item) = store.item(&ingredient.0)
                        && let Some(base) = item.component::<PrototypeBaseComponent>()
                        && !base.hidden
                    {
                        all.push(Requirement::Node(item.id()));
                    }
                }
            }
            if let Some(trigger) = &tech.research_trigger {
                all.extend(graph.trigger_requirement(store, world, trigger));
            }
            Requirement::All(all)
        }
        PrototypeGroup::Recipe => {
            if let Some(row) = store.record(node)
                && row
                    .component::<RecipeComponent>()
                    .is_some_and(|recipe| !recipe.enabled)
            {
                // Both research and fixed-recipe machines are grants.
                Requirement::Any(
                    row.recipe_unlocks()
                        .map(|r| Requirement::Node(r.id()))
                        .collect(),
                )
            } else {
                Requirement::All(Vec::new())
            }
        }
        PrototypeGroup::Item | PrototypeGroup::Fluid => {
            let mut any = graph.devices.routes(node);
            if let Some(materials) = graph.materials.remove(&node) {
                any.extend(materials);
            }
            graph.append_recipe_routes(world, node, &mut any);
            if let Some(planets) = graph.resource_planets.remove(&node) {
                any.extend(planets.into_iter().map(Requirement::Node));
            }
            Requirement::Any(any)
        }
        PrototypeGroup::AsteroidChunk | PrototypeGroup::Entity => {
            if let Some(routes) = graph.generated.remove(&node) {
                return Requirement::Any(routes);
            }
            if let Some(planets) = graph.resource_planets.remove(&node) {
                return Requirement::Any(planets.into_iter().map(Requirement::Node).collect());
            }
            // Chunks have no placement items. Even an entity with the same
            // prototype name has a separate ID and separate routes.
            Requirement::Any(graph.placement_routes(node))
        }
        PrototypeGroup::Quality if name == NORMAL_QUALITY => Requirement::All(Vec::new()),
        PrototypeGroup::Quality | PrototypeGroup::SpaceLocation | PrototypeGroup::Planet => {
            if let Some(techs) = graph.techs_by_unlock.get(&node) {
                Requirement::Any(techs.iter().copied().map(Requirement::Node).collect())
            } else if group == PrototypeGroup::Planet && name == "nauvis" {
                // Default scenario start only when no explicit unlock exists.
                Requirement::All(Vec::new())
            } else {
                Requirement::Any(Vec::new())
            }
        }
        _ => Requirement::Any(Vec::new()),
    }
}

/// Keep catalog order. Item and fluid references in partial dumps can
/// legitimately lack a prototype, but must still have distinct subjects.
fn collect_nodes(store: &PrototypeStore, world: &mut PrototypeWorld) -> AIndexSet<Entity> {
    use PrototypeGroup::{Fluid, Item};
    let mut out = AIndexSet::default();
    let mut fluids = AIndexSet::default();
    for group in [
        PrototypeGroup::Technology,
        PrototypeGroup::Recipe,
        PrototypeGroup::Entity,
        PrototypeGroup::AsteroidChunk,
        PrototypeGroup::Quality,
        PrototypeGroup::SpaceLocation,
        PrototypeGroup::Planet,
        Item,
        Fluid,
    ] {
        let nodes = if group == Fluid {
            &mut fluids
        } else {
            &mut out
        };
        nodes.extend(store.group(group).map(|record| record.id()));
    }
    for (_, item) in store.query::<ItemComponent>() {
        if let Some(result) = fuel_burnt_result(item) {
            out.insert(world.subject_id(Item, result));
        }
    }
    for (_, tile) in store.query::<TileComponent>() {
        if let Some(fluid) = &tile.fluid
            && !fluid.is_empty()
        {
            fluids.insert(world.subject_id(Fluid, fluid));
        }
    }
    for (_, recipe) in store.query::<RecipeComponent>() {
        for (group, name) in recipe
            .ingredients
            .iter()
            .map(|i| i.identity())
            .chain(recipe.results.iter().map(|p| p.identity()))
        {
            let nodes = if group == Fluid {
                &mut fluids
            } else {
                &mut out
            };
            nodes.insert(world.subject_id(group, name));
        }
    }
    out.extend(fluids);
    out.extend(
        crate::Processes::active(store)
            .resources()
            .map(|id| world.intern(Accessible::resource(id.clone()))),
    );
    out.insert(world.intern(Accessible::electricity()));
    out.insert(world.intern(Accessible::heat()));
    out
}

/// 计算可达性：正向 BFS 从根种子传播，child 可达 ⟺ 依赖声明全部满足。
pub fn compute_accessibility(
    store: &PrototypeStore,
    options: &AccessibilityOptions,
) -> Accessibility {
    build_graph(store).compute(options)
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
        assert!(result.is_accessible(&Accessible::technology("tech-base".into())));
        assert!(result.is_accessible(&Accessible::technology("tech-iron".into())));
        assert!(result.is_accessible(&Accessible::technology("tech-steel".into())));
        assert!(result.is_accessible(&Accessible::technology("tech-engine".into())));
        // 死胡同科技（前置不存在）不可达
        assert!(!result.is_accessible(&Accessible::technology("tech-void".into())));
        // steel-plate：原料 iron-plate + 机器 + 解锁科技 tech-steel 全可达 → 可达
        assert!(result.is_item_accessible("steel-plate"));
        // engine-unit：需要 tech-engine（可达）→ 可达
        assert!(result.is_item_accessible("engine-unit"));
        // 无产出配方的物品不可达
        assert!(!result.is_item_accessible("magic-item"));
        // 实体解锁：place_result 反查（机器由同名 item 放置）→ 可达
        assert!(
            result.is_accessible(&Accessible::entity("assembling-machine-1".to_string())),
            "机器实体应通过 place_result 物品可达"
        );
        // 实体解锁：placeable_by（b 分支）——rail 可达 → 实体可达；
        // magic-item 不可达 → 实体不可达
        assert!(
            result.is_accessible(&Accessible::entity("test-entity-b".to_string())),
            "placeable_by 指向可达物品时应可达"
        );
        assert!(
            !result.is_accessible(&Accessible::entity("test-entity-dead".to_string())),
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
            forced_inaccessible: [Accessible::item("iron-plate".to_string())]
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
            forced_accessible: [Accessible::item("magic-item".to_string())]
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
        assert!(result.is_accessible(&Accessible::technology("tech-void".into())));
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
            result.is_accessible(&Accessible::entity("boiler".to_string())),
            "锅炉实体应可达(enabled 配方产出 place_result 物品)"
        );
        assert!(
            result.is_accessible(&Accessible::fluid("water".to_string())),
            "水应可达"
        );
        assert!(
            result.is_accessible(&Accessible::fluid("steam".to_string())),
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
            result.is_accessible(&Accessible::entity("bioport".to_string())),
            "bioport 建筑应可达(其 place_result 物品由 enabled 配方产出)"
        );
        assert!(
            result.is_accessible(&Accessible::recipe("bioport-hidden-recipe".to_string())),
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
            Accessible::fluid("crude-oil".into()),
            Accessible::fluid("petroleum-gas".into()),
            Accessible::technology("oil-processing".into()),
            Accessible::technology("plastics".into()),
            Accessible::recipe("plastic-bar".into()),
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
        let recipe = Accessible::recipe("rail".into());
        let mut options = AccessibilityOptions::default();
        options.forced_inaccessible.insert(recipe.clone());
        let blocked = graph.compute(&options);
        options
            .forced_accessible
            .insert(Accessible::item("rail".into()));
        let supplied = graph.compute(&options);

        assert!(REACHABLE.is_accessible(&recipe));
        assert!(!blocked.is_accessible(&recipe));
        assert!(!supplied.is_accessible(&recipe));
        // 解锁科技仍有效，但没有铁轨就做不出生产科技瓶。回收环也不能自举。
        assert!(blocked.is_accessible(&Accessible::recipe("production-science-pack".into())));
        for node in [
            Accessible::item("rail".into()),
            Accessible::entity("straight-rail".into()),
            Accessible::item("production-science-pack".into()),
            Accessible::technology("mining-productivity-3".into()),
            Accessible::technology("steel-plate-productivity".into()),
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
                result.is_accessible(&Accessible::asteroid_chunk(e.to_string())),
                "基础星岩（初始轨道）应可达: {e}"
            );
        }
        // promethium 星岩：huge（深空地点生成）→ small → chunk，且碎片可采集为物品。
        assert!(
            result.is_accessible(&Accessible::entity("huge-promethium-asteroid".to_string())),
            "promethium 大星岩应可达（shattered-planet 地点）"
        );
        assert!(
            result.is_accessible(&Accessible::asteroid_chunk(
                "promethium-asteroid-chunk".to_string()
            )),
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
        locked.forced_inaccessible = [Accessible::space("shattered-planet".to_string())]
            .into_iter()
            .collect();
        let locked_result = compute_accessibility(&VANILLA, &locked);
        assert!(
            !locked_result
                .is_accessible(&Accessible::entity("huge-promethium-asteroid".to_string())),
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
            .insert(Accessible::item("automation-science-pack".into()));
        let result = compute_accessibility(&VANILLA, &options);
        assert!(result.is_item_accessible("iron-plate"));
        assert!(!result.is_item_accessible("logistic-science-pack"));

        let technologies = VANILLA.group(PrototypeGroup::Technology);
        let mut total = 0;
        let mut blocked = 0;
        for record in technologies {
            let node = Accessible::technology(record.name.clone());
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
            Accessible::item("logistic-science-pack".to_string()),
            Accessible::item("automation-science-pack".to_string()),
            Accessible::item("military-science-pack".to_string()),
        ];
        let order = milestone_order(&VANILLA, &nodes);
        let pos = |name: &str| {
            order
                .iter()
                .position(|n| n == &Accessible::item(name.to_string()))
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
