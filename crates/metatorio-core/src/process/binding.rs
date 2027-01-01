//! The installed declaration determines which roles exist. Draft values
//! remain editable until the caller validates a complete instance.
use super::{FrozenProcess, IdWithQuality, Location, PrototypeGroup, PrototypeStore, RouteEnd};
use crate::{
    DualVar, Resource,
    dual_var::role,
    expand::{AddressedPreview, Movement, Terminal},
    resource::FlowView,
};

/// The set of values a catalog parameter may bind to, before progression,
/// pricing or site-specific constraints. All consumers see the same set.
pub fn parameter_values(
    store: &PrototypeStore,
    group: PrototypeGroup,
) -> impl Iterator<Item = metatorio_data::store::PrototypeRecord<'_>> {
    store.group(group).filter(move |r| {
        group != PrototypeGroup::Item
            || r.component::<metatorio_data::ItemComponent>()
                .is_some_and(|i| !i.cursor_only())
    })
}

impl FrozenProcess {
    /// Gross rates at each declared coordinate before placement. Relative
    /// ports and absolute ones may coincide only after choosing an instance.
    pub fn fixed_ports(&self) -> impl Iterator<Item = (&dyn FlowView, f64, f64)> {
        // The two frozen slices share declaration order. A balanced return
        // has no net entry. Merge all others in linear time without either
        // rebuilding a rate by subtraction or allocating a second index.
        let mut paired = self
            .returns()
            .iter()
            .filter(|(_, i, o)| i + o != 0.)
            .peekable();
        let local = self.net().iter().map(move |(flow, &net)| {
            let (input, output) = paired
                .next_if(|(f, ..)| f == flow)
                .map_or((net.min(0.), net.max(0.)), |(_, i, o)| (*i, *o));
            (flow as &dyn FlowView, input, output)
        });
        let balanced = self
            .returns()
            .iter()
            .filter(|(_, i, o)| i + o == 0.)
            .map(|(f, i, o)| (f as &dyn FlowView, *i, *o));
        local.chain(balanced).chain(
            self.addressed_ports()
                .iter()
                .map(|(r, i, o)| (r as &dyn FlowView, *i, *o)),
        )
    }

    /// The item is a selection, independent of the installed equipment.
    pub fn needs_item(&self) -> bool {
        self.route().is_some()
    }

    /// Validate the layout even if a host has not yet been chosen.
    pub fn matches_roles(
        &self,
        machine: Option<&IdWithQuality>,
        item: Option<&IdWithQuality>,
        peer: Option<&Location>,
    ) -> bool {
        self.machine() == machine
            && self.needs_item() == item.is_some()
            && (self.route().is_some() || self.connection().is_some()) == peer.is_some()
    }

    /// Resolve the counterpart for both the staged preview and the edit.
    /// An open orbital route can reuse a named platform from the old row.
    pub fn draft_peer<'a>(&'a self, previous: Option<&'a Location>) -> Option<&'a Location> {
        if self.connection().is_some() {
            return previous;
        }
        let route = self.route()?;
        Some(
            route
                .fixed
                .as_ref()
                .map(|pair| &pair.peer)
                .or_else(|| previous.filter(|site| site.is_space()))
                .unwrap_or(Location::shared_space()),
        )
    }

    /// Keep compatible choices from an earlier draft. An empty item is a
    /// placeholder during editing, never an inferred production material.
    pub fn draft_parameters(
        &self,
        item: Option<&IdWithQuality>,
        peer: Option<&Location>,
    ) -> (Option<IdWithQuality>, Option<Location>) {
        let item = self.needs_item().then(|| item.cloned().unwrap_or_default());
        (item, self.draft_peer(peer).cloned())
    }

    /// A fixed installation or a selected connection must not silently
    /// move with the table's default environment after adopting a plan.
    pub fn can_follow_site(&self) -> bool {
        self.required_site().is_none() && self.route().is_none() && self.connection().is_none()
    }

    /// Check a saved choice against the installed shape. Item prototypes
    /// and their qualities are checked with the table's own catalog.
    pub fn check_instance(
        &self,
        host: Option<&Location>,
        machine: Option<&IdWithQuality>,
        item: Option<&IdWithQuality>,
        peer: Option<&Location>,
    ) -> Result<(), String> {
        self.check_site(host)?;
        if !self.matches_roles(machine, item, peer) {
            return Err("所选设备、物品或对端与生产方式不符".into());
        }
        if let (Some(rule), Some(peer)) = (self.route(), peer) {
            rule.check_pair(host.ok_or("物品路线缺少地点")?, peer)?;
        }
        Ok(())
    }

    /// One accessible member of each group is necessary, even when the
    /// parameter has zero net effect on inventory across all locations.
    pub fn parameter_requirements(&self) -> impl Iterator<Item = PrototypeGroup> {
        self.needs_item()
            .then_some(PrototypeGroup::Item)
            .into_iter()
            .chain(
                self.route()
                    .filter(|rule| rule.fixed.is_none())
                    .map(|_| PrototypeGroup::Planet),
            )
    }
}

/// One concrete catalog witness for a requested inventory. The host and
/// peer are supplied when fixed or identified by the request. A host
/// chosen to keep two inventories distinct must also survive insertion.
pub struct PortBinding<'a> {
    pub host: Option<&'a Location>,
    pub peer: Option<&'a Location>,
    pub matched_end: Option<RouteEnd>,
    pub item: Option<&'a IdWithQuality>,
    pub tile: Option<&'a str>,
    pub input: Option<crate::Temperature>,
    pub example: bool,
    pub mode: &'a FrozenProcess,
    request: &'a Resource,
    placed: Option<&'a AddressedPreview>,
}

impl<'a> PortBinding<'a> {
    /// A fully bound operating point. Match on the settled ledger, with
    /// the same cut between local and remote inventories as the planner.
    pub fn placed(
        request: &'a Resource,
        mode: &'a FrozenProcess,
        host: Option<&'a Location>,
        row: crate::mechanic::MechanicComponents<'a>,
        preview: &'a AddressedPreview,
    ) -> Self {
        Self {
            host,
            peer: row.peer,
            matched_end: None,
            item: row.item,
            tile: row.tile.map(String::as_str),
            input: row.input.copied().flatten(),
            example: false,
            mode,
            request,
            placed: Some(preview),
        }
    }

    /// Visit the net rates at the requested address. A consumer decides
    /// which fluid temperatures it can accept. A catalyst may occur in
    /// both directions even if the net balance is exactly zero.
    pub fn visit_rates(&self, mut visit: impl FnMut(&DualVar, f64)) -> Option<(f64, f64)> {
        let wanted = &self.request.flow;
        if let Some(placed) = self.placed {
            for (at, &amount) in &placed.net {
                if self.request.location == at.location && self.request.dimensions == at.dimensions
                {
                    visit(&at.flow, amount);
                }
            }
            placed
                .returns
                .iter()
                .find(|(r, ..)| r == self.request)
                .map(|(_, i, o)| (*i, *o))
        } else {
            // Keep ordinary unqualified modes borrowed, even for pages
            // backed by tens of thousands of operating points.
            if wanted.is::<role::Fluid>() {
                for (flow, &amount) in self.mode.net() {
                    visit(flow, amount);
                }
            } else if let Some(&amount) = self.mode.net().get(wanted) {
                visit(wanted, amount);
            }
            self.mode
                .returns()
                .iter()
                .find(|(f, ..)| f == wanted)
                .map(|(_, i, o)| (*i, *o))
        }
    }
}

impl FrozenProcess {
    // All other placements make the same contribution at the requested
    // address. Use one concrete, buildable site, never an invented station.
    fn distinct_host(
        &self,
        store: &PrototypeStore,
        wanted: &Location,
        tile: Option<&str>,
    ) -> Option<Location> {
        let device = self.machine().and_then(|m| store.entity(&m.id));
        Location::catalog(store).find(|site| {
            site != wanted && self.check_site(Some(site)).is_ok() && {
                let (planet, surface) = site.environment();
                crate::planet::BuildSite::new(store, planet, surface, false)
                    .permits_installation(device, self.required_tile().or(tile))
            }
        })
    }

    /// Invert the declared ports, then evaluate each witness with the same
    /// bindings as a forward expansion. This is a catalog query, independent
    /// of automatic-planning restrictions, project prices and actual supply.
    pub fn visit_bindings(
        &self,
        store: &PrototypeStore,
        request: &Resource,
        mut visit: impl FnMut(PortBinding<'_>),
    ) {
        // There is no physically meaningful example grade or peer without
        // the project's supplies and topology. Scoped queries bind them first.
        if self.has_project_ports() {
            return;
        }
        let site = request.location.as_ref();
        let mut proposal = PortBinding {
            host: self.required_site(),
            peer: None,
            matched_end: None,
            item: None,
            tile: None,
            input: None,
            example: false,
            mode: self,
            request,
            placed: None,
        };
        if !self.needs_item() && !self.needs_tile() && self.addressed_ports().is_empty() {
            if request.dimensions.is_empty() && self.check_site(site).is_ok() {
                proposal.host = site;
                visit(proposal);
            }
            return;
        }

        // A relative leg anchors the machine, whereas an absolute port can
        // supply the requested stock from a completely different location.
        let wanted = &request.flow;
        let related = |flow: &DualVar| {
            flow == wanted
                || matches!((flow.get::<role::Fluid>(), wanted.get::<role::Fluid>()),
                (Some(a), Some(b)) if a.name == b.name)
        };
        let (mut relative, mut absolute) = (false, false);
        for (port, ..) in self.fixed_ports() {
            if port.dimensions() == &request.dimensions && related(port.flow()) {
                match port.location() {
                    None => relative = true,
                    Some(at) => absolute |= Some(at) == site,
                }
            }
        }

        let at_site = self.check_site(site).is_ok();
        let relative = relative && at_site;
        let Some(rule) = self.route() else {
            let mut offer = |tile: Option<&str>, local: bool| {
                let host = if local { site } else { self.required_site() };
                if (local || absolute)
                    && let Ok(preview) = self.rated_on(store, host, tile)
                {
                    visit(PortBinding {
                        tile,
                        host,
                        placed: Some(&preview),
                        ..proposal
                    });
                }
                // A remote and a local leg may cancel at this address. Show one
                // other legal installation if placement can separate the two.
                if local
                    && absolute
                    && self.required_site().is_none()
                    && let Some(other) = site.and_then(|s| self.distinct_host(store, s, tile))
                    && let Ok(preview) = self.rated_on(store, Some(&other), tile)
                {
                    visit(PortBinding {
                        tile,
                        host: Some(&other),
                        example: true,
                        placed: Some(&preview),
                        ..proposal
                    });
                }
            };
            if !self.needs_tile() {
                offer(None, relative);
            } else {
                // Only a fixed co-product can match independently of the tile.
                let tiles = store.projection::<super::TileProducts>();
                let fluid = wanted
                    .get::<role::Fluid>()
                    .filter(|_| request.dimensions.is_empty() && at_site);
                if relative || absolute {
                    for (tile, output) in tiles.all() {
                        offer(Some(tile), relative || (fluid.is_some() && related(output)));
                    }
                } else if let Some(f) = fluid {
                    for (tile, _) in tiles.matching(&f.name) {
                        offer(Some(tile), true);
                    }
                }
            }
            return;
        };
        if relative {
            proposal.host = site;
        }

        let Some(site) = site else { return };
        let ground;
        let (host, peer) = if let Some(pair) = &rule.fixed {
            (&pair.host, &pair.peer)
        } else if site.planet_name().is_some() {
            (site, Location::shared_space())
        } else if site.is_space() || absolute {
            let Some(name) = site.orbit_name().or_else(|| {
                store
                    .group(PrototypeGroup::Planet)
                    .next()
                    .map(|r| r.identity().name.as_str())
            }) else {
                return;
            };
            ground = Location::planet(name);
            (
                &ground,
                if site.is_space() {
                    site
                } else {
                    Location::shared_space()
                },
            )
        } else {
            return;
        };
        let movement = Movement::new(rule, host, peer);
        let at = Terminal {
            location: site,
            dimensions: &request.dimensions,
        };
        let matched = if movement.input == at {
            Some(rule.input.end)
        } else if movement.output == at {
            Some(rule.output.end)
        } else {
            None
        };
        let mut offer = |item: &IdWithQuality,
                         end: Option<RouteEnd>,
                         example: bool,
                         preview: &AddressedPreview| {
            visit(PortBinding {
                host: (rule.fixed.is_some() || end == Some(RouteEnd::Host)).then_some(host),
                peer: (rule.fixed.is_some() || end == Some(RouteEnd::Peer)).then_some(peer),
                matched_end: end,
                item: Some(item),
                example,
                placed: Some(preview),
                ..proposal
            });
        };
        if let (Some(item), Some(end)) = (wanted.item_id(), matched)
            && let Ok(preview) = self.rated_with(store, Some(host), Some(item), Some(peer))
        {
            offer(item, Some(end), false, &preview);
        }

        // A fixed port has the same rate for every non-overlapping payload.
        // An identical item in a different inventory is also independent.
        if !absolute && !(relative && host == site) {
            return;
        }
        let same = matched.and(wanted.item_id());
        let ordinary = parameter_values(store, PrototypeGroup::Item)
            .map(|record| IdWithQuality::from(record.name.as_str()))
            .filter(|item| Some(item) != same);
        // Even a catalog with only one shippable item can have a disjoint
        // payload. Try one other grade of the collision, not every pair.
        let alternate = same.into_iter().filter_map(|item| {
            store
                .quality_order()
                .iter()
                .find(|q| **q != item.quality)
                .map(|q| IdWithQuality::new(&item.id, q))
        });
        for item in ordinary.chain(alternate) {
            let Ok(preview) = self.rated_with(store, Some(host), Some(&item), Some(peer)) else {
                continue;
            };
            offer(
                &item,
                (relative && host == site).then_some(RouteEnd::Host),
                true,
                &preview,
            );
            break;
        }
    }
}
