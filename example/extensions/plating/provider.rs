//! A mod's scripted plating bath. Register the returned provider alongside
//! `factorio::install` before assembling the host's games. For example,
//! `provider(1..=7, [512, 0])` equips all seven currents and two rack types.
//! The mod supplies the passive container and three items in its prototype dump.

use metatorio_data::store::PrototypeCatalog;
use metatorio_factorio_catalog::processes::{self, DualVar, Facet, Mechanism, Process};
use metatorio_games::Provider;
use std::ops::RangeInclusive;

pub const ID: &str = "plating";
pub const REVISION: u32 = 1;
pub const BATH: &str = "plating-bath";

/// A saved choice uses the equipment's dial and rack calibration. Changing
/// the order in which a mod lists its racks leaves existing orders intact.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Setting {
    pub current: u8,
    /// Additional hangers per 256 blanks, above two hangers per blank.
    pub rack: u16,
}

struct Bath {
    currents: RangeInclusive<u8>,
    racks: Vec<u16>,
}

pub fn provider(currents: RangeInclusive<u8>, racks: impl IntoIterator<Item = u16>) -> Provider {
    processes::provider(
        ID,
        REVISION,
        "电镀槽",
        "按电流档位和挂架规格选择电镀速度、功率和夹具周转量",
        Bath {
            currents,
            racks: racks.into_iter().collect(),
        },
    )
}

impl Mechanism for Bath {
    type Choice = Setting;

    fn generate(&self, catalog: &PrototypeCatalog) -> Result<Vec<Setting>, String> {
        if catalog.entity(BATH).is_none() {
            return Ok(Vec::new());
        }
        if self.currents.is_empty()
            || *self.currents.start() == 0
            || *self.currents.end() > 7
            || self.racks.is_empty()
        {
            return Err("电镀槽需要 1 至 7 档内的电流和至少一种挂架".into());
        }
        let mut settings = Vec::new();
        for current in self.currents.clone() {
            for &rack in &self.racks {
                settings.push(Setting { current, rack });
            }
        }
        Ok(settings)
    }

    fn title(&self, _: &Setting) -> Option<String> {
        Some("电镀槽".into())
    }

    fn facets(&self, setting: &Setting) -> Vec<Facet> {
        vec![
            Facet {
                catalog: None,
                key: "current".into(),
                label: "电流".into(),
                value: setting.current.to_string(),
                text: format!("{} 档", setting.current),
            },
            Facet {
                catalog: None,
                key: "rack".into(),
                label: "挂架".into(),
                value: setting.rack.to_string(),
                text: setting.rack.to_string(),
            },
        ]
    }

    fn expand(&self, _: &PrototypeCatalog, setting: &Setting) -> Result<Process, String> {
        let rate = f64::from(setting.current) / 4.;
        let hangers = rate * (2. + f64::from(setting.rack) / 256.);
        // At the rated speed of one blank/s the bath draws 1 MW. Away
        // from that point its conditioning circuit draws extra power.
        Ok(Process {
            machine: Some(BATH.into()),
            watts: 1e6 * (1. + (rate - 1.).powi(2)),
            ports: vec![
                (DualVar::item("blank".into()), -rate),
                (DualVar::item("plated".into()), rate),
                // Every hanger returns. Both transfers still require handling.
                (DualVar::item("hanger".into()), -hangers),
                (DualVar::item("hanger".into()), hangers),
            ],
            ..Default::default()
        })
    }
}
