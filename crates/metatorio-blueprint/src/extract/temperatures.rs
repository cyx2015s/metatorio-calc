//! One connected network per fluid name requires a common temperature. Intersect the
//! actual machine and export requirements before assigning pipes.
//! In particular, never implement an LP cooling conversion by silently
//! connecting two incompatible pipe networks.
use super::ExtractError;
use metatorio_core::{DualVar, Temperature};
use metatorio_runtime::solve::{FactoryFrame, FlowBalance};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Temperatures(BTreeMap<String, [Temperature; 2]>);

fn intersection([a, b]: [Temperature; 2], [c, d]: [Temperature; 2]) -> Option<[Temperature; 2]> {
    let result = [a.max(c), b.min(d)];
    (result[0] <= result[1]).then_some(result)
}

impl Temperatures {
    pub(crate) fn require(
        &mut self,
        name: &str,
        range: [Temperature; 2],
    ) -> Result<(), ExtractError> {
        let current = self.0.entry(name.to_owned()).or_insert(range);
        *current = intersection(*current, range).ok_or_else(|| {
            ExtractError::Temperature(format!(
                "流体 {name} 的温度范围 [{}, {}] 和 [{}, {}] °C 无交集，不能共用一条管线",
                current[0], current[1], range[0], range[1]
            ))
        })?;
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        factory: &FactoryFrame,
        balances: &[FlowBalance],
        imports: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, [Temperature; 2]>, ExtractError> {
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
                        .any(|b| b.flow == source.flow && b.amount < 0.)
                    {
                        self.require(name, *temperature)?;
                        used = true;
                    }
                }
            }
            if !used && !choices.is_empty() {
                let current = self.0.get(name).copied();
                let range = choices
                    .into_iter()
                    .filter_map(|r| intersection(current.unwrap_or(r), r))
                    .min()
                    .ok_or_else(|| {
                        ExtractError::Temperature(match current {
                            Some([lo, hi]) => {
                                format!("外部供给的 {name} 不满足管线温度 [{lo}, {hi}] °C")
                            }
                            None => format!("外部供给的 {name} 没有有效温区"),
                        })
                    })?;
                self.require(name, range)?;
            }
        }
        Ok(self.0)
    }
}
