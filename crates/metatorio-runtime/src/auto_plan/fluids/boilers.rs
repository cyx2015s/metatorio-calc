//! A working-fluid inlet is distinct from the boiler's fuel inlet. Enumerate
//! both from their own boxes, then bind energy and heat-network choices.
use super::*;
use metatorio_core::BoilerMechanic;
use metatorio_data::{store::AIndexMap, types::BoilerMode};

/// An outlet with its own filter can have a different heat capacity and
/// temperature range. The completely open case follows the incoming fluid.
fn separate_target(
    store: &PrototypeStore,
    b: &BoilerComponent,
    fluid: &FluidComponent,
) -> Result<i32, &'static str> {
    let product = if let Some(out) = b.output_fluid_box.filter.as_deref() {
        store
            .get(PrototypeGroup::Fluid, out)
            .and_then(|r| r.component::<FluidComponent>())
            .ok_or("找不到出口流体")?
    } else {
        fluid
    };
    let t = b
        .separate_target(product)
        .ok_or("缺少目标温度，或目标超出出口流体的温区")?;
    integer_temperature_range([t, t])
        .map(|[point, _]| point)
        .ok_or("出口温度无法用 32 位整数温度表示")
}

/// A fixed outlet can be served by one exact inlet grade. Inside the
/// working box both ends of a strictly increasing step must fit.
struct Window {
    grades: [i32; 2],
    separate: Option<i32>,
}

fn window(
    store: &PrototypeStore,
    b: &BoilerComponent,
    f: &FluidComponent,
) -> Result<Window, &'static str> {
    let [lo, hi] = f.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature);
    let grades = integer_temperature_range([lo, hi]).ok_or("入口温区没有可用的 32 位整数温度")?;
    let separate = match b.mode() {
        BoilerMode::OutputToSeparatePipe => Some(separate_target(store, b, f)?),
        BoilerMode::HeatFluidInside => {
            if grades[0] == grades[1] {
                return Err("在流体箱内加热需要两个不同的整数温度");
            }
            None
        }
    };
    Ok(Window { grades, separate })
}

/// Inspect the working fluid independently of the energy source. A boiler
/// with two fluid boxes can have both problems. Bound open-filter messages.
pub(super) fn working_limit(
    store: &PrototypeStore,
    b: &BoilerComponent,
    selected: Option<&Mechanic>,
) -> Option<String> {
    let row = match selected {
        Some(Mechanic::Boiler(row)) => Some(row),
        _ => None,
    };
    let filter = b
        .fluid_box
        .filter
        .as_deref()
        .or_else(|| row.map(|m| m.fluid.as_str()));
    let mut examples = store.matching_fluids(filter).filter_map(|(name, f)| {
        let [lo, hi] = f.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature);
        if lo > hi || (lo == hi && b.mode() == BoilerMode::HeatFluidInside) {
            // No physically possible heating step, even at full precision.
            return None;
        }
        let reason = match window(store, b, f) {
            Err(reason) => reason,
            Ok(w) => {
                let m = row?;
                if m.temperature.is_none()
                    && integer_temperature_range([f.default_temperature; 2]).is_none()
                {
                    "默认入口温度不能表示为整数温度，请指定入口温度"
                } else if w.separate.is_none()
                    && m.output_temperature.is_none()
                    && integer_temperature_range([hi; 2]).is_none()
                {
                    "默认出口温度不能表示为整数温度，请指定出口温度"
                } else {
                    return None;
                }
            }
        };
        Some((name, lo, hi, reason))
    });
    let (name, lo, hi, reason) = examples.next()?;
    let more = examples.count();
    let also = if more > 0 {
        format!("，另有 {more} 种工质受限")
    } else {
        String::new()
    };
    Some(format!("{name}（[{lo}, {hi}] ℃）{reason}{also}"))
}

impl LocalInputs<'_> {
    pub(in crate::auto_plan) fn boilers(
        &self,
        ctx: &Context<'_>,
        id: IdWithQuality,
        b: &BoilerComponent,
        catalog: &AIndexMap<String, Vec<i32>>,
        out: &mut Vec<Mechanic>,
    ) {
        let mut unit = BoilerMechanic {
            boiler: id,
            ..Default::default()
        };
        if metatorio_core::expand::boiler_heat_load(ctx, b, &unit)
            .is_some_and(|load| load.fraction <= 0.)
        {
            return;
        }
        let store = ctx.prototype;
        for (name, f) in store.matching_fluids(b.fluid_box.filter.as_deref()) {
            let Ok(Window {
                grades: [lo, hi],
                separate,
            }) = window(store, b, f)
            else {
                continue;
            };
            let mut points = catalog.get(name).cloned().unwrap_or_default();
            points.extend([lo, hi]);
            points.extend(self.local_points(name));
            points.retain(|p| (lo..=hi).contains(p));
            points.sort_unstable();
            points.dedup();

            unit.fluid = name.to_owned();
            if let Some(target) = separate {
                for t in points.into_iter().take_while(|&t| t < target) {
                    // Preserve the identity used by existing and excluded rows.
                    unit.temperature = (f64::from(t) != f.default_temperature).then_some(t);
                    out.push(Mechanic::Boiler(unit.clone()));
                }
            } else {
                // A 15→200 step and 15→100→200 use the same total heat
                // but not the same intermediate-flow budget. Keep direct
                // columns as well as the previously available adjacent ones.
                for (i, &t) in points.iter().enumerate() {
                    if metatorio_solver::control::check_cancelled().is_err() {
                        return;
                    }
                    unit.temperature = Some(t);
                    for &to in &points[i + 1..] {
                        unit.output_temperature = Some(to);
                        out.push(Mechanic::Boiler(unit.clone()));
                    }
                }
            }
        }
    }
}
