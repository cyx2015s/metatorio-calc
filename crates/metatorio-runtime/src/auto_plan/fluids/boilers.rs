//! A working-fluid inlet is distinct from the boiler's fuel inlet. Enumerate
//! both from their own boxes, then bind energy and heat-network choices.
use super::*;
use metatorio_core::{BoilerMechanic, energy::WorkingWindow};
use metatorio_data::{store::AIndexMap, types::BoilerMode};

/// Inspect the working fluid independently of the energy source. A boiler
/// with two fluid boxes can have both problems. Bound open-filter messages.
pub(super) fn working_limit(
    store: &PrototypeStore,
    b: &BoilerComponent,
    selected: Option<&LocalActivity>,
) -> Option<String> {
    let filter = b.fluid_box.filter().or_else(|| {
        selected
            .and_then(|m| m.components().fluid)
            .map(String::as_str)
    });
    let mut examples = store.matching_fluids(filter).filter_map(|(name, f)| {
        let [lo, hi] = f.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature);
        if lo > hi || (lo == hi && b.mode() == BoilerMode::HeatFluidInside) {
            // No physically possible heating step, even at full precision.
            return None;
        }
        let reason = WorkingWindow::boiler(store, b, f).err()?;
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
        catalog: &AIndexMap<String, Vec<Temperature>>,
        out: &mut Vec<LocalActivity>,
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
        for (name, f) in store.matching_fluids(b.fluid_box.filter()) {
            let Ok(WorkingWindow {
                grades: [lo, hi],
                separate,
                ..
            }) = WorkingWindow::boiler(store, b, f)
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
                    out.push(LocalActivity::boiler(unit.clone()));
                }
            } else {
                // A 15→200 step and 15→100→200 use the same total heat
                // but not the same intermediate-flow budget. Keep direct
                // columns as well as the previously available adjacent ones.
                for (i, &t) in points.iter().enumerate() {
                    if metatorio_tasks::check_cancelled().is_err() {
                        return;
                    }
                    unit.temperature = Some(t);
                    for &to in &points[i + 1..] {
                        unit.output_temperature = Some(to);
                        out.push(LocalActivity::boiler(unit.clone()));
                    }
                }
            }
        }
    }
}
