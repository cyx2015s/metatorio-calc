//! Compile a validated linear indicator once per search.
use metatorio_core::resource::Resource;
use metatorio_core::{
    DualVar, IdWithQuality, Location, ProcessKey, dimensions::Dimensions, mechanic::MechanicRefs,
};
use metatorio_factorio_project::RuntimeError;
use metatorio_factorio_project::budget::{LinearIndicator, Measure, in_display_units};
use metatorio_solver::CompensatedSum;
use std::collections::HashMap;
type PortWeights<'a> = HashMap<(Option<&'a Location>, &'a DualVar, &'a Dimensions), f64>;
type Weights<'a, T> = HashMap<(Option<&'a Location>, T), f64>;

/// Index once per query, not once per activity. Large mod tables should
/// scale with the nonzeros of the actual column, not with the script size.
#[derive(Default)]
pub(super) struct WeightsByKind<'a> {
    machines: Weights<'a, &'a IdWithQuality>,
    recipes: Weights<'a, &'a IdWithQuality>,
    processes: Weights<'a, (&'a IdWithQuality, &'a IdWithQuality)>,
    modes: Weights<'a, &'a ProcessKey>,
    inputs: PortWeights<'a>,
    outputs: PortWeights<'a>,
    supplies: PortWeights<'a>,
}

impl<'a> WeightsByKind<'a> {
    pub(super) fn new(metric: &'a LinearIndicator) -> Self {
        let mut weights = Self::default();
        for term in &metric.terms {
            let loc = term.location.as_ref();
            let f = term.factor;
            match &term.measure {
                Measure::Machine(m) => weights.machines.insert((loc, m), f),
                Measure::Recipe(r) => weights.recipes.insert((loc, r), f),
                Measure::Mode(key) => weights.modes.insert((loc, key), f),
                Measure::Process { machine, recipe } => {
                    weights.processes.insert((loc, (machine, recipe)), f)
                }
                Measure::NetInput(key) => weights
                    .inputs
                    .insert((loc, key, &term.dimensions), in_display_units(key, f)),
                Measure::NetOutput(key) => weights
                    .outputs
                    .insert((loc, key, &term.dimensions), in_display_units(key, f)),
                Measure::Supply(key) => weights
                    .supplies
                    .insert((loc, key, &term.dimensions), in_display_units(key, f)),
            };
        }
        weights
    }

    /// Slopes against the signed physical flow on each side of zero.
    /// A missing term contributes zero, including an output-only meter
    /// on an absorbing column. Keep both until the family signs are known.
    #[cfg(feature = "highs")]
    pub(super) fn slopes(
        &self,
        loc: Option<&Location>,
        dims: &Dimensions,
        key: &DualVar,
    ) -> Option<[f64; 2]> {
        let input = self.inputs.get(&(loc, key, dims)).copied();
        let output = self.outputs.get(&(loc, key, dims)).copied();
        (input.is_some() || output.is_some())
            .then_some([-input.unwrap_or_default(), output.unwrap_or_default()])
    }

    pub(super) fn equipment(
        &self,
        loc: Option<&Location>,
        fields: MechanicRefs<'_>,
    ) -> CompensatedSum {
        let MechanicRefs {
            machine,
            recipe,
            process,
            ..
        } = fields;
        let mut result = CompensatedSum::default();
        if !self.machines.is_empty()
            && let Some(machine) = machine
            && let Some(factor) = self.machines.get(&(loc, machine))
        {
            result.add(*factor);
        }
        if !self.recipes.is_empty()
            && let Some(recipe) = recipe
            && let Some(factor) = self.recipes.get(&(loc, recipe))
        {
            result.add(*factor);
        }
        if !self.processes.is_empty()
            && let (Some(machine), Some(recipe)) = (machine, recipe)
            && let Some(factor) = self.processes.get(&(loc, (machine, recipe)))
        {
            result.add(*factor);
        }
        if let Some(key) = process
            && let Some(weight) = self.modes.get(&(loc, key))
        {
            result.add(*weight);
        }
        result
    }

    pub(super) fn activity<'f>(
        &self,
        local: Option<(MechanicRefs<'_>, Option<&Location>)>,
        flows: impl Iterator<Item = (&'f Resource, f64)>,
    ) -> Result<f64, RuntimeError> {
        let mut result = if let Some((fields, loc)) = local {
            self.equipment(loc, fields)
        } else {
            CompensatedSum::default()
        };
        if !self.inputs.is_empty() || !self.outputs.is_empty() {
            for (port, rate) in flows {
                let weights = if rate < 0. {
                    &self.inputs
                } else {
                    &self.outputs
                };
                // Freight replaces the physical debit. Batch coordinates, by
                // contrast, are a second constraint on an existing public flow.
                let key;
                let flow = if rate < 0.
                    && metatorio_factorio_candidates::lifts::freight_capacity(&port.flow).is_some()
                {
                    key = DualVar::rocket_weight();
                    &key
                } else {
                    &port.flow
                };
                if let Some(&factor) =
                    weights.get(&(port.location.as_ref(), flow, &port.dimensions))
                {
                    let contribution = factor * rate.abs();
                    if contribution == 0. && rate != 0. {
                        return Err(RuntimeError::InvalidValue(
                            "线性指标乘积下溢，请调整单位".into(),
                        ));
                    }
                    result.add(contribution);
                }
            }
        }
        if !result.value().is_finite() {
            return Err(RuntimeError::InvalidValue(
                "线性指标系数溢出，请调整单位".into(),
            ));
        }
        Ok(result.value())
    }

    pub(super) fn supply(&self, key: &Resource) -> f64 {
        self.supplies
            .get(&key.supply_key())
            .copied()
            .unwrap_or_default()
    }
}
