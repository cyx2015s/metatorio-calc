//! One catalogue walk for inlet diagnostics and fixed or deferred choices.
//! A fixed filter is a direct lookup. Open devices work with the current
//! catalogue (including retirements), even when a carrier is made on site.
use super::*;
use metatorio_core::energy::GeneratorWindow;
use metatorio_data::store::AIndexMap;

type Bounded<'a> = (&'a str, &'a FluidComponent, [f64; 2]);

pub(super) fn energy<'a>(
    store: &'a PrototypeStore,
    s: &'a FluidEnergySource,
) -> impl Iterator<Item = Bounded<'a>> + use<'a> {
    let filter = s.fluid_box.filter();
    store
        .matching_fluids(filter)
        .filter_map(move |(name, f)| Some((name, f, fluid_energy_bounds(s, name, f)?)))
}

/// Without a fixed fluid Factorio needs an explicit rating. Old, manually
/// configured rows already have a carrier, and are still inspected as such.
pub(super) fn generator<'a>(
    store: &'a PrototypeStore,
    g: &'a GeneratorComponent,
    selected: Option<&str>,
) -> Result<
    impl Iterator<Item = (&'a str, &'a FluidComponent, GeneratorWindow)> + use<'a>,
    &'static str,
> {
    let filter = g
        .fluid_box
        .filter()
        .or(selected.filter(|id| !id.is_empty()));
    if filter.is_none() && g.max_power_output.is_none() {
        return Err("没有指定流体过滤器或额定功率 max_power_output");
    }
    Ok(store
        .matching_fluids(filter)
        .filter_map(move |(name, f)| Some((name, f, GeneratorWindow::new(g, name, f)?))))
}

impl LocalInputs<'_> {
    pub(in crate::auto_plan) fn generators(
        &self,
        store: &PrototypeStore,
        id: IdWithQuality,
        g: &GeneratorComponent,
        catalog: &AIndexMap<String, Vec<Temperature>>,
        out: &mut Vec<LocalActivity>,
    ) {
        let Ok(inlets) = generator(store, g, None) else {
            return;
        };
        for (name, f, window) in inlets {
            let [lo, hi] = window.grades;
            let mut add = |temperature| {
                out.push(LocalActivity::generator(
                    metatorio_core::GeneratorMechanic {
                        generator: id.clone(),
                        fluid: name.to_owned(),
                        temperature,
                    },
                ))
            };
            if g.burns_fluid {
                self.combustion_grades(name, [lo, hi]).for_each(add);
                continue;
            }
            // Disposing of cold fluid is a real sink, including when the
            // electrical port is shut. Never round a fractional default to it.
            if window.consumes_low && f64::from(lo) == f.default_temperature {
                add(Some(lo));
            }
            if !window.consumes_high {
                continue;
            }
            // The rated temperature is not an inlet limit. Retain, for
            // example, SE's 415°C steam and above-rating byproducts.
            for t in self.generator_points(
                name,
                catalog.get(name).map(Vec::as_slice).unwrap_or_default(),
                [lo, hi],
                f.default_temperature,
                Temperature::new(g.maximum_temperature).filter(|t| t.degrees() > 0.),
            ) {
                add(Some(t));
            }
        }
    }
}
