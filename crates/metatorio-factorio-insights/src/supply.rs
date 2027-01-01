use ecs_app::{App, order::Node};
use metatorio_core::{AIndexMap, DualVar, dimensions::Dimensions};
use metatorio_factorio_engine::analysis::InspectionFact;
use metatorio_factorio_model::budget::{LinearIndicator, Measure};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};
use metatorio_solver::CompensatedSum;
use std::fmt::Write;

/// The installed provider owns its table. It never loads a file on demand
/// and sees only the actual positive source columns of this point.
pub struct SupplyBreakdown {
    title: String,
    notes: Vec<String>,
    unit: String,
    items: AIndexMap<(DualVar, Dimensions), String>,
}

impl SupplyBreakdown {
    /// The list selects exact items, qualities and dimensions across all
    /// sites. It is not evaluated as a budget relative to a default site.
    pub fn from_definition(definition: LinearIndicator) -> Result<Self, String> {
        definition.validate().map_err(|e| e.to_string())?;
        let mut items = AIndexMap::default();
        for term in definition.terms {
            let invalid = "外购物品统计只接受物品外供项";
            let Measure::Supply(flow) = term.measure else {
                return Err(invalid.into());
            };
            let id = flow.item_id().ok_or(invalid)?;
            if term.location.is_some() || term.factor != 1. {
                return Err("外购物品统计要求无地点且权重为 1".into());
            }
            let mut label = format!("{} · {}", id.id, id.quality);
            for value in term.dimensions.iter() {
                write!(&mut label, " · {}={}", value.axis, value.member).unwrap();
            }
            items.insert((flow, term.dimensions), label);
        }
        let mut notes = definition.assumptions;
        notes.push("按物品、品质和完整结算维度汇总所有地点的实际外购。未指定维度时只计无维度库存。清单用作预算时，省略地点则跟随工厂默认库存。".into());
        Ok(Self {
            title: definition.label,
            unit: definition.unit,
            notes,
            items,
        })
    }
}

impl Inspector for SupplyBreakdown {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let mut totals = vec![CompensatedSum::default(); self.items.len()];
        let mut total = CompensatedSum::default();
        for (i, supply) in point.supplies.iter().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled()?;
            }
            let key = (
                supply.resource.flow.clone(),
                supply.resource.dimensions.clone(),
            );
            if let Some(slot) = self.items.get_index_of(&key) {
                totals[slot].add(supply.amount);
                total.add(supply.amount);
            }
        }
        if total.value() == 0. {
            return Ok(None);
        }
        let mut facts = vec![InspectionFact {
            label: "合计".into(),
            value: total.value(),
            unit: self.unit.clone(),
        }];
        for (label, amount) in self.items.values().zip(totals) {
            if amount.value() > 0. {
                facts.push(InspectionFact {
                    label: label.clone(),
                    value: amount.value(),
                    unit: self.unit.clone(),
                });
            }
        }
        Ok(Some(Findings {
            title: self.title.clone(),
            facts,
            notes: self.notes.clone(),
        }))
    }
}

/// Use the very same source list that a user can import as a hard or soft
/// budget. An installation error is returned before constructing the host.
pub fn space_exploration() -> Result<impl ecs_app::Plugin, String> {
    let definition = LinearIndicator::parse(include_str!(
        "../../../example/extensions/se-script-inputs.json"
    ))
    .map_err(|e| e.to_string())?;
    let mut provider = SupplyBreakdown::from_definition(definition)?;
    provider.title = format!("{}明细（内置）", provider.title);
    provider.notes.push(format!(
        "使用内置的 {} 种物品清单，不随导入指标的权重和范围变化。",
        provider.items.len()
    ));
    Ok(move |app: &mut App| {
        app.provide::<dyn Inspector>(
            Node::<Box<dyn Inspector>>::new("se:script-delivery-breakdown", Box::new(provider))
                .after_if_present(crate::equipment::ID),
        );
    })
}
