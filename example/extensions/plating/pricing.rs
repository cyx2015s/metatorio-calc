//! Optional HiGHS admission policy, installed independently of the bath.
//! Try the rated, low-handling point before the ordinary exhaustive scan.
use super::plating::{ID, REVISION, Setting};
use metatorio_core::ProcessKey;
use metatorio_factorio_engine::column_gen::{Algorithm, Decision, Fast, Pricing, Round};
use metatorio_games::Provider;
use std::sync::Arc;

pub const POLICY: &str = "rated-first";

pub fn provider() -> Result<Provider, String> {
    let preferred = ProcessKey::new(
        ID,
        REVISION,
        &Setting {
            current: 4,
            rack: 0,
        },
    )?;
    Ok(Provider::new::<Pricing>(
        POLICY,
        "额定档优先",
        "尝试电镀槽的额定工作点，未改善时检查所有剩余配置",
        Arc::new(RatedFirst(preferred)),
    ))
}

struct RatedFirst(ProcessKey);

impl Algorithm for RatedFirst {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        for group in 0..round.family_count() {
            let mut rated = None;
            round.probe(
                group,
                |proposal| proposal.point().is_some_and(|point| point.key == &self.0),
                |offer| rated = Some(offer),
            )?;
            if let Some(offer) = rated {
                return Ok(Decision::Admit(vec![offer]));
            }
        }
        // A missing, disabled, already installed or unprofitable favorite
        // says nothing about the other points, devices or module loadouts.
        Fast.price(round)
    }
}
