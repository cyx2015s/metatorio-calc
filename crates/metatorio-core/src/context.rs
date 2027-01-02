//! 展开上下文：原型数据（不可变）+ 游戏进程状态（可变）。

use metatorio_data::store::PrototypeStore;
use metatorio_sparse::AIndexMap;

/// 展开上下文：求解/展开所需的全部外部数据的统一入口。
///
/// 依赖只通过这一个参数传入，新增依赖（星球属性、时间刻度……）
/// 扩展字段即可，不改变调用链。
#[derive(Debug)]
pub struct Context<'a> {
    /// 原型数据（加载后不可变 + 惰性派生）。
    pub prototype: &'a PrototypeStore,
    /// 游戏进程状态（会话级、可变）。
    pub game: &'a GameState,
    pub(crate) batch_balances: bool,
}

impl Context<'_> {
    pub fn new<'a>(prototype: &'a PrototypeStore, game: &'a GameState) -> Context<'a> {
        Context {
            prototype,
            game,
            batch_balances: false,
        }
    }

    /// Include the additional conservation coordinates used in optimization.
    /// Previews and physical reports expose only the public resource flows.
    pub fn for_balance(&self) -> Self {
        Context {
            prototype: self.prototype,
            game: self.game,
            batch_balances: true,
        }
    }
}

/// 游戏进程状态（暂定名）：实时加成、解锁进度等会话级数据。
///
/// 与原型数据分离（原型不可变、进程可变）；默认值 = "无加成、仅 normal 品质"。
#[derive(Debug, Clone, PartialEq)]
pub struct GameState {
    pub connections: crate::process::Connections,
    pub reactor_neighbours: std::collections::BTreeMap<String, u8>,
    /// 品质列表（索引 = 品质等级，0 = normal；含解锁上限）。
    pub qualities: Vec<String>,
    /// 解锁的品质上限索引（0 = normal）。
    pub max_quality: usize,
    /// 配方名 → 额外产能加成（科技等解锁，第一版未启用）。
    pub recipe_productivity: AIndexMap<String, f64>,
    /// 采矿产能加成（第一版未启用）。
    pub mining_productivity: f64,
    /// 当前规划环境中的太阳能倍率（星球/地表属性已由 runtime 注入）。
    pub solar_power_multiplier: f64,
    /// 当前规划环境的昼夜周期（tick，60 tick = 1 s）。
    pub day_night_cycle: f64,
    /// 显式轨道表面持续满日照，不需要昼夜储能。
    pub solar_continuous_daylight: bool,
    /// 当前地面星球要求实体供暖；轨道环境始终为 false。
    pub entities_require_heating: bool,
    /// 当前表面属性，供使用自定义 solar_coefficient_property 的面板查询。
    pub surface_properties: std::collections::BTreeMap<String, f64>,
    /// Preference for legacy, unbound launch conversions. Explicitly chosen
    /// silos bypass these hints, just like other manually installed machines.
    pub launch_silos: std::collections::BTreeMap<String, LaunchSite>,
}

/// Only needed when different silos share a capacity mode. No entry means
/// that the catalog was supplied without progression or surface information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchSite {
    pub unlocked: bool,
    /// None means that surface restrictions were explicitly disabled.
    pub local: Option<bool>,
}

impl Default for GameState {
    fn default() -> Self {
        Self {
            connections: Default::default(),
            reactor_neighbours: Default::default(),
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            recipe_productivity: AIndexMap::default(),
            mining_productivity: 0.0,
            solar_power_multiplier: 1.0,
            day_night_cycle: 25_200.0,
            solar_continuous_daylight: false,
            entities_require_heating: false,
            surface_properties: Default::default(),
            launch_silos: Default::default(),
        }
    }
}

impl GameState {
    /// 品质名 → 等级索引（未解锁/未知品质 → 0 = normal）。
    pub fn quality_level(&self, quality: &str) -> usize {
        self.qualities
            .iter()
            .position(|q| q == quality)
            .unwrap_or(0)
    }
}

impl GameState {
    /// Resolve the same site effects for previews, editing and production.
    pub fn at(&self, store: &PrototypeStore, location: &crate::Location) -> Self {
        let mut local = self.clone();
        local.bind_site(store, location);
        local
    }

    pub fn bind_factory(
        &mut self,
        store: &PrototypeStore,
        environment: &crate::planet::FactoryEnvironment,
    ) {
        if let Some(site) = environment.default_location() {
            self.bind_site(store, &site);
        } else {
            let (body, surface) = environment.prototypes(None);
            self.bind_environment(store, body, surface);
        }
    }

    fn bind_site(&mut self, store: &PrototypeStore, location: &crate::Location) {
        let (planet, surface) = location.environment();
        self.bind_environment(store, planet, surface);
        if let Some(site) = crate::Processes::active(store).worksite(location) {
            self.solar_power_multiplier = site.solar_multiplier;
            self.day_night_cycle = site.day_ticks.unwrap_or_default();
            self.solar_continuous_daylight = site.day_ticks.is_none();
            self.surface_properties = site.properties();
            if self.launch_silos.values().any(|s| s.local.is_some()) {
                let build = crate::planet::BuildSite::at(store, location, false);
                for (name, silo) in &mut self.launch_silos {
                    silo.local = Some(store.entity(name).is_some_and(|r| build.allows(r)));
                }
            }
        }
    }

    /// 只有实际平台采用所在地点的轨道日照，地表原型自身也能覆盖地面环境。
    /// 原型中的太阳能系数为百分比，昼夜周期为 tick。原型缺省值优先于应用回退。
    pub fn bind_environment(
        &mut self,
        store: &PrototypeStore,
        planet: Option<&str>,
        surface: Option<&str>,
    ) {
        use metatorio_data::store::PrototypeGroup;
        use metatorio_data::{SpaceLocationComponent, SurfacePropertyComponent};
        // Match the same physical site filters when replaying a saved row.
        if self.launch_silos.values().any(|s| s.local.is_some()) {
            let site = crate::planet::BuildSite::new(store, planet, surface, false);
            for (name, silo) in &mut self.launch_silos {
                silo.local = Some(store.entity(name).is_some_and(|r| site.allows(r)));
            }
        }
        let platform = crate::planet::is_space_platform(store, surface);
        self.solar_continuous_daylight = platform;
        self.entities_require_heating = crate::planet::requires_heating(store, planet, surface);
        self.surface_properties =
            crate::planet::surface_properties_of(store, planet, surface).unwrap_or_default();
        let property = |name: &str| {
            self.surface_properties.get(name).copied().or_else(|| {
                store
                    .get(PrototypeGroup::SurfaceProperty, name)
                    .and_then(|record| record.component::<SurfacePropertyComponent>())
                    .map(|property| property.default_value)
            })
        };
        self.solar_power_multiplier = if platform {
            planet
                .and_then(|name| {
                    store
                        .get(PrototypeGroup::Planet, name)
                        .or_else(|| store.get(PrototypeGroup::SpaceLocation, name))
                })
                .and_then(|record| record.component::<SpaceLocationComponent>())
                .map_or(1.0, |location| location.solar_power_in_space / 100.0)
        } else {
            property("solar-power").map_or(1.0, |value| value / 100.0)
        };
        self.day_night_cycle = property("day-night-cycle").unwrap_or(25_200.0);
    }
}

impl GameState {
    /// Build a neutral expansion state in catalog quality order. A catalog
    /// without quality prototypes retains the single normal grade. No project
    /// settings, research progress or surface assumptions are applied.
    pub fn catalog(store: &PrototypeStore) -> GameState {
        let mut game = GameState::default();
        let qualities = store.quality_order();
        if !qualities.is_empty() {
            game.qualities = qualities.to_vec();
        }
        game
    }
}
