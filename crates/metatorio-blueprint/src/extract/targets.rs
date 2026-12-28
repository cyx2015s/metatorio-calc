//! Keep the LP's target semantics at the factory boundary. All amounts here
//! are in physical units per second, never Ruiz-scaled rates.
use std::collections::HashMap;

use metatorio_core::DualVar;
use metatorio_runtime::{document::FactoryDocument, solve::FlowBalance};

use super::{ExtractError, item_key};

/// Ordinary targets add. Expression terms constrain the SAME balance however
/// many equations mention it. A negative balance is a required input, already
/// accounted for in supply minus demand, and must not cancel its own import.
pub(crate) fn resolve<'a>(
    factory: &'a FactoryDocument,
    solved: &[FlowBalance],
    physical_net: impl Fn(&DualVar) -> Option<f64>,
) -> Result<Vec<(&'a DualVar, f64)>, ExtractError> {
    let mut values = HashMap::<&DualVar, f64>::new();
    let mut order = Vec::new();
    for target in &factory.targets {
        let amount = values.entry(&target.flow).or_insert_with(|| {
            order.push(&target.flow);
            0.0
        });
        *amount += target.amount;
    }
    if !factory.target_expressions.is_empty() {
        // Solver sum includes conversion variables (e.g. steam temperature
        // widening). Old/manual SolveStatus fixtures may have no balances.
        let balances: HashMap<_, _> = solved.iter().map(|b| (&b.flow, b.amount)).collect();
        for expression in &factory.target_expressions {
            // Raw documents can reach this entry without World import.
            // Preserve the evaluation order but never discard a coefficient.
            let mut seen = std::collections::HashSet::new();
            let mut lhs = 0.0;
            let mut scale = expression.constant.abs().max(1.0);
            for term in expression.terms.iter().rev() {
                let flow = &term.flow;
                if !seen.insert(flow) {
                    return Err(ExtractError::TargetBalance(format!(
                        "目标表达式 #{} 无法导出。{}",
                        expression.id.0,
                        metatorio_runtime::RuntimeError::DuplicateExpressionFlow
                    )));
                }
                if term.coefficient == 0.0 {
                    continue;
                }
                let value = *values.entry(flow).or_insert_with(|| {
                    order.push(flow);
                    balances
                        .get(flow)
                        .copied()
                        .or_else(|| physical_net(flow))
                        .unwrap_or_default()
                });
                let part = term.coefficient * value;
                lhs += part;
                scale += part.abs();
            }
            // Source/sink slack is not present in FlowBalance. In ambiguous
            // cases never invent an outlet or silently export the wrong mix.
            if !lhs.is_finite()
                || !expression.constant.is_finite()
                || (lhs - expression.constant).abs() > 1e-6 * scale
            {
                return Err(ExtractError::TargetBalance(format!(
                    "目标表达式 #{} 无法由求解后的净流量还原（得到 {lhs}，期望 {}），请检查外部供给与求解结果",
                    expression.id.0, expression.constant
                )));
            }
        }
    }
    let mut resolved = Vec::with_capacity(order.len());
    for flow in order {
        let amount = values[flow];
        if !amount.is_finite() {
            return Err(ExtractError::TargetBalance(format!(
                "目标 {flow:?} 的速率无效"
            )));
        }
        resolved.push((flow, amount));
    }
    Ok(resolved)
}

/// The single-pipe material router is one projection of the typed goals.
/// It cannot implement cooling edges or disjoint networks for one fluid.
pub(crate) fn exports(
    resolved: &[(&DualVar, f64)],
    temperatures: &mut super::temperatures::Temperatures,
) -> Result<Vec<(String, f64)>, ExtractError> {
    let mut outputs = Vec::<(String, f64)>::new();
    for &(flow, amount) in resolved {
        if amount.abs() > 1e-9
            && let DualVar::Fluid { name, temperature } = flow
        {
            temperatures.require(name, *temperature)?;
        }
        if amount <= 1e-9 {
            continue;
        }
        let key = match flow {
            DualVar::Item(id) => item_key(id),
            DualVar::Fluid { name, .. } => format!("fluid:{name}"),
            // Metrics such as electricity and pollution have no transport port.
            _ => continue,
        };
        if let Some((_, total)) = outputs.iter_mut().find(|(k, _)| k == &key) {
            *total += amount;
        } else {
            outputs.push((key, amount));
        }
    }
    Ok(outputs)
}
