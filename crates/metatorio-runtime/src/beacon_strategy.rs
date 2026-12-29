//! 自动规划信标布局策略与几何自动推导。
//!
//! 求解枚举层（`auto_plan` / `column_gen`）与蓝图生成层（`metatorio-blueprint`）共享同一套
//! 几何模型。count 是逐机覆盖数，share 按周期性长排摊销；有限分支端点需要额外信标。

use metatorio_core::{BeaconConfig, IdWithQuality};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{EnergySource, Ingredient, Product};
use metatorio_data::{BeaconComponent, EntityComponent, QualityComponent};
use metatorio_data::{CraftingMachineComponent, RecipeComponent};
use serde::{Deserialize, Serialize};

use crate::document::{AutoBeaconPlan, BeaconLayoutStrategy};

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

pub use metatorio_core::modules::effective_beacon_module_slots;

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

/// 将项目级 `AutoBeaconPlan` 针对具体机器原型实例化为求解器使用的 `Vec<BeaconConfig>`。
///
/// - `Custom`：原样透传用户手填的 `plan.module_config.beacons`；
/// - `DualColumnSandwich` / `SparseBeaconsDenseMachines`：根据机器与信标几何自动推导
///   `count` 与 `share`，并将单座信标内的插件配置按 `count` 展开为 `BeaconConfig.modules`。
pub fn resolve_auto_beacon_plan(
    store: &PrototypeStore,
    plan: &AutoBeaconPlan,
    machine_id: &str,
    recipe: Option<&RecipeComponent>,
) -> Option<Vec<BeaconConfig>> {
    let towers = match plan.strategy {
        BeaconLayoutStrategy::Custom => plan.module_config.beacons.clone(),
        BeaconLayoutStrategy::DualColumnSandwich
        | BeaconLayoutStrategy::SingleColumnDense
        | BeaconLayoutStrategy::SparseBeaconsDenseMachines => {
            let template = plan.module_config.beacons.first()?;
            if template.beacon.id.is_empty() {
                return None;
            }
            let geom = BeaconRow::for_recipe(store, machine_id, &template.beacon, recipe)?
                .automatic(plan.strategy)?;
            let per_tower_slots = effective_beacon_module_slots(store, &template.beacon);
            let mut remaining = per_tower_slots;
            let mut scaled_modules = Vec::with_capacity(template.modules.len());
            for (module, per_tower_qty) in &template.modules {
                let per_tower_qty = *per_tower_qty;
                let take = per_tower_qty.min(remaining);
                if take > 0 {
                    scaled_modules.push((module.clone(), take * geom.count));
                    remaining -= take;
                }
            }
            vec![BeaconConfig {
                modules: scaled_modules,
                beacon: template.beacon.clone(),
                count: geom.count,
                share: geom.share,
            }]
        }
    };
    // A single template can produce several interfering towers. Check its
    // actual count once, before building full candidates or pricing groups.
    metatorio_core::modules::check_beacon_channels(store, machine_id, &towers).ok()?;
    Some(towers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_range_is_bounded_before_rounding_to_tile_edges() {
        let dump = serde_json::json!({
            "quality": {
                "normal":{"level":0,"next":"rare"},
                "rare":{"level":2,"beacon_supply_area_distance_bonus":2.5}
            },
            "beacon": {
                "far":{"supply_area_distance":64,"quality_affects_supply_area_distance":true},
                "near":{"supply_area_distance":3,"quality_affects_supply_area_distance":true},
                "fixed":{"supply_area_distance":3,"quality_affects_supply_area_distance":false}
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let reach = |name: &str| {
            effective_supply_area_distance(&store, store.entity(name).unwrap(), "rare").unwrap()
        };
        assert_eq!(reach("far"), 64);
        assert_eq!(reach("near"), 6);
        assert_eq!(reach("fixed"), 3);
    }

    fn vanilla_store() -> PrototypeStore {
        let dump = serde_json::json!({
            "assembling-machine": {
                "assembling-machine-3": {
                    "type": "assembling-machine",
                    "name": "assembling-machine-3",
                    "collision_box": [[-1.2, -1.2], [1.2, 1.2]]
                },
                "electromagnetic-plant": {
                    "type": "assembling-machine",
                    "name": "electromagnetic-plant",
                    "collision_box": [[-1.7, -1.7], [1.7, 1.7]]
                },
                "foundry": {
                    "type": "assembling-machine",
                    "name": "foundry",
                    "collision_box": [[-2.2, -2.2], [2.2, 2.2]]
                }
            },
            "beacon": {
                "beacon": {
                    "type": "beacon",
                    "name": "beacon",
                    "collision_box": [[-1.2, -1.2], [1.2, 1.2]],
                    "supply_area_distance": 3,
                    "module_slots": 2,
                    "distribution_effectivity": 1.5,
                    "energy_usage": "480kW",
                    "energy_source": { "type": "electric" }
                }
            }
        });
        PrototypeStore::load(&dump).expect("parse minimal dump")
    }

    #[cfg(feature = "highs")]
    #[test]
    fn physical_dimensions_drive_cost_and_layout_without_guessing_from_names() {
        use metatorio_core::{LocalActivity, RecipeMechanic, expand::instance_cost};
        let store = PrototypeStore::load(&serde_json::json!({
            "assembling-machine": {
                "press": {"tile_width": 2, "tile_height": 6,
                    "collision_box": [[-1.2,-1.2],[1.2,1.2]]},
                "oil-refinery": {"crafting_speed": 1}
            },
            "beacon": {"tower": {"tile_width": 3, "tile_height": 3, "supply_area_distance": 3}}
        }))
        .unwrap();
        let cost = |name: &str| {
            instance_cost(
                &store,
                &LocalActivity::recipe(RecipeMechanic {
                    machine: name.into(),
                    ..Default::default()
                }),
            )
        };
        let mut manual = AutoBeaconPlan::default();
        manual.module_config.beacons.push(BeaconConfig {
            beacon: "tower".into(),
            ..Default::default()
        });
        let auto = AutoBeaconPlan {
            strategy: BeaconLayoutStrategy::SparseBeaconsDenseMachines,
            ..manual.clone()
        };
        // The collision box alone would imply 3×3, not the explicit 2×6.
        assert_eq!(cost("press"), 12.);
        let row = BeaconRow::for_recipe(&store, "press", &"tower".into(), None).unwrap();
        let layout = row.automatic(auto.strategy).unwrap();
        assert_eq!(
            (layout.machine_pitch, layout.count, layout.share),
            (6, 1, 3.)
        );

        // A stock name with no dimensions is still an unknown footprint.
        assert_eq!(cost("oil-refinery"), 16.);
        let (variants, missing_layout) = crate::auto_plan::beacon_variants(
            &store,
            &[&auto, &manual],
            "oil-refinery",
            None,
            true,
        );
        assert!(missing_layout);
        assert_eq!(variants, [vec![], manual.module_config.beacons]);
    }

    #[test]
    fn dual_column_sandwich_vanilla_geometries() {
        let store = vanilla_store();
        let beacon = IdWithQuality::new("beacon", "normal");

        for (machine, pitch, count, share) in [
            ("assembling-machine-3", 3, 8, 4.0),
            ("electromagnetic-plant", 4, 8, 3.0),
            ("foundry", 6, 10, 2.5),
        ] {
            let row = BeaconRow::for_recipe(&store, machine, &beacon, None).unwrap();
            let dense = row
                .automatic(BeaconLayoutStrategy::DualColumnSandwich)
                .unwrap();
            assert_eq!(
                (dense.machine_pitch, dense.count, dense.share),
                (pitch, count, share)
            );
            let sparse = row
                .automatic(BeaconLayoutStrategy::SparseBeaconsDenseMachines)
                .unwrap();
            assert_eq!(sparse.count, 1);
            for g in [dense, sparse] {
                for machines in 1..=9 {
                    let rows = g.tower_rows(row.height, machines);
                    for i in 0..machines {
                        let y = i as i32 * g.machine_pitch;
                        let reached = rows
                            .iter()
                            .filter(|&&t| {
                                t - g.radius < y + row.height && t + g.beacon_size.1 + g.radius > y
                            })
                            .count();
                        assert_eq!(reached * if g.dual_sided { 2 } else { 1 }, g.count);
                    }
                }
            }
        }
    }

    #[test]
    fn compact_tower_has_a_single_receiver_effect_even_at_row_ends() {
        for height in 2..=9 {
            let row = BeaconRow::new(height, height, (2, 2), 2, true);
            let g = row
                .automatic(BeaconLayoutStrategy::SparseBeaconsDenseMachines)
                .unwrap();
            assert_eq!(g.count, 1);
            assert_eq!(row.for_config(1, g.share), Some(g));
            assert!(
                row.automatic(BeaconLayoutStrategy::DualColumnSandwich)
                    .is_none()
            );
            for n in 1..=12 {
                let towers = g.tower_rows(height, n);
                for i in 0..n as i32 {
                    let y = height * i;
                    assert_eq!(
                        towers
                            .iter()
                            .filter(|&&v| v - 2 < y + height && v + 4 > y)
                            .count(),
                        1
                    );
                }
            }
        }
    }

    #[test]
    fn single_column_dense_is_always_single_sided() {
        let store = vanilla_store();
        let beacon = IdWithQuality::new("beacon", "normal");
        let row = BeaconRow::for_recipe(&store, "assembling-machine-3", &beacon, None).unwrap();
        let dual = row
            .automatic(BeaconLayoutStrategy::DualColumnSandwich)
            .unwrap();
        let single = row
            .automatic(BeaconLayoutStrategy::SingleColumnDense)
            .unwrap();
        assert!(dual.dual_sided);
        assert!(!single.dual_sided);
        assert_eq!(dual.count, single.count * 2);
    }
}
