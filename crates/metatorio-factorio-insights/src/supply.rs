use ecs_app::{App, order::Node};
use metatorio_core::DualVar;
use metatorio_runtime::analysis::inspection::{Findings, InspectionFact, Inspector, PointViewV1};
use metatorio_runtime::analysis::{LinearIndicator, Measure};
use metatorio_solver::CompensatedSum;
use std::collections::HashMap;

/// The installed provider owns its table. It never loads a file on demand
/// and sees only the actual positive source columns of this point.
pub struct SupplyBreakdown {
    title: String,
    notes: Vec<String>,
    unit: String,
    indices: HashMap<DualVar, usize>,
    labels: Vec<String>,
}

impl SupplyBreakdown {
    /// A report over unweighted item purchases across all sites. Reject a
    /// definition whose other terms or weights would change its meaning.
    pub fn from_definition(definition: LinearIndicator) -> Result<Self, String> {
        definition.validate().map_err(|e| e.to_string())?;
        let mut indices = HashMap::new();
        let mut labels = Vec::new();
        for (slot, term) in definition.terms.into_iter().enumerate() {
            let invalid = "外购物品统计只接受物品外供项";
            let Measure::Supply(flow) = term.measure else {
                return Err(invalid.into());
            };
            let id = flow.item_id().ok_or(invalid)?;
            if term.location.is_some() || term.factor != 1. {
                return Err("外购物品统计要求无地点且权重为 1".into());
            }
            labels.push(format!("{} · {}", id.id, id.quality));
            indices.insert(flow, slot);
        }
        let mut notes = definition.assumptions;
        notes.push("仅汇总此解中的实际外购，宇宙工厂跨地点相加。".into());
        Ok(Self {
            title: definition.label,
            unit: definition.unit,
            notes,
            indices,
            labels,
        })
    }
}

impl Inspector for SupplyBreakdown {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let mut totals = vec![CompensatedSum::default(); self.indices.len()];
        let mut total = CompensatedSum::default();
        for (i, supply) in point.supplies.iter().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled()?;
            }
            if let Some(&slot) = self.indices.get(&supply.resource.flow) {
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
        for (label, amount) in self.labels.iter().zip(totals) {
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
        "按内置的 {} 种物品汇总全部地点的实际数量，不随导入指标的权重和范围变化。",
        provider.labels.len()
    ));
    Ok(move |app: &mut App| {
        app.provide::<dyn Inspector>(
            Node::<Box<dyn Inspector>>::new("se:script-delivery-breakdown", Box::new(provider))
                .after_if_present(crate::equipment::ID),
        );
    })
}
