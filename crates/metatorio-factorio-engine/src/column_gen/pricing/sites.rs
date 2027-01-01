use super::{Prices, price_using, pricing_group_io};
use crate::column_gen::{
    Algorithm, Coverage, FactoryInputs, Failure, LocationPricing, auction,
    cone::{Cut, Graph},
    limits::Profiles,
};
use metatorio_core::{PlanColumn, dimensions::Dimensions};

pub(in crate::column_gen) struct Sites<'a> {
    pub inputs: &'a FactoryInputs<'a>,
    pub pricing: &'a dyn Algorithm,
    pub sites: Vec<LocationPricing<'a>>,
}

impl auction::Domain for Sites<'_> {
    fn describe(&self, profiles: &mut Profiles<'_>) -> Result<(), String> {
        for site in &self.sites {
            let location = site.location.as_ref();
            profiles.address(location, Dimensions::empty());
            for group in &site.groups {
                profiles.family(location, group.template.references());
                for (port, _) in group.channels() {
                    profiles.address(port.location.as_ref(), &port.dimensions);
                }
                if group.has_pending() && !group.channels().is_empty() {
                    profiles
                        .measure(|rule, include| group.measure_pending(location, rule, include))?;
                }
            }
        }
        Ok(())
    }

    fn search(&mut self, round: &mut auction::Prices<'_>) -> Result<Coverage, Failure> {
        let mut remaining = round.offsets;
        let mut bids = Vec::new();
        let mut coverage = Coverage::NoImprovement;
        for (idx, site) in self.sites.iter().enumerate() {
            if site.groups.is_empty() {
                continue;
            }
            let charges = if remaining.is_empty() {
                &[][..]
            } else {
                let (slice, rest) = remaining.split_at(site.groups.len());
                remaining = rest;
                slice
            };
            let ctx = self.inputs.lifts().context(self.inputs.store, &site.game);
            let prices = Prices::at(
                &ctx,
                &self.inputs.rules.costs,
                site.location.as_ref(),
                round.materials,
                round.objective,
            );
            if !prices.idle(&site.groups, charges) {
                let (proof, offers) = price_using(self.pricing, &site.groups, prices, charges)
                    .map_err(Failure::pricing)?;
                coverage = coverage.combine(proof);
                bids.extend(offers.into_iter().map(|(g, c, score)| ((idx, g, c), score)));
            }
        }
        debug_assert!(remaining.is_empty());
        round.submit(coverage, bids, |(idx, g, c)| {
            let site = &mut self.sites[idx];
            let activity = site.groups[g].select(c).map_err(Failure::pricing)?;
            Ok(PlanColumn::placed(activity, site.location.clone()))
        })
    }

    fn graph(&self) -> Result<Option<Graph<'_>>, Failure> {
        let mut ports = Vec::new();
        for site in &self.sites {
            let ctx = self.inputs.lifts().context(self.inputs.store, &site.game);
            for (i, group) in site.groups.iter().enumerate() {
                if i.is_multiple_of(256) {
                    metatorio_factorio_model::check_solve_cancelled()?;
                }
                ports.push(pricing_group_io(group, &ctx, site.location.as_ref()));
            }
        }
        Ok(Some(Graph::groups(ports)))
    }

    fn freeze(&mut self, cut: Option<Cut<'_>>) -> Result<(), Failure> {
        if let Some(cut) = cut {
            let mut keep = cut.keep.iter();
            for site in &mut self.sites {
                site.groups
                    .retain(|_| *keep.next().expect("one support per group"));
            }
            debug_assert!(keep.next().is_none());
        }
        super::reserve_pricing_slots(
            self.sites
                .iter_mut()
                .flat_map(|site| site.groups.iter_mut()),
        );
        Ok(())
    }
}
