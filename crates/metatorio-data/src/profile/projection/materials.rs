//! Check the visible production declarations once, before a World or
//! a direct blueprint reader can accept a dangling script-only material.
use crate::store::PrototypeGroup;
use crate::types::{ItemProduct, Product};
use crate::{ItemComponent, MinableProperties, PlantComponent};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn check(dump: &Value, reserved: &BTreeSet<String>) -> Result<(), String> {
    let is_reserved = |v: &Value| v.as_str().is_some_and(|n| reserved.contains(n));
    let mentions = |v: &Value| {
        v.as_array()
            .is_some_and(|list| list.iter().any(|p| is_reserved(&p["name"])))
    };
    let active = |p: &ItemProduct| reserved.contains(&p.name) && p.normalized_output().base != 0.;
    let issue = |owner: &str, field: &str, item: &str| {
        format!("{owner} 的{field}仍在使用脚本专用插件 {item}")
    };

    // Retired recipes only contribute to intrinsic item weights.
    for (name, recipe) in dump["recipe"].as_object().into_iter().flatten() {
        for field in ["ingredients", "results"] {
            for entry in recipe[field].as_array().into_iter().flatten() {
                let Some(item) = entry["name"].as_str().or_else(|| entry[0].as_str()) else {
                    continue;
                };
                if entry["type"] == "fluid" || !reserved.contains(item) {
                    continue;
                }
                // Preserve legacy short forms. Typed products use the same
                // probabilities, amount range and extra fraction as expansion.
                if field == "results" && entry.is_object() {
                    let output = ItemProduct::deserialize(entry).map_err(|e| e.to_string())?;
                    if !active(&output) {
                        continue;
                    }
                }
                return Err(issue(name, "配方", item));
            }
        }
        if let Some(item) = recipe["result"].as_str().filter(|i| reserved.contains(*i)) {
            return Err(issue(name, "配方", item));
        }
    }

    let mut planted = BTreeSet::new();
    for kind in PrototypeGroup::Item.classes() {
        for (name, raw) in dump[kind].as_object().into_iter().flatten() {
            if let Some(plant) = raw["plant_result"].as_str() {
                planted.insert(plant);
            }
            // Typed decoding is only needed for a possible collision.
            if !is_reserved(&raw["spoil_result"])
                && !is_reserved(&raw["burnt_result"])
                && !mentions(&raw["rocket_launch_products"])
            {
                continue;
            }
            let mut source = raw.clone();
            crate::adapt::adapt_item_fuel_categories(&mut source);
            let item: ItemComponent = serde_json::from_value(source).map_err(|e| e.to_string())?;
            if item.spoil_ticks.unwrap_or_default() > 0
                && let Some(result) = &item.spoil_result
                && reserved.contains(result)
            {
                return Err(issue(name, "变质产物", result));
            }
            if item.fuel_value().amount > 0.
                && !item.fuel_categories.is_empty()
                && reserved.contains(&item.burnt_result)
            {
                return Err(issue(name, "燃尽产物", &item.burnt_result));
            }
            if let Some(output) = item.rocket_launch_products.iter().find(|p| active(p)) {
                return Err(issue(name, "发射产物", &output.name));
            }
        }
    }

    // Don't treat a building's pickup result as a mining operation.
    for kind in ["resource", "plant"] {
        for (name, row) in dump[kind].as_object().into_iter().flatten() {
            let raw = &row["minable"];
            if !is_reserved(&raw["result"]) && !mentions(&raw["results"]) {
                continue;
            }
            // MinableProperties already resolves plural-over-single precedence.
            let mine: MinableProperties =
                serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
            if kind == "plant" {
                let plant = PlantComponent::deserialize(row).map_err(|e| e.to_string())?;
                if !planted.contains(name.as_str()) || plant.growth_ticks == 0 {
                    continue;
                }
            } else if mine.mining_time <= 0. {
                continue;
            }
            if let Some(result) = &mine.result
                && mine.count.unwrap_or(1) > 0
                && reserved.contains(result)
            {
                return Err(issue(name, "采集产物", result));
            }
            for output in &mine.results {
                if let Product::Item(item) = output
                    && active(item)
                {
                    return Err(issue(name, "采集产物", &item.name));
                }
            }
        }
    }
    Ok(())
}
