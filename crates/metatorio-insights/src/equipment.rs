use crate::{Findings, InspectionFact, Inspector, PointViewV1};
use ecs_app::{App, order::Node};
use metatorio_core::LocatedMechanic;
use metatorio_runtime::analysis::PlanColumn;
use metatorio_solver::CompensatedSum;

pub(crate) const ID: &str = "factory:equipment";

/// Round each active configuration independently. Pooling across recipes,
/// qualities or sites would understate the number of dedicated machines.
pub fn equipment(app: &mut App) {
    app.provide::<dyn Inspector>(Node::new(ID, Box::new(Equipment)));
}

struct Equipment;

impl Inspector for Equipment {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let mut continuous = CompensatedSum::default();
        let mut dedicated = CompensatedSum::default();
        let mut near_integer = 0usize;
        for (i, row) in point.mechanics.iter().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_solver::control::check_cancelled()?;
            }
            let mechanic = match &row.column {
                PlanColumn::Factory(m) => m,
                PlanColumn::Universe(LocatedMechanic::Local(m)) => &m.mechanic,
                _ => continue,
            };
            if row.amount > 0. && mechanic.references().machine.is_some() {
                continuous.add(row.amount);
                dedicated.add(row.amount.ceil());
                // Even a very small load can be real. Warn about sensitivity
                // to numerical noise without discarding it from either sum.
                if row.amount.fract() > 0. && row.amount.fract() <= 1e-7 {
                    near_integer += 1;
                }
            }
        }
        let load = continuous.value();
        if load == 0. {
            return Ok(None);
        }
        let installed = dedicated.value();
        let fact = |label: &str, value| InspectionFact {
            label: label.into(),
            value,
            unit: "台".into(),
        };
        let mut notes = vec![
            "每条活动单独向上取整，不合并相同配置。仅估算主设备，未计插件塔、物流和场地。".into(),
        ];
        if near_integer != 0 {
            notes.push(format!(
                "有 {near_integer} 条负荷超过下方整数（含零）不超过 0.0000001 台。微小需求或数值误差都会使每条多计一台，请核对。"
            ));
        }
        Ok(Some(Findings {
            title: "主设备负荷与取整".into(),
            facts: vec![
                fact("连续负荷", load),
                fact("逐配置取整", installed),
                fact("取整余量", installed - load),
            ],
            notes,
        }))
    }
}
