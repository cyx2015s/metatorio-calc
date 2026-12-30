//! One connected network per fluid name requires a common temperature. Intersect the
//! actual machine and export requirements before assigning pipes.
//! In particular, never implement an LP cooling conversion by silently
//! connecting two incompatible pipe networks.
use super::ExtractError;
use crate::ProductionDemand;
use metatorio_core::{DualVar, Temperature};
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
        demand: &ProductionDemand<'_>,
        imports: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, [Temperature; 2]>, ExtractError> {
        for (flow, port) in demand.settlement().ports() {
            let DualVar::Fluid { name, temperature } = flow else {
                continue;
            };
            if !imports.contains_key(name) {
                continue;
            }
            let supplied = match port.exchange {
                Some(e) => e.purchase > 0. || e.open_input > 0.,
                // Synthetic geometry fixtures can prescribe an inlet
                // with a negative flow but do not have any receipts.
                #[cfg(test)]
                None => {
                    port.solved.is_some_and(|rate| rate < 0.)
                        && demand
                            .factory()
                            .sources
                            .iter()
                            .any(|(source, _)| *source == flow)
                }
                #[cfg(not(test))]
                None => {
                    return Err(ExtractError::Temperature(format!(
                        "流体 {name} 缺少外供记录，请重新求解。"
                    )));
                }
            };
            if supplied {
                self.require(name, *temperature)?;
            }
        }
        Ok(self.0)
    }
}
