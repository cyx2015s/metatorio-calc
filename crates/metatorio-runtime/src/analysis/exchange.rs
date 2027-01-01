//! Read-only joint solve of an production table and a finite activity program.
//! Each boundary transfer is one nonnegative column, with opposite signs in
//! the native balance and a private equality. No activity is a Factorio machine.
//! Program and factory keys have distinct namespaces, even for identical names.

use super::{BudgetUsage, SupplyUsage, analysis_error, metrics::Columns};
use crate::flow::FlowView as Key;
use crate::{
    ExpandedVarId, FactoryId, FactorySnapshot, LpSolver, MechanicId, ProjectId, RuntimeError,
    solve::check_solve_cancelled,
};
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, IdWithQuality, Location, Resource, dimensions::Dimensions};
use metatorio_json::{json_record, json_string_enum};
use metatorio_production::{BalanceModel, analysis::Model};
use metatorio_production::{Program, Row};
use metatorio_solver::Sparse as Flow;
use schemars::JsonSchema;
use serde::{
    Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use std::collections::HashSet;

json_string_enum! {
    /// FromFactory draws an input from the factory. ToFactory delivers a
    /// product or power to it. Transfer quantities are nonnegative either way.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema)]
    #[serde(rename = "ExchangeDirection")]
    pub enum Direction {
        FromFactory,
        ToFactory,
    }
}

json_record! {
    /// One dedicated Equal(0) row per distinct native flow. All its original
    /// coefficients must indicate consumption (FromFactory) or output (ToFactory).
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug, Clone, PartialEq, Eq, JsonSchema)]
    #[serde(rename = "ExchangePort")]
    pub struct Port {
        pub row: String,
        #[serde(deserialize_with = "port_flow")]
        #[schemars(with = "ExchangeFlow")]
        #[cfg_attr(feature = "specta", specta(type = DualVar))]
        pub flow: DualVar,
        #[serde(default,skip_serializing_if="Option::is_none")]
        pub location:Option<Location>,
        #[serde(default,skip_serializing_if="Dimensions::is_empty")]
        pub dimensions:Dimensions,
        pub direction: Direction,
    }
}

// Keep the document's DualVar decoder permissive. The exchange schema has
// only two canonical representations, both with the same spelling as DualVar.
#[derive(JsonSchema)]
enum ExchangeFlow {
    Item(ExchangeItem),
    Electricity,
}

json_record! {
    #[derive(JsonSchema)]
    struct ExchangeItem {
        id: String,
        quality: String,
    }
}

fn port_flow<'de, D: Deserializer<'de>>(d: D) -> Result<DualVar, D::Error> {
    struct PortFlow;
    impl<'de> Visitor<'de> for PortFlow {
        type Value = ExchangeFlow;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("交换端口只支持指明 id 和 quality 的 Item 对象或电力字符串 Electricity")
        }

        fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
            match value {
                "Electricity" => Ok(ExchangeFlow::Electricity),
                _ => Err(E::invalid_value(serde::de::Unexpected::Str(value), &self)),
            }
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            if map.next_key::<String>()?.as_deref() != Some("Item") {
                return Err(M::Error::invalid_value(serde::de::Unexpected::Map, &self));
            }
            let item = map.next_value::<ExchangeItem>()?;
            if map.next_key::<String>()?.is_some() {
                return Err(M::Error::custom("Item 端口不能重复或带有其他字段"));
            }
            if item.id.trim().is_empty() || item.quality.trim().is_empty() {
                return Err(M::Error::custom("Item 端口的 id 和 quality 不能为空"));
            }
            Ok(ExchangeFlow::Item(item))
        }
    }
    Ok(match d.deserialize_any(PortFlow)? {
        ExchangeFlow::Item(i) => DualVar::item(IdWithQuality::new(i.id, i.quality)),
        ExchangeFlow::Electricity => DualVar::electricity(),
    })
}

impl Port {
    /// No implicit conversion from displayed MW, per-minute or stack rates.
    pub fn expected_unit(&self) -> Result<&'static str, RuntimeError> {
        if self.flow.is::<port::Electricity>() {
            return Ok("W");
        }
        if let Some(item) = self.flow.item_id()
            && !item.id.trim().is_empty()
            && !item.quality.trim().is_empty()
        {
            return Ok("item/s");
        }
        Err(RuntimeError::InvalidValue(format!(
            "交换端口 {} 只支持指明品质的物品（item/s）或电力（W）",
            self.row
        )))
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename = "FactoryExchangeReport")]
pub struct Report {
    pub revision: u64,
    pub project: ProjectId,
    pub factory: FactoryId,
    pub solver: LpSolver,
    pub strict_sink: bool,
    pub variables: usize,
    pub constraints: usize,
    /// Includes actual purchases and any soft-budget charges.
    pub cost: f64,
    /// Only native equipment with positive load. Private activity counts
    /// have their own units and are reported separately.
    pub mechanics: Vec<MachineUsage>,
    /// Positive purchases in native units. Electricity is in watts.
    pub supplies: Vec<SupplyUsage>,
    /// In factory budget order. Power and net-flow metrics count transfers
    /// at the boundary. Script-internal consumption is private to its model.
    pub limits: Vec<BudgetUsage>,
    pub activities: Vec<ActivityUsage>,
    /// In request order, including unused ports.
    pub ports: Vec<Transfer>,
    pub rows: Vec<Usage>,
    /// Maximum absolute violation of a private row, in that row's units.
    pub max_violation: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename = "ExchangeMechanic")]
pub struct MachineUsage {
    pub id: MechanicId,
    pub amount: f64,
    pub unit_cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename = "ExchangeActivity")]
pub struct ActivityUsage {
    pub id: String,
    pub amount: f64,
    pub unit_cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename = "ExchangeTransfer")]
pub struct Transfer {
    pub port: Port,
    pub amount: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename = "ExchangeRow")]
pub struct Usage {
    pub id: String,
    /// Includes the transfer for a boundary row.
    pub total: f64,
    pub residual: f64,
    pub violation: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Column {
    Native(ExpandedVarId),
    Activity(usize),
    Transfer(usize),
}

impl Column {
    fn native(&self) -> Option<&ExpandedVarId> {
        match self {
            Self::Native(id) => Some(id),
            Self::Activity(_) | Self::Transfer(_) => None,
        }
    }
}

type Problem = BalanceModel<Resource, Column>;
type Terms = Vec<(Column, f64)>;

fn factory(
    inputs: &crate::universe::UniverseInputs<'_>,
) -> Result<(Problem, Vec<[Column; 2]>), RuntimeError> {
    let (store, _, doc, _) = inputs.parts();
    if !doc.strict_source {
        return Err(RuntimeError::InvalidValue(
            "联合试算需要严格供给。请明确原料与电力来源后再试。".into(),
        ));
    }
    crate::validate::indicators(store, doc.budgets.iter().map(|b| &b.metric))?;
    // Material and electricity exchanges introduce no new grades in the
    // implicitly compiled conversion graph.
    let (base, routing) = crate::universe::build_universe_problem(
        inputs,
        doc,
        doc.budgets.iter().map(|b| &b.metric),
        &crate::auto_plan::Enumeration::Physical,
        None,
        None,
    )?;
    let activities = base
        .activities
        .map_keys(Column::Native)
        .map_err(analysis_error)?;
    let pairs = routing
        .exclusive
        .into_iter()
        .map(|p| p.map(Column::Native))
        .collect();
    Ok((
        BalanceModel {
            target: base.target,
            activities,
            sources: base.sources,
            sinks: base.sinks,
            strict_source: base.strict_source,
            strict_sink: base.strict_sink,
            unconstrained: base.unconstrained,
            exact_balance: base.exact_balance,
            solver: base.solver,
        },
        pairs,
    ))
}

fn attach(
    snapshot: &FactorySnapshot,
    program: &Program<String, String>,
    ports: &[Port],
    problem: &mut Problem,
) -> Result<Vec<Terms>, RuntimeError> {
    if ports.is_empty() {
        return Err(RuntimeError::InvalidValue(
            "联合试算至少需要一个交换端口".into(),
        ));
    }
    // Transpose the public, original columns once. An independent program's
    // private presolve can cease to apply as soon as any row has a new term.
    let mut rows = vec![Vec::new(); program.rows().len()];
    for (i, activity) in program.activities().enumerate() {
        if i.is_multiple_of(4096) {
            check_solve_cancelled()?;
        }
        let key = Column::Activity(i);
        problem
            .activities
            .activity(key, activity.cost, Flow::default())
            .map_err(analysis_error)?;
        for &(row, rate) in activity.indexed_terms() {
            rows[row].push((key, rate));
        }
    }
    let home = snapshot.frame().environment.default_location();
    let mut bound_rows = HashSet::new();
    let mut flows = HashSet::new();
    for (i, port) in ports.iter().enumerate() {
        port.expected_unit()?;
        let resource = Resource {
            flow: port.flow.clone(),
            location: port.location.clone().or_else(|| home.clone()),
            dimensions: port.dimensions.clone(),
        };
        crate::validate::validate_resource(Some(&snapshot.store), &resource)?;
        if let Some(item) = port.flow.item_id()
            && snapshot.store.quality_order().is_empty()
            && item.quality != "normal"
        {
            return Err(RuntimeError::InvalidValue(format!(
                "端口 {} 使用了当前上下文无法验证的品质 {}",
                port.row, item.quality
            )));
        }
        let Some((index, _, Row::Equal(0.))) = program.rows().get_full(&port.row) else {
            return Err(RuntimeError::InvalidValue(format!(
                "端口 {} 必须引用已声明的零平衡等式行",
                port.row
            )));
        };
        if !bound_rows.insert(index) || !flows.insert(resource.clone()) {
            return Err(RuntimeError::InvalidValue(format!(
                "端口 {} 重复使用了已关联的活动行或工厂资源",
                port.row
            )));
        }
        let sign = match port.direction {
            Direction::FromFactory => -1.,
            Direction::ToFactory => 1.,
        };
        // An internal loop on this row would make net exchange disagree
        // with the sum of per-column input/output budgets. Use a private
        // intermediate instead, and an explicit activity on the boundary.
        if rows[index].is_empty() || rows[index].iter().any(|&(_, rate)| sign * rate <= 0.) {
            return Err(RuntimeError::InvalidValue(format!(
                "端口 {} 必须有非零流量，且所有活动都符合所选单向交换方向",
                port.row
            )));
        }
        let key = Column::Transfer(i);
        rows[index].push((key, -sign));
        problem
            .activities
            .activity(key, 0., Flow::from_iter([(resource, sign)]))
            .map_err(analysis_error)?;
    }
    Ok(rows)
}

/// Joint continuous optimum for one strict-source factory with a target,
/// using its enabled manual rows, backend, supply prices and budgets. All
/// target expressions retain the factory's semantics, including their
/// replacement of ordinary balances for every term they mention.
///
/// The host validates catalog units, fidelity and consent. The typed program
/// has no unit metadata and must use factory-cost, item/s and W. Activity
/// costs belong to the objective, but only real purchases enter external
/// cost. Private rows use a sparse transpose instead of a factory scan per
/// row. The model is solved in full with no candidate generation or writeback.
/// Do not publish this report as the factory's own solution.
pub fn solve(
    snapshot: &FactorySnapshot,
    program: &Program<String, String>,
    ports: &[Port],
) -> Result<Report, RuntimeError> {
    check_solve_cancelled()?;
    let inputs = snapshot.universe_inputs();
    let (mut problem, pairs) = factory(&inputs)?;
    let private = attach(snapshot, program, ports, &mut problem)?;
    // Add every port before assembling target expressions and native
    // conservation rows. A product port can itself satisfy a target.
    let mut model = Model::new(problem).map_err(analysis_error)?;
    let doc = inputs.parts().2;
    let limits = if doc.budgets.is_empty() {
        vec![]
    } else {
        Columns::of(doc).constrain_projected(&mut model, &doc.budgets, Column::native)?
    };
    let metrics = program
        .rows()
        .iter()
        .zip(private)
        .map(|((id, &bound), terms)| {
            check_solve_cancelled()?;
            model
                .activity_row(bound, terms)
                .map_err(|e| RuntimeError::InvalidValue(format!("外部活动约束 {id} 无效：{e}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let solution = model.select_face(&pairs, None).map_err(analysis_error)?;
    check_solve_cancelled()?;
    let mut mechanics = Vec::new();
    let mut loads = vec![0.; program.activities().len()];
    let mut transfers: Vec<_> = ports
        .iter()
        .cloned()
        .map(|port| Transfer { port, amount: 0. })
        .collect();
    for (&key, amount) in model.activities(&solution).filter(|(_, x)| *x > 0.) {
        match key {
            Column::Native(ExpandedVarId::Mechanic(id)) => mechanics.push(MachineUsage {
                id,
                amount,
                unit_cost: model.data().activities.get(&key).unwrap().cost,
            }),
            Column::Native(ExpandedVarId::Conversion(_)) => {}
            Column::Activity(i) => loads[i] = amount,
            Column::Transfer(i) => transfers[i].amount = amount,
        }
    }
    let activities = program
        .activities()
        .zip(loads)
        .filter(|(_, x)| *x > 0.)
        .map(|(column, amount)| ActivityUsage {
            id: column.key.clone(),
            amount,
            unit_cost: column.cost,
        })
        .collect();
    let supplies = model
        .supplies(&solution)
        .filter(|(_, x)| *x > 0.)
        .map(|(k, amount)| SupplyUsage {
            resource: k.supply_resource(),
            amount,
            cost: model.data().sources[k] * amount,
        })
        .collect();
    let limits = doc
        .budgets
        .iter()
        .zip(limits)
        .map(|(b, m)| b.usage(m.metric.value(&solution)))
        .collect();
    let mut rows = Vec::with_capacity(metrics.len());
    let mut max_violation = 0_f64;
    for ((id, &bound), metric) in program.rows().iter().zip(metrics) {
        let total = metric.value(&solution);
        let residual = total - bound.rhs();
        if !residual.is_finite() {
            return Err(RuntimeError::InvalidValue(format!(
                "外部活动约束 {id} 残差超出数值范围"
            )));
        }
        let violation = bound.violation(total);
        max_violation = max_violation.max(violation);
        rows.push(Usage {
            id: id.clone(),
            total,
            residual,
            violation,
        });
    }
    let size = model.size();
    Ok(Report {
        revision: snapshot.revision,
        project: snapshot.project,
        factory: snapshot.frame().id,
        solver: model.data().solver,
        strict_sink: model.data().strict_sink,
        variables: size.variables,
        constraints: size.constraints,
        cost: solution.cost,
        mechanics,
        supplies,
        limits,
        activities,
        ports: transfers,
        rows,
        max_violation,
    })
}
