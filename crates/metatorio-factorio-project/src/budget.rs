//! Persisted indicators and the rules shared by editing and analysis.
mod linear;
use crate::RuntimeError;
pub use linear::{LinearIndicator, LinearTerm, Measure, in_display_units, validate_definitions};
use metatorio_core::resource::FlowView;
use metatorio_core::{DualVar, IdWithQuality, Location, Resource};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Cost includes soft-budget penalties, external cost includes supply charges only.
/// Power counts gross electrical load in MW without generation. Machines count
/// continuous equivalents of primary equipment. Pollutants have distinct units.
/// Supply measures actual external columns per second (MW for energy). Linear
/// indicators are versioned definitions evaluated on expanded columns in Rust.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Indicator {
    Cost,
    ExternalCost,
    Power,
    Machines,
    Machine(
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        #[cfg_attr(feature = "specta", specta(type = IdWithQuality))]
        IdWithQuality,
    ),
    Pollution(String),
    Supply(
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        #[cfg_attr(feature = "specta", specta(type = Resource))]
        Resource,
    ),
    Linear(Box<LinearIndicator>),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub metric: Indicator,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// None = hard. Otherwise, price per unit outside the interval.
    pub penalty: Option<f64>,
}

/// Requests must spell out which bound is being set. A positional record
/// such as ["cost", 13, null, null] otherwise installs a lower bound even
/// though the frontier is normally used to set upper bounds. Keep the
/// historical Budget decoder for saved documents. Forward the original map
/// so duplicate fields cannot collapse before Budget checks them.
pub fn requested_budgets<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<Budget>, D::Error> {
    use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
    struct Named(Budget);
    impl<'de> Deserialize<'de> for Named {
        fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
            struct Record;
            impl<'de> Visitor<'de> for Record {
                type Value = Named;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("预算对象，请用 min 或 max 指明下限或上限")
                }

                fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Named, M::Error> {
                    Budget::deserialize(MapAccessDeserializer::new(map)).map(Named)
                }
            }
            input.deserialize_map(Record)
        }
    }
    Vec::<Named>::deserialize(input).map(|items| items.into_iter().map(|item| item.0).collect())
}

/// Optimistic edits compare the same named bounds as an analysis preview.
pub(crate) fn expected_budgets<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<Budget>>, D::Error> {
    #[derive(Deserialize)]
    struct Expected(#[serde(deserialize_with = "requested_budgets")] Vec<Budget>);

    Option::<Expected>::deserialize(input).map(|guard| guard.map(|x| x.0))
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetUsage {
    pub value: f64,
    pub excess: f64,
    pub charge: f64,
    pub tight: bool,
}

/// Identity for constraints and axes only. Preserve the original
/// document for optimistic edit guards, history and serialization.
#[derive(PartialEq, Eq, Hash)]
pub enum Meter<'a> {
    Purchase(
        (
            Option<&'a Location>,
            &'a DualVar,
            &'a metatorio_core::dimensions::Dimensions,
        ),
    ),
    Other(&'a Indicator),
}

impl Indicator {
    pub fn bind_default(&mut self, home: &Location) {
        match self {
            Self::Supply(r) => {
                r.location.get_or_insert_with(|| home.clone());
            }
            Self::Linear(linear) => {
                for t in &mut linear.terms {
                    t.location.get_or_insert_with(|| home.clone());
                }
            }
            _ => {}
        }
    }

    pub fn meter(&self) -> Meter<'_> {
        match self {
            Self::Supply(resource) => Meter::Purchase(resource.supply_key()),
            other => Meter::Other(other),
        }
    }

    /// Only an explicit supply term needs that location's natural sources.
    /// A power, recipe or product measurement does not create external inputs.
    pub fn locations(&self) -> impl Iterator<Item = &Location> {
        self.site_terms().map(|(site, _)| site)
    }
    pub fn supply_locations(&self) -> impl Iterator<Item = &Location> {
        self.site_terms()
            .filter_map(|(site, supply)| supply.then_some(site))
    }

    fn site_terms(&self) -> impl Iterator<Item = (&Location, bool)> {
        let (direct, terms) = match self {
            Self::Supply(resource) => (resource.location.as_ref(), &[][..]),
            Self::Linear(definition) => (None, definition.terms.as_slice()),
            _ => (None, &[][..]),
        };
        direct
            .into_iter()
            .map(|site| (site, true))
            .chain(terms.iter().filter_map(|term| {
                Some((
                    term.location.as_ref()?,
                    matches!(term.measure, Measure::Supply(_)),
                ))
            }))
    }
    pub fn check_supplies(
        &self,
        available: &metatorio_solver::Sparse<Resource>,
    ) -> Result<(), RuntimeError> {
        let kind = self;
        use Indicator::*;
        if let Supply(r) = kind
            && !available.keys().any(|i| i.matches_supply(r))
        {
            return Err(RuntimeError::InvalidValue(
                "所选流没有外部供给列，请检查地点和外部输入".into(),
            ));
        }
        if let Linear(definition) = kind {
            let mut keys = None;
            for term in &definition.terms {
                if let Measure::Supply(flow) = &term.measure {
                    let sources = keys.get_or_insert_with(|| {
                        available
                            .keys()
                            .map(|k| (k.location.as_ref(), k.flow.supply_key().1, &k.dimensions))
                            .collect::<HashSet<_>>()
                    });
                    if !sources.contains(&(term.location.as_ref(), flow, &term.dimensions)) {
                        return Err(RuntimeError::InvalidValue(format!(
                            "指标 {} 所选流没有外部供给列：{:?} {flow:?}",
                            definition.id, term.location
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Budget {
    // Preserve finite legacy drafts. A linear definition, on the other hand,
    // has always required structural and scope checks at the file boundary.
    pub(crate) fn validate_persisted(budgets: &[Self]) -> Result<(), RuntimeError> {
        if budgets
            .iter()
            .any(|b| matches!(b.metric, Indicator::Linear(_)))
        {
            Self::validate_all(budgets)?;
            return Ok(());
        }
        for (i, budget) in budgets.iter().enumerate() {
            budget
                .check_storage()
                .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?;
        }
        Ok(())
    }

    fn check_storage(&self) -> Result<(), RuntimeError> {
        for (key, value) in [
            ("min", self.min),
            ("max", self.max),
            ("penalty", self.penalty),
        ] {
            if value.is_some_and(|n| !n.is_finite()) {
                return Err(RuntimeError::InvalidValue(format!(
                    "预算 {key} 必须是有限数"
                )));
            }
        }
        if let Indicator::Supply(r) = &self.metric {
            crate::validate::persisted_flow(&r.flow)?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), RuntimeError> {
        self.check_storage()?;
        if let Indicator::Linear(metric) = &self.metric {
            metric.validate()?;
        }
        if matches!(&self.metric, Indicator::Pollution(name) if name.trim().is_empty()) {
            return Err(RuntimeError::InvalidValue("请指定排放物".into()));
        }
        if self.min.is_none() && self.max.is_none()
            || self.min.zip(self.max).is_some_and(|(lo, hi)| lo > hi)
            || self.penalty.is_some_and(|v| v <= 0.)
            || self.penalty.is_some() && self.metric == Indicator::Cost
        {
            return Err(RuntimeError::InvalidValue(
                "预算须有有限且有序的边界。罚值须为正，总成本只能设置硬预算".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_edit(
        current: &[Self],
        expected: Option<&[Self]>,
        budgets: &[Self],
    ) -> Result<(), RuntimeError> {
        if expected.is_some_and(|old| old != current) {
            return Err(RuntimeError::Diagnostic(Box::new(crate::Diagnostic::new(
                "stale-budgets",
                "预算已被其他操作修改，请核对最新预算后再保存",
            ))));
        }
        Self::validate_all(budgets)
    }

    pub fn validate_all(budgets: &[Budget]) -> Result<(), RuntimeError> {
        validate_definitions(budgets.iter().map(|b| &b.metric))?;
        // A lower bound on a cost that itself includes slack would allow the
        // solver to buy artificial excess, breaking the visible penalty audit.
        if budgets.iter().any(|b| b.penalty.is_some())
            && budgets
                .iter()
                .any(|b| b.metric == Indicator::Cost && b.min.is_some())
        {
            return Err(RuntimeError::InvalidValue(
                "有软预算时总成本只能设置上限，避免虚增超限罚值".into(),
            ));
        }
        // Reject contradictory hard intervals without invoking a backend.
        let mut intervals = HashMap::<_, (Option<(usize, f64)>, Option<(usize, f64)>)>::new();
        for (i, b) in budgets.iter().enumerate() {
            b.validate()
                .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?;
            if b.penalty.is_some() {
                continue;
            }
            let (lower, upper) = intervals.entry(b.metric.meter()).or_default();
            if let Some(lo) = b.min
                && lower.is_none_or(|(_, old)| lo > old)
            {
                *lower = Some((i + 1, lo));
            }
            if let Some(hi) = b.max
                && upper.is_none_or(|(_, old)| hi < old)
            {
                *upper = Some((i + 1, hi));
            }
            if let (Some((l, lo)), Some((u, hi))) = (*lower, *upper)
                && lo > hi
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "预算 {l} 的下限 {lo} 超过预算 {u} 的上限 {hi}"
                )));
            }
        }
        Ok(())
    }

    pub fn usage(&self, value: f64) -> BudgetUsage {
        let excess = self.min.map_or(0., |lo| (lo - value).max(0.))
            + self.max.map_or(0., |hi| (value - hi).max(0.));
        let tight = self
            .min
            .into_iter()
            .chain(self.max)
            .any(|v| (v - value).abs() <= 1e-7 * v.abs().max(value.abs()));
        BudgetUsage {
            value,
            excess,
            charge: excess * self.penalty.unwrap_or_default(),
            tight,
        }
    }
}
