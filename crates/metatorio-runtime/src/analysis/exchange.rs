//! Read-only joint solve of an production table and a finite activity program.
//! Each boundary transfer is one nonnegative column, with opposite signs in
//! the native balance and a private equality. No activity is a Factorio machine.
//! Program and factory keys have distinct namespaces, even for identical names.

use super::{BudgetUsage, SupplyUsage, analysis_error, metrics::Columns};
use crate::{ExpandedVarId, FactorySnapshot};
use metatorio_core::dual_var::role as port;
use metatorio_core::resource::FlowView as Key;
use metatorio_core::{DualVar, IdWithQuality, Location, Resource, dimensions::Dimensions};
use metatorio_factorio_model::{
    FactoryId, MechanicId, ProjectId, RuntimeError, check_solve_cancelled,
};
use metatorio_json::{json_record, json_string_enum};
use metatorio_production::{
    BalanceModel, Program,
    analysis::{Link, Model},
};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{
    Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};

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
}

impl Column {
    fn native(&self) -> Option<&ExpandedVarId> {
        match self {
            Self::Native(id) => Some(id),
            Self::Activity(_) => None,
        }
    }
}

type Problem = BalanceModel<Resource, Column>;

fn factory(
    inputs: &metatorio_factorio_candidates::FactoryInputs<'_>,
) -> Result<(Problem, Vec<[Column; 2]>), RuntimeError> {
    let store = inputs.store;
    let doc = inputs.frame();
    if !doc.strict_source {
        return Err(RuntimeError::InvalidValue(
            "联合试算需要严格供给。请明确原料与电力来源后再试。".into(),
        ));
    }
    metatorio_factorio_project::validate::indicators(store, doc.budgets.iter().map(|b| &b.metric))?;
    // Material and electricity exchanges introduce no new grades in the
    // implicitly compiled conversion graph.
    let (base, routing) = crate::universe::build_universe_problem(
        inputs,
        doc,
        doc.budgets.iter().map(|b| &b.metric),
        &metatorio_factorio_candidates::Enumeration::Physical,
        None,
        None,
    )?;
    let pairs = routing
        .exclusive
        .into_iter()
        .map(|p| p.map(Column::Native))
        .collect();
    Ok((
        base.map_activities(Column::Native)
            .map_err(analysis_error)?,
        pairs,
    ))
}

fn links<'a>(
    snapshot: &FactorySnapshot,
    ports: &'a [Port],
) -> Result<Vec<(&'a String, Link<Resource>)>, RuntimeError> {
    let home = snapshot.frame().environment.default_location();
    ports
        .iter()
        .map(|port| {
            port.expected_unit()?;
            let resource = Resource {
                flow: port.flow.clone(),
                location: port.location.clone().or_else(|| home.clone()),
                dimensions: port.dimensions.clone(),
            };
            metatorio_factorio_project::validate::validate_resource(
                Some(&snapshot.store),
                &resource,
            )?;
            if let Some(item) = port.flow.item_id()
                && snapshot.store.quality_order().is_empty()
                && item.quality != "normal"
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "端口 {} 使用了当前上下文无法验证的品质 {}",
                    port.row, item.quality
                )));
            }
            Ok((
                &port.row,
                match port.direction {
                    Direction::FromFactory => Link::Input(resource),
                    Direction::ToFactory => Link::Output(resource),
                },
            ))
        })
        .collect()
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
    let inputs = snapshot.factory_inputs();
    let (problem, pairs) = factory(&inputs)?;
    let (mut model, metrics) =
        Model::connect(problem, program, Column::Activity, links(snapshot, ports)?)
            .map_err(analysis_error)?;
    let doc = inputs.frame();
    let limits = if doc.budgets.is_empty() {
        vec![]
    } else {
        Columns::of(doc).constrain_projected(&mut model, &doc.budgets, Column::native)?
    };
    let solution = model.select_face(&pairs, None).map_err(analysis_error)?;
    check_solve_cancelled()?;
    let mut mechanics = Vec::new();
    let mut loads = vec![0.; program.activities().len()];
    let mut values = metrics
        .iter()
        .map(|m| m.value(&solution))
        .collect::<Vec<_>>();
    let mut transfers = Vec::with_capacity(ports.len());
    for port in ports {
        let row = program
            .rows()
            .get_index_of(&port.row)
            .expect("validated link");
        let net = &mut values[row];
        let amount = match port.direction {
            Direction::FromFactory => -*net,
            Direction::ToFactory => *net,
        };
        if !amount.is_finite() || amount < 0. {
            return Err(RuntimeError::InvalidValue(format!(
                "端口 {} 的交换量无效",
                port.row
            )));
        }
        // Only the external contribution was metered. The opposite leg is
        // defined by the same equality, without an independent LP variable.
        *net += match port.direction {
            Direction::FromFactory => amount,
            Direction::ToFactory => -amount,
        };
        transfers.push(Transfer {
            port: port.clone(),
            amount,
        });
    }
    for (&key, amount) in model.activities(&solution).filter(|(_, x)| *x > 0.) {
        match key {
            Column::Native(ExpandedVarId::Mechanic(id)) => mechanics.push(MachineUsage {
                id,
                amount,
                unit_cost: model.data().activities.get(&key).unwrap().cost,
            }),
            Column::Native(ExpandedVarId::Conversion(_)) => {}
            Column::Activity(i) => loads[i] = amount,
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
    for ((id, &bound), total) in program.rows().iter().zip(values) {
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
