//! Immutable Factorio prototype world. The group/name index is the game
//! namespace and defines group traversal order. Components live in typed
//! columns. A retired prototype keeps its identity for diagnostics and
//! item weight derivation, but never leaks into gameplay queries.
use crate::Temperature;
use crate::generated_components::{
    BoilerComponent, CraftingMachineComponent, FluidComponent, GeneratorComponent, ItemComponent,
    ItemSubGroupComponent, PROTOTYPES, PrototypeBaseComponent, QualityComponent, RecipeComponent,
    SpentFluidSpecification, TechnologyComponent, component_by_name,
};
use crate::types::Product;
pub use metatorio_ecs::Entity as PrototypeId;
use metatorio_ecs::{Entity, World};
use serde_json::Value;
use std::{
    fmt,
    ops::Deref,
    sync::{Arc, OnceLock},
};

mod registry;
pub use registry::{Column, PrototypeSpec};
mod force;
mod projection;
pub use projection::Projection;
mod inlets;
mod unlocks;
pub use unlocks::RecipeUnlocks;
mod references;
pub use force::{ForceRules, Retired, ScriptedBeacon};

pub use crate::generated_components::prototype_groups::PrototypeGroup;
pub use metatorio_sparse::AIndexMap;

#[derive(Clone, Debug)]
pub struct PrototypeIdentity {
    pub name: String,
    pub type_: String,
    pub group: PrototypeGroup,
}

/// A concrete schema class. A derived prototype also carries the base
/// component, but retains its own class (e.g. a silo is an assembler).
pub trait PrototypeClass {
    const TYPE_NAME: &'static str;
}

/// Runtime inspection of generated components without a global value enum.
pub trait Inspectable: std::any::Any + fmt::Debug + Send + Sync {}
impl<T: std::any::Any + fmt::Debug + Send + Sync> Inspectable for T {}

/// A cheap borrow of one prototype, never a second copy of its components.
#[derive(Clone, Copy)]
pub struct PrototypeRecord<'a> {
    world: &'a World,
    id: Entity,
}
impl fmt::Debug for PrototypeRecord<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.identity().fmt(f)
    }
}
impl Deref for PrototypeRecord<'_> {
    type Target = PrototypeIdentity;
    fn deref(&self) -> &Self::Target {
        self.identity()
    }
}
impl<'a> PrototypeRecord<'a> {
    pub fn id(self) -> Entity {
        self.id
    }
    pub fn identity(self) -> &'a PrototypeIdentity {
        self.component_required()
    }
    /// Use only when subclasses have different semantics. Use
    /// [Self::component] for a capability shared through inheritance.
    pub fn is_exact<T: PrototypeClass>(self) -> bool {
        self.type_ == T::TYPE_NAME
    }
    pub fn has(self, name: &str) -> bool {
        self.get(name).is_some()
    }
    /// Inspection by generated component name. Typed clients, including
    /// extension authors, can skip the string dispatch altogether.
    pub fn get(self, name: &str) -> Option<&'a dyn Inspectable> {
        component_by_name(self.world, self.id, name)
    }
    pub fn component<T: Send + Sync + 'static>(self) -> Option<&'a T> {
        if let Some(read) = self.world.try_reader::<T>() {
            return read(self.id);
        }
        self.world
            .get::<Attached<T>>(self.id)
            .map(|value| value.0.as_ref())
    }
    #[track_caller]
    pub fn component_required<T: Send + Sync + 'static>(self) -> &'a T {
        self.component()
            .unwrap_or_else(|| panic!("原型 {:?} 缺少组件 {}", self.id, std::any::type_name::<T>()))
    }

    /// Only look up a source when needed. A missing subgroup does not
    /// invalidate the prototype's explicit order, or vice versa.
    fn order_with<'b>(
        self,
        source: impl FnOnce() -> Option<PrototypeRecord<'b>>,
    ) -> (Option<String>, String) {
        let base = self.component::<PrototypeBaseComponent>();
        let mut subgroup = base.and_then(|b| b.subgroup.clone());
        let mut order = base.map(|b| b.order.clone()).unwrap_or_default();
        if (subgroup.is_none() || order.is_empty())
            && let Some(other) =
                source().and_then(PrototypeRecord::component::<PrototypeBaseComponent>)
        {
            if subgroup.is_none() {
                subgroup.clone_from(&other.subgroup);
            }
            if order.is_empty() {
                order.clone_from(&other.order);
            }
        }
        (subgroup, order)
    }
}

#[derive(Clone, Debug)]
pub struct SciencePack;
#[derive(Clone, Debug)]
pub struct FluidTemperatures(pub Vec<Temperature>);
/// A borrowed index over temperature components, including fluids
/// mentioned only in a partial dump. No cloned table on inspection.
#[derive(Clone, Copy)]
pub struct TemperatureTable<'a>(&'a PrototypeCatalog);
impl<'a> TemperatureTable<'a> {
    pub fn get(self, name: &str) -> Option<&'a Vec<Temperature>> {
        let id = self.0.find(PrototypeGroup::Fluid, name)?;
        Some(&self.0.world.get::<FluidTemperatures>(id)?.0)
    }
    pub fn iter(self) -> impl Iterator<Item = (&'a str, &'a Vec<Temperature>)> {
        let world = &self.0.world;
        let identity = world.reader::<PrototypeIdentity>();
        world.iter::<FluidTemperatures>().map(move |(id, t)| {
            let name = &identity(id).expect("temperature owner").name;
            (name.as_str(), &t.0)
        })
    }
}
impl fmt::Debug for TemperatureTable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}
impl std::ops::Index<&str> for TemperatureTable<'_> {
    type Output = Vec<Temperature>;
    fn index(&self, name: &str) -> &Self::Output {
        self.get(name).expect("no temperatures for fluid")
    }
}

/// The Factorio schema requires a slot count. In legacy extracts a missing
/// field needs to stay distinguishable from an explicit zero.
#[derive(Clone, Debug)]
pub struct MissingBeaconSlots;

/// 加载失败汇总（不 panic：收集全部失败，由调用方决定处理）。
#[derive(Debug, Clone)]
pub struct LoadError {
    /// 失败的 (type_, name, 组件名 + 错误信息)。
    pub failures: Vec<(String, String, String)>,
    /// 尝试反序列化的原型总数。
    pub total: usize,
    /// 成功数。
    pub succeeded: usize,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "原型加载失败 {}/{}：\n{}",
            self.failures.len(),
            self.total,
            self.failures
                .iter()
                .map(|(t, n, e)| format!("  {t}/{n}: {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

impl std::error::Error for LoadError {}

impl Product {
    pub fn identity(&self) -> (PrototypeGroup, &str) {
        match self {
            Self::Item(item) => (PrototypeGroup::Item, &item.name),
            Self::Fluid(fluid) => (PrototypeGroup::Fluid, &fluid.name),
        }
    }
}

impl crate::types::Ingredient {
    pub fn identity(&self) -> (PrototypeGroup, &str) {
        match self {
            Self::Item(item) => (PrototypeGroup::Item, &item.name),
            Self::Fluid(fluid) => (PrototypeGroup::Fluid, &fluid.name),
        }
    }
}

/// 排序信息：大组 → 小组 → 组内条目名（大组/小组/条目均按 order 排序）。
///
/// 用于选择器渲染：大组分 tab，每个小组渲染完换行（参考原始 get_order_info）。
pub type OrderInfo = AIndexMap<String, AIndexMap<String, Vec<String>>>;

/// 反查索引：条目名 → (大组索引, 小组索引, 条目索引)。
///
/// 用于按顺序渲染配方预览中的原料和产物（参考原始 get_reverse_order_info）。
pub type ReverseOrderInfo = AIndexMap<String, (usize, usize, usize)>;

/// Clones share one sealed set of columns and their lazily built query indexes.
#[derive(Clone, Default)]
pub struct PrototypeStore(Arc<PrototypeCatalog>);
impl fmt::Debug for PrototypeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrototypeStore")
            .field("records", &self.len())
            .field("profile", &self.profile_id())
            .finish_non_exhaustive()
    }
}
impl Deref for PrototypeStore {
    type Target = PrototypeCatalog;
    fn deref(&self) -> &PrototypeCatalog {
        &self.0
    }
}

/// Members preserve dump order. Counts are maintained while sealing
/// the catalog, so listing loaded contexts never scans their components.
#[derive(Default)]
struct Namespace {
    ids: AIndexMap<String, Entity>,
    hidden: usize,
}
#[derive(Default)]
pub struct PrototypeCatalog {
    world: World,
    derived: projection::Projections,
    // Lazily allocated. This owner is not a prototype or a record of
    // any group. Even a completely empty catalog can carry metadata.
    resources: Option<Entity>,
    index: Arc<AIndexMap<PrototypeGroup, Namespace>>,
    profile: Option<crate::profile::ProfileId>,
    pub(crate) weight_constants: crate::item_weight::WeightConstants,
    references: references::References,
    order_info: OnceLock<AIndexMap<PrototypeGroup, OrderInfo>>,
    reverse_order_info: OnceLock<AIndexMap<PrototypeGroup, ReverseOrderInfo>>,
    quality_order: OnceLock<Vec<String>>,
    technology_dependents: OnceLock<AIndexMap<String, Vec<String>>>,
}

/// A local extension can define and register a new component type without
/// changing the Factorio schema. Foreign crates cannot implement this for
/// the game's original component types.
pub trait Annotation: Send + Sync + 'static {}

// An extension only supplies an immutable annotation. It need not implement
// Clone to participate in snapshots of the underlying World.
struct Attached<T>(Arc<T>);
// Separate the column type so a sparse record query never yields the
// catalog owner, even if both scopes use the same annotation type.
struct OnCatalog<T>(T);
impl<T> Clone for Attached<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

pub struct CatalogBuilder<'a> {
    catalog: &'a mut PrototypeCatalog,
    source: &'a Value,
    rules: Option<&'a crate::profile::Profile>,
}
impl CatalogBuilder<'_> {
    pub fn catalog(&self) -> &PrototypeCatalog {
        self.catalog
    }

    /// The supplied dump, including extra mod fields not in the Factorio
    /// schema. Only available before publication. Use catalog() for the
    /// effective, adapted game data and rules() for checked selections.
    pub fn source(&self) -> &Value {
        self.source
    }

    pub fn rules(&self) -> Option<&crate::profile::Profile> {
        self.rules
    }

    /// Publish one immutable value for the whole catalog. Later import
    /// passes can read it through [PrototypeCatalog::resource]. Like
    /// per-record annotations, this state is recomputed on each import.
    pub fn attach_resource<T: Annotation>(&mut self, value: T) -> Result<(), String> {
        let c = &mut self.catalog;
        let owner = *c.resources.get_or_insert_with(|| c.world.spawn());
        if c.world.get::<Attached<OnCatalog<T>>>(owner).is_some() {
            return Err(format!(
                "原型目录重复指定资源 {}",
                std::any::type_name::<T>()
            ));
        }
        c.world.insert(owner, Attached(Arc::new(OnCatalog(value))));
        Ok(())
    }

    pub fn attach<T: Annotation>(&mut self, id: Entity, value: T) -> Result<(), String> {
        let Some(record) = self.catalog.record(id) else {
            return Err("原型实体不属于当前可用目录".into());
        };
        if record.component::<T>().is_some() {
            return Err(format!(
                "原型 {} 重复指定组件 {}",
                record.name,
                std::any::type_name::<T>()
            ));
        }
        self.catalog.world.insert(id, Attached(Arc::new(value)));
        Ok(())
    }
}

/// Name lookup for a fork of the sealed prototype world. The directory
/// shares only immutable identities. It cannot pin the catalog’s projections.
#[derive(Clone)]
pub struct PrototypeNames(Arc<AIndexMap<PrototypeGroup, Namespace>>);

impl PrototypeNames {
    pub fn find(&self, group: PrototypeGroup, name: &str) -> Option<Entity> {
        self.0.get(&group)?.ids.get(name).copied()
    }
}

impl PrototypeStore {
    /// Start a derived calculation with the exact same live prototype IDs.
    /// In particular the fork does not retain the store or its lazy indexes.
    pub fn fork(&self) -> (World, PrototypeNames) {
        (self.world.fork_paged(), PrototypeNames(self.index.clone()))
    }

    /// Derive a project catalog with one replaced annotation. Retain prototype
    /// IDs and share component pages, but never reuse a projection whose
    /// dependencies may include the old annotation. The base stays sealed.
    pub fn with_resource<T: Annotation>(&self, value: T) -> Self {
        let mut world = self.world.fork_paged();
        let owner = self.resources.unwrap_or_else(|| world.spawn());
        world.insert(owner, Attached(Arc::new(OnCatalog(value))));
        Self(Arc::new(PrototypeCatalog {
            world,
            resources: Some(owner),
            index: self.index.clone(),
            profile: self.profile.clone(),
            weight_constants: self.weight_constants.clone(),
            references: self.references.clone(),
            ..Default::default()
        }))
    }

    /// Non-owning identity for indexes derived from this sealed catalog.
    /// Cloned stores share offsets. Rebuilding from identical input does not
    /// make an earlier projection's offsets valid in the new catalog.
    pub fn snapshot_id(&self) -> metatorio_ecs::SnapshotId {
        self.world.snapshot_id()
    }

    pub fn load(dump: &Value) -> Result<Self, LoadError> {
        Self::load_with(dump, |_| Ok(()))
    }
    /// Complete every pass before publishing the world. No reader can
    /// observe partial work or mutate coefficients used by an active job.
    pub fn load_with(
        dump: &Value,
        decorate: impl FnOnce(&mut CatalogBuilder<'_>) -> Result<(), String>,
    ) -> Result<Self, LoadError> {
        let (mut catalog, rules) = PrototypeCatalog::decode(dump)?;
        let mut builder = CatalogBuilder {
            catalog: &mut catalog,
            source: dump,
            rules: rules.as_ref(),
        };
        decorate(&mut builder).map_err(|e| LoadError {
            total: 1,
            succeeded: 0,
            failures: vec![("extension".into(), "catalog".into(), e)],
        })?;
        Ok(Self(Arc::new(catalog)))
    }
}

impl PrototypeCatalog {
    pub fn resource<T: Annotation>(&self) -> Option<&T> {
        let Attached(value) = self.world.get::<Attached<OnCatalog<T>>>(self.resources?)?;
        Some(&value.0)
    }

    fn intern(&mut self, group: PrototypeGroup, name: &str, type_: &str) -> Entity {
        let slot = &mut Arc::get_mut(&mut self.index)
            .expect("only a sealed catalog shares the directory")
            .entry(group)
            .or_default()
            .ids;
        if let Some(id) = slot.get(name) {
            return *id;
        }
        let id = self.world.spawn();
        self.world.insert(
            id,
            PrototypeIdentity {
                name: name.into(),
                group,
                type_: type_.into(),
            },
        );
        slot.insert(name.to_owned(), id);
        id
    }
    fn find(&self, group: PrototypeGroup, name: &str) -> Option<Entity> {
        self.index.get(&group)?.ids.get(name).copied()
    }
    fn retire(&mut self, id: Entity, reason: Retired) {
        if self.world.insert(id, reason).is_none() {
            let group = self.borrow(id).group;
            Arc::get_mut(&mut self.index)
                .expect("only a sealed catalog shares the directory")
                .get_mut(&group)
                .expect("interned group")
                .hidden += 1;
        }
    }
    fn visible(&self, id: Entity) -> bool {
        self.world.get::<Retired>(id).is_none()
    }
    fn borrow(&self, id: Entity) -> PrototypeRecord<'_> {
        PrototypeRecord {
            world: &self.world,
            id,
        }
    }
    pub fn record(&self, id: Entity) -> Option<PrototypeRecord<'_>> {
        (self.resources != Some(id) && self.world.contains(id) && self.visible(id))
            .then(|| self.borrow(id))
    }
    pub fn get(&self, group: PrototypeGroup, name: &str) -> Option<PrototypeRecord<'_>> {
        let ns = self.index.get(&group)?;
        let id = *ns.ids.get(name)?;
        (ns.hidden == 0 || self.visible(id)).then(|| self.borrow(id))
    }
    pub fn entity(&self, name: &str) -> Option<PrototypeRecord<'_>> {
        self.get(PrototypeGroup::Entity, name)
    }
    pub fn item(&self, name: &str) -> Option<PrototypeRecord<'_>> {
        self.get(PrototypeGroup::Item, name)
    }
    /// A fixed inlet is a direct lookup. For an open inlet use the same
    /// visible records and catalogue order as the loader and planners.
    pub fn matching_fluids<'a>(
        &'a self,
        filter: Option<&str>,
    ) -> impl Iterator<Item = (&'a str, &'a FluidComponent)> + use<'a> {
        let fixed = filter.and_then(|id| self.get(PrototypeGroup::Fluid, id));
        let all = filter.is_none().then(|| self.group(PrototypeGroup::Fluid));
        fixed
            .into_iter()
            .chain(all.into_iter().flatten())
            .filter_map(|r| Some((r.identity().name.as_str(), r.component()?)))
    }
    pub fn group(&self, group: PrototypeGroup) -> impl Iterator<Item = PrototypeRecord<'_>> {
        let retired = self.world.reader::<Retired>();
        let ns = self.index.get(&group);
        let all_visible = ns.is_none_or(|n| n.hidden == 0);
        ns.into_iter()
            .flat_map(|n| n.ids.values())
            .copied()
            .filter(move |&id| all_visible || retired(id).is_none())
            .map(|id| self.borrow(id))
    }
    pub fn groups(&self) -> impl Iterator<Item = (PrototypeGroup, usize)> + '_ {
        self.index.iter().filter_map(|(&g, ns)| {
            let count = ns.ids.len() - ns.hidden;
            (count != 0).then_some((g, count))
        })
    }
    /// Sparse iteration over built-in components or extension annotations,
    /// as returned by `PrototypeRecord::component`. Use group() for stable UI order.
    pub fn query<T: Send + Sync + 'static>(
        &self,
    ) -> impl Iterator<Item = (PrototypeRecord<'_>, &T)> {
        let retired = self.world.reader::<Retired>();
        self.world
            .iter::<T>()
            .chain(
                self.world
                    .iter::<Attached<T>>()
                    .map(|(id, value)| (id, value.0.as_ref())),
            )
            .filter(move |(id, _)| retired(*id).is_none())
            .map(|(id, v)| (self.borrow(id), v))
    }
    pub(crate) fn weight_recipes(&self) -> impl Iterator<Item = PrototypeRecord<'_>> {
        self.index
            .get(&PrototypeGroup::Recipe)
            .into_iter()
            .flat_map(|m| m.ids.values())
            .map(|&id| self.borrow(id))
    }
    pub fn beacon_slots_missing(&self, name: &str) -> bool {
        self.entity(name)
            .is_some_and(|r| r.component::<MissingBeaconSlots>().is_some())
    }
    pub fn is_science_pack(&self, name: &str) -> bool {
        self.item(name)
            .is_some_and(|r| r.component::<SciencePack>().is_some())
    }
    pub fn science_pack_names(&self) -> impl Iterator<Item = &str> {
        self.query::<SciencePack>()
            .map(|(r, _)| r.identity().name.as_str())
    }
    /// 精简 dump 可能只保留排放或吸收字典，省略污染物原型表。
    /// 名称已知不代表当前工厂一定有对应的非零流量。
    pub fn knows_pollutant(&self, name: &str) -> bool {
        !name.trim().is_empty()
            && (self.get(PrototypeGroup::AirbornePollutant, name).is_some()
                || self.references.pollutants.contains(name))
    }
    /// 精简 dump 的物品或燃烧器仍可声明燃料类别。这里只检查名称，
    /// 不改变供需端口各自的类别顺序，也不判断它们能否配对。
    pub fn knows_fuel_category(&self, name: &str) -> bool {
        !name.trim().is_empty()
            && (self.get(PrototypeGroup::FuelCategory, name).is_some()
                || self.references.fuel_categories.contains(name))
    }

    /// 从游戏 dump（data-raw-dump.json 的顶层对象）加载。
    ///
    /// 遍历 `PROTOTYPES` 的关注键，每个原型按组件清单反序列化，
    /// 推导聚合标签，按 `(group, name)` 合并（同键重复时组件并集，罕见）。
    /// 任一原型反序列化失败 → 返回 [`LoadError`]（含全部失败明细）。
    ///
    /// 加载前先做 [`crate::adapt::normalize_dump`]，迁移历史字段到当前 schema。
    /// 只有检测到旧字段时才克隆并改写，当前版本的 dump 直接复用。
    fn decode(dump: &Value) -> Result<(Self, Option<crate::profile::Profile>), LoadError> {
        let (rules, projection) = crate::profile::checked_projection(dump)
            .map_err(|message| LoadError {
                failures: vec![("profile".into(), "projection".into(), message)],
                total: 1,
                succeeded: 0,
            })?
            .unzip();
        let mut normalized;
        let dump = if crate::adapt::needs_adaptation(dump) {
            normalized = dump.clone();
            crate::adapt::normalize_dump(&mut normalized);
            &normalized
        } else {
            dump
        };
        // EntityPrototype.collision_mask 省略时按实体类型取 utility constants；
        // 显式 layers = {} 必须保留，不能被默认掩码覆盖。
        let default_collision_masks: std::collections::BTreeMap<
            String,
            crate::CollisionMaskConnector,
        > = dump
            .get("utility-constants")
            .and_then(Value::as_object)
            .and_then(|constants| constants.values().next())
            .and_then(|constants| constants.get("default_collision_masks"))
            .and_then(|masks| serde_json::from_value(masks.clone()).ok())
            .unwrap_or_default();
        let mut result = Self {
            world: World::packed(),
            profile: projection.as_ref().map(|p| p.id),
            weight_constants: crate::item_weight::WeightConstants::from_dump(dump),
            ..Self::default()
        };
        let mut failures: Vec<(String, String, String)> = Vec::new();
        let mut total = 0usize;

        for spec in PROTOTYPES {
            let typename = &spec.name;
            let group = spec.group;
            let entries = dump.get(*typename).and_then(Value::as_object);
            // Projection saves already-normalized recipes. Decode them with
            // exactly the same components and diagnostics as active recipes.
            let retired = projection
                .as_ref()
                .filter(|_| group == PrototypeGroup::Recipe)
                .map(|profile| profile.retired);
            let visible = entries.into_iter().flatten().map(|entry| (entry, false));
            let archived = retired.into_iter().flatten().map(|entry| (entry, true));
            for ((name, value), retired) in visible.chain(archived) {
                total += 1;
                // A duplicate group/name reuses the original identity. Only
                // components supplied by the later definition are overwritten.
                let id = result.intern(group, name, typename);
                for column in spec.columns {
                    let component = column.name;
                    if let Err(e) = (column.decode)(&mut result.world, id, value) {
                        failures.push((
                            (*typename).into(),
                            name.clone(),
                            format!("{component}: {e}"),
                        ));
                        break;
                    }
                }
                if group == PrototypeGroup::Entity {
                    if let Some(entity) = result.world.get_mut::<crate::EntityComponent>(id)
                        && entity.collision_mask.is_none()
                    {
                        entity.collision_mask = default_collision_masks.get(*typename).cloned();
                    }
                }
                if group == PrototypeGroup::Item
                    && let Some(item) = result.world.get_mut::<ItemComponent>(id)
                    && item.spoil_ticks.unwrap_or_default() == 0
                {
                    item.spoil_result = None;
                }
                if *typename == crate::BeaconComponent::TYPE_NAME
                    && value.get("module_slots").is_none()
                {
                    result.world.insert(id, MissingBeaconSlots);
                }
                if retired {
                    result.retire(id, Retired::Disabled);
                }
            }
        }
        if !failures.is_empty() {
            return Err(LoadError {
                succeeded: total - failures.len(),
                failures,
                total,
            });
        }
        if let Some(profile) = projection {
            result.install_force(profile).map_err(|message| LoadError {
                total,
                succeeded: total.saturating_sub(1),
                failures: vec![("profile".into(), "projection".into(), message)],
            })?;
        }
        result.references = references::collect(&result);
        result.derive_science();
        result.derive_recipe_unlocks();
        result.derive_recipe_inlets();
        for (name, weight) in crate::item_weight::calculate(&result) {
            if let Some(id) = result.find(PrototypeGroup::Item, &name) {
                result.world.insert(id, weight);
            }
        }
        for (name, temperatures) in result.collect_temperatures() {
            // A partial dump can reference an absent fluid. Keep the
            // temperature evidence without making this a real fluid.
            let id = match result.find(PrototypeGroup::Fluid, &name) {
                Some(id) => id,
                None => {
                    let id = result.intern(PrototypeGroup::Fluid, &name, "fluid");
                    result.retire(id, Retired::ReferenceOnly);
                    id
                }
            };
            result.world.insert(id, FluidTemperatures(temperatures));
        }
        Ok((result, rules))
    }

    fn derive_science(&mut self) {
        let mut names = std::collections::BTreeSet::new();
        for (_, lab) in self.query::<crate::LabComponent>() {
            names.extend(lab.inputs.iter().cloned());
        }
        for (_, tech) in self.query::<TechnologyComponent>() {
            if let Some(unit) = &tech.unit {
                names.extend(unit.ingredients.iter().map(|i| i.0.clone()));
            }
        }
        for name in names {
            if let Some(item) = self.item(&name) {
                self.world.insert(item.id(), SciencePack);
            }
        }
    }

    /// 惰性派生：每组的排序信息（大组 → 小组 → 条目，均按 order 排序）。
    pub fn order_info(&self) -> &AIndexMap<PrototypeGroup, OrderInfo> {
        self.order_info.get_or_init(|| {
            let mut out: AIndexMap<PrototypeGroup, OrderInfo> = AIndexMap::default();
            for (group, _) in self.groups() {
                out.insert(group, self.build_order_info(group));
            }
            out
        })
    }

    /// 惰性派生：每组的反查索引（条目名 → (大组, 小组, 条目) 三层索引）。
    pub fn reverse_order_info(&self) -> &AIndexMap<PrototypeGroup, ReverseOrderInfo> {
        self.reverse_order_info.get_or_init(|| {
            let mut out: AIndexMap<PrototypeGroup, ReverseOrderInfo> = AIndexMap::default();
            for (group, order) in self.order_info() {
                let mut rev: ReverseOrderInfo = AIndexMap::default();
                for (gi, (_, subgroups)) in order.iter().enumerate() {
                    for (si, (_, items)) in subgroups.iter().enumerate() {
                        for (ii, name) in items.iter().enumerate() {
                            rev.insert(name.clone(), (gi, si, ii));
                        }
                    }
                }
                out.insert(*group, rev);
            }
            out
        })
    }

    /// RecipePrototype.main_product names an actual output. Empty explicitly
    /// disables inheritance, even for a single result. A name shared by both
    /// kinds of result cannot identify a unique source for a missing field.
    pub fn recipe_product(&self, recipe: &RecipeComponent) -> Option<PrototypeRecord<'_>> {
        let (group, name) = match recipe.main_product.as_deref() {
            Some("") => return None,
            Some(main) => {
                let mut matches = recipe
                    .results
                    .iter()
                    .map(Product::identity)
                    .filter(|(_, name)| *name == main);
                let first = matches.next()?;
                if matches.any(|other| other != first) {
                    return None;
                }
                first
            }
            None => {
                let [only] = recipe.results.as_slice() else {
                    return None;
                };
                only.identity()
            }
        };
        self.get(group, name)
    }

    /// Menu ordering and the tie-break between cargo-weight recipes must
    /// resolve each explicitly supplied field independently.
    pub(crate) fn recipe_order(&self, record: PrototypeRecord<'_>) -> (Option<String>, String) {
        record.order_with(|| self.recipe_product(record.component::<RecipeComponent>()?))
    }

    /// 构建某组的排序信息（参考原始 get_order_info 的三层结构）。
    fn build_order_info(&self, group: PrototypeGroup) -> OrderInfo {
        // 小组 → 大组 映射、小组 order、大组 order（原型数据）
        let mut subgroup_group: AIndexMap<String, String> = AIndexMap::default();
        let mut subgroup_order: AIndexMap<String, String> = AIndexMap::default();
        {
            for r in self.group(PrototypeGroup::ItemSubgroup) {
                let name = &r.name;
                let group_name = r
                    .component::<ItemSubGroupComponent>()
                    .map(|c| c.group.clone())
                    .unwrap_or_default();
                let order = r
                    .component::<PrototypeBaseComponent>()
                    .map(|b| b.order.clone())
                    .unwrap_or_default();
                subgroup_group.insert(name.clone(), group_name);
                subgroup_order.insert(name.clone(), order);
            }
        }
        let mut group_order: AIndexMap<String, String> = AIndexMap::default();
        {
            for r in self.group(PrototypeGroup::ItemGroup) {
                let name = &r.name;
                let order = r
                    .component::<PrototypeBaseComponent>()
                    .map(|b| b.order.clone())
                    .unwrap_or_default();
                group_order.insert(name.clone(), order);
            }
        }

        // 条目分组：大组 → 小组 → Vec<(order, name)>
        // order/subgroup 缺失时逐字段派生：
        // - recipe：从主产物或唯一产物对应的 item/fluid 派生
        // - entity：从 place_result 指向该实体的 item 派生
        let other = "other".to_string();
        let place_result_map: Option<AIndexMap<String, String>> = if group == PrototypeGroup::Entity
        {
            Some(
                self.group(PrototypeGroup::Item)
                    .filter_map(|record| {
                        let place = record.component::<ItemComponent>()?.place_result.clone();
                        (!place.is_empty()).then_some((place, record.name.clone()))
                    })
                    .collect(),
            )
        } else {
            None
        };
        let mut grouped: AIndexMap<String, AIndexMap<String, Vec<(String, String)>>> =
            AIndexMap::default();
        {
            for r in self.group(group) {
                let name = &r.name;
                let (subgroup, order) = if group == PrototypeGroup::Recipe {
                    self.recipe_order(r)
                } else {
                    r.order_with(|| self.item(place_result_map.as_ref()?.get(name)?))
                };
                let (g, sg) = match &subgroup {
                    Some(sg_name) => (
                        subgroup_group
                            .get(sg_name)
                            .cloned()
                            .unwrap_or_else(|| other.clone()),
                        sg_name.clone(),
                    ),
                    None => (other.clone(), String::new()),
                };
                grouped
                    .entry(g)
                    .or_default()
                    .entry(sg)
                    .or_default()
                    .push((order, name.clone()));
            }
        }

        // 排序输出：大组按 order、小组按 order、条目按 (order, name)
        // （无 order 记录的组排最前，与原始 Option 比较一致）
        let mut out: OrderInfo = AIndexMap::default();
        let mut group_keys: Vec<String> = grouped.keys().cloned().collect();
        group_keys.sort_by(|a, b| group_order.get(a).cmp(&group_order.get(b)));
        for gk in group_keys {
            let subgroups = &grouped[&gk];
            let mut sg_keys: Vec<String> = subgroups.keys().cloned().collect();
            sg_keys.sort_by(|a, b| subgroup_order.get(a).cmp(&subgroup_order.get(b)));
            let mut sg_map: AIndexMap<String, Vec<String>> = AIndexMap::default();
            for sk in sg_keys {
                let mut items = subgroups[&sk].clone();
                items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                sg_map.insert(sk, items.into_iter().map(|(_, n)| n).collect());
            }
            out.insert(gk, sg_map);
        }
        out
    }

    /// 按 next 链排列的品质名列表（0 = normal）。
    ///
    /// 品质等级 ↔ 名字的稳定映射（品质原型加载后不可变），供
    /// 品质分布计算与品质倍率查询复用——避免每次调用重复排序。
    pub fn quality_order(&self) -> &[String] {
        self.quality_order.get_or_init(|| {
            let qualities = self.index.get(&PrototypeGroup::Quality).map(|ns| &ns.ids);
            let Some(qualities) = qualities else {
                return Vec::new();
            };
            // name → next 链映射（品质等级顺序由 next 链定义，非 order）
            let next_of: AIndexMap<String, String> = qualities
                .iter()
                .filter_map(|(name, &id)| {
                    self.borrow(id)
                        .component::<QualityComponent>()
                        .and_then(|q| q.next.clone())
                        .map(|next| (name.clone(), next))
                })
                .collect();
            // 链头：内置 "normal"；否则第一个不是任何 next 目标的品质
            let head = qualities
                .keys()
                .find(|n| *n == "normal")
                .cloned()
                .or_else(|| {
                    qualities
                        .keys()
                        .find(|n| !next_of.values().any(|v| v == *n))
                        .cloned()
                });
            let Some(mut current) = head else {
                return Vec::new();
            };
            let mut order = Vec::new();
            let mut visited: std::collections::HashSet<String> = Default::default();
            // 部分导出可能只保留一段 next 链。悬空引用不能凭空解锁品质。
            while qualities.contains_key(&current) && visited.insert(current.clone()) {
                order.push(current.clone());
                match next_of.get(&current) {
                    Some(next) => current = next.clone(),
                    None => break,
                }
            }
            order
        })
    }

    /// Factorio resolves an omitted spent temperature as zero, then
    /// clamps to the outlet fluid. This differs from a recipe product.
    /// Keep the raw grade when a partial dump has no usable fluid range.
    pub fn spent_fluid_temperature(&self, spent: &SpentFluidSpecification) -> f64 {
        self.get(PrototypeGroup::Fluid, &spent.name)
            .and_then(PrototypeRecord::component::<FluidComponent>)
            .filter(|f| f.default_temperature <= f.max_temperature())
            .map_or(spent.temperature, |fluid| {
                spent
                    .temperature
                    .clamp(fluid.default_temperature, fluid.max_temperature())
            })
    }

    /// An unfiltered inlet can draw any compatible fluid. Collect the possible
    /// outputs once in the temperature index, never in the pricing loop.
    fn visit_spent_temperatures<'a>(
        &'a self,
        filter: Option<&str>,
        effective: impl Fn(&'a FluidComponent) -> Option<&'a SpentFluidSpecification>,
        mut include: impl FnMut(&str, f64),
    ) {
        for (_, fluid) in self.matching_fluids(filter) {
            if let Some(spent) = effective(fluid) {
                include(&spent.name, self.spent_fluid_temperature(spent));
            }
        }
    }

    /// 流体的可用温度表：流体名 → 排序去重的温度集合。
    ///
    /// 收集点（报告制）：
    /// ① 配方的流体温度——**输入**（ingredient）的 temperature / minimum_temperature
    ///    / maximum_temperature（下游配方真正接受的温度区间上下界，heat-fluid-inside
    ///    的锅炉要加热对齐的目标；区间内部的点永远不如边界划算）与**产物**（result）
    ///    的 temperature；
    /// ② 机器及流体能量源的输入温度限制、废液出口温度以及 Boiler.target_temperature；
    /// ③ 流体自身的默认温度与最高温度。
    /// 调用方可据此构造温度区间子类型或显式候选流；仓库本身不展开决策。
    fn collect_temperatures(&self) -> AIndexMap<String, Vec<Temperature>> {
        let mut out: AIndexMap<String, Vec<Temperature>> = AIndexMap::default();
        let add = |out: &mut AIndexMap<String, Vec<Temperature>>, name: &str, temp: f64| {
            let t = Temperature::new(temp).expect("finite prototype temperature");
            if let Some(list) = out.get_mut(name) {
                if !list.contains(&t) {
                    list.push(t);
                }
            } else {
                out.insert(name.to_string(), vec![t]);
            }
        };
        let add_bounds = |out: &mut AIndexMap<String, Vec<Temperature>>,
                          box_: &crate::generated_components::FluidBox,
                          minimum: Option<f64>,
                          maximum: Option<f64>| {
            if minimum.is_none() && maximum.is_none() {
                return;
            }
            for (name, fluid) in self.matching_fluids(box_.filter()) {
                let [lo, hi] = fluid.input_bounds(minimum, maximum);
                if lo <= hi {
                    if minimum.is_some() {
                        add(out, name, lo);
                    }
                    if maximum.is_some() {
                        add(out, name, hi);
                    }
                }
            }
        };
        // 收集点 1：配方的流体温度——输入区间上下界（ingredient）+ 产物温度（result）
        for record in self.group(PrototypeGroup::Recipe) {
            if let Some(recipe) = record.component::<RecipeComponent>() {
                let Ok(inlets) = record.recipe_inlets() else {
                    continue;
                };
                let fluids = recipe
                    .ingredients
                    .iter()
                    .filter_map(|ingredient| match ingredient {
                        crate::types::Ingredient::Fluid(fluid) => Some(fluid),
                        crate::types::Ingredient::Item(_) => None,
                    });
                for (fluid, &[lo, hi]) in fluids.zip(inlets) {
                    if fluid.temperature.is_some() || fluid.minimum_temperature.is_some() {
                        add(&mut out, &fluid.name, lo.degrees());
                    }
                    if fluid.temperature.is_none() && fluid.maximum_temperature.is_some() {
                        add(&mut out, &fluid.name, hi.degrees());
                    }
                }
                for result in &recipe.results {
                    if let crate::types::Product::Fluid(f) = result
                        && let Some(t) = f.temperature
                    {
                        add(&mut out, &f.name, t);
                    }
                }
            }
        }
        // Collect possible control settings, not proof of local supply.
        // Mines and harvested plants share the minable product format.
        let plants: std::collections::HashSet<&str> = self
            .group(PrototypeGroup::Item)
            .filter_map(|r| r.component::<ItemComponent>()?.plant_result.as_deref())
            .collect();
        for record in self.group(PrototypeGroup::Entity) {
            if let Some(minable) = record
                .component::<crate::EntityComponent>()
                .and_then(crate::EntityComponent::minable)
            {
                let mined = minable.mining_time > 0.
                    && record
                        .component::<crate::ResourceEntityComponent>()
                        .is_some();
                let harvested = plants.contains(record.name.as_str())
                    && record
                        .component::<crate::PlantComponent>()
                        .is_some_and(|plant| plant.growth_ticks > 0);
                if mined || harvested {
                    for product in &minable.results {
                        if let Product::Fluid(f) = product
                            && let Some(t) = f.temperature
                            && f.normalized_output().base > 0.
                            && self
                                .get(PrototypeGroup::Fluid, &f.name)
                                .and_then(|r| r.component::<FluidComponent>())
                                .is_some_and(|fluid| {
                                    (fluid.default_temperature..=fluid.max_temperature())
                                        .contains(&t)
                                })
                        {
                            add(&mut out, &f.name, t);
                        }
                    }
                }
            }
            // 2.1.22 的消费者输入温度筛选（不再位于 FluidBox）。
            if let Some(b) = record.component::<BoilerComponent>() {
                add_bounds(
                    &mut out,
                    &b.fluid_box,
                    b.minimum_input_temperature,
                    b.maximum_input_temperature,
                );
                if let Some(t) = b.target_temperature {
                    if let Some(filter) = b.output_fluid_box.filter() {
                        // Keep the declared point for partial, older dumps.
                        add(&mut out, filter, t);
                    } else if b.mode() == crate::types::BoilerMode::OutputToSeparatePipe {
                        for (name, fluid) in self.matching_fluids(b.fluid_box.filter()) {
                            if let Some(t) = b.separate_target(fluid) {
                                add(&mut out, name, t);
                            }
                        }
                    }
                }
            }
            if let Some(g) = record.component::<GeneratorComponent>() {
                add_bounds(
                    &mut out,
                    &g.fluid_box,
                    g.minimum_input_temperature,
                    g.maximum_input_temperature,
                );
                if let Some(filter) = g.fluid_box.filter() {
                    add(&mut out, filter, g.maximum_temperature);
                } else if !g.burns_fluid && g.max_power_output.is_some() {
                    for (name, f) in self.matching_fluids(None) {
                        if (f.default_temperature..=f.max_temperature())
                            .contains(&g.maximum_temperature)
                        {
                            add(&mut out, name, g.maximum_temperature);
                        }
                    }
                }
                if g.output_fluid_box.is_some() {
                    self.visit_spent_temperatures(
                        g.fluid_box.filter(),
                        |input| g.effective_spent_fluid(input),
                        |name, temp| add(&mut out, name, temp),
                    );
                }
            }
            macro_rules! input_bounds {
                    ($($component:ty),*) => {$(
                        if let Some(c) = record.component::<$component>() {
                            add_bounds(
                                &mut out, &c.input_fluid_box,
                                c.minimum_input_temperature, c.maximum_input_temperature,
                            );
                        }
                    )*};
                }
            input_bounds!(
                crate::FusionGeneratorComponent,
                crate::FusionReactorComponent
            );
            if let Some(c) = record.component::<crate::MiningDrillComponent>()
                && let Some(box_) = &c.input_fluid_box
            {
                add_bounds(
                    &mut out,
                    box_,
                    c.minimum_input_temperature,
                    c.maximum_input_temperature,
                );
            }
            if let Some(c) = record.component::<crate::ThrusterComponent>() {
                add_bounds(
                    &mut out,
                    &c.fuel_fluid_box,
                    c.minimum_fuel_temperature,
                    c.maximum_fuel_temperature,
                );
                add_bounds(
                    &mut out,
                    &c.oxidizer_fluid_box,
                    c.minimum_oxidizer_temperature,
                    c.maximum_oxidizer_temperature,
                );
            }
            macro_rules! source_bounds {
                    ($($component:ty),*) => {$(
                        if let Some(c) = record.component::<$component>()
                            && let crate::types::EnergySource::Fluid(source) = &c.energy_source
                        {
                            add_bounds(
                                &mut out, &source.fluid_box,
                                source.minimum_input_temperature, source.maximum_input_temperature,
                            );
                            if source.output_fluid_box.is_some() {
                                self.visit_spent_temperatures(
                                    source.fluid_box.filter(),
                                    |input| source.effective_spent_fluid(input),
                                    |name, temp| add(&mut out, name, temp),
                                );
                            }
                        }
                    )*};
                }
            source_bounds!(
                BoilerComponent,
                CraftingMachineComponent,
                crate::MiningDrillComponent,
                crate::ReactorComponent,
                crate::OffshorePumpComponent,
                crate::AgriculturalTowerComponent
            );
        }
        // 收集点 ③：流体自身的默认温度与最高温度。
        //
        // 少了这两项，`BoilerMechanic.temperature: None`（语义 = 用流体默认温度）
        // 连自己工作在哪一档都不在表里，枚举层就没有落点；而发电机的可行温度
        // 区间上界也来自这里。
        for record in self.group(PrototypeGroup::Fluid) {
            let name = &record.name;
            if let Some(fluid) = record.component::<FluidComponent>() {
                add(&mut out, name, fluid.default_temperature);
                add(&mut out, name, fluid.max_temperature());
            }
        }
        self.add_fusion_temperatures(&mut out, &Default::default());
        for list in out.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        out
    }

    pub fn fluid_temperatures(&self) -> TemperatureTable<'_> {
        TemperatureTable(self)
    }
    pub fn temperatures(&self, name: &str) -> Option<&[Temperature]> {
        self.fluid_temperatures().get(name).map(Vec::as_slice)
    }

    /// 惰性派生：科技反向依赖（科技只声明 `prerequisites`，这里预处理"谁依赖我"）。
    pub fn technology_dependents(&self) -> &AIndexMap<String, Vec<String>> {
        self.technology_dependents.get_or_init(|| {
            let mut out: AIndexMap<String, Vec<String>> = AIndexMap::default();
            {
                for record in self.group(PrototypeGroup::Technology) {
                    let tech_name = &record.name;
                    if let Some(tech) = record.component::<TechnologyComponent>() {
                        for prereq in &tech.prerequisites {
                            out.entry(prereq.clone())
                                .or_default()
                                .push(tech_name.clone());
                        }
                    }
                }
            }
            out
        })
    }

    /// 记录总数。
    pub fn len(&self) -> usize {
        self.groups().map(|(_, n)| n).sum()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.groups().next().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_generated_class_has_one_namespace_and_typed_membership() {
        let mut names = std::collections::HashSet::new();
        for spec in PROTOTYPES {
            assert!(names.insert(spec.name), "{}", spec.name);
            assert_eq!(PrototypeGroup::named(spec.group.key()), Some(spec.group));
            assert_eq!(
                spec.columns.iter().any(|c| c.is::<ItemComponent>()),
                spec.group == PrototypeGroup::Item,
                "{}",
                spec.name
            );
            assert_eq!(
                spec.columns
                    .iter()
                    .any(|c| c.is::<crate::EntityComponent>()),
                spec.group == PrototypeGroup::Entity,
                "{}",
                spec.name
            );
        }
        for (name, group) in [
            ("assembling-machine", PrototypeGroup::Entity),
            ("item", PrototypeGroup::Item),
            ("module", PrototypeGroup::Item),
            ("recipe", PrototypeGroup::Recipe),
            ("planet", PrototypeGroup::Planet),
            ("space-location", PrototypeGroup::SpaceLocation),
        ] {
            assert!(group.classes().any(|ty| ty == name), "{name}");
        }
    }

    #[test]
    fn order_info_falls_back_to_item_for_recipes_and_entities() {
        let dump = serde_json::json!({
            "item-group": {
                "intermediate-products": { "name": "intermediate-products", "order": "d" }
            },
            "item-subgroup": {
                "smelting": { "name": "smelting", "group": "intermediate-products", "order": "a" },
                "raw-material": { "name": "raw-material", "group": "intermediate-products", "order": "b" },
                "production-machine": { "name": "production-machine", "group": "intermediate-products", "order": "c" }
            },
            "item": {
                "iron-plate": {
                    "name": "iron-plate",
                    "subgroup": "smelting",
                    "order": "b[smelting]-2",
                    "stack_size": 100
                },
                "assembling-machine-1": {
                    "name": "assembling-machine-1",
                    "subgroup": "production-machine",
                    "order": "a[assembling-machine-1]",
                    "stack_size": 50,
                    "place_result": "assembling-machine-1"
                }
            },
            "recipe": {
                // 缺 order/subgroup：应从唯一产物 iron-plate 派生
                "iron-plate": {
                    "name": "iron-plate",
                    "category": "smelting",
                    "energy_required": 3.2,
                    "results": [{ "type": "item", "name": "iron-plate", "amount": 1 }]
                }
            },
            "assembling-machine": {
                // 缺 order/subgroup：应从 place_result 对应的 item 派生
                "assembling-machine-1": { "name": "assembling-machine-1" }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();

        let recipe_order = &store.order_info()[&PrototypeGroup::Recipe];
        assert!(
            recipe_order["intermediate-products"]["smelting"].contains(&"iron-plate".to_string()),
            "recipe 应落入主产物 iron-plate 的 组/小组：{recipe_order:?}"
        );

        let entity_order = &store.order_info()[&PrototypeGroup::Entity];
        assert!(
            entity_order["intermediate-products"]["production-machine"]
                .contains(&"assembling-machine-1".to_string()),
            "entity 应落入 place_result 对应 item 的 组/小组：{entity_order:?}"
        );
    }

    /// 温度表必须收**流体自身**的默认温度与最高温度（收集点 ③）。
    ///
    /// 少了这两项，`BoilerMechanic.temperature: None`（语义 = 用流体默认温度）
    /// 连自己工作在哪一档都不在表里，枚举层就没有落点；发电机的可行温度区间
    /// 上下界也来自这里。
    #[test]
    fn fluid_temperatures_include_fluid_default_and_max() {
        let dump = serde_json::json!({
            "fluid": {
                "steam": {
                    "type": "fluid", "name": "steam",
                    "default_temperature": 15, "max_temperature": 5000
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("steam")
            .cloned()
            .unwrap_or_default();
        assert!(temps.contains(&15.into()), "缺流体默认温度：{temps:?}");
        assert!(temps.contains(&5000.into()), "缺流体最高温度：{temps:?}");
    }

    /// 锅炉的输出温度（`target_temperature`，挂在 output_fluid_box 的 filter 上）
    /// 必须进表：它是「某个温度到底有没有产出点」的唯一来源。
    #[test]
    fn fluid_temperatures_include_boiler_target_temperature() {
        let dump = serde_json::json!({
            "fluid": {
                "steam": { "type": "fluid", "name": "steam", "default_temperature": 15 }
            },
            "boiler": {
                "heat-exchanger": {
                    "type": "boiler", "name": "heat-exchanger",
                    "target_temperature": 415,
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" }
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("steam")
            .cloned()
            .unwrap_or_default();
        assert!(
            temps.contains(&415.into()),
            "缺锅炉 target_temperature：{temps:?}"
        );
    }

    #[test]
    fn dynamic_boiler_outlets_and_open_machine_windows_use_the_physical_fluid() {
        for open in [serde_json::json!({}), serde_json::json!({"filter":""})] {
            let store = PrototypeStore::load(&serde_json::json!({
                "fluid":{
                    "oil":{"default_temperature":15,"max_temperature":500},
                    "water":{"default_temperature":15,"max_temperature":100}
                },
                "boiler":{
                    "fixed":{"mode":"output-to-separate-pipe","target_temperature":190,
                        "fluid_box":{"filter":"oil"}},
                    "open":{"mode":"output-to-separate-pipe","target_temperature":250,
                        "fluid_box":open,"output_fluid_box":open}
                },
                "generator":{"open":{"fluid_box":open,"minimum_input_temperature":20.75,
                    "maximum_input_temperature":150.5,"maximum_temperature":120,"max_power_output":"1MW"}}
            })).unwrap();
            assert_eq!(
                store.temperatures("oil").unwrap(),
                [15., 20.75, 120., 150.5, 190., 250., 500.]
                    .map(|t| crate::Temperature::new(t).unwrap())
            );
            assert_eq!(
                store.temperatures("water").unwrap(),
                [15., 20.75, 100.].map(|t| crate::Temperature::new(t).unwrap())
            );
        }
    }

    /// 配方**输入**流体的温度区间上下界必须进表。
    ///
    /// heat-fluid-inside 的锅炉要把流体加热到下游配方真正接受的温度上，而温度区间
    /// 内部的点永远不如边界划算（升温单调变贵）：下界是"刚够用"，上界是"最高可用"，
    /// 区间之外要么不被接受、要么更贵。所以打表只需收这两个边界。
    #[test]
    fn fluid_temperatures_include_recipe_input_bounds() {
        let dump = serde_json::json!({
            "fluid": {
                "naphtha": {
                    "type": "fluid", "name": "naphtha",
                    "default_temperature": 25, "max_temperature": 500
                }
            },
            "recipe": {
                "reforming": {
                    "type": "recipe", "name": "reforming",
                    "ingredients": [{
                        "type": "fluid", "name": "naphtha", "amount": 1,
                        "minimum_temperature": 350, "maximum_temperature": 450
                    }],
                    "results": []
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("naphtha")
            .cloned()
            .unwrap_or_default();
        for temperature in [25, 350, 450, 500] {
            assert!(
                temps.contains(&temperature.into()),
                "缺输入区间边界/流体温度 {temperature}：{temps:?}"
            );
        }
    }
}
