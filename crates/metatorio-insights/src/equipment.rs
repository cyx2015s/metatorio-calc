use ecs_app::{App, order::Node};
use metatorio_core::LocatedMechanic;
use metatorio_runtime::analysis::PlanColumn;
use metatorio_runtime::analysis::inspection::{Findings, InspectionFact, Inspector, PointViewV1};
use metatorio_runtime::settings::{Definition, InspectionRegistry, SettingField, SettingImpact};
use metatorio_solver::CompensatedSum;
use std::collections::BTreeMap;

pub(crate) const ID: &str = "factory:equipment";

/// Round each active configuration independently. Pooling across recipes,
/// qualities or sites would understate the number of dedicated machines.
pub fn equipment(app: &mut App) {
    app.provide::<dyn Inspector>(Node::new(ID, Box::new(Equipment)));
}

struct Equipment;

struct Details;
impl SettingField for Details {
    type Value = bool;
    const DEFINITION: Definition<bool> = Definition::new(
        "equipment.details@1",
        "按设备和品质展开主设备负荷",
        SettingImpact::Display,
        || false,
    );
}

impl Inspector for Equipment {
    fn register_settings(&self, fields: &mut InspectionRegistry) -> Result<(), String> {
        fields.register::<Details>().map_err(|e| e.to_string())
    }
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let mut continuous = CompensatedSum::default();
        let mut dedicated = CompensatedSum::default();
        let mut near_integer = 0usize;
        let mut details = point
            .setting::<Details>()
            .copied()
            .unwrap_or(false)
            .then(BTreeMap::<(&str, &str), CompensatedSum>::new);
        for (i, row) in point.mechanics.iter().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled()?;
            }
            let mechanic = match &row.column {
                PlanColumn::Factory(m) => m,
                PlanColumn::Universe(LocatedMechanic::Local(m)) => &m.mechanic,
                _ => continue,
            };
            if row.amount > 0.
                && let Some(machine) = mechanic.references().machine
            {
                if let Some(loads) = &mut details {
                    loads
                        .entry((&machine.id, &machine.quality))
                        .or_default()
                        .add(row.amount);
                }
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
        let mut facts = vec![
            fact("连续负荷", load),
            fact("逐配置取整", installed),
            fact("取整余量", installed - load),
        ];
        if let Some(loads) = details {
            facts.extend(loads.into_iter().map(|((machine, quality), load)| {
                fact(&format!("{machine} · {quality} · 连续负荷"), load.value())
            }));
        }
        Ok(Some(Findings {
            title: "主设备负荷与取整".into(),
            facts,
            notes,
        }))
    }
}
