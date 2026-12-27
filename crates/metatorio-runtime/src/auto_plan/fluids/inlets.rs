//! One catalogue walk for inlet diagnostics and fixed or deferred choices.
//! A fixed filter is a direct lookup. Open devices work with the current
//! catalogue (including retirements), even when a carrier is made on site.
use super::*;
use metatorio_data::store::AIndexMap;

type Inlet<'a> = (&'a str, &'a FluidComponent);
type Bounded<'a> = (&'a str, &'a FluidComponent, [f64; 2]);
pub(in crate::auto_plan) fn matching<'a>(
    store: &'a PrototypeStore,
    name: Option<&str>,
) -> impl Iterator<Item = Inlet<'a>> + use<'a> {
    let fixed = name.and_then(|id| store.get(PrototypeGroup::Fluid, id));
    let all = name.is_none().then(|| store.group(PrototypeGroup::Fluid));
    fixed
        .into_iter()
        .chain(all.into_iter().flatten())
        .filter_map(|r| Some((r.identity().name.as_str(), r.component()?)))
}

pub(super) fn energy<'a>(
    store: &'a PrototypeStore,
    s: &'a FluidEnergySource,
    selected: Option<&str>,
) -> impl Iterator<Item = Bounded<'a>> + use<'a> {
    let filter = selected.or_else(|| s.fluid_box.filter.as_deref().filter(|v| !v.is_empty()));
    matching(store, filter)
        .filter_map(move |(name, f)| Some((name, f, fluid_energy_bounds(s, name, f)?)))
}

/// Without a fixed fluid Factorio needs an explicit rating. Old, manually
/// configured rows already have a carrier, and are still inspected as such.
pub(super) fn generator<'a>(
    store: &'a PrototypeStore,
    g: &'a GeneratorComponent,
    selected: Option<&str>,
) -> Result<impl Iterator<Item = Bounded<'a>> + use<'a>, &'static str> {
    let filter = g.fluid_box.filter.as_deref().or(selected);
    if filter.is_none() && g.max_power_output.is_none() {
        return Err("没有指定流体过滤器或额定功率 max_power_output");
    }
    Ok(matching(store, filter).filter_map(move |(name, f)| {
        let [lo, hi] =
            fluid_input_bounds(f, g.minimum_input_temperature, g.maximum_input_temperature);
        let inert = g.burns_fluid && f.fuel_value().amount <= 0.;
        let can_generate = !inert
            && (g.burns_fluid || hi > f.default_temperature)
            && g.energy_source
                .output_flow_limit
                .is_none_or(|p| p.amount > 0.);
        let can_discard =
            g.destroy_non_fuel_fluid && (inert || (!g.burns_fluid && lo <= f.default_temperature));
        (lo <= hi && (can_generate || can_discard)).then_some((name, f, [lo, hi]))
    }))
}

impl LocalInputs<'_> {
    pub(in crate::auto_plan) fn generators(
        &self,
        store: &PrototypeStore,
        id: IdWithQuality,
        g: &GeneratorComponent,
        catalog: &AIndexMap<String, Vec<i32>>,
        out: &mut Vec<Mechanic>,
    ) {
        let Ok(inlets) = generator(store, g, None) else {
            return;
        };
        for (name, f, bounds) in inlets {
            let Some([lo, hi]) = integer_temperature_range(bounds) else {
                continue;
            };
            let mut add = |temperature| {
                out.push(Mechanic::Generator(metatorio_core::GeneratorMechanic {
                    generator: id.clone(),
                    fluid: name.to_owned(),
                    temperature,
                }))
            };
            if g.burns_fluid {
                // Combustion (or destruction of an inert carrier) is independent
                // of temperature. One interval-valued input covers all grades.
                add(None);
                continue;
            }
            // Disposing of cold fluid is a real sink, including when the
            // electrical port is shut. Never round a fractional default to it.
            if g.destroy_non_fuel_fluid && f64::from(lo) == f.default_temperature {
                add(Some(lo));
            }
            if g.energy_source
                .output_flow_limit
                .is_some_and(|p| p.amount <= 0.)
            {
                continue;
            }
            // The rated temperature is not an inlet limit. Retain, for
            // example, SE's 415°C steam and above-rating byproducts.
            for t in self.generator_points(
                name,
                catalog.get(name).map(Vec::as_slice).unwrap_or_default(),
                [lo, hi],
                f.default_temperature,
                (g.maximum_temperature > 0.).then_some(g.maximum_temperature as i32),
            ) {
                add(Some(t));
            }
        }
    }
}
