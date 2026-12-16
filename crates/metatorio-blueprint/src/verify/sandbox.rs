//! The production graph ends at belt / pipe terminals. Separately
//! check the actual loader footprint and the contents and direction
//! of every external source and sink in an attached sandbox.
use super::*;
use crate::topology::{dir, step};
use std::collections::BTreeMap;

type Tile = (i32, i32);

fn item_chest(chest: &BlueprintEntity, key: &str, feed: bool) -> bool {
    if chest.name != "infinity-chest" {
        return false;
    }
    let Some(settings) = chest.infinity_settings.as_ref() else {
        return false;
    };
    let filters = settings
        .get("filters")
        .and_then(|v| v.as_array())
        .map_or(&[][..], Vec::as_slice);
    if !feed {
        return settings["remove_unfiltered_items"] == true && filters.is_empty();
    }
    let [f] = filters else {
        return false;
    };
    let (item, quality) = key.split_once('@').unwrap_or((key, "normal"));
    f["index"] == 1
        && f["mode"] == "at-least"
        && f["name"] == item
        && f["quality"].as_str().unwrap_or("normal") == quality
        && f["count"].as_u64().is_some_and(|n| n > 0)
}

fn fluid_pipe(pipe: &BlueprintEntity, plan: &BusPlan, key: &str, feed: bool) -> bool {
    if pipe.name != "infinity-pipe" {
        return false;
    }
    let Some(settings) = pipe.infinity_settings.as_ref() else {
        return false;
    };
    if settings["name"] != key {
        return false;
    }
    if !feed {
        return settings["mode"] == "at-most" && settings["percentage"].as_f64() == Some(0.);
    }
    settings["mode"] == "at-least"
        && settings["percentage"].as_f64() == Some(1.)
        && settings["temperature"].as_f64().is_some_and(|t| {
            plan.fluid_temperatures
                .get(key)
                .is_none_or(|&[lo, hi]| (f64::from(lo)..=f64::from(hi)).contains(&t))
        })
}

pub(super) fn check(
    bp: &Blueprint,
    tiles: &HashMap<Tile, usize>,
    plan: &BusPlan,
    layout: &LayoutReport,
    store: &PrototypeStore,
    options: &LayoutOptions,
) -> (Vec<String>, Vec<String>) {
    let mut items = Vec::new();
    let mut fluids = Vec::new();
    let at = |tile: Tile| tiles.get(&tile).map(|&i| &bp.entities[i]);
    let spec = options.effective_belt_spec();
    let base = spec.items_per_sec / f64::from(options.belt_stack_size.max(1));
    let loader = crate::sandbox_io::resolve_loader_name(store, base, &spec.belt_name);
    let linked = |tile, face: Direction, key: &str, feed: bool| {
        let direction = if feed { face.opposite() } else { face };
        let expected = if feed { "output" } else { "input" };
        at(step(tile, face, 1)).is_some_and(|e| {
            e.name == loader
                && dir(e) == direction
                && e.io_type.as_deref() == Some(expected)
                && at(step(tile, face, 2)).is_some_and(|far| far.entity_number == e.entity_number)
        }) && at(step(tile, face, 3)).is_some_and(|chest| item_chest(chest, key, feed))
    };
    let ends = layout.terminals(plan);
    let mut rates = BTreeMap::<&str, f64>::new();
    for (l, terminal) in layout.bus_item_lanes.iter().zip(ends.items) {
        let key = &l.item;
        if let Some(rate) = terminal.input {
            *rates.entry(key).or_default() += rate;
            // Stacked feeders use inserters and ordinary transport belts.
            // The item graph traces those from the actual filtered chests.
            let tile = l.path.first().copied().unwrap_or((l.x_start, l.y));
            if options.belt_stack_size <= 1
                && !at(tile).is_some_and(|e| linked(tile, dir(e).opposite(), key, true))
            {
                items.push(format!("沙盒 {key} 入口 {tile:?} 的装卸机或供料箱异常"));
            }
        }
        if terminal.output.is_some() {
            let tile = l.path.last().copied().unwrap_or((l.x_end, l.y));
            if !at(tile).is_some_and(|e| linked(tile, dir(e), key, false)) {
                items.push(format!("沙盒 {key} 出口 {tile:?} 的装卸机或回收箱异常"));
            }
        }
    }
    for (key, rate) in &plan.external_items {
        if !rates
            .get(key.as_str())
            .is_some_and(|sum| (sum - rate).abs() <= 1e-6 * rate.max(1.))
        {
            items.push(format!("沙盒 {key} 各入口流量合计与求解值不符"));
        }
    }
    for (l, terminal) in layout.bus_fluid_lanes.iter().zip(ends.fluids) {
        let key = &l.fluid;
        if terminal.input.is_some() {
            let tile = l.path.first().copied().unwrap_or((l.x_start, l.y));
            if !at(step(tile, l.inlet_side.unwrap_or(Direction::West), 1))
                .is_some_and(|e| fluid_pipe(e, plan, key, true))
            {
                fluids.push(format!("沙盒 {key} 入口 {tile:?} 缺失或供液设置异常"));
            }
        }
        if terminal.output.is_some() {
            let tile = l.path.last().copied().unwrap_or((l.x_end, l.y));
            if !at(step(tile, l.outward(), 1)).is_some_and(|e| fluid_pipe(e, plan, key, false)) {
                fluids.push(format!("沙盒 {key} 出口 {tile:?} 缺失或排液设置异常"));
            }
        }
    }
    (items, fluids)
}
