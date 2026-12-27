//! Surface physical limits on energy candidates, including inlet temperatures
//! outside the integer grid, unsupported pumps and invalid solid-fuel generators.
use super::*;
use metatorio_data::FusionGeneratorComponent;

fn inspect(
    store: &PrototypeStore,
    record: PrototypeRecord<'_>,
    selected: Option<&Mechanic>,
    mut report: impl FnMut(String),
) {
    if let Some(pump) = record.component::<metatorio_data::OffshorePumpComponent>() {
        if selected.is_none()
            && let Err(reason) = metatorio_core::energy::pump_load(pump, 1.)
        {
            report(format!("海上泵 {} 未参与自动规划，{reason}。", record.name));
        }
        return;
    }
    if let Some(generator) = record.component::<BurnerGeneratorComponent>() {
        if selected.is_none()
            && let Err(reason) = metatorio_core::energy::validate_burner_generator(generator)
        {
            report(format!(
                "燃烧发电机 {} 未参与自动规划，{reason}。",
                record.name
            ));
        }
        return;
    }
    let mut check = |name: &str, [lo, hi]: [f64; 2]| {
        if lo.is_finite()
            && hi.is_finite()
            && lo <= hi
            && integer_temperature_range([lo, hi]).is_none()
        {
            report(format!(
                "{} 使用 {name} 的入口温区 [{lo}, {hi}] ℃ 有效，但计算器当前仅支持 32 位整数温度，无法表示该区间内的温度。",
                record.name,
            ));
        }
    };
    if let Some(s) = source(record) {
        let name = if let Some(m) = selected {
            let Some(Fuel::Fluid { fluid, .. }) = m.references().fuel else {
                return; // Unspecified manual fuel remains abstract.
            };
            Some(fluid.as_str())
        } else {
            s.fluid_box.filter.as_deref().filter(|v| !v.is_empty())
        };
        let mut consider = |r: PrototypeRecord<'_>| {
            if let Some(f) = r.component::<FluidComponent>()
                && let Some(bounds) = fluid_energy_bounds(s, &r.name, f)
            {
                check(&r.name, bounds);
            }
        };
        if let Some(name) = name {
            if let Some(r) = store.get(PrototypeGroup::Fluid, name) {
                consider(r);
            }
        } else {
            for r in store.group(PrototypeGroup::Fluid) {
                consider(r);
            }
        }
        return;
    }

    let (name, burns, minimum, maximum) = if let Some(g) = record.component::<GeneratorComponent>()
    {
        let name = g.fluid_box.filter.as_deref().or(match selected {
            Some(Mechanic::Generator(m)) => Some(m.fluid.as_str()),
            _ => None,
        });
        (
            name,
            g.burns_fluid,
            g.minimum_input_temperature,
            g.maximum_input_temperature,
        )
    } else if let Some(g) = record.component::<FusionGeneratorComponent>() {
        (
            g.input_fluid_box.filter.as_deref(),
            g.burns_fluid,
            g.minimum_input_temperature,
            g.maximum_input_temperature,
        )
    } else {
        return;
    };
    if let Some(name) = name
        && let Some(fluid) = store
            .get(PrototypeGroup::Fluid, name)
            .and_then(|r| r.component::<FluidComponent>())
        && (if burns {
            fluid.fuel_value().amount
        } else {
            fluid.heat_capacity().amount
        }) > 0.
    {
        check(name, fluid_input_bounds(fluid, minimum, maximum));
    }
}

/// Check eligibility on the same surfaces as enumeration. The restriction also
/// affects locally produced fluids, including plants with no external inputs.
pub(super) fn candidate_limits(
    store: &PrototypeStore,
    access: &Accessibility,
    ignore_surface: bool,
    factory: Option<&crate::FactoryDocument>,
    notes: &mut Vec<String>,
) {
    let mut environments = Vec::new();
    for r in store.group(PrototypeGroup::Entity) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        inspect(store, r, None, |issue| {
            if !access.is_accessible(&Accessible::Entity(r.name.clone())) {
                return;
            }
            if environments.is_empty() {
                let mut add = |planet, surface| {
                    environments.push(SurfaceEnvironment::at(
                        store,
                        planet,
                        surface,
                        ignore_surface,
                    ));
                };
                if let Some(f) = factory {
                    add(f.settings.planet.as_deref(), f.settings.surface.as_deref());
                } else {
                    for p in store.group(PrototypeGroup::Planet) {
                        if access.is_accessible(&Accessible::Planet(p.name.clone())) {
                            add(Some(p.identity().name.as_str()), None);
                        }
                    }
                    let (planet, surface) = crate::universe::environment_for(&Location::Space);
                    add(planet, surface);
                }
            }
            if environments
                .iter()
                .any(|e| buildable_on_surface(store, r, e))
            {
                notes.push(issue);
            }
        });
    }
}

pub(crate) fn explain_inlets<'a>(
    description: &mut String,
    store: &PrototypeStore,
    active: impl Iterator<Item = &'a Mechanic>,
) {
    let mut issues = BTreeSet::new();
    for m in active {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        if let Some(id) = m.references().machine
            && let Some(r) = store.entity(&id.id)
        {
            inspect(store, r, Some(m), |s| {
                issues.insert(s);
            });
        }
    }
    for issue in issues {
        description.push('\n');
        description.push_str(&issue);
    }
}
