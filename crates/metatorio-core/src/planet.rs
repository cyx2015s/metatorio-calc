//! 星球/地表相关的数据查询（从 metatorio-runtime 迁移到 core，供可达性等
//! 核心逻辑直接使用）：
//! - 当前工厂生效的表面属性（显式地表 > 同名关联地表 > 星球自身）
//! - 表面条件满足判定（配方/机器 surface_conditions，回退 surface-property 默认值）
//! - 星球自动生成的 tile 集合（map_gen_settings）
//! - 星球自动生成的可用流（autoplaced 资源实体）——严格供给下也免费。
//!   地格流体**不再**走这条隐式路径，改由 注册的地格抽取设备 显式产出。
//! - 种植物要求的地表（tile_buildability_rules.required_tiles 碰撞层 ⊆ tile 碰撞层）

use std::collections::{BTreeMap, HashSet};

use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::{
    EntityComponent, ItemComponent, PlanetComponent, PlanetPrototypeMapGenSettings,
    SurfaceComponent, SurfaceCondition, SurfacePropertyComponent, TileComponent,
};

use crate::dual_var::DualVar;
use crate::id::{IdWithQuality, NORMAL_QUALITY};
/// Membership in the environment carries neither a quantity nor a price.
/// Keep catalogue order for deterministic iteration.
pub type NaturalSources = metatorio_sparse::AIndexSet<DualVar>;

/// The location owns inventory. A raw surface override describes physical
/// conditions in a local workshop without inventing an address for it.
/// A complete edit carries both values, including explicit nulls.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct FactoryEnvironment {
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    #[cfg_attr(feature="specta", specta(type=Option<crate::Location>))]
    #[schemars(with = "Option<crate::Location>")]
    pub location: Option<crate::Location>,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    #[cfg_attr(feature="specta", specta(type=Option<String>))]
    #[schemars(with = "Option<String>")]
    pub surface: Option<String>,
}

impl FactoryEnvironment {
    pub fn at(location: crate::Location) -> Self {
        Self {
            location: Some(location),
            surface: None,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if let Some(site) = &self.location {
            site.check()?;
            if self.surface.is_some() && (site.planet_name().is_none() || site.site().is_some()) {
                return Err("指定的站点已有物理环境，不能同时覆盖地表".into());
            }
        }
        Ok(())
    }

    /// Old saves can place a platform over a planet via its surface. A
    /// different surface override carries no transferable inventory.
    pub fn default_location(&self) -> Option<crate::Location> {
        match self.surface.as_deref() {
            None => self.location.clone(),
            Some(DEFAULT_PLATFORM) => self
                .location
                .as_ref()?
                .planet_name()
                .map(crate::Location::orbit),
            Some(_) => None,
        }
    }

    /// Prototype properties for an explicit row or the factory environment.
    /// Keep the actual address for worksite, stock and placement queries.
    pub fn prototypes<'a>(
        &'a self,
        explicit: Option<&'a crate::Location>,
    ) -> (Option<&'a str>, Option<&'a str>) {
        if let Some(site) = explicit {
            return site.environment();
        }
        let (body, surface) = self
            .location
            .as_ref()
            .map(crate::Location::environment)
            .unwrap_or_default();
        (body, self.surface.as_deref().or(surface))
    }

    pub fn build_site<'s>(
        &self,
        store: &'s PrototypeStore,
        explicit: Option<&crate::Location>,
        ignore: bool,
    ) -> BuildSite<'s> {
        let (planet, surface) = self.prototypes(explicit);
        BuildSite::new(store, planet, surface, ignore).placed(explicit.or(self.location.as_ref()))
    }

    pub fn natural_sources(&self, store: &PrototypeStore) -> NaturalSources {
        if let Some(site) = self.default_location() {
            return site.natural_sources(store);
        }
        let (body, surface) = self.prototypes(None);
        body.map(|name| implicit_source_flows(store, name, surface))
            .unwrap_or_default()
    }
}

/// The built-in platform can be selected even in a partial catalog. Mods
/// can declare further platform surfaces in their starter packs. A surface
/// property override on a planet does not itself move a factory into orbit.
pub const DEFAULT_PLATFORM: &str = "space-platform";

fn platforms(
    store: &PrototypeStore,
) -> impl Iterator<Item = (&str, &metatorio_data::SpacePlatformStarterPackComponent)> {
    store
        .query::<metatorio_data::SpacePlatformStarterPackComponent>()
        .filter(|(r, _)| r.group == PrototypeGroup::Item)
        .map(|(_, pack)| (pack.surface.as_deref().unwrap_or(DEFAULT_PLATFORM), pack))
}

pub(crate) fn platform_surfaces(store: &PrototypeStore) -> std::collections::BTreeSet<&str> {
    std::iter::once(DEFAULT_PLATFORM)
        .chain(platforms(store).map(|(surface, _)| surface))
        .collect()
}

/// Low gravity, the spelling of a surface and continuous sunlight are
/// independent of whether this site has platform tiles and orbital inputs.
pub fn is_space_platform(store: &PrototypeStore, surface: Option<&str>) -> bool {
    surface
        .is_some_and(|name| name == DEFAULT_PLATFORM || platforms(store).any(|(id, _)| name == id))
}

/// Heating is a physical constraint. Relaxing placement rules cannot
/// switch it off, and a custom ground surface retains the planet's flag.
pub fn requires_heating(
    store: &PrototypeStore,
    planet: Option<&str>,
    surface: Option<&str>,
) -> bool {
    !is_space_platform(store, surface)
        && planet
            .and_then(|name| store.get(PrototypeGroup::Planet, name))
            .and_then(|record| record.component::<PlanetComponent>())
            .is_some_and(|planet| planet.entities_require_heating)
}

/// 地面使用资源实体；太空平台仅使用当前地点轨道可采集的星块物品。
pub fn implicit_source_flows(
    store: &PrototypeStore,
    planet: &str,
    surface: Option<&str>,
) -> NaturalSources {
    if is_space_platform(store, surface) {
        orbit_asteroid_flows(store, planet)
    } else {
        planet_autoplaced_flows(store, planet)
    }
}

/// Joint projects use one abstract Space location, so they include every
/// asteroid chunk. A local platform restricts this same rule to one orbit.
pub fn space_source_flows(store: &PrototypeStore) -> NaturalSources {
    let mut flow = NaturalSources::default();
    for (_, chunk) in store.query::<metatorio_data::AsteroidChunkComponent>() {
        add_chunk_products(store, chunk, &mut flow);
    }
    flow
}

fn add_chunk_products(
    store: &PrototypeStore,
    chunk: &metatorio_data::AsteroidChunkComponent,
    flow: &mut NaturalSources,
) {
    let Some(mine) = &chunk.minable else { return };
    for product in &mine.results {
        if let metatorio_data::types::Product::Item(item) = product
            && product.has_output()
            && store.item(&item.name).is_some()
        {
            flow.insert(DualVar::item(IdWithQuality::new(
                &item.name,
                NORMAL_QUALITY,
            )));
        }
    }
}

pub(crate) fn asteroid_spawns<'s>(
    store: &'s PrototypeStore,
    definitions: &'s [metatorio_data::types::AsteroidSpawnDefinition],
) -> impl Iterator<Item = PrototypeRecord<'s>> {
    definitions.iter().filter_map(|d| {
        let (group, name) = d.source()?;
        store.get(group, name)
    })
}

pub(crate) fn fragments<'s>(
    store: &'s PrototypeStore,
    health: &'s metatorio_data::EntityWithHealthComponent,
) -> impl Iterator<Item = PrototypeRecord<'s>> {
    use metatorio_data::types::TriggerEffect;
    health
        .dying_trigger_effect
        .iter()
        .chain(health.damaged_trigger_effect.iter())
        .flat_map(|effects| &effects.0)
        .filter_map(|effect| match effect {
            TriggerEffect::CreateAsteroidChunk { asteroid_name } => {
                store.get(PrototypeGroup::AsteroidChunk, asteroid_name.as_deref()?)
            }
            TriggerEffect::CreateEntity { entity_name } => store.entity(entity_name.as_deref()?),
            _ => None,
        })
}

/// 从轨道生成表追踪受损和死亡碎裂链，只将 asteroid-chunk 的物品产物视为免费来源。
/// 不采用空间连接生成表，也不将可攻击的星岩实体直接交给采矿机制。
pub fn orbit_asteroid_flows(store: &PrototypeStore, location: &str) -> NaturalSources {
    use metatorio_data::{
        AsteroidChunkComponent, EntityWithHealthComponent, SpaceLocationComponent,
    };
    let mut flow = NaturalSources::default();
    let Some(location) = store
        .get(PrototypeGroup::Planet, location)
        .or_else(|| store.get(PrototypeGroup::SpaceLocation, location))
        .and_then(|record| record.component::<SpaceLocationComponent>())
    else {
        return flow;
    };
    let mut pending: Vec<_> =
        asteroid_spawns(store, &location.asteroid_spawn_definitions).collect();
    let mut visited = HashSet::new();
    while let Some(record) = pending.pop() {
        if !visited.insert(record.id()) {
            continue;
        }
        if let Some(chunk) = record.component::<AsteroidChunkComponent>() {
            add_chunk_products(store, chunk, &mut flow);
        } else if let Some(health) = record.component::<EntityWithHealthComponent>() {
            pending.extend(fragments(store, health));
        }
    }
    flow
}

/// Facts shared by technology propagation and equipment selection.
/// An unspecified site has no tile placement test. An explicit site with
/// no qualifying terrain is different. Relaxed mode bypasses only surface
/// and tile restrictions, never the availability of a machine itself.
pub struct BuildSite<'s> {
    store: &'s PrototypeStore,
    pub properties: Option<BTreeMap<String, f64>>,
    pub is_platform: bool,
    ignore: bool,
    depot: bool,
    terrains: Vec<Terrain<'s>>,
}

/// Exactly one planet or one platform starter pack, including tiles
/// reachable by paving from that initial terrain.
struct Terrain<'s> {
    names: HashSet<String>,
    tiles: Vec<&'s TileComponent>,
}

impl<'s> BuildSite<'s> {
    pub fn new(
        store: &'s PrototypeStore,
        planet: Option<&str>,
        surface: Option<&str>,
        ignore: bool,
    ) -> Self {
        let is_platform = is_space_platform(store, surface);
        let terrains = if ignore || (planet.is_none() && surface.is_none()) {
            Vec::new()
        } else {
            tile_closures(store, planet, surface, is_platform)
                .into_iter()
                .map(|names| {
                    let tiles = names
                        .iter()
                        .filter_map(|name| {
                            store
                                .get(PrototypeGroup::Tile, name)?
                                .component::<TileComponent>()
                        })
                        .collect();
                    Terrain { names, tiles }
                })
                .collect()
        };
        Self {
            store,
            properties: if ignore {
                None
            } else {
                surface_properties_of(store, planet, surface)
            },
            is_platform,
            depot: false,
            ignore,
            terrains,
        }
    }

    pub fn at(store: &'s PrototypeStore, location: &crate::Location, ignore: bool) -> Self {
        let (planet, surface) = location.environment();
        Self::new(store, planet, surface, ignore).placed(Some(location))
    }

    /// Resolve declared terrain even for sites without any planet prototype.
    pub fn placed(mut self, location: Option<&crate::Location>) -> Self {
        let Some(loc) = location.filter(|l| l.custom_id().is_some()) else {
            return self;
        };
        let Some(site) = crate::Processes::active(self.store).worksite(loc) else {
            self.depot = true;
            return self;
        };
        if !self.ignore {
            self.properties = Some(site.properties());
            self.terrains = vec![Terrain {
                names: site.tiles.iter().cloned().collect(),
                tiles: site
                    .tiles
                    .iter()
                    .filter_map(|n| self.store.get(PrototypeGroup::Tile, n)?.component())
                    .collect(),
            }];
        }
        self
    }

    pub fn logistics_only(&self) -> bool {
        self.depot
    }

    pub fn permits_any_tile(&self) -> bool {
        self.ignore || self.terrains.iter().any(|t| !t.names.is_empty())
    }

    /// Unknown terrain on an explicit site cannot supply a required tile.
    /// Ignoring surface conditions disables the terrain check as well.
    pub fn permits_tile(&self, tile: &str) -> bool {
        self.ignore || self.terrains.iter().any(|t| t.names.contains(tile))
    }

    /// Conditions which require a concrete location witness in the
    /// accessibility graph, even when a mode does not name a tile.
    pub(crate) fn constrained(record: PrototypeRecord<'_>) -> bool {
        record.component::<EntityComponent>().is_some_and(|e| {
            !e.surface_conditions.is_empty()
                || !e.tile_buildability_rules.is_empty()
                || e.collision_mask
                    .as_ref()
                    .is_some_and(|m| !m.layers.is_empty())
        })
    }

    pub fn allows_ground(&self) -> bool {
        !self.is_platform || self.ignore
    }

    pub fn allows(&self, record: PrototypeRecord<'_>) -> bool {
        self.allows_on(record, None)
    }

    /// The device and its required operating tile must fit a single
    /// platform. Independent devices may use different platforms.
    pub fn allows_on(&self, record: PrototypeRecord<'_>, tile: Option<&str>) -> bool {
        self.permits_installation(Some(record), tile)
    }
    /// Placement and terrain can be required even without an entity.
    pub fn permits_installation(
        &self,
        record: Option<PrototypeRecord<'_>>,
        tile: Option<&str>,
    ) -> bool {
        if self.ignore {
            return true;
        }
        let Some(entity) = record.and_then(|r| r.component::<EntityComponent>()) else {
            return tile.is_none_or(|t| self.permits_tile(t));
        };
        if let Some(properties) = &self.properties
            && !surface_condition_satisfied(self.store, &entity.surface_conditions, properties)
        {
            return false;
        }
        self.allows_terrain(entity, tile)
    }

    /// A ground surface override can satisfy the property constraints
    /// independently of the planet. Its terrain must still fit the device.
    pub(crate) fn allows_terrain(&self, entity: &EntityComponent, tile: Option<&str>) -> bool {
        if self.terrains.is_empty() {
            return self.ignore || tile.is_none();
        }
        self.terrains
            .iter()
            .any(|terrain| tile.is_none_or(|t| terrain.names.contains(t)) && terrain.fits(entity))
    }
}

impl Terrain<'_> {
    fn fits(&self, entity: &EntityComponent) -> bool {
        let tiles = &self.tiles;
        // collision_mask 只作用于建筑本体；不同 buildability rule 的区域可以使用
        // 不同地格（如抽水机的岸边与取水区），不能要求同一地格满足所有区域。
        let has_layers =
            |tile: &TileComponent,
             layers: &std::collections::BTreeMap<String, serde_json::Value>| {
                layers
                    .keys()
                    .any(|layer| tile.collision_mask.layers.contains_key(layer))
            };
        entity.collision_mask.as_ref().is_none_or(|mask| {
            mask.layers.is_empty() || tiles.iter().any(|tile| !has_layers(tile, &mask.layers))
        }) && entity.tile_buildability_rules.iter().all(|rule| {
            tiles.iter().any(|tile| {
                rule.required_tiles.as_ref().is_none_or(|mask| {
                    mask.layers
                        .keys()
                        .all(|layer| tile.collision_mask.layers.contains_key(layer))
                }) && rule
                    .colliding_tiles
                    .as_ref()
                    .is_none_or(|mask| !has_layers(tile, &mask.layers))
            })
        })
    }
}

/// 当前工厂生效的表面属性：
/// 1. 显式设置地表 → 该地表的 surface_properties；
/// 2. 否则星球存在同名关联地表 → 关联地表的 surface_properties；
/// 3. 否则星球自身（太空等无关联地表的场景）→ 星球组件的 surface_properties；
/// 4. 都没有 → None（不做表面条件过滤）。
pub fn surface_properties_of(
    store: &PrototypeStore,
    planet: Option<&str>,
    surface: Option<&str>,
) -> Option<BTreeMap<String, f64>> {
    if let Some(surface_name) = surface {
        return store
            .get(PrototypeGroup::Surface, surface_name)
            .and_then(|record| record.component::<SurfaceComponent>())
            .map(|surface| surface.surface_properties.clone());
    }
    let planet_name = planet?;
    // 同名关联地表优先（星球与其关联地表是不同原型，属性可能不同）
    if let Some(surface) = store
        .get(PrototypeGroup::Surface, planet_name)
        .and_then(|record| record.component::<SurfaceComponent>())
    {
        return Some(surface.surface_properties.clone());
    }
    if let Some(planet) = store
        .get(PrototypeGroup::Planet, planet_name)
        .and_then(|record| record.component::<PlanetComponent>())
    {
        return Some(planet.surface_properties.clone());
    }
    // 太空地点（space-location）没有 surface_properties → None（不限制）
    None
}

/// 表面条件是否满足：属性缺失时回退到 surface-property 原型的 default_value
/// （再回退 0.0），min/max 越界即不满足。
pub fn surface_condition_satisfied(
    store: &PrototypeStore,
    conditions: &[SurfaceCondition],
    properties: &BTreeMap<String, f64>,
) -> bool {
    for condition in conditions {
        let value = properties
            .get(&condition.property)
            .copied()
            .or_else(|| {
                store
                    .get(PrototypeGroup::SurfaceProperty, &condition.property)
                    .and_then(|record| record.component::<SurfacePropertyComponent>())
                    .map(|component| component.default_value)
            })
            .unwrap_or(0.0);
        if let Some(min) = condition.min
            && value < min
        {
            return false;
        }
        if let Some(max) = condition.max
            && value > max
        {
            return false;
        }
    }
    true
}

/// 星球的 map_gen_settings（含自动生成规则）。
pub(crate) fn planet_map_gen(
    store: &PrototypeStore,
    planet: &str,
) -> Option<PlanetPrototypeMapGenSettings> {
    store
        .get(PrototypeGroup::Planet, planet)
        .and_then(|record| record.component::<PlanetComponent>())
        .and_then(|planet| planet.map_gen_settings.clone())
}

/// 星球自动生成的 tile 名集合：
/// `autoplace_settings["tile"].settings` 的键 + `autoplace_controls` 命中的 tile。
pub fn planet_generated_tiles(store: &PrototypeStore, planet: &str) -> HashSet<String> {
    let mut tiles = HashSet::new();
    let Some(map_gen) = planet_map_gen(store, planet) else {
        return tiles;
    };
    if let Some(tile_settings) = map_gen.autoplace_settings.get("tile") {
        tiles.extend(tile_settings.settings.keys().cloned());
    }
    for record in store.group(PrototypeGroup::Tile) {
        let Some(tile) = record.component::<TileComponent>() else {
            continue;
        };
        let Some(autoplace) = &tile.autoplace else {
            continue;
        };
        if let Some(control) = &autoplace.control
            && map_gen.autoplace_controls.contains_key(control)
        {
            tiles.insert(record.name.clone());
        }
    }
    tiles
}

const PLATFORM_BACKGROUND: &str = "empty-space";

/// 在任一可用平台或指定星球上可达的地格。这里只回答单个地格是否存在。
/// 一个设备所需的多种地格必须由同一处地形提供，见 [BuildSite::allows_on]。
pub fn surface_available_tiles(
    store: &PrototypeStore,
    planet: Option<&str>,
    surface: Option<&str>,
) -> HashSet<String> {
    let mut closures =
        tile_closures(store, planet, surface, is_space_platform(store, surface)).into_iter();
    let mut tiles = closures.next().unwrap_or_default();
    tiles.extend(closures.flatten());
    tiles
}

/// Each starter pack lays out its own initial platform. Share the
/// placement rules across alternatives, never the results of applying them.
fn tile_closures(
    store: &PrototypeStore,
    planet: Option<&str>,
    surface: Option<&str>,
    is_platform: bool,
) -> Vec<HashSet<String>> {
    let mut terrains = if is_platform {
        let mut packs: Vec<HashSet<String>> = platforms(store)
            .filter(|(name, _)| Some(*name) == surface)
            .map(|(_, pack)| pack.tiles.iter().map(|tile| tile.tile.clone()).collect())
            .collect();
        if packs.is_empty() {
            packs.push(HashSet::new());
        }
        for tiles in &mut packs {
            tiles.insert(PLATFORM_BACKGROUND.to_owned());
        }
        packs
    } else {
        vec![
            planet
                .map(|planet| planet_generated_tiles(store, planet))
                .unwrap_or_default(),
        ]
    };
    for tiles in &mut terrains {
        tiles.retain(|name| store.get(PrototypeGroup::Tile, name).is_some());
    }
    if terrains.iter().all(HashSet::is_empty) {
        return terrains;
    }
    let rules: Vec<_> = store
        .group(PrototypeGroup::Item)
        .filter_map(|record| record.component::<ItemComponent>()?.place_as_tile.as_ref())
        .filter(|rule| store.get(PrototypeGroup::Tile, &rule.result).is_some())
        .collect();
    for tiles in &mut terrains {
        let mut pending: Vec<_> = tiles.iter().cloned().collect();
        while let Some(name) = pending.pop() {
            let Some(tile) = store
                .get(PrototypeGroup::Tile, &name)
                .and_then(|record| record.component::<TileComponent>())
            else {
                continue;
            };
            if !tile.allows_being_covered {
                continue;
            }
            for rule in &rules {
                if tiles.contains(&rule.result) {
                    continue;
                }
                if !rule.tile_condition.is_empty() && !rule.tile_condition.contains(&name) {
                    continue;
                }
                let collides = rule
                    .condition
                    .layers
                    .keys()
                    .any(|layer| tile.collision_mask.layers.contains_key(layer));
                if collides != rule.invert {
                    continue;
                }
                tiles.insert(rule.result.clone());
                pending.push(rule.result.clone());
            }
        }
    }
    terrains
}

/// 星球自动生成的可用流（免费源）：autoplaced 资源实体（供给**实体**流，
/// 由采矿机制消耗并产出物品）。地格流体由 地格抽取 产出，不在这里返回。
///
/// 资源实体改为供给 `DualVar::entity`（而非直接给 minable 产物物品）：
/// 这样自动规划会选中采矿机制（消耗实体、产出物品），而不是绕过采矿
/// 直接免费取物品。外部输入显式覆盖同名流时仍以外部输入为准。
pub fn planet_autoplaced_flows(store: &PrototypeStore, planet: &str) -> NaturalSources {
    let mut flow = NaturalSources::default();
    let Some(map_gen) = planet_map_gen(store, planet) else {
        return flow;
    };
    let entity_settings: HashSet<String> = map_gen
        .autoplace_settings
        .get("entity")
        .map(|settings| settings.settings.keys().cloned().collect())
        .unwrap_or_default();

    let autoplaced = |record: PrototypeRecord<'_>| -> bool {
        let Some(entity) = record.component::<EntityComponent>() else {
            return false;
        };
        let Some(autoplace) = &entity.autoplace else {
            return false;
        };
        autoplace
            .control
            .as_ref()
            .is_some_and(|control| map_gen.autoplace_controls.contains_key(control))
            || entity_settings.contains(&record.name)
    };

    // 资源实体：只有 resource 类视为无限（树/岩石等自动放置实体即使可挖掘
    // 也不免费）；供给实体流（采矿机制消耗），须可挖掘才有效。
    for record in store.group(PrototypeGroup::Entity) {
        if record
            .component::<metatorio_data::ResourceEntityComponent>()
            .is_none()
        {
            continue;
        }
        if !autoplaced(record) {
            continue;
        }
        let Some(minable) = record
            .component::<EntityComponent>()
            .and_then(|e| e.minable())
        else {
            continue;
        };
        if minable.mining_time <= 0.0 {
            continue;
        }
        if !minable.results.iter().any(|p| p.has_output()) {
            continue;
        }
        flow.insert(DualVar::entity(IdWithQuality::new(
            &record.name,
            NORMAL_QUALITY,
        )));
    }
    // **地格流体不再是隐式免费流。**
    //
    // 原来这里会把「自动生成且带流体的 tile」直接变成一条 free 的 `DualVar::fluid`
    // 来源（水就藏在这里）。现在改由 注册的地格抽取设备 显式产出：
    // 水会作为一个**机制**出现在机制面板上，并作为真实候选参与成本优化——mod 里
    // 可能有别的产同种流体的方式，摆在明面上更利于解读，也才能比较贵贱。
    // 判据与枚举见 `auto_plan::enumerate_tiles`。
    flow
}

/// 种植物（plant_result 实体）要求的地表：`tile_buildability_rules.required_tiles`
/// 的碰撞层 ⊆ tile.collision_mask.layers 的 tile 集合。
/// 无 buildability 限制返回 `None`（任意地表可种）。
pub fn plant_required_tiles(store: &PrototypeStore, plant_entity: &str) -> Option<HashSet<String>> {
    let component = store
        .get(PrototypeGroup::Entity, plant_entity)?
        .component::<EntityComponent>()?;
    let mut required: HashSet<String> = HashSet::new();
    for rule in &component.tile_buildability_rules {
        if let Some(mask) = &rule.required_tiles {
            required.extend(mask.layers.keys().cloned());
        }
    }
    if required.is_empty() {
        return None;
    }
    let mut usable = HashSet::new();
    for record in store.group(PrototypeGroup::Tile) {
        let Some(tile) = record.component::<TileComponent>() else {
            continue;
        };
        let tile_layers: HashSet<String> = tile.collision_mask.layers.keys().cloned().collect();
        if required.iter().all(|layer| tile_layers.contains(layer)) {
            usable.insert(record.name.clone());
        }
    }
    Some(usable)
}

/// 种子在该星球是否可用：
/// - 种植物有 buildability 限制 → 星球生成 tile ∩ 要求 tile ≠ ∅；
/// - 无限制 → 回退 `default_import_location` 匹配（planet 未设置时视为可用）。
pub fn seed_available_on_planet(
    store: &PrototypeStore,
    seed: &ItemComponent,
    plant_entity: &str,
    planet: Option<&str>,
) -> bool {
    if let Some(usable) = plant_required_tiles(store, plant_entity) {
        let Some(planet) = planet else {
            return true;
        };
        let generated = planet_generated_tiles(store, planet);
        if generated.is_empty() {
            return false;
        }
        return usable.iter().any(|tile| generated.contains(tile));
    }
    match planet {
        None => true,
        Some(planet) => seed.default_import_location == planet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_store() -> PrototypeStore {
        let dump = json!({
            "item": {
                "seed": {
                    "type": "item", "name": "seed",
                    "plant_result": "plant-entity",
                    "default_import_location": "nauvis"
                }
            },
            "entity": {
                "plant-entity": {
                    "type": "plant", "name": "plant-entity",
                    "tile_buildability_rules": [{
                        "required_tiles": { "layers": { "ground-tile": true } },
                        "colliding_tiles": { "layers": {} },
                        "remove_on_collision": false
                    }]
                },
                "rock": {
                    "type": "simple-entity", "name": "rock",
                    "autoplace": { "control": "rock" },
                    "minable": { "result": "stone" }
                }
            },
            "resource": {
                "iron-ore": {
                    "type": "resource", "name": "iron-ore",
                    "autoplace": { "control": "iron-ore" },
                    "minable": { "result": "iron-ore", "mining_time": 1.0 }
                }
            },
            "tile": {
                "grass": {
                    "type": "tile", "name": "grass",
                    "collision_mask": { "layers": { "ground-tile": true } }
                },
                "shallow-water": {
                    "type": "tile", "name": "shallow-water",
                    "collision_mask": { "layers": { "water-tile": true } },
                    "fluid": "water"
                }
            },
            "fluid": {
                "water": { "type": "fluid", "name": "water", "default_temperature": 15 }
            },
            "surface-property": {
                "gravity": { "type": "surface-property", "name": "gravity", "default_value": 10.0 }
            },
            "planet": {
                "nauvis": {
                    "type": "planet", "name": "nauvis",
                    "surface_properties": { "gravity": 10.0 },
                    "map_gen_settings": {
                        "autoplace_controls": { "iron-ore": {}, "rock": {} },
                        "autoplace_settings": {
                            "tile": { "settings": { "grass": {} }, "treat_missing_as_default": true }
                        }
                    }
                },
                "aquilo": {
                    "type": "planet", "name": "aquilo",
                    "surface_properties": { "gravity": 4.0 },
                    "map_gen_settings": {
                        "autoplace_controls": {},
                        "autoplace_settings": {
                            "tile": { "settings": { "shallow-water": {} }, "treat_missing_as_default": true }
                        }
                    }
                }
            },
            "surface": {
                "nauvis": { "type": "surface", "name": "nauvis", "surface_properties": { "gravity": 8.0 } }
            }
        });
        PrototypeStore::load(&dump).expect("dump 加载失败")
    }

    #[test]
    fn surface_properties_prefer_associated_surface() {
        let store = test_store();
        // 星球有同名关联地表（gravity 8.0）→ 用关联地表属性，而非星球自身（10.0）
        let props = surface_properties_of(&store, Some("nauvis"), None).unwrap();
        assert_eq!(props.get("gravity"), Some(&8.0));
        // 显式地表优先
        let props = surface_properties_of(&store, Some("nauvis"), Some("nauvis")).unwrap();
        assert_eq!(props.get("gravity"), Some(&8.0));
        // 无关联地表的星球（aquilo）→ 星球自身属性
        let props = surface_properties_of(&store, Some("aquilo"), None).unwrap();
        assert_eq!(props.get("gravity"), Some(&4.0));
        // 无星球 → None
        assert!(surface_properties_of(&store, None, None).is_none());
    }

    #[test]
    fn seed_available_by_generated_tile_intersection() {
        let store = test_store();
        let seed = store
            .get(PrototypeGroup::Item, "seed")
            .unwrap()
            .component::<ItemComponent>()
            .unwrap();
        // nauvis 生成 grass（ground-tile）→ 种子可种
        assert!(seed_available_on_planet(
            &store,
            seed,
            "plant-entity",
            Some("nauvis")
        ));
        // aquilo 只生成 shallow-water（water-tile）→ 不可种
        assert!(!seed_available_on_planet(
            &store,
            seed,
            "plant-entity",
            Some("aquilo")
        ));
        // 无星球 → 视为可用
        assert!(seed_available_on_planet(&store, seed, "plant-entity", None));
    }

    #[test]
    fn tiles_no_longer_supply_fluid_implicitly() {
        // 地格流体曾经是一条**隐式免费流**（水就藏在这里）。现在改由
        // 注册的地格抽取设备 显式产出——见 `auto_plan::enumerate_tiles`，
        // 这样水会作为机制出现在面板上，并作为真实候选参与成本优化。
        //
        // 钉住两件事：
        // 1. 隐式来源里**不再有任何流体**（否则水会绕过抽取机制）；
        // 2. 地格本身仍然查得到（aquilo 生成 shallow-water），抽取机制才有得枚举。
        let store = test_store();
        let flows = planet_autoplaced_flows(&store, "aquilo");
        assert!(
            !flows
                .iter()
                .any(|key| key.is::<crate::dual_var::role::Fluid>()),
            "地格流体不应再走隐式来源: {:?}",
            flows.iter().collect::<Vec<_>>()
        );
        assert!(
            planet_generated_tiles(&store, "aquilo").contains("shallow-water"),
            "地格仍然要能查到，地格抽取 才有得枚举"
        );
    }

    #[test]
    fn only_resource_entities_are_infinite_sources() {
        let store = test_store();
        let flows = planet_autoplaced_flows(&store, "nauvis");
        // resource 类（iron-ore）→ 免费**实体**流（由采矿机制消耗并产出物品）
        assert!(flows.contains(&DualVar::entity(IdWithQuality::new("iron-ore", "normal"))));
        // 不应直接给物品流（否则绕过采矿机制）
        assert!(!flows.contains(&DualVar::item(IdWithQuality::new("iron-ore", "normal"))));
        // 非 resource 的自动放置实体（rock，可挖掘）→ 不入免费列表
        assert!(!flows.contains(&DualVar::entity(IdWithQuality::new("rock", "normal"))));
    }
}

/// 自动规划还需验证当前地点。手工假设和预览只要求原型支持该操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileDisposal {
    /// 地格自身销毁落物，受地形可达性约束。
    Intrinsic,
    /// 从平台边缘抛入太空。背景地格自身不必带销毁标记。
    PlatformEdge,
}

pub fn tile_disposal(name: &str, tile: &TileComponent) -> Option<TileDisposal> {
    if tile.destroys_dropped_items {
        Some(TileDisposal::Intrinsic)
    } else {
        (name == PLATFORM_BACKGROUND).then_some(TileDisposal::PlatformEdge)
    }
}

/// 名称足以构建科技依赖图，实际抽取还需要流体原型提供温度。
pub fn tile_fluid<'a>(
    store: &'a metatorio_data::store::PrototypeCatalog,
    tile: &'a TileComponent,
) -> Option<(&'a str, &'a metatorio_data::FluidComponent)> {
    let name = tile.fluid.as_deref()?;
    let fluid = store.get(PrototypeGroup::Fluid, name)?.component()?;
    Some((name, fluid))
}

/// 供界面过滤与命令校验共用的地格物理能力。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TileCapabilities {
    pub fluid: Option<String>,
    pub destroys_dropped_items: bool,
}

pub fn tile_capabilities(store: &PrototypeStore, name: &str) -> Option<TileCapabilities> {
    let tile = store
        .get(PrototypeGroup::Tile, name)?
        .component::<TileComponent>()?;
    Some(TileCapabilities {
        fluid: store
            .projection::<crate::process::TileProducts>()
            .get(name)
            .and_then(|flow| flow.get::<crate::dual_var::role::Fluid>())
            .map(|f| f.name.clone()),
        destroys_dropped_items: tile_disposal(name, tile).is_some(),
    })
}
