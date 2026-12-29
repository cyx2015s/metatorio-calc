//! Settle a solved Factorio factory once per resource, before a consumer
//! pairs producers with sinks or selects an on-site subset. All rates are
//! signed physical units per second, independent of internal LP scaling.

use crate::{
    FactoryFrame, FlowBalance, SolveResult, SolveStatus,
    flow::FlowKey,
    solve::{
        SolveDiagnostics, conversion, factory_source_prices, inputs::Targets, unconstrained_flow,
    },
};
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_solver::{AIndexMap, CompensatedSum};

/// Four distinct nonnegative magnitudes at the boundary of the *whole*
/// factory. Surplus carries no disposal contract. An open input is not a
/// purchase, even a free one. A negative order is a separate source.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct BoundaryExchange {
    pub purchase: f64,
    pub disposal: f64,
    pub open_input: f64,
    pub surplus: f64,
}

#[derive(Debug, Default)]
pub struct BoundaryPort {
    /// Physical production minus consumption, including activated
    /// conversions. No physical column need exist for a trade-only port.
    pub solved: Option<f64>,
    /// Signed direct order, or one realized amount for a member of any
    /// number of target equations. Some(0) is still a constrained port.
    pub goal: Option<f64>,
    /// Absent only for an explicitly incomplete, status-only witness.
    pub exchange: Option<BoundaryExchange>,
}

#[derive(Debug, Default)]
pub struct FactoryBoundary {
    ports: AIndexMap<DualVar, BoundaryPort>,
}

impl FactoryBoundary {
    pub fn from_result(
        factory: &FactoryFrame,
        result: &SolveResult,
        store: &PrototypeStore,
    ) -> Result<Self, String> {
        if factory.id != result.factory {
            return Err("求解结果来自另一座工厂。".into());
        }
        let SolveStatus::Solved { flows, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        let settled = Self::read(factory, flows, Some((&result.report, store)), |_| None)?;
        conversion::check_factory_transfers(store, flows, &result.report.transfers, |key| {
            settled.get(key).is_some_and(|port| port.solved.is_some())
        })?;
        Ok(settled)
    }

    /// An explicitly sparse witness cannot certify any purchases or
    /// disposals. A missing expression member can use a physical port
    /// supplied by the caller. Never do this for a real SolveResult.
    pub fn from_status(
        factory: &FactoryFrame,
        flows: &[FlowBalance],
        fallback: impl Fn(&DualVar) -> Option<f64>,
    ) -> Result<Self, String> {
        Self::read(factory, flows, None, fallback)
    }

    pub fn ports(&self) -> impl Iterator<Item = (&DualVar, &BoundaryPort)> {
        self.ports.iter()
    }

    pub fn get(&self, flow: &DualVar) -> Option<&BoundaryPort> {
        self.ports.get(flow)
    }

    pub fn goals(&self) -> impl Iterator<Item = (&DualVar, f64)> {
        self.ports().filter_map(|(k, p)| Some((k, p.goal?)))
    }

    fn read(
        factory: &FactoryFrame,
        flows: &[FlowBalance],
        complete: Option<(&SolveDiagnostics, &PrototypeStore)>,
        fallback: impl Fn(&DualVar) -> Option<f64>,
    ) -> Result<Self, String> {
        let targets = Targets::compile(factory.direct_targets(), &factory.target_expressions)
            .map_err(|e| e.to_string())?;
        let mut ports = AIndexMap::<DualVar, BoundaryPort>::default();
        // Stable document order, including explicit zeros. The numerical
        // values in conversions are placeholders for reachability only.
        for flow in targets.conversions.into_keys() {
            ports.entry(flow).or_default();
        }
        let goal_count = ports.len();
        for b in flows {
            if !b.amount.is_finite()
                || ports
                    .entry(b.flow.clone())
                    .or_default()
                    .solved
                    .replace(b.amount)
                    .is_some()
            {
                return Err(format!("求解流量重复或无效 {:?}", b.flow));
            }
        }
        let sources = if let Some((report, store)) = complete {
            let prices = factory_source_prices(store, factory).map_err(|e| e.to_string())?;
            for (rows, purchase) in [(&report.supplies, true), (&report.disposals, false)] {
                for t in rows {
                    let flow = &t.resource.flow;
                    // Reports expose the price key. A generic heat purchase
                    // belongs to HeatSupply until its transfer is applied.
                    let key = if purchase {
                        flow.purchase_port().into_owned()
                    } else {
                        flow.clone()
                    };
                    if purchase && !prices.contains_key(&key) {
                        return Err(format!("外购 {key:?} 在当前工厂没有对应的供给来源。"));
                    }
                    let exchange = ports
                        .entry(key)
                        .or_default()
                        .exchange
                        .get_or_insert_default();
                    let slot = if purchase {
                        &mut exchange.purchase
                    } else {
                        &mut exchange.disposal
                    };
                    if t.resource.location.is_some()
                        || !t.amount.is_finite()
                        || t.amount <= 0.
                        || !t.cost.is_finite()
                        || *slot != 0.
                    {
                        return Err(format!("普通工厂解含无效或重复的 {flow:?} 交易"));
                    }
                    *slot = t.amount;
                }
            }
            Some(prices)
        } else {
            None
        };
        for (index, (key, port)) in ports.iter_mut().enumerate() {
            let direct = targets.direct.get(key).copied();
            let exchange = port.exchange.unwrap_or_default();
            let physical = port.solved.or_else(|| fallback(key)).unwrap_or_default();
            let actual = [physical, exchange.purchase, -exchange.disposal]
                .into_iter()
                .sum::<CompensatedSum>()
                .value();
            if !actual.is_finite() || direct.is_some_and(|x| !x.is_finite()) {
                return Err(format!("{key:?} 净物流量或目标无效"));
            }
            // Every member of an equation is an order port. Repeated
            // membership does not create additional outlets.
            if index < goal_count {
                port.goal = Some(direct.unwrap_or(actual));
            }
            let Some(prices) = &sources else { continue };
            let e = port.exchange.get_or_insert_default();
            if let Some(order) = direct
                && !settled(actual, order, e)
            {
                return Err(format!(
                    "直接目标 {key:?} 要求 {order}，净产出 {physical} 加外购 {} 减处置 {} 实得 {actual}。",
                    e.purchase, e.disposal
                ));
            }
            if port.goal.is_some() || unconstrained_flow(key) {
                continue;
            }
            if actual > 0. && !factory.strict_sink && !key.requires_energy_use() {
                e.surplus = actual;
                continue;
            }
            if actual < 0. && !factory.strict_source && !prices.contains_key(key) {
                e.open_input = -actual;
                continue;
            }
            if !settled(actual, 0., e) {
                return Err(format!(
                    "工厂 {key:?} 尚有 {actual} 未配平，请核对外购与处置记录。"
                ));
            }
        }
        for (row, spec) in factory.target_expressions.iter().zip(targets.expressions) {
            let mut sum = CompensatedSum::default();
            let mut scale = spec.constant.abs();
            for (key, coefficient) in spec.coefficients {
                let value = ports[&key].goal.expect("compiled expression member");
                let term = value * coefficient;
                sum.add(term);
                scale += term.abs();
            }
            let actual = sum.value();
            if !scale.is_finite()
                || !actual.is_finite()
                || (actual - spec.constant).abs() > 2e-7 * scale
            {
                return Err(format!(
                    "目标表达式 #{} 的净产出加外购减处置得到 {actual}，期望 {}。",
                    row.id.0, spec.constant
                ));
            }
        }
        Ok(Self { ports })
    }
}

// Do not erase a small order or trade. Only a zero balance with no
// transactions lacks a gross scale for estimating cancellation error.
fn settled(actual: f64, expected: f64, e: &BoundaryExchange) -> bool {
    let scale = expected.abs().max(e.purchase).max(e.disposal);
    (actual - expected).abs() <= if scale == 0. { 1e-8 } else { 2e-7 * scale }
}
