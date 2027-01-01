//! Data-only extension point for Factorio indicators. The document owns the
//! definition. No script, process-local handle or cache is needed to reopen it.
//! Coefficients are per unit of activity, never per *rounded* building.

use super::{Indicator, RuntimeError};
use metatorio_core::dimensions::Dimensions;
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, IdWithQuality, Location, process::ProcessPick};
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
    Mode(
        #[serde(deserialize_with = "read_mode")]
        #[cfg_attr(feature="specta",specta(type=ProcessPick))]
        ProcessPick,
    ),
    NetInput(DualVar),
    NetOutput(DualVar),
    Supply(DualVar),
}

// The former pump key identified a single terrain even in a mode meter.
fn read_mode<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ProcessPick, D::Error> {
    let mut pick = ProcessPick::deserialize(d)?;
    if let Some(old) = metatorio_core::process::offshore::Choice::from_key(&pick.key) {
        if pick.tile.is_some() {
            return Err(serde::de::Error::custom("旧抽取计量已有地格参数"));
        }
        pick = old.into();
    }
    Ok(pick)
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
pub fn validate_definitions<'a>(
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

pub fn in_display_units(flow: &DualVar, factor: f64) -> f64 {
    if flow.is_energy() {
        factor * 1e-6
    } else {
        factor
    }
}
