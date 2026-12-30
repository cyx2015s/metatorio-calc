//! 自动规划信标布局策略与几何自动推导。
//!
//! 求解枚举层（`auto_plan` / `column_gen`）与蓝图生成层（`metatorio-blueprint`）共享同一套
//! 几何模型。count 是逐机覆盖数，share 按周期性长排摊销；有限分支端点需要额外信标。

use crate::IdWithQuality;
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{EnergySource, Ingredient, Product};
use metatorio_data::{BeaconComponent, EntityComponent, QualityComponent};
use metatorio_data::{CraftingMachineComponent, RecipeComponent};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 自动规划插件塔布局策略。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BeaconLayoutStrategy {
    /// 手动指定塔数、共享比例与全部塔内插件总数（兼容旧配置）。
    #[default]
    Custom,
    /// 沿机器列密排信标，按占格与物流空间选择偏移、机器间距与可用侧数，
    /// 自动计算每台机器实际吃到的信标数与每塔覆盖机器数；`modules` 为单塔插件配置。
    DualColumnSandwich,
    /// 单侧密铺信标：在机器一侧密铺一列信标，机器纵向步距对齐信标周期，
    /// 省去另一侧信标占地与耗电，天然兼容含流体/多料配方；`modules` 为单塔插件配置。
    SingleColumnDense,
    /// 稀疏信标 + 密集建筑：保证每台机器恰好吃到 1 座信标（count = 1），
    /// 自动推导每塔覆盖机器数 `share`；`modules` 为单塔插件配置。
    SparseBeaconsDenseMachines,
}

/// 某台机器在指定信标策略下的精确几何排布与覆盖参数。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResolvedBeaconGeometry {
    /// 每台机器实际吃到的信标数量（用于 Factorio 2.0/2.1 profile 衰减与加成计算）。
    pub count: usize,
    /// 平均每座信标覆盖的机器数量（`count / share` = 每台机器分摊的信标实体数）。
    pub share: f64,
    /// 机器纵向步距（格），用于蓝图排布对齐。
    pub machine_pitch: i32,
    /// 信标纵向步距（格），用于蓝图排布对齐。
    pub beacon_pitch: i32,
    /// First tower's top edge modulo beacon_pitch, relative to the first machine.
    pub offset: i32,
    pub beacon_size: (i32, i32),
    pub radius: i32,
    /// 是否在机器左右两侧各排一列信标（true = 双列夹单列，false = 单侧稀疏列）。
    pub dual_sided: bool,
}

/// The compact layout routines search tile offsets and build integer grids.
/// Their size limit is a routing constraint, not a cap on physical area.
pub fn supported_layout_size((w, h): (i32, i32)) -> bool {
    (1..=256).contains(&w) && (1..=256).contains(&h)
}

pub fn layout_footprint(record: PrototypeRecord<'_>) -> Option<(i32, i32)> {
    record
        .component::<EntityComponent>()?
        .tile_footprint()
        .filter(|&size| supported_layout_size(size))
}

/// 读取信标在指定品质下的实际覆盖半径（`supply_area_distance` + 品质加成）。
pub fn effective_supply_area_distance(
    store: &PrototypeStore,
    beacon: PrototypeRecord<'_>,
    quality: &str,
) -> Option<i32> {
    let bp = beacon.component::<BeaconComponent>()?;
    let bonus = store
        .get(PrototypeGroup::Quality, quality)
        .and_then(|q| q.component::<QualityComponent>())
        .filter(|_| bp.quality_affects_supply_area_distance)
        .map_or(0.0, QualityComponent::beacon_supply_area_distance_bonus);
    Some(beacon_tile_radius(
        f64::from(bp.supply_area_distance),
        bonus,
    ))
}

/// Factorio clamps the combined supply distance before testing coverage.
/// With integer tile edges, a fractional reach also touches the next tile.
pub fn beacon_tile_radius(base: f64, bonus: f64) -> i32 {
    (base + bonus).clamp(0.0, 64.0).ceil() as i32
}

pub use crate::modules::effective_beacon_module_slots;

impl ResolvedBeaconGeometry {
    /// Inclusive tower indices reaching a machine at y. Touching edges alone do not transmit effects.
    fn covering_indices(&self, y: i32, height: i32) -> std::ops::RangeInclusive<i32> {
        let first =
            (y - self.beacon_size.1 - self.radius - self.offset).div_euclid(self.beacon_pitch) + 1;
        let last = (y + height + self.radius - 1 - self.offset).div_euclid(self.beacon_pitch);
        first..=last
    }

    /// Union over real machines, including both ends of a finite branch.
    pub fn tower_rows(&self, height: i32, machines: usize) -> Vec<i32> {
        let mut rows = Vec::new();
        let mut previous = i32::MIN;
        for i in 0..machines {
            for k in self.covering_indices(i as i32 * self.machine_pitch, height) {
                if k > previous {
                    rows.push(self.offset + k * self.beacon_pitch);
                    previous = k;
                }
            }
        }
        rows
    }
}

#[derive(Clone, Copy)]
pub struct BeaconRow {
    height: i32,
    min_pitch: i32,
    beacon_size: (i32, i32),
    radius: i32,
    east_available: bool,
}

impl BeaconRow {
    pub fn new(
        height: i32,
        min_pitch: i32,
        beacon_size: (i32, i32),
        radius: i32,
        east_available: bool,
    ) -> Self {
        Self {
            height,
            min_pitch,
            beacon_size,
            radius,
            east_available,
        }
    }

    pub fn for_recipe(
        store: &PrototypeStore,
        machine: &str,
        beacon: &IdWithQuality,
        recipe: Option<&RecipeComponent>,
    ) -> Option<Self> {
        let record = store.entity(machine)?;
        let tower = store.entity(&beacon.id)?;
        let (width, height) = layout_footprint(record)?;
        let crafter = record.component::<CraftingMachineComponent>();
        let is_direct_drop = crafter.is_some_and(|cm| cm.vector_to_place_result.is_some());
        let height = if is_direct_drop { width } else { height };
        let mut fluids = 0;
        let mut solids = 0;
        if let Some(recipe) = recipe {
            for ingredient in &recipe.ingredients {
                match ingredient {
                    Ingredient::Fluid(_) => fluids += 1,
                    Ingredient::Item(_) => solids += 1,
                }
            }
            fluids += recipe
                .results
                .iter()
                .filter(|p| matches!(p, Product::Fluid(_)))
                .count() as i32;
            if crafter.is_some_and(|m| matches!(m.energy_source, EnergySource::Burner(_))) {
                solids += 1;
            }
        }
        // Leave room for both manifolds and their elbows. On dry rows the poles
        // fit beside the last tile of a machine instead of between machines.
        let gap = match fluids {
            0 => i32::from(height < 3),
            1 => 1,
            n => n + 1,
        };
        Some(Self {
            height,
            min_pitch: height + gap,
            beacon_size: layout_footprint(tower)?,
            radius: effective_supply_area_distance(store, tower, &beacon.quality)?,
            east_available: fluids == 0 && solids <= 2 && !is_direct_drop,
        })
    }

    /// Every distinct alignment of a machine in the repeating row must receive
    /// the same number of towers. Resolve ties in favour of a smaller offset.
    fn uniform(
        &self,
        pitch: i32,
        step: i32,
        dual: bool,
        required: Option<usize>,
    ) -> Option<ResolvedBeaconGeometry> {
        let mut best = None;
        for offset in 0..step {
            let mut g = ResolvedBeaconGeometry {
                count: 0,
                share: 0.0,
                machine_pitch: pitch,
                beacon_pitch: step,
                offset,
                beacon_size: self.beacon_size,
                radius: self.radius,
                dual_sided: dual,
            };
            let per_side = g.covering_indices(0, self.height).count();
            let count = per_side * if dual { 2 } else { 1 };
            if count == 0
                || required.is_some_and(|r| r != count)
                || best.is_some_and(|b: ResolvedBeaconGeometry| b.count >= count)
            {
                continue;
            }
            let mut y = pitch % step;
            while y != 0 && g.covering_indices(y, self.height).count() == per_side {
                y = (y + pitch) % step;
            }
            if y == 0 {
                g.count = count;
                g.share = per_side as f64 * step as f64 / pitch as f64;
                best = Some(g);
            }
        }
        best
    }

    pub fn automatic(&self, strategy: BeaconLayoutStrategy) -> Option<ResolvedBeaconGeometry> {
        // A compact tower can occupy an otherwise free side or corner
        // in a two-dimensional layout. Only the dense strip templates
        // require space for both an arm and a conveyor along the strip.
        if self.radius <= 0
            || self.radius <= 2 && strategy != BeaconLayoutStrategy::SparseBeaconsDenseMachines
        {
            return None;
        }
        let h = self.beacon_size.1;
        match strategy {
            BeaconLayoutStrategy::Custom => None,
            BeaconLayoutStrategy::DualColumnSandwich => {
                // One beacon period includes all possible machine pitches/phases.
                (self.min_pitch..self.min_pitch + h)
                    .filter_map(|p| self.uniform(p, h, self.east_available, None))
                    .max_by_key(|g| (g.count, std::cmp::Reverse(g.machine_pitch)))
            }
            BeaconLayoutStrategy::SingleColumnDense => (self.min_pitch..self.min_pitch + h)
                .filter_map(|p| self.uniform(p, h, false, None))
                .max_by_key(|g| (g.count, std::cmp::Reverse(g.machine_pitch))),
            BeaconLayoutStrategy::SparseBeaconsDenseMachines => {
                let overlap = self.height + h + 2 * self.radius - 1;
                let group = (overlap - 1) / self.min_pitch + 1;
                self.uniform(self.min_pitch, group * self.min_pitch, false, Some(1))
            }
        }
    }

    /// Reconstruct a solved row from its count and sharing ratio. This also
    /// supports hand-entered uniform rows without persisting a strategy tag.
    pub fn for_config(&self, count: usize, share: f64) -> Option<ResolvedBeaconGeometry> {
        let matches =
            |g: &ResolvedBeaconGeometry| g.count == count && (g.share - share).abs() < 1e-8;
        for strategy in [
            BeaconLayoutStrategy::DualColumnSandwich,
            BeaconLayoutStrategy::SingleColumnDense,
            BeaconLayoutStrategy::SparseBeaconsDenseMachines,
        ] {
            if let Some(g) = self.automatic(strategy).filter(matches) {
                return Some(g);
            }
        }
        if self.radius <= 2 || count == 0 {
            return None;
        }
        let overlap = self.height + self.beacon_size.1 + 2 * self.radius - 1;
        for pitch in self.min_pitch..=self.min_pitch.max(overlap + self.beacon_size.1) {
            for dual in [false, true] {
                if dual && !self.east_available {
                    continue;
                }
                let step = (share * pitch as f64 * if dual { 2.0 } else { 1.0 } / count as f64)
                    .round() as i32;
                if step < self.beacon_size.1 || step > overlap + pitch {
                    continue;
                }
                if let Some(g) = self.uniform(pitch, step, dual, Some(count)).filter(matches) {
                    return Some(g);
                }
            }
        }
        None
    }
}
