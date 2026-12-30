//! Settle a solved Factorio factory once per resource, before a consumer
//! pairs producers with sinks or selects an on-site subset. All rates are
//! signed physical units per second, independent of internal LP scaling.

use crate::{
    FactoryFrame, MechanicEntry, SolveResult, SolveStatus, UniverseFrame, UniverseSolveResult,
    UniverseSolveStatus,
    flow::{FlowKey, Resource},
    solve::{
        ProductionFrame, ResourceBalance, SolveDiagnostics, conversion, factory_source_prices,
        inputs::append_expressions, unconstrained_flow,
    },
};
use metatorio_core::{Accessibility, LocatedDualVar};
use metatorio_data::store::PrototypeStore;
use metatorio_production::Delivery;
use metatorio_solver::{AIndexMap, AIndexSet, CompensatedSum};

use metatorio_factorio_output::{BoundaryExchange, BoundaryPort, Settlement};

/// The model assigns exactly one of these roles to a material balance.
/// Unlike a purchase, an open input depends on the complete support.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryRole {
    Order,
    OpenInput,
    Surplus,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BoundaryFlow {
    pub resource: Resource,
    pub role: BoundaryRole,
    /// Per second, positive out of the factory. Orders and eligible open
    /// inputs exist even at zero. Outlet transfers are part of this total.
    pub amount: f64,
}

/// Keep the address of an order, never its initial RHS. A cached numeric
/// edit can change the quantity or direction, including an expression's
/// share. Capture before routing adds its own private equations.
#[derive(Debug, Default)]
pub(crate) struct Boundary {
    orders: AIndexSet<Resource>,
    strict_sink: bool,
}

fn net(physical: f64, purchase: f64, disposal: f64) -> f64 {
    [physical, purchase, -disposal]
        .into_iter()
        .sum::<CompensatedSum>()
        .value()
}

fn surplus_allowed<F: FlowKey>(key: &F, strict_sink: bool) -> bool {
    !strict_sink && !key.flow().requires_energy_use() && !unconstrained_flow(key.flow())
}

impl Boundary {
    pub fn capture<K: FlowKey>(
        model: &metatorio_production::BalanceModel<K, crate::ExpandedVarId>,
    ) -> Self {
        Self {
            orders: model
                .target
                .iter()
                .flat_map(|t| t.coefficients.keys().map(K::resource))
                .collect(),
            strict_sink: model.strict_sink,
        }
    }

    /// Read out the same physical totals as settlement, including orders
    /// filled entirely by trade that have no activity in `sum`.
    pub fn read<K: FlowKey>(
        &self,
        sum: &metatorio_solver::Sparse<K>,
        purchases: &[metatorio_production::Trade<K>],
        disposals: &[metatorio_production::Trade<K>],
        open_inputs: Vec<K>,
    ) -> Vec<BoundaryFlow> {
        let mut ports = AIndexMap::<K, (f64, f64)>::default();
        for r in &self.orders {
            let key = K::from_site(r.location.as_ref(), &r.flow).expect("same factory scope");
            ports.entry(key).or_default();
        }
        let orders = ports.len();
        for key in open_inputs {
            if !key.flow().internal() {
                ports.entry(key).or_default();
            }
        }
        let declared = ports.len();
        for t in purchases {
            ports.entry(t.resource.clone()).or_default().0 = t.amount;
        }
        for t in disposals {
            ports.entry(t.resource.clone()).or_default().1 = t.amount;
        }
        if !self.strict_sink {
            for (k, &amount) in sum {
                if amount > 0. && surplus_allowed(k, false) {
                    ports.entry(k.clone()).or_default();
                }
            }
        }
        ports
            .into_iter()
            .enumerate()
            .filter_map(|(index, (key, (buy, sell)))| {
                let actual = net(sum.get(&key).copied().unwrap_or(0.), buy, sell);
                let (role, amount) = if index < orders {
                    (BoundaryRole::Order, actual)
                } else if index < declared {
                    (BoundaryRole::OpenInput, actual.min(0.))
                } else if actual > 0. && surplus_allowed(&key, self.strict_sink) {
                    (BoundaryRole::Surplus, actual)
                } else {
                    return None;
                };
                Some(BoundaryFlow {
                    resource: key.resource(),
                    role,
                    amount,
                })
            })
            .collect()
    }
}

impl FactoryFrame {
    /// Settle the complete answer returned by the host for this factory.
    /// The solver owns the catalogue of zero-load columns. This validates
    /// the answer's internal consistency, not the provenance of arbitrary JSON.
    pub fn settlement(
        &self,
        result: &SolveResult,
        store: &PrototypeStore,
    ) -> Result<Settlement, String> {
        if self.id != result.factory {
            return Err("求解结果来自另一座工厂。".into());
        }
        let SolveStatus::Solved { flows, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        let prices = factory_source_prices(store, self).map_err(|e| e.to_string())?;
        self.settle_flows(flows, &result.report, store, &prices)
    }
}

impl UniverseFrame {
    pub fn settlement(
        &self,
        result: &UniverseSolveResult,
        store: &PrototypeStore,
        accessibility: &Accessibility,
    ) -> Result<Settlement<LocatedDualVar>, String> {
        if self.id != result.universe {
            return Err("求解结果来自另一座宇宙工厂。".into());
        }
        let UniverseSolveStatus::Solved { flows, .. } = &result.status else {
            return Err("宇宙工厂未求解成功。".into());
        };
        let prices = self
            .source_prices(
                store,
                accessibility,
                self.budgets.iter().map(|b| &b.metric),
                &[],
            )
            .map_err(|e| e.to_string())?;
        self.settle_flows(flows, &result.report, store, &prices)
    }
}

impl<I, E, M, F: FlowKey> ProductionFrame<I, E, MechanicEntry<M>, F> {
    fn settle_flows(
        &self,
        flows: &[ResourceBalance<F>],
        report: &SolveDiagnostics,
        store: &PrototypeStore,
        prices: &metatorio_solver::Sparse<F>,
    ) -> Result<Settlement<F>, String> {
        let port_key = |r: &crate::analysis::Resource| {
            F::from_site(r.location.as_ref(), &r.flow)
                .ok_or_else(|| format!("资源位置与工厂范围不符 {r:?}"))
        };
        let orders = self.direct_targets();
        let mut expressions = Vec::new();
        append_expressions(&mut expressions, &self.target_expressions)
            .map_err(|e| e.to_string())?;
        let mut ports = AIndexMap::<F, BoundaryPort>::default();
        // Direct orders own a port even at zero RHS. Expression support
        // comes from the actual compiled coefficients in document order.
        for key in orders
            .keys()
            .chain(expressions.iter().flat_map(|e| e.coefficients.keys()))
        {
            ports.entry(key.clone()).or_default();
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
        let mut boundary = AIndexMap::default();
        for receipt in &report.boundary {
            let key = port_key(&receipt.resource)?;
            let order = ports.get_index_of(&key).is_some_and(|i| i < goal_count);
            let valid = match receipt.role {
                BoundaryRole::Order => order,
                BoundaryRole::OpenInput => {
                    !order
                        && !self.strict_source
                        && !prices.contains_key(&key)
                        && !key.flow().internal()
                        && !unconstrained_flow(key.flow())
                        && ports.contains_key(&key)
                        && receipt.amount <= 0.
                }
                BoundaryRole::Surplus => {
                    !order && surplus_allowed(&key, self.strict_sink) && receipt.amount > 0.
                }
            };
            if !valid || !receipt.amount.is_finite() || boundary.insert(key, receipt).is_some() {
                return Err(format!("工厂解含无效或重复的边界流量 {receipt:?}"));
            }
        }
        for (rows, purchase) in [(&report.supplies, true), (&report.disposals, false)] {
            for t in rows {
                let flow = port_key(&t.resource)?;
                // Reports expose the price key. A generic heat purchase
                // belongs to HeatSupply until its transfer is applied.
                let key = if purchase {
                    flow.purchase_port().into_owned()
                } else {
                    flow.clone()
                };
                if purchase {
                    let Some(price) = prices.get(&key) else {
                        return Err(format!("外购 {key:?} 在当前工厂没有对应的供给来源。"));
                    };
                    // The report multiplies the unscaled quantity by this
                    // same price. Do not apply an LP feasibility tolerance.
                    if t.amount * price != t.cost {
                        return Err(format!("外购 {key:?} 的费用与工厂价格不符。"));
                    }
                }
                let exchange = &mut ports.entry(key).or_default().exchange;
                let slot = if purchase {
                    &mut exchange.purchase
                } else {
                    &mut exchange.disposal
                };
                if !t.amount.is_finite() || t.amount <= 0. || !t.cost.is_finite() || *slot != 0. {
                    return Err(format!("工厂解含无效或重复的 {flow:?} 交易"));
                }
                *slot = t.amount;
            }
        }
        let transfers = conversion::bind_transfers(store, flows, &report.transfers, |key| {
            ports.get(key).is_some_and(|port| port.solved.is_some())
        })?;
        for (index, (key, port)) in ports.iter_mut().enumerate() {
            let direct = orders.get(key).copied();
            let e = &mut port.exchange;
            let physical = port.solved.unwrap_or_default();
            let actual = net(physical, e.purchase, e.disposal);
            let receipt = boundary.swap_remove(key);
            let role = receipt.map(|p| p.role);
            let delivered = receipt.map(|p| p.amount);
            if !actual.is_finite() || direct.is_some_and(|x| !x.is_finite()) {
                return Err(format!("{key:?} 净物流量或目标无效"));
            }
            // Every member of an equation is an order port. Repeated
            // membership does not create additional outlets.
            if index < goal_count {
                if delivered != Some(actual) {
                    return Err(format!("工厂 {key:?} 的目标交付量与实际净流量不符。"));
                }
                port.goal = Some(direct.unwrap_or(actual));
            }
            if direct.is_none() && (port.goal.is_some() || unconstrained_flow(key.flow())) {
                continue;
            }
            // No purchase price does not imply an open input. Even a producer
            // at zero load can close this row at assembly time.
            if role == Some(BoundaryRole::OpenInput) {
                e.open_input = (-actual).max(0.);
                if delivered != Some(-e.open_input) {
                    return Err(format!("工厂 {key:?} 的开放输入与实际净流量不符。"));
                }
            }
            let delivery = Delivery {
                target: direct.unwrap_or(0.),
                allow_surplus: direct.is_none() && surplus_allowed(key, self.strict_sink),
            };
            let receipt = delivery
                .settle(actual + e.open_input)
                .map_err(|e| e.to_string())?;
            e.surplus = receipt.surplus;
            if delivered.filter(|_| role == Some(BoundaryRole::Surplus))
                != (e.surplus > 0.).then_some(e.surplus)
            {
                return Err(format!("工厂 {key:?} 的剩余量与实际净流量不符。"));
            }
            if !settled(receipt.residual, delivery.target, e) {
                if let Some(order) = direct {
                    return Err(format!(
                        "直接目标 {key:?} 要求 {order}，净产出 {physical} 加外购 {} 减处置 {} 实得 {actual}。",
                        e.purchase, e.disposal
                    ));
                }
                return Err(format!(
                    "工厂 {key:?} 尚有 {actual} 未配平，请核对外购与处置记录。"
                ));
            }
        }
        if !boundary.is_empty() {
            return Err("工厂解的边界流量没有对应的生产或交易记录。".into());
        }
        for (row, spec) in self.target_expressions.iter().zip(expressions) {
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
        Ok(Settlement::new(ports, transfers))
    }
}

// Do not erase a small order or trade. Only a zero balance with no
// transactions lacks a gross scale for estimating cancellation error.
fn settled(residual: f64, expected: f64, e: &BoundaryExchange) -> bool {
    let scale = expected.abs().max(e.purchase).max(e.disposal);
    residual.abs() <= if scale == 0. { 1e-8 } else { 2e-7 * scale }
}

#[cfg(all(test, feature = "highs"))]
#[test]
fn loose_inputs_keep_the_actual_model_boundary_after_serialization() {
    use crate::{FactoryId, ProjectId, Runtime};
    use metatorio_core::{DualVar, IdWithQuality};
    use serde_json::json;

    let item = |name: &str| DualVar::Item(name.into());
    let recipe = |input: &str, output: &str| {
        json!({
            "category":"crafting", "enabled":true, "energy_required":1,
            "ingredients":[{"type":"item","name":input,"amount":1}],
            "results":[{"type":"item","name":output,"amount":1}]
        })
    };
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"ore":{"stack_size":10},"plate":{"stack_size":10},"wire":{"stack_size":10}},
        "assembling-machine":{"mill":{"crafting_categories":["crafting"], "crafting_speed":1,
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]}},
        "recipe":{"press":recipe("ore","plate"),"draw":recipe("plate","wire")}
    }))
    .unwrap();
    let row = |id, name: &str| {
        json!({"id":id,"enabled":true,"mechanic":{
            "type":"recipe","recipe":IdWithQuality::from(name),"machine":IdWithQuality::from("mill")
        }})
    };
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({"projects":[{
            "id":1, "context_id":"game", "factories":[{"id":2,"strict_source":false,
                "mechanics":[row(3,"press"),row(4,"draw")],
                "targets":[{"id":5,"flow":item("wire"),"amount":1}]}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    runtime.install_context("game".into(), store).unwrap();
    let snapshot = runtime
        .solve_snapshot_inputs(ProjectId(1), FactoryId(2))
        .unwrap();
    let (point, _) = snapshot.solve_with_environment().unwrap();
    assert!(snapshot.delivery(&point).is_ok());
    let point: crate::Published<SolveResult> =
        serde_json::from_value(serde_json::to_value(point).unwrap()).unwrap();
    assert!(snapshot.delivery(&point).is_err());
    let mut point = point.into_result();
    let settle = |result: &SolveResult| snapshot.frame().settlement(result, &snapshot.store);
    let external = |key: DualVar| {
        point
            .report
            .boundary
            .iter()
            .find(|row| row.resource.flow == key)
            .map(|row| (row.role, row.amount))
    };
    assert_eq!(external(item("ore")), Some((BoundaryRole::OpenInput, -1.)));
    assert_eq!(external(item("plate")), None);
    assert_eq!(external(item("wire")), Some((BoundaryRole::Order, 1.)));
    let boundary = settle(&point).unwrap();
    assert_eq!(boundary.get(&item("ore")).unwrap().exchange.open_input, 1.);
    assert_eq!(
        boundary.get(&item("plate")).unwrap().exchange.open_input,
        0.
    );
    // Neither a missing declaration nor an extraneous one can be
    // repaired by interpreting all unpriced deficits as open.
    let mut missing = point.clone();
    missing
        .report
        .boundary
        .retain(|row| row.role != BoundaryRole::OpenInput);
    assert!(settle(&missing).is_err());
    let mut extra = point.clone();
    extra.report.boundary.push(BoundaryFlow {
        resource: item("unrelated").into(),
        role: BoundaryRole::OpenInput,
        amount: -1.,
    });
    assert!(settle(&extra).is_err());
    // Both lack a price. A corrupted plate deficit must not silently
    // acquire the same free inlet as the ore.
    let SolveStatus::Solved { flows, .. } = &mut point.status else {
        unreachable!()
    };
    flows
        .iter_mut()
        .find(|f| f.flow == item("plate"))
        .unwrap()
        .amount = -1.;
    assert!(settle(&point).is_err());
}
