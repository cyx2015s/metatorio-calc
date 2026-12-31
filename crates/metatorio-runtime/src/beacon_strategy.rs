//! Instantiate workspace preferences against the common physical geometry.
use crate::document::AutoBeaconPlan;
use metatorio_core::BeaconConfig;
pub use metatorio_core::beacon::*;
use metatorio_data::{RecipeComponent, store::PrototypeStore};

/// 将项目级 `AutoBeaconPlan` 针对具体机器原型实例化为求解器使用的 `Vec<BeaconConfig>`。
///
/// - `Custom`：按用户填写的实际塔数与插件数装配，排除数量为零的草稿；
/// - `DualColumnSandwich` / `SparseBeaconsDenseMachines`：根据机器与信标几何自动推导
///   `count` 与 `share`，并将单座信标内的插件配置按 `count` 展开为 `BeaconConfig.modules`。
pub fn resolve_auto_beacon_plan(
    store: &PrototypeStore,
    plan: &AutoBeaconPlan,
    machine_id: &str,
    recipe: Option<&RecipeComponent>,
) -> Option<Vec<BeaconConfig>> {
    let towers = match plan.strategy {
        BeaconLayoutStrategy::Custom => {
            plan.module_config
                .installed(store, machine_id)
                .into_owned()
                .beacons
        }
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
    use metatorio_core::IdWithQuality;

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
                "oil-refinery": {"crafting_speed": 1, "allowed_effects":["speed"]}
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
            let (_, height) = layout_footprint(store.entity(machine).unwrap()).unwrap();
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
                    let rows = g.tower_rows(height, machines);
                    for i in 0..machines {
                        let y = i as i32 * g.machine_pitch;
                        let reached = rows
                            .iter()
                            .filter(|&&t| {
                                t - g.radius < y + height && t + g.beacon_size.1 + g.radius > y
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
