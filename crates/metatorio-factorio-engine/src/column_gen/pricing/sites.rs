use super::{Catalog, Prices, PricingGroup, price_using, pricing_group_io};
use crate::ExpandedVarId;
use crate::column_gen::{
    Algorithm, Coverage, FactoryInputs, Failure, MechanicId, auction,
    cone::{Cut, Graph},
    limits::Profiles,
    prepare::Seeds,
};
use metatorio_core::{PlanColumn, dimensions::Dimensions};
use metatorio_factorio_candidates::Search;

pub(super) struct LocationPricing<'s> {
    pub location: Option<metatorio_core::Location>,
    pub game: metatorio_core::GameState,
    pub groups: Vec<PricingGroup<'s>>,
    // Seed ordinal to local group. Only empty configurations with
    // another path to admission are eligible for postponement.
    movable: Vec<(MechanicId, usize)>,
}
pub(in crate::column_gen) fn gather<'a>(
    inputs: &'a FactoryInputs<'a>,
    pricing: &'a dyn Algorithm,
    search: &mut Search<'a>,
    initial: &mut Seeds<'a>,
) -> Result<Sites<'a>, Failure> {
    let store = inputs.store;
    let frame = inputs.frame();
    let budgets = &frame.budgets;
    let meters: Vec<_> = budgets
        .iter()
        .map(|b| crate::analysis::metrics::Evaluator::new(&b.metric))
        .collect();
    let price_emissions =
        crate::combustion::emission_sites(budgets, &frame.targets, &frame.target_expressions);
    let mut cache = super::EffectCache::default();
    let mut groups_by_site = Vec::with_capacity(search.locations.len());
    let mut catalog_sites = Vec::new();
    for location in &search.locations {
        metatorio_factorio_model::check_solve_cancelled()?;
        let (game, options, local) = search.sites.at(location.as_ref());
        let ctx = inputs.lifts().context(store, &game);
        let batch = super::enumerate_cached(
            store,
            &ctx,
            options,
            local,
            &mut cache,
            super::Site {
                meters: &meters,
                location: location.as_ref(),
                price_emissions: price_emissions(location.as_ref()),
            },
        )
        .map_err(Failure::pricing)?;
        if let Some(reason) = batch.unavailable {
            return Err(Failure::unsupported(reason));
        }
        let stats = &mut initial.stats;
        stats.raw_full_candidates = stats
            .raw_full_candidates
            .saturating_add(batch.raw_full_candidates);
        stats.total_unique_candidates = stats
            .total_unique_candidates
            .saturating_add(batch.total_unique_candidates);
        initial.coverage.merge(batch.coverage);
        let entries = initial.append(
            batch
                .seeds
                .into_iter()
                .map(|row| PlanColumn::placed(row, location.clone())),
        );
        if !batch.catalog.is_empty() {
            catalog_sites.push(LocationPricing {
                location: location.clone(),
                game: game.clone(),
                groups: batch.catalog,
                movable: Vec::new(),
            });
        }
        if !batch.groups.is_empty() {
            let movable = batch
                .seed_links
                .into_iter()
                .map(|(seed, group)| (entries[seed].id, group))
                .collect();
            groups_by_site.push(LocationPricing {
                location: location.clone(),
                game,
                groups: batch.groups,
                movable,
            });
        }
    }
    let book = |sites| Sites {
        inputs,
        pricing,
        sites,
    };
    if !catalog_sites.is_empty() {
        initial
            .domains
            .push(Box::new(Catalog::new(book(catalog_sites))));
    }
    Ok(book(groups_by_site))
}

impl<'a> Sites<'a> {
    pub(in crate::column_gen) fn install(
        mut self,
        domains: &mut Vec<Box<dyn auction::Domain + 'a>>,
        model: &mut metatorio_production::BalanceModel<metatorio_core::Resource, ExpandedVarId>,
        rows: &[metatorio_factorio_model::ProductionEntry],
    ) {
        let deferred = crate::column_gen::seeds::back_edges(
            model,
            rows,
            self.sites
                .iter()
                .flat_map(|s| s.movable.iter().map(|(id, _)| *id)),
            domains,
        );
        if !deferred.is_empty() {
            model.activities.retain(|id| !deferred.contains(id));
        }

        for site in &mut self.sites {
            for (id, group) in std::mem::take(&mut site.movable) {
                if deferred.contains(&ExpandedVarId::Mechanic(id)) {
                    site.groups[group].defer_seed();
                }
            }
            site.groups.retain(|g| g.has_pending());
        }
        self.sites.retain(|s| !s.groups.is_empty());
        if !self.sites.is_empty() {
            domains.insert(0, Box::new(self));
        }
    }
}

pub(in crate::column_gen) struct Sites<'a> {
    inputs: &'a FactoryInputs<'a>,
    pricing: &'a dyn Algorithm,
    pub(super) sites: Vec<LocationPricing<'a>>,
}

impl Sites<'_> {
    pub(super) fn ask(
        &mut self,
        round: &mut auction::Prices<'_>,
        active: Option<&[Vec<usize>]>,
    ) -> Result<Coverage, Failure> {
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

            let selected = active.map(|indices| indices[idx].as_slice());
            if selected.is_some_and(<[usize]>::is_empty) {
                continue;
            }
            let ctx = self.inputs.lifts().context(self.inputs.store, &site.game);
            let prices = Prices::at(
                &ctx,
                &self.inputs.rules.costs,
                site.location.as_ref(),
                round.materials,
                round.objective,
            );

            if selected.is_some() || !prices.idle(charges) {
                let (proof, offers) =
                    price_using(self.pricing, &site.groups, prices, charges, selected)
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
}
impl auction::Domain for Sites<'_> {
    fn describe(&self, profiles: &mut Profiles<'_>) -> Result<(), String> {
        for site in &self.sites {
            let location = site.location.as_ref();
            profiles.address(location, Dimensions::empty());
            for group in &site.groups {
                profiles.family(location, group.template.references());
            }
        }
        Ok(())
    }

    fn search(&mut self, round: &mut auction::Prices<'_>) -> Result<Coverage, Failure> {
        self.ask(round, None)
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
