//! Reserve emission-sensitive fuel draws before allocating interchangeable
//! watts. All capacities below are totals from the unscaled solved amounts.
use super::{ActiveRow, Context, ExtractError, Mechanic, Port, Source};
use metatorio_data::ItemComponent;
use std::collections::BTreeMap;

impl<T> Port<'_, T> {
    fn reserve(&mut self, watts: f64) -> bool {
        let Some(used) = &mut self.reserved else {
            return false;
        };
        *used += watts;
        // Allow rounding of a saturated LP row, never an absolute quantity
        // of free fuel. Keep self.watts for the item/ash conversion ratio.
        used.is_finite() && self.watts.is_finite() && *used - self.watts <= self.watts * 1e-8
    }
}

pub(super) fn reserve(
    rows: &[ActiveRow<'_>],
    ctx: &Context<'_>,
    supplies: &mut [Port<'_, Source>],
    demands: &mut [Port<'_>],
) -> Result<Vec<(usize, usize, f64)>, ExtractError> {
    let mut fixed = Vec::new();
    if !demands.iter().any(|d| d.reserved.is_some()) {
        return Ok(fixed);
    }
    let mut sources = BTreeMap::new();
    for (j, supply) in supplies.iter_mut().enumerate() {
        let Source::Row(index) = supply.row else {
            continue;
        };
        // Categories and the burnt-product flag have already been expanded
        // from this very item. Reuse the same compatibility test as allocate.
        let source = &rows[index];
        let Mechanic::ItemFuel(converter) = source.mechanic else {
            return Err(ExtractError::Fuel(format!(
                "机制 #{} 不是物品燃料转换器",
                source.sol.mechanic.0
            )));
        };
        let item = ctx
            .prototype
            .item(&converter.item.id)
            .and_then(|r| r.component::<ItemComponent>())
            .filter(|p| p.fuel_emissions_multiplier.is_finite())
            .ok_or_else(|| {
                ExtractError::Fuel(format!("无法确定燃料 {} 的排放倍率", converter.item.id))
            })?;
        if item.fuel_emissions_multiplier != 1. {
            supply.reserved = Some(0.);
            sources.insert(source.sol.mechanic, j);
        }
    }
    for (i, demand) in demands.iter_mut().enumerate() {
        let sink = rows[demand.row].sol;
        let Some(draws) = &sink.fuel_draws else {
            continue;
        };
        for draw in draws {
            let invalid = |why: &str| {
                ExtractError::Fuel(format!(
                    "物品燃料分配 #{} → #{}（{} W）无效：{why}。请重新求解。",
                    draw.source.0, sink.mechanic.0, draw.watts
                ))
            };
            if !draw.watts.is_finite() || draw.watts <= 0. {
                return Err(invalid("分配功率必须是有限正数"));
            }
            let &j = sources.get(&draw.source).ok_or_else(|| {
                invalid("来源必须是已启用、有用量且排放倍率不为 1 的物品燃料转换器")
            })?;
            let supply = &mut supplies[j];
            if !demand.accepts(supply) {
                return Err(invalid("燃料类别或燃尽产物槽不兼容"));
            }
            if !supply.reserve(draw.watts) || !demand.reserve(draw.watts) {
                return Err(invalid("累计分配超出燃料供给或设备需求"));
            }
            fixed.push((i, j, draw.watts));
        }
    }
    Ok(fixed)
}
