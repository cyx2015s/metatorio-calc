//! Local physical outlets that can support another thermal inlet or a heat converter.
use super::*;

/// Use the signed, net operating column. A circulating port cannot
/// seed the temperature search. A sink may request work at an otherwise
/// unlisted point or interval boundary, but supplies no heat or material.
fn observe_net(grades: &mut Grades, mut controls: Option<&mut Grades>, net: &metatorio_core::Flow) {
    for (key, &amount) in net {
        record(grades, controls.as_deref_mut(), key, amount);
    }
}

fn record(grades: &mut Grades, controls: Option<&mut Grades>, key: &DualVar, amount: f64) {
    let Some(fluid) = key.get::<port::Fluid>() else {
        return;
    };
    let port::Fluid { name, temperature } = fluid;
    // Many settings can share one temperature. Only allocate a fluid
    // name when a previously unseen point needs to be recorded.
    if amount > 0.
        && grades
            .get(name)
            .is_none_or(|points| !points.contains(&temperature[0]))
    {
        include_grade(grades, fluid);
    } else if amount < 0.
        && let Some(requested) = controls
    {
        if let Some(points) = requested.get_mut(name) {
            points.extend(*temperature);
        } else {
            requested.insert(name.clone(), BTreeSet::from(*temperature));
        }
    }
}

fn ports(ctx: &Context<'_>, grades: &mut Grades, controls: Option<&mut Grades>, m: &LocalActivity) {
    if let Some(col) = metatorio_core::expand::expand_one((), m.components(), ctx) {
        observe_net(grades, controls, &col.flow);
    }
}

fn observe_mode(
    grades: &mut Grades,
    controls: &mut Grades,
    host: Option<&Location>,
    store: &PrototypeStore,
    mode: &metatorio_core::process::FrozenProcess,
    tile: Option<&String>,
) -> Result<(), String> {
    if tile.is_none()
        && !mode.addressed_ports().iter().any(|(k, ..)| {
            k.location.as_ref() == host && k.dimensions.is_empty() && k.flow.is::<port::Fluid>()
        })
    {
        observe_net(grades, Some(controls), mode.net());
    } else {
        let preview = mode.rated_on(store, host, tile.map(String::as_str))?;
        for (key, amount) in preview.net {
            if key.location.as_ref() == host && key.dimensions.is_empty() {
                record(grades, Some(controls), &key.flow, amount);
            }
        }
    }
    Ok(())
}

fn material(
    ctx: &Context<'_>,
    host: Option<&Location>,
    grades: &mut Grades,
    controls: &mut Grades,
    m: &LocalActivity,
) -> Result<(), String> {
    if let Some(key) = m.components().process {
        let mode = key.get(ctx.prototype)?;
        mode.check_site(ctx.prototype, host)?;
        // The table pass observes the actual bound net of parameterized
        // rows. Its fixed legs alone can have a different sign.
        if !mode.has_project_ports() {
            observe_mode(
                grades,
                controls,
                host,
                ctx.prototype,
                mode,
                m.components().tile,
            )?;
        }
    } else {
        ports(ctx, grades, Some(controls), m);
    }
    Ok(())
}

/// A remote flow can introduce a useful temperature at the receiving
/// site. Keep only signs and grades, independent of the order of visits.
#[derive(Default)]
pub(crate) struct RemoteGrades(
    HashMap<Option<Location>, std::collections::HashSet<(DualVar, bool)>>,
);

impl RemoteGrades {
    pub(crate) fn observe_bound(&mut self, (key, amount): (&metatorio_core::Resource, f64)) {
        if key.dimensions.is_empty() && key.flow.is::<port::Fluid>() && amount != 0. {
            self.0
                .entry(key.location.clone())
                .or_default()
                .insert((key.flow.clone(), amount > 0.));
        }
    }

    fn observe(&mut self, mode: &metatorio_core::process::FrozenProcess, host: Option<&Location>) {
        for (key, draw, supply) in mode.addressed_ports() {
            // There is a single gross pair per absolute key. Relative
            // coefficients cannot alias it if the host differs.
            if key.location.as_ref() != host {
                self.observe_bound((key, draw + supply));
            }
        }
    }

    pub(crate) fn collect(
        &mut self,
        store: &PrototypeStore,
        ctx: &Context,
        options: &EnumerateOptions,
        source: equipment::Source<'_, '_>,
    ) -> Result<(), String> {
        let here = source.inputs.placement.as_ref();
        // An enabled row can be retained even when current preferences
        // exclude its key from discovery.
        for row in source.inputs.retained() {
            if let Some(key) = row.components().process {
                let mode = key.get(store)?;
                if !mode.has_project_ports() {
                    self.observe(mode, here);
                }
            }
        }
        let mut env = point_environment(store, options, source.providers, &source.inputs);
        visit_processes(store, ctx, options, &mut env, |point| {
            self.observe(point.mode, here);
            Ok(())
        })
    }
}

impl LocalInputs<'_> {
    pub(crate) fn observe_placed(&mut self, stock: &metatorio_core::Resource, rate: f64) {
        if stock.location == self.placement && stock.dimensions.is_empty() {
            record(
                &mut self.grades,
                Some(&mut self.requested),
                &stock.flow,
                rate,
            );
        }
    }
    pub(crate) fn with_remote(mut self, remote: &RemoteGrades) -> Self {
        if let Some(points) = remote.0.get(&self.placement) {
            for (key, output) in points {
                record(
                    &mut self.grades,
                    Some(&mut self.requested),
                    key,
                    if *output { 1. } else { -1. },
                );
            }
        }
        self
    }

    /// Look at the net effect at the host *after* substitution. A
    /// same-temperature return cannot seed a thermal converter.
    pub(crate) fn observe_process(
        &mut self,
        store: &PrototypeStore,
        point: OperatingPoint<'_>,
    ) -> Result<(), String> {
        observe_mode(
            &mut self.grades,
            &mut self.requested,
            self.placement.as_ref(),
            store,
            point.mode,
            point.tile,
        )
    }

    /// This test must precede slot enumeration *and* construction of any
    /// exact representatives. The fuel pass also visits non-recipe families
    /// which may have more physical ranks than the final quote index can hold.
    pub(crate) fn missing_grades(
        &self,
        ctx: &Context<'_>,
        family: &families::Family<'_>,
    ) -> Vec<(String, Temperature)> {
        use metatorio_data::types::Product;
        let (products, energy): (&[Product], _) = match family.operation {
            families::Operation::Recipe { recipe, machine } => {
                (&recipe.results, &machine.energy_source)
            }
            families::Operation::Mining(drill) => {
                let Some(minable) = ctx
                    .prototype
                    .entity(family.name)
                    .and_then(|r| r.component::<EntityComponent>())
                    .and_then(EntityComponent::minable)
                else {
                    return Vec::new();
                };
                (&minable.results, &drill.energy_source)
            }
        };
        let mut missing = Vec::new();
        let mut consider = |name: &str, value: f64| {
            let Some(t) = Temperature::new(value) else {
                return;
            };
            if !self
                .grades
                .get(name)
                .is_some_and(|points| points.contains(&t))
                && (self.process_fluids.contains(name)
                    || fluid_record(ctx, name).is_some_and(|f| {
                        f64::from(t) > f.default_temperature
                            && heat_converter_maximum(f).is_some_and(|high| {
                                t < high || (t == high && self.measured.contains_key(name))
                            })
                    }))
            {
                missing.push((name.to_owned(), t));
            }
        };
        for product in products {
            if let Product::Fluid(f) = product
                && let Some(t) = f.temperature.or_else(|| {
                    self.process_fluids
                        .contains(f.name.as_str())
                        .then(|| fluid_record(ctx, &f.name).map(|fluid| fluid.default_temperature))
                        .flatten()
                })
            {
                consider(&f.name, t);
            }
        }
        if let EnergySource::Fluid(s) = energy
            && s.output_fluid_box.is_some()
        {
            for fuel in family.fuels {
                if let Some(Fuel::Fluid { fluid, .. }) = fuel.as_deref()
                    && let Some(input) = fluid_record(ctx, fluid)
                    && let Some(spent) = s.effective_spent_fluid(input)
                {
                    consider(&spent.name, ctx.prototype.spent_fluid_temperature(spent));
                }
            }
        }
        missing
    }

    /// Only an enabled column with positive net production can introduce
    /// a local grade. A catalyst may break even on the seed and first appear
    /// with productivity. Stop as soon as each declared outlet is witnessed.
    pub fn observe(
        &mut self,
        ctx: &Context<'_>,
        family: &families::Family<'_>,
        visit: impl FnOnce(&mut dyn FnMut(LocalActivity) -> bool),
    ) {
        let mut missing = self.missing_grades(ctx, family);
        if missing.is_empty() {
            return;
        }
        visit(&mut |candidate| {
            if !self.exclusions.blocks(ctx, candidate.components()) {
                ports(ctx, &mut self.grades, None, &candidate);
                missing.retain(|(name, t)| !self.grades.get(name).is_some_and(|v| v.contains(t)));
            }
            !missing.is_empty()
        });
    }

    pub fn add_converters(self, ctx: &Context<'_>, out: &mut Vec<LocalActivity>) {
        for (name, mut points) in self.grades {
            let Some(f) = fluid_record(ctx, &name) else {
                continue;
            };
            let Some(high) = heat_converter_maximum(f) else {
                continue;
            };
            // A point measurement can request cooling before extraction,
            // but cannot by itself provide any fluid at this location.
            if let (Some(requested), Some(&hottest)) = (self.measured.get(&name), points.last()) {
                points.extend(requested.range(..hottest).copied());
            }
            for point in points {
                // The fixed list already contains the maximum point.
                if f64::from(point) > f.default_temperature && point < high {
                    let converter = LocalActivity::fluid_heat(FluidHeatMechanic {
                        fluid: name.clone(),
                        temperature: Some(point),
                    });
                    if !self.exclusions.blocks(ctx, converter.components()) {
                        out.push(converter);
                    }
                }
            }
        }
    }

    pub(crate) fn observe_retained(&mut self, ctx: &Context<'_>) -> Result<(), String> {
        // Disabled duplicates cannot erase an enabled manual configuration.
        for m in &self.retained {
            metatorio_tasks::check_cancelled()?;
            material(
                ctx,
                self.placement.as_ref(),
                &mut self.grades,
                &mut self.requested,
                m.value(),
            )?;
        }
        Ok(())
    }

    pub(crate) fn observe_materials(
        &mut self,
        ctx: &Context<'_>,
        rows: &[LocalActivity],
    ) -> Result<(), String> {
        for m in rows {
            metatorio_tasks::check_cancelled()?;
            if !self.exclusions.blocks(ctx, m.components()) {
                material(
                    ctx,
                    self.placement.as_ref(),
                    &mut self.grades,
                    &mut self.requested,
                    m,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn observe_bound(&mut self, ctx: &Context<'_>, m: &LocalActivity) {
        if !self.exclusions.blocks(ctx, m.components()) {
            ports(ctx, &mut self.grades, None, m);
        }
    }
}
