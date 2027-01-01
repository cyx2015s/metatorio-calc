//! Data-only extension point for Factorio indicators. The document owns the
//! definition. No script, process-local handle or cache is needed to reopen it.
//! Coefficients are per unit of activity, never per *rounded* building.

use super::{Indicator, RuntimeError};
use crate::flow::Resource;
use metatorio_core::dimensions::Dimensions;
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, IdWithQuality, Location, ProcessKey, mechanic::MechanicRefs};
use metatorio_solver::CompensatedSum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Used as a budget, a frontier objective, and in reduced costs. A definition
/// is embedded by value, so the same ID cannot silently change its meaning.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinearIndicator {
    pub version: u32,
    pub id: String,
    pub label: String,
    pub unit: String,
    /// Visible assumptions, e.g. an average equipment load rather than peak draw.
    pub assumptions: Vec<String>,
    pub terms: Vec<LinearTerm>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinearTerm {
    /// An omitted address follows the default inventory of this table.
    #[serde(default, deserialize_with = "metatorio_json::reject_unknown")]
    #[cfg_attr(feature = "specta", specta(type = Option<Location>))]
    pub location: Option<Location>,
    #[serde(default, skip_serializing_if = "Dimensions::is_empty")]
    pub dimensions: Dimensions,
    #[serde(deserialize_with = "metatorio_json::reject_unknown")]
    #[cfg_attr(feature = "specta", specta(type = Measure))]
    pub measure: Measure,
    pub factor: f64,
}

// Structural identity is used by budget conflict checks and edit snapshots.
// Non-finite weights and either signed zero are invalid at the boundary.
impl PartialEq for LinearTerm {
    fn eq(&self, other: &Self) -> bool {
        self.factor.to_bits() == other.factor.to_bits()
            && self.location == other.location
            && self.dimensions == other.dimensions
            && self.measure == other.measure
    }
}
impl Eq for LinearTerm {}
impl Hash for LinearTerm {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.location.hash(state);
        self.dimensions.hash(state);
        self.measure.hash(state);
        self.factor.to_bits().hash(state);
    }
}

/// Process measures the load of one exact machine and recipe pair, including
/// both qualities. Module and beacon variants of the pair contribute together.
/// Input/output are the absolute negative/positive parts of the *individual*
/// expanded mechanism column. Do not infer gross catalyst throughput from them.
/// Energy flows are in MW, other flows in their native units per second.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Measure {
    Machine(IdWithQuality),
    Recipe(IdWithQuality),
    Process {
        machine: IdWithQuality,
        recipe: IdWithQuality,
    },
    /// Continuous device load of one provider-defined operating point.
    /// Compare the entire native key. Different modes may have identical
    /// hosts, rates, costs and even identical material balances.
    Mode(ProcessKey),
    NetInput(DualVar),
    NetOutput(DualVar),
    Supply(DualVar),
}

impl LinearIndicator {
    pub fn parse(json: &str) -> Result<Self, RuntimeError> {
        let metric: Self = serde_json::from_str(json.trim_start_matches('\u{feff}'))
            .map_err(|e| RuntimeError::InvalidValue(format!("无法读取线性指标：{e}")))?;
        metric.validate()?;
        Ok(metric)
    }

    pub fn validate(&self) -> Result<(), RuntimeError> {
        if self.version != 1 {
            return Err(RuntimeError::InvalidValue(format!(
                "线性指标 {} 使用不支持的版本 {}，需要版本 1",
                self.id, self.version
            )));
        }
        if !self.id.split_once(':').is_some_and(|(ns, key)| {
            !ns.is_empty()
                && !key.is_empty()
                && !self
                    .id
                    .contains(|c: char| c.is_whitespace() || c.is_control())
        }) || self.label.trim().is_empty()
            || self.unit.trim().is_empty()
            || self.terms.is_empty()
        {
            return Err(RuntimeError::InvalidValue(
                "线性指标需要 命名空间:名称、显示名、单位和至少一个计量项".into(),
            ));
        }
        let mut seen = HashSet::new();
        for (i, term) in self.terms.iter().enumerate() {
            let error = |why: &str| {
                RuntimeError::InvalidValue(format!("指标 {} 第 {} 项：{why}", self.id, i + 1))
            };
            if !term.factor.is_finite() || term.factor == 0. {
                return Err(error("权重必须是非零有限数"));
            }
            if !term.dimensions.is_empty()
                && !matches!(
                    term.measure,
                    Measure::Supply(_) | Measure::NetInput(_) | Measure::NetOutput(_)
                )
            {
                return Err(error("设备计量不能指定物资的结算维度"));
            }
            if !seen.insert((&term.location, &term.dimensions, &term.measure)) {
                return Err(error("重复计量，请先合并同一地点同一项的权重"));
            }
            if let Measure::NetInput(flow) | Measure::NetOutput(flow) | Measure::Supply(flow) =
                &term.measure
            {
                if in_display_units(flow, term.factor) == 0. {
                    return Err(error("换算到资源单位后权重下溢，请调整单位"));
                }
                if flow.internal() || flow.is::<port::Unknown>() || flow.is::<port::HeatSupply>() {
                    return Err(error("请指定可见的资源键，外供热量用 Heat"));
                }
                if let Some(heat) = flow.get::<port::HeatAt>()
                    && (!heat.temperature.0.is_finite() || heat.temperature.0 <= 15.)
                {
                    return Err(error("供热温度须为高于 15 ℃ 的有限数"));
                }
                if let Some(fluid) = flow.get::<port::Fluid>()
                    && fluid.temperature[0] > fluid.temperature[1]
                {
                    return Err(error("流体温度下限高于上限"));
                }
                if let Some(custom) = flow.get::<port::Custom>() {
                    if custom.name.trim().is_empty() {
                        return Err(error("自定义流需要非空名称"));
                    }
                    if !matches!(term.measure, Measure::Supply(_)) {
                        return Err(error("当前机制没有自定义流的净输入或净输出"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Reject rather than alias conflicting names across axes and constraints.
pub(super) fn validate_definitions<'a>(
    indicators: impl IntoIterator<Item = &'a Indicator>,
) -> Result<(), RuntimeError> {
    let mut ids = HashMap::new();
    for indicator in indicators {
        if let Indicator::Linear(metric) = indicator
            && ids
                .insert(&metric.id, metric)
                .is_some_and(|previous| previous != metric)
        {
            return Err(RuntimeError::InvalidValue(format!(
                "线性指标 {} 有多份不同的定义",
                metric.id
            )));
        }
    }
    Ok(())
}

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

fn in_display_units(flow: &DualVar, factor: f64) -> f64 {
    if flow.is_energy() {
        factor * 1e-6
    } else {
        factor
    }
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
                let flow =
                    if rate < 0. && crate::solve::rockets::freight_capacity(&port.flow).is_some() {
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
