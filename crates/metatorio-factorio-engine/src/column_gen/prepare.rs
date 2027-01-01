//! Freeze the Factorio search and its conversion witnesses before the
//! first restricted solve. Only this assembly step needs the concrete indices.
use super::{
    Algorithm, ColumnGenStats, FactoryInputs, Failure, MechanicId, PlanColumn, Resource, auction,
    cone::prune_backward_cone,
    limits,
    pricing::{self, PricingGroup, reserve_pricing_slots},
    seeds,
};
use metatorio_core::Location;
use metatorio_factorio_model::{FactoryFrame, ProductionEntry};
use metatorio_solver::AIndexSet;
use std::time::Instant;

pub(super) struct LocationPricing<'s> {
    pub location: Option<metatorio_core::Location>,
    pub game: metatorio_core::GameState,
    pub groups: Vec<PricingGroup<'s>>,
}

/// A restricted model needs the same boundary on diagnostic replay, even
/// if its last pending choice has already been admitted.
pub(super) struct Boundary {
    connections: Vec<Location>,
    lifts: AIndexSet<Resource>,
}

impl Boundary {
    pub fn compile(
        &self,
        inputs: &FactoryInputs<'_>,
        document: &FactoryFrame,
    ) -> Result<crate::PhysicalProblem, Failure> {
        let source = inputs.frame();
        let budgets = &source.budgets;
        let price_emissions =
            crate::combustion::emission_sites(budgets, &source.targets, &source.target_expressions);
        crate::compile::build_problem(
            inputs,
            document,
            budgets.iter().map(|b| &b.metric),
            &metatorio_factorio_candidates::Enumeration::Physical,
            Some(crate::compile::RestrictedSites {
                connections: &self.connections,
                lifts: &self.lifts,
                price_emissions: &price_emissions,
            }),
            None,
        )
        .map_err(Failure::from)
    }
}

pub(super) struct Initial<'a> {
    pub frame: FactoryFrame,
    pub domains: Vec<Box<dyn auction::Domain + 'a>>,
    pub boundary: Boundary,
    pub model: crate::PhysicalProblem,
    pub useful_rows: Option<AIndexSet<Resource>>,
    pub stats: ColumnGenStats,
}

pub(super) fn start<'a>(
    inputs: &'a FactoryInputs<'a>,
    pricing: &'a dyn Algorithm,
) -> Result<Option<Initial<'a>>, Failure> {
    let store = inputs.store;
    let effective = inputs.rules;
    let universe_doc = inputs.frame();
    let budgets = &universe_doc.budgets;
    metatorio_factorio_model::check_solve_cancelled()?;
    let t_enum = Instant::now();
    let price_emissions = crate::combustion::emission_sites(
        budgets,
        &universe_doc.targets,
        &universe_doc.target_expressions,
    );
    let metatorio_factorio_candidates::Search {
        locations,
        mut sites,
        routes: mut transport_pool,
    } = inputs.search(metatorio_factorio_candidates::MeasuredGrades::saved(
        budgets,
    ))?;
    let lifts = inputs.lifts();
    transport_pool
        .check_prices(|cost| {
            if budgets.is_empty() {
                Ok(())
            } else {
                limits::check_price(cost)
            }
        })
        .map_err(Failure::unsupported)?;
    let mut entries: Vec<ProductionEntry> = Vec::new();
    let mut loc_pricings: Vec<LocationPricing> = Vec::with_capacity(locations.len());
    let mut seed_links = Vec::new();
    let append = |entries: &mut Vec<ProductionEntry>, mechanic| {
        let id = MechanicId(entries.len() as u64 + 1);
        entries.push(ProductionEntry {
            id,
            enabled: true,
            mechanic,
        });
    };
    let mut cache = pricing::EffectCache::default();
    let mut raw_full_candidates = 0usize;
    let mut total_unique_candidates = 0usize;
    let mut coverage = metatorio_factorio_candidates::CandidateCoverage::default();

    for location in &locations {
        metatorio_factorio_model::check_solve_cancelled()?;
        let (game, options, local) = sites.at(location.as_ref());

        // 宇宙工厂使用精简种子（仅无插件塔空槽），所有插件/插件塔组合与星际货运均延迟定价；
        // 随后基于纯图论前向深度分层将回边与纯耗散空槽列也退回定价组，保持前向骨架行集稳定。
        let pricing::SeedSet {
            unavailable,
            seeds,
            groups,
            recipe_seed_links,
            raw_full_candidates: loc_raw,
            total_unique_candidates: loc_unique,
            coverage: loc_search,
        } = {
            let ctx = lifts.context(store, &game);
            pricing::enumerate_cached(
                store,
                &ctx,
                options,
                local,
                &mut cache,
                pricing::Site {
                    budgets,
                    location: location.as_ref(),
                    price_emissions: price_emissions(location.as_ref()),
                },
            )
            .map_err(Failure::pricing)?
        };
        metatorio_factorio_model::check_solve_cancelled()?;
        if let Some(reason) = unavailable {
            return Err(Failure::unsupported(reason));
        }
        raw_full_candidates = raw_full_candidates.saturating_add(loc_raw);
        total_unique_candidates = total_unique_candidates.saturating_add(loc_unique);
        coverage.merge(loc_search);

        let base_mechanic_id = entries.len() as u64 + 1;
        for mechanic in seeds {
            append(&mut entries, PlanColumn::placed(mechanic, location.clone()));
        }
        if !groups.is_empty() {
            let loc_idx = loc_pricings.len();
            if budgets.is_empty() {
                seed_links.extend(recipe_seed_links.into_iter().map(|(seed, group)| {
                    (MechanicId(base_mechanic_id + seed as u64), (loc_idx, group))
                }));
            }
            loc_pricings.push(LocationPricing {
                location: location.clone(),
                game,
                groups,
            });
        }
    }

    if effective.planning.preserve_existing_mechanics {
        let ctx = metatorio_core::Context::new(store, &inputs.game);
        for mechanic in metatorio_factorio_model::plan::existing::additional_located(
            &ctx,
            universe_doc,
            &entries,
        ) {
            transport_pool.remove(&mechanic);
            append(&mut entries, mechanic);
        }
    }
    for mechanic in transport_pool.witnesses().map_err(Failure::pricing)? {
        append(&mut entries, mechanic);
    }
    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let temp = inputs.plan_frame(entries.into());

    // The same implicit sites are needed for a diagnostic replay even when
    // all pending routes have subsequently been priced and removed.
    let cargo_sites = if transport_pool.is_empty() {
        Vec::new()
    } else {
        transport_pool.stops().cloned().collect()
    };
    let pending_lifts = transport_pool.lift_ports();

    let boundary = Boundary {
        connections: cargo_sites,
        lifts: pending_lifts,
    };
    let (mut seed_problem, routing) = boundary.compile(inputs, &temp)?;
    if routing.ambiguous() {
        return Ok(None);
    }

    // Material reachability says nothing about production required by an
    // independent lower bound (or a negative coefficient on an upper bound).
    if budgets.is_empty() {
        seeds::defer_redundant(
            &mut seed_problem,
            &mut loc_pricings,
            &temp.mechanics,
            seed_links,
            &transport_pool,
        );
    }
    let seed_candidates = seed_problem.activities.len();
    let before_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
    let useful_rows = if budgets.is_empty() {
        prune_backward_cone(
            &mut seed_problem,
            &mut loc_pricings,
            &mut transport_pool,
            store,
            lifts,
        )
    } else {
        None
    };
    metatorio_factorio_model::check_solve_cancelled()?;
    reserve_pricing_slots(loc_pricings.iter_mut().flat_map(|lp| lp.groups.iter_mut()));
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        let after_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
        eprintln!(
            "[UNIV-CONE] flows: {} -> {}, groups: {} -> {}, useful_rows={}",
            seed_candidates,
            seed_problem.activities.len(),
            before_groups,
            after_groups,
            useful_rows.as_ref().map_or(0, |u| u.len())
        );
    }

    let stats = ColumnGenStats {
        planning_notices: coverage.plan_notices(
            !temp.mechanics.is_empty() || before_groups > 0 || !transport_pool.is_empty(),
        ),
        seed_candidates,
        total_unique_candidates,
        raw_full_candidates,
        enumerate_ms,
        ..ColumnGenStats::default()
    };

    let mut domains: Vec<Box<dyn auction::Domain + '_>> = Vec::new();
    if loc_pricings.iter().any(|s| !s.groups.is_empty()) {
        domains.push(Box::new(pricing::Sites {
            inputs,
            pricing,
            sites: loc_pricings,
        }));
    }
    if !transport_pool.is_empty() {
        domains.push(Box::new(transport_pool));
    }
    Ok(Some(Initial {
        frame: temp,
        boundary,
        domains,
        model: (seed_problem, routing),
        useful_rows,
        stats,
    }))
}
