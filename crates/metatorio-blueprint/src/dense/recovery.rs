//! A direct-drop machine needs a surface belt at the chute, not an unloading
//! arm. Keep the products together only as far as their individual filters.
use super::{Assembly, Candidate, Demand, Parts, pack::Row};
use crate::{
    BeltSpec, LayoutError,
    layout::parse_item_signal,
    pathfinder::{ChannelSplitter, emit_channel_splitters},
    schema::Direction::{self, *},
};

#[derive(Clone, Copy)]
enum Sort {
    // Each consecutive east-facing splitter is one row lower.
    Steps,
    // Fold the filter chain down the side of the machines or underneath.
    Beside,
    Below,
}

fn separate(
    a: &mut Assembly,
    spec: &BeltSpec,
    products: &[(String, f64)],
    (x, y): (i32, i32),
    height: i32,
    sort: Sort,
) -> Result<(i32, i32), LayoutError> {
    let mut filter = |x, y, dir: Direction, key: &str| {
        emit_channel_splitters(
            &mut a.grid,
            spec,
            &[ChannelSplitter {
                x,
                y,
                dir,
                input_priority: None,
                output_priority: Some("left".into()),
                filter: Some(parse_item_signal(key)),
            }],
        )
    };
    let n = products.len() as i32;
    let filters = &products[..products.len() - 1];
    let (last, rate) = products.last().unwrap();
    if matches!(sort, Sort::Steps) {
        let end = x + n;
        for (i, (item, _)) in filters.iter().enumerate() {
            let i = i as i32;
            filter(x + i + 1, y + i, East, item)?;
        }
        a.grid.place_belt_spec(spec, x, y, East)?;
        for (i, (item, rate)) in products.iter().enumerate() {
            let i = i as i32;
            let row = y + i;
            for col in (x + i + 2).min(end)..=end {
                a.grid.place_belt_spec(spec, col, row, East)?;
            }
            a.terminal(item, *rate, true, end + 1, row);
        }
        return Ok((end + 1, height.max(y + n)));
    }

    // Facing south, the left outlet is on the east edge. Leave a belt
    // between successive filters so its neighbour can turn out directly.
    let (col, start) = match sort {
        Sort::Beside => (x + 1, y + 1),
        Sort::Below => (x - 1, height),
        Sort::Steps => unreachable!(),
    };
    for (i, (item, _)) in filters.iter().enumerate() {
        filter(col, start + 2 * i as i32, South, item)?;
    }
    if matches!(sort, Sort::Beside) {
        a.grid.place_belt_spec(spec, x, y, East)?;
        a.grid.place_belt_spec(spec, col, y, South)?;
    } else {
        for row in y..start {
            a.grid.place_belt_spec(spec, x, row, South)?;
        }
    }
    let width = col + 2;
    for (i, (item, rate)) in filters.iter().enumerate() {
        let row = start + 2 * i as i32 + 1;
        a.grid.place_belt_spec(spec, col, row, South)?;
        a.grid.place_belt_spec(spec, col + 1, row, East)?;
        a.terminal(item, *rate, true, width, row);
    }
    let end = start + 2 * (n - 1);
    a.grid.place_belt_spec(spec, col, end, East)?;
    a.grid.place_belt_spec(spec, col + 1, end, East)?;
    a.terminal(last, *rate, true, width, end);
    Ok((width, height.max(end + 1)))
}

fn place(
    name: &str,
    d: &Demand,
    parts: &Parts<'_>,
    arm: (&str, i32),
    (drop_col, drop_row): (i32, i32),
    across: bool,
    sort: Sort,
) -> Result<Candidate, String> {
    let node = &d.nodes[0];
    let (_, h) = node.footprint;
    let count = node.machine_count as i32;
    let (arm, hands) = arm;
    let spec = parts.options.effective_belt_spec();
    let mut a = Assembly::new(name, d);
    // A single straight inlet costs one less column than a turn.
    let turn = count > 1 || hands > 1;
    let (x, y, pitch) = if across {
        (0, 2, (drop_col + 1, 0))
    } else {
        (2 + i32::from(turn), 0, (0, h))
    };
    let last = (x + (count - 1) * pitch.0, y + (count - 1) * pitch.1);
    let end = last.0 + drop_col;
    let mut height = last.1 + h;
    let err = |e: LayoutError| e.to_string();
    // Both arrangements share the same inlet and collector. Across a row,
    // the next machine starts immediately after the previous chute.
    let join = if across && count > 1 {
        height += 1;
        height - 1
    } else if matches!(sort, Sort::Below) {
        last.1 + drop_row
    } else {
        y + drop_row
    };
    for i in 0..count {
        let (u, v) = (x + i * pitch.0, y + i * pitch.1);
        a.group(
            &Row {
                node,
                x: vec![u],
                y: v,
                share: 1. / f64::from(count),
            },
            0,
            Some(East),
            false,
        )?;
        for j in 0..hands {
            let (sx, sy, dir) = if across {
                (u + j, v - 1, North)
            } else {
                (u - 1, v + j, West)
            };
            a.grid
                .place_rect(arm, sx, sy, 1, 1, Some(dir), |_| {})
                .map_err(err)?;
        }
        if across {
            for row in v + drop_row..join {
                a.grid
                    .place_belt_spec(&spec, u + drop_col, row, South)
                    .map_err(err)?;
            }
        }
    }
    if across {
        for col in 0..last.0 + hands {
            a.grid.place_belt_spec(&spec, col, 0, East).map_err(err)?;
        }
        for col in drop_col..end {
            a.grid
                .place_belt_spec(&spec, col, join, East)
                .map_err(err)?;
        }
    } else {
        a.grid.place_belt_spec(&spec, 0, 0, East).map_err(err)?;
        if turn {
            for row in 0..last.1 + hands {
                a.grid.place_belt_spec(&spec, 1, row, South).map_err(err)?;
            }
        }
        for row in drop_row..=last.1 + drop_row {
            if row != join {
                let dir = if row < join { South } else { North };
                a.grid.place_belt_spec(&spec, end, row, dir).map_err(err)?;
            }
        }
    }
    let (width, height) = if d.outputs.len() == 1 {
        a.grid
            .place_belt_spec(&spec, end, join, East)
            .map_err(err)?;
        let (item, rate) = &d.outputs[0];
        a.terminal(item, *rate, true, end + 1, join);
        (end + 1, height)
    } else {
        separate(&mut a, &spec, &d.outputs, (end, join), height, sort).map_err(err)?
    };
    a.terminal(&d.inputs[0].0, d.inputs[0].1, false, width, 0);
    a.finish(d, parts.options, width, height)
}

pub(super) fn build(name: &str, demand: &Demand, parts: &Parts<'_>) -> Result<Candidate, String> {
    let [node] = demand.nodes.as_slice() else {
        return Err("直落回收仅支持单道工序".into());
    };
    if !node.is_direct_drop
        || node.machine_count == 0
        || demand.inputs.len() != 1
        || demand.outputs.is_empty()
        || !demand.fluids.is_empty()
    {
        return Err("直落回收需要单一物品输入及至少一种物品产出".into());
    }
    let (w, h) = node.footprint;
    let center = (f64::from(w) * 0.5, f64::from(h) * 0.5);
    let (col, row) = parts
        .ports
        .direct_drop_tile(&node.machine, center, East)
        .ok_or_else(|| format!("设备 {} 缺少有效的直落位置", node.machine))?;
    if col < w || !(0..h).contains(&row) {
        return Err("直落点不在机器东侧可接驳范围".into());
    }
    if (i64::from(col) + 1) * i64::from(h) * node.machine_count as i64 > super::MAX_AREA {
        return Err("直落回收布局超出搜索面积预算".into());
    }
    // The chute only reaches one side of the collector and cannot rely
    // on belt stacking technology to stack its products.
    let limit = parts.speed / (2. * f64::from(parts.options.belt_stack_size.max(1)));
    if demand.inputs[0].1 > parts.speed + crate::boundary::EPS
        || node.outputs.iter().map(|(_, rate)| rate).sum::<f64>() > limit + crate::boundary::EPS
    {
        return Err("回收进料超过一条带或混合直落产物超过单侧带速".into());
    }
    let arm = parts
        .hands(
            1,
            false,
            &demand.inputs[0].0,
            demand.inputs[0].1 / node.machine_count as f64,
        )
        .ok_or("直落回收需要单格进料机械臂")?;
    let mut best: Option<Candidate> = None;
    let mut reason = "回收机进料面不足以容纳机械臂".to_string();
    for across in [false, true] {
        if arm.1 > if across { w } else { h } {
            continue;
        }
        for sort in [Sort::Steps, Sort::Beside, Sort::Below] {
            if demand.outputs.len() == 1 && !matches!(sort, Sort::Steps) {
                break;
            }
            match place(name, demand, parts, arm, (col, row), across, sort) {
                Ok(c)
                    if best
                        .as_ref()
                        .is_none_or(|b| c.layout.compact_score() < b.layout.compact_score()) =>
                {
                    best = Some(c)
                }
                Ok(_) => (),
                Err(error) => reason = error,
            }
        }
    }
    best.ok_or(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BeltTier, LayoutOptions, boundary,
        dense::demand::{
            extract,
            tests::{DATA, scenario},
        },
        verify_generated,
    };

    fn demand(recipe: &str, amount: f64) -> Demand {
        let (store, ports) = &*DATA;
        let (factory, solve) = scenario("recycler", &[(recipe, amount)]);
        extract(&factory, &solve, store, ports, &Default::default()).unwrap()
    }

    fn check(c: &Candidate, options: &LayoutOptions, count: usize, outputs: usize) {
        let (store, ports) = &*DATA;
        let audit = verify_generated(&c.blueprint, options, &c.plan, &c.layout, store, ports);
        assert!(audit.passed, "{audit:?}");
        let budget = boundary::measure(&c.plan, &c.layout, options);
        assert!(budget.is_minimal());
        assert_eq!((budget.input_ports, budget.output_ports), (1, outputs));
        let entities = &c.blueprint.entities;
        assert_eq!(
            entities.iter().filter(|e| e.filter.is_some()).count(),
            outputs - 1
        );
        let machines: Vec<_> = entities.iter().filter(|e| e.name == "recycler").collect();
        assert_eq!(machines.len(), count);
        for e in machines {
            assert_eq!(e.direction, Some(East.as_u8()));
            assert!(e.recipe.is_none() && e.recipe_quality.is_none());
        }
    }

    #[test]
    fn scrap_sorters_connect_all_twelve_products_to_separate_outlets() {
        let d = demand("scrap-recycling", 12.);
        let options = LayoutOptions {
            belt_tier: BeltTier::Blue,
            ..Default::default()
        };
        let parts = Parts {
            options: &options,
            ports: &DATA.1,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let arm = parts
            .hands(1, false, &d.inputs[0].0, d.inputs[0].1 / 12.)
            .unwrap();
        for sort in [Sort::Steps, Sort::Beside, Sort::Below] {
            let c = place("scrap", &d, &parts, arm, (4, 0), false, sort).unwrap();
            check(&c, &options, 12, 12);
        }
        let c = build("scrap", &d, &parts).unwrap();
        check(&c, &options, 12, 12);
        assert!(c.layout.area() <= 10 * 24);
    }

    #[test]
    fn ordinary_recycling_uses_the_long_face_for_fast_loading() {
        let mut options = LayoutOptions {
            belt_tier: BeltTier::Blue,
            ..Default::default()
        };
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        let parts = Parts {
            options: &options,
            ports: &DATA.1,
            speed: options.effective_belt_spec().items_per_sec,
        };
        for (recipe, n) in [
            ("iron-gear-wheel-recycling", 1),
            ("electronic-circuit-recycling", 2),
            ("low-density-structure-recycling", 3),
        ] {
            let c = build(recipe, &demand(recipe, 1.), &parts).unwrap();
            check(&c, &options, 1, n);
        }
    }

    #[test]
    fn modded_chute_can_skip_a_column_and_drop_off_centre() {
        let registry = |category: &str, bias: f64| {
            crate::FluidPortRegistry::from_raw_dump(&serde_json::json!({
                (category): {"sifter": {
                    "collision_box": [[-1.4, -2.4], [1.4, 2.4]],
                    "energy_source": {"type": "electric"},
                    "vector_to_place_result": {"x": bias, "y": -4.1}
                }},
                "inserter": {"fast-inserter": {
                    "energy_source": {"type": "electric"},
                    "rotation_speed": 0.04,
                    "pickup_position": [0, -1],
                    "insert_position": [0, 1.2]
                }}
            }))
        };
        let ports = registry("furnace", 1.2);
        let options = LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports: &ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let mut d = demand("iron-gear-wheel-recycling", 0.05);
        d.nodes[0].machine = "sifter".into();
        d.nodes[0].footprint = (5, 3);
        let c = build("sifter", &d, &parts).unwrap();
        let errors = |p: &crate::FluidPortRegistry| {
            crate::topology::verify_item_transport(&c.blueprint, &c.plan, &c.layout, p, &options)
        };
        assert!(errors(&ports).is_empty());
        // The same physical belt cannot collect a drop two rows farther up.
        assert!(!errors(&registry("furnace", -1.2)).is_empty());

        // An assembler with the very same chute still needs a recipe.
        let assembler = registry("assembling-machine", 1.2);
        assert_eq!(ports.is_furnace("sifter"), Some(true));
        assert_eq!(assembler.is_furnace("sifter"), Some(false));
        assert!(!errors(&assembler).is_empty());
        d.nodes[0].is_furnace = false;
        d.nodes[0].recipe_quality = "uncommon".into();
        d.nodes[0].machine_modules = vec![("speed-module".into(), "normal".into())];
        let parts = Parts {
            ports: &assembler,
            ..parts
        };
        let c = build("sifter", &d, &parts).unwrap();
        let e = c
            .blueprint
            .entities
            .iter()
            .find(|e| e.name == "sifter")
            .unwrap();
        assert_eq!(e.recipe.as_deref(), Some(d.nodes[0].recipe.as_str()));
        assert_eq!(e.recipe_quality.as_deref(), Some("uncommon"));
        assert_eq!(
            e.items,
            crate::schema::build_module_insert_plans(
                &d.nodes[0].machine_modules,
                crate::schema::INVENTORY_ASSEMBLING_MACHINE_MODULES
            )
        );
        assert!(
            crate::topology::verify_item_transport(
                &c.blueprint,
                &c.plan,
                &c.layout,
                &assembler,
                &options,
            )
            .is_empty()
        );
    }

    #[test]
    fn stacked_inputs_do_not_increase_the_chute_capacity() {
        let options = LayoutOptions {
            belt_tier: BeltTier::Red,
            belt_stack_size: 4,
            ..Default::default()
        };
        let parts = Parts {
            options: &options,
            ports: &DATA.1,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let d = demand("scrap-recycling", 12.);
        assert!(build("scrap", &d, &parts).is_err());
    }
}
