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
    Context, GameState, Location, Resource,
    expand::{preview_at, solar_balance_components},
};
use metatorio_data::store::PrototypeStore;
use std::collections::HashMap;

/// Signed rates with a site on every universe port, including each end
/// of a shipment. Do not erase a small nonzero physical rate for display.
pub type MechanicColumn = Vec<(Resource, f64)>;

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
    pub returns: Vec<(Resource, f64, f64)>,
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
    home: Option<Location>,
    games: HashMap<Location, GameState>,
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
            home: None,
            games: HashMap::new(),
        }
    }

    pub fn with_home(mut self, home: Option<Location>) -> Self {
        self.home = home;
        self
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
        PreviewRows::new(self.store, self.base, self.costs)
            .with_home(self.home.clone())
            .expand(ReadRow {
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
                let placement = row.location.or(self.home.as_ref());
                let game = match placement {
                    Some(site) => self
                        .games
                        .entry(site.clone())
                        .or_insert_with(|| universe::game_at(self.store, self.base, site)),
                    None => self.base,
                };
                let ctx = Context::new(self.store, game);
                result.solar_balance = solar_balance_components(&ctx, fields);
                result.reception = fields.restricted_reception(self.store);
                match preview_at(fields, &ctx, placement) {
                    Ok(Some(column)) => {
                        result.flows = Some(column.net.into_iter().collect());
                        result.returns = column.returns;
                    }
                    Ok(None) => {}
                    Err(issue) => result.error = Some(issue),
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
                    Ok::<_, String>(flow.into_iter().collect())
                };
                match transport() {
                    Ok(flows) => result.flows = Some(flows),
                    Err(e) => result.error = Some(e),
                }
            }
        }
        if let Some(flows) = &mut result.flows {
            if flows.iter().any(|(_, rate)| !rate.is_finite())
                || result
                    .returns
                    .iter()
                    .any(|(_, input, output)| !input.is_finite() || !output.is_finite())
            {
                result.error = Some("机制的单位流量不是有限数".into());
                result.flows = None;
                result.returns.clear();
            } else {
                flows.retain(|(_, rate)| *rate != 0.);
            }
        }
        result
    }
}
