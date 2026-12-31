//! Unit-load coefficients for an editor page. The same projection drives
//! the visible cards, a focused row and a complete captured universe.
//! An empty *column* is evidence of a physical operation, unlike no column.
use crate::{
    MechanicId,
    document::OrbitalTransportCosts,
    state::read::{ReadContent, ReadRow},
    universe, validate,
};
use metatorio_core::{
    Context, DualVar, GameState, Location,
    expand::{preview_flows_components, solar_balance_components},
};
use metatorio_data::store::PrototypeStore;
use std::collections::HashMap;

/// Signed rates with a site on every universe port, including each end
/// of a shipment. Do not erase a small nonzero physical rate for display.
pub type MechanicColumn = Vec<(Option<Location>, DualVar, f64)>;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct MechanicPreview {
    pub id: MechanicId,
    #[serde(flatten)]
    pub expansion: UnitExpansion,
}

/// A complete physical preview is independent of document identity.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct UnitExpansion {
    /// None means no physical column. A validation failure also carries
    /// a diagnostic. An unfinished selection can still be edited.
    pub flows: Option<MechanicColumn>,
    /// Same-site gross input and output, including ports absent from the net column.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub returns: Vec<(DualVar, f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solar_balance: Option<metatorio_core::SolarBalance>,
    /// A saved channel is dormant on this device. Absent on an unrestricted loadout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reception: Option<metatorio_core::modules::ModuleReception>,
}

/// Ordinary factories supply their already resolved environment. A
/// universe derives the environments of just the sites on this page.
pub struct PreviewRows<'a> {
    store: &'a PrototypeStore,
    base: &'a GameState,
    costs: &'a OrbitalTransportCosts,
    games: HashMap<&'a Location, GameState>,
}

impl<'a> PreviewRows<'a> {
    pub fn new(
        store: &'a PrototypeStore,
        base: &'a GameState,
        costs: &'a OrbitalTransportCosts,
    ) -> Self {
        Self {
            store,
            base,
            costs,
            games: HashMap::new(),
        }
    }

    pub fn row(&mut self, row: ReadRow<'a>) -> MechanicPreview {
        MechanicPreview {
            id: row.id,
            expansion: self.expand(row),
        }
    }

    /// A trial has a shorter lifetime than a page. Reuse the resolved
    /// inputs without retaining its site or components in the page cache.
    pub fn template(&self, content: ReadContent<'_>, location: Option<&Location>) -> UnitExpansion {
        PreviewRows::new(self.store, self.base, self.costs).expand(ReadRow {
            id: MechanicId(0),
            enabled: true,
            location,
            content,
        })
    }

    fn expand(&mut self, row: ReadRow<'a>) -> UnitExpansion {
        let mut result = UnitExpansion {
            flows: None,
            returns: Vec::new(),
            error: None,
            solar_balance: None,
            reception: None,
        };
        match row.content {
            ReadContent::Local(fields) => {
                if let Err(e) = validate::configured_components(self.store, row.id, fields) {
                    result.error = Some(e.to_string());
                    return result;
                }
                let game = match row.location {
                    Some(site) => self
                        .games
                        .entry(site)
                        .or_insert_with(|| universe::game_at(self.store, self.base, site)),
                    None => self.base,
                };
                let ctx = Context::new(self.store, game);
                result.solar_balance = solar_balance_components(&ctx, fields);
                result.reception = fields.restricted_reception(self.store);
                if let Some(column) = preview_flows_components(fields, &ctx) {
                    result.flows = Some(
                        column
                            .net
                            .into_iter()
                            .map(|(flow, rate)| (row.location.cloned(), flow, rate))
                            .collect(),
                    );
                    result.returns = column
                        .returns
                        .into_iter()
                        .map(|(key, [input, output])| (key, input, output))
                        .collect();
                }
            }
            ReadContent::Cargo(direction, item, platform) => {
                let transport = || {
                    let location = row.location.ok_or("运送物品需要行星地点")?;
                    self.costs.validate()?;
                    let (flow, _) = universe::transport_column(
                        self.store,
                        metatorio_core::OrbitalLink {
                            ground: location,
                            platform,
                        },
                        direction,
                        item,
                        self.costs,
                        None,
                    )?;
                    Ok::<_, String>(
                        flow.into_iter()
                            .map(|(k, v)| (Some(k.location), k.flow, v))
                            .collect(),
                    )
                };
                match transport() {
                    Ok(flows) => result.flows = Some(flows),
                    Err(e) => result.error = Some(e),
                }
            }
        }
        if let Some(flows) = &mut result.flows {
            if flows.iter().any(|(_, _, rate)| !rate.is_finite())
                || result
                    .returns
                    .iter()
                    .any(|(_, input, output)| !input.is_finite() || !output.is_finite())
            {
                result.error = Some("机制的单位流量不是有限数".into());
                result.flows = None;
                result.returns.clear();
            } else {
                flows.retain(|(_, _, rate)| *rate != 0.);
            }
        }
        result
    }
}
