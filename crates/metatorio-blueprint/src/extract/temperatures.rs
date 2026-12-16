//! One connected network per fluid name requires a common temperature. Intersect the
//! actual machine and export requirements before assigning pipes.
//! In particular, never implement an LP cooling conversion by silently
//! connecting two incompatible pipe networks.
use super::ExtractError;
use metatorio_core::DualVar;
use metatorio_runtime::{document::FactoryDocument, solve::FlowBalance};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Temperatures(BTreeMap<String, [i32; 2]>);

fn intersection([a, b]: [i32; 2], [c, d]: [i32; 2]) -> Option<[i32; 2]> {
    let result = [a.max(c), b.min(d)];
    (result[0] <= result[1]).then_some(result)
}

impl Temperatures {
    pub(crate) fn require(&mut self, name: &str, range: [i32; 2]) -> Result<(), ExtractError> {
        let current = self.0.entry(name.to_owned()).or_insert(range);
        *current = intersection(*current, range).ok_or_else(|| {
            ExtractError::Temperature(format!(
                "流体 {name} 的温度范围 {current:?} 和 {range:?} °C 无交集，不能共用一条管线"
            ))
        })?;
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        factory: &FactoryDocument,
        balances: &[FlowBalance],
        imports: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, [i32; 2]>, ExtractError> {
        for name in imports.keys() {
            // Alternative sources don't all have to be active. Prefer the
            // one(s) the solver used, not the first one in the document.
            let mut choices = Vec::new();
            let mut used = false;
            for source in &factory.external_inputs {
                if let DualVar::Fluid {
                    name: candidate,
                    temperature,
                } = &source.flow
                    && name == candidate
                {
                    choices.push(*temperature);
                    if balances
                        .iter()
                        .any(|b| b.flow == source.flow && b.amount < -1e-6)
                    {
                        self.require(name, *temperature)?;
                        used = true;
                    }
                }
            }
            if !used && !choices.is_empty() {
                let current = self.0.get(name).copied().unwrap_or([i32::MIN, i32::MAX]);
                let range = choices
                    .into_iter()
                    .filter_map(|r| intersection(current, r))
                    .min()
                    .ok_or_else(|| {
                        ExtractError::Temperature(format!(
                            "外部供给的 {name} 不满足管线温度 {current:?} °C"
                        ))
                    })?;
                self.require(name, range)?;
            }
        }
        Ok(self.0)
    }
}
