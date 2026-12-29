//! Local physical outlets that can support another thermal inlet or a heat converter.
use super::*;

fn outputs(ctx: &Context<'_>, grades: &mut Grades, m: &Mechanic) {
    for col in metatorio_core::expand::expand([((), m)], ctx).variables {
        for (key, amount) in col.flow {
            if amount > 0. {
                include_grade(grades, &key);
            }
        }
    }
}

impl LocalInputs<'_> {
    /// This test must precede slot enumeration *and* construction of any
    /// exact representatives. The fuel pass also visits non-recipe families
    /// which may have more physical ranks than the final quote index can hold.
    pub(in crate::auto_plan) fn missing_grades(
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
                && let Some(f) = fluid_record(ctx, name)
                && f64::from(t) > f.default_temperature
                && heat_converter_maximum(f)
                    .is_some_and(|high| t < high || (t == high && self.measured.contains_key(name)))
            {
                missing.push((name.to_owned(), t));
            }
        };
        for product in products {
            if let Product::Fluid(f) = product
                && let Some(t) = f.temperature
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
    pub(crate) fn observe(
        &mut self,
        ctx: &Context<'_>,
        family: &families::Family<'_>,
        visit: impl FnOnce(&mut dyn FnMut(Mechanic) -> bool),
    ) {
        let mut missing = self.missing_grades(ctx, family);
        if missing.is_empty() {
            return;
        }
        visit(&mut |candidate| {
            if self.exclusions.find(&candidate).is_none() {
                outputs(ctx, &mut self.grades, &candidate);
                missing.retain(|(name, t)| !self.grades.get(name).is_some_and(|v| v.contains(t)));
            }
            !missing.is_empty()
        });
    }

    pub(crate) fn add_converters(self, ctx: &Context<'_>, out: &mut Vec<Mechanic>) {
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
                    let converter = Mechanic::FluidHeat(FluidHeatMechanic {
                        fluid: name.clone(),
                        temperature: Some(point),
                    });
                    if self.exclusions.find(&converter).is_none() {
                        out.push(converter);
                    }
                }
            }
        }
    }

    pub(in crate::auto_plan) fn observe_retained(&mut self, ctx: &Context<'_>) {
        // A disabled duplicate cannot erase an enabled manual outlet.
        // Visit these once, not on each pass over the generated fuels.
        for m in &self.retained {
            if metatorio_tasks::check_cancelled().is_err() {
                return;
            }
            outputs(ctx, &mut self.grades, m);
        }
    }

    pub(super) fn observe_fixed(&mut self, ctx: &Context<'_>, fixed: &[Mechanic]) {
        for m in fixed
            .iter()
            .filter(|m| is_producer(m) && self.exclusions.find(m).is_none())
        {
            if metatorio_tasks::check_cancelled().is_err() {
                return;
            }
            outputs(ctx, &mut self.grades, m);
        }
    }
}

pub(super) fn is_producer(m: &Mechanic) -> bool {
    matches!(
        m,
        Mechanic::Process(_)
            | Mechanic::Boiler(_)
            | Mechanic::Reactor(_)
            | Mechanic::FusionReactor(_)
            | Mechanic::Generator(_)
            | Mechanic::FusionGenerator(_)
            | Mechanic::Plant(_)
    )
}
