//! Small deterministic layout search. Independent candidates share a
//! cache of solved bus segments, never a partially placed blueprint.
use crate::{
    BlueprintPipelineError, BusPlan, BusScope, FluidPortRegistry, GeneratedBlueprint, LayoutError,
    LayoutOptions, LayoutReport, RoutingOrder, band_pressure, encode_blueprint_string, extract,
    finish_layout,
    layout::{self, RouteCache, RowPacking, RowPolicy},
    same_layout_inputs,
};
use metatorio_data::store::PrototypeStore;

mod composition;
pub(crate) use composition::compose;

struct Search<'a> {
    store: &'a PrototypeStore,
    ports: &'a FluidPortRegistry,
    options: &'a LayoutOptions,
    order: RoutingOrder,
    initial_count: usize,
    cache: RouteCache,
    best: Option<GeneratedBlueprint>,
    first_error: Option<LayoutError>,
}

impl Search<'_> {
    /// Compare only fully routed candidates. Keep an invalid result for
    /// diagnostics if no layout passes. Ties retain the earlier layout.
    fn attempt(&mut self, plan: &BusPlan, policy: RowPolicy<'_>) -> Option<LayoutReport> {
        let (bp, report) = match layout::generate_rows_cached(
            plan,
            self.ports,
            self.options,
            policy,
            &mut self.cache,
        ) {
            Ok(pair) => pair,
            Err(error) => {
                self.first_error.get_or_insert(error);
                return None;
            }
        };
        // A dominated geometry may still suggest a better column
        // split. Use its dimensions only, without serializing it or
        // treating it as verified. Every contender for export below
        // goes through the full verifier, including the round trip.
        if !self.options.include_port_labels
            && !self.options.include_sandbox_io
            && self.best.as_ref().is_some_and(|prev| {
                prev.verification.passed
                    && !report.has_fewer_risks_or_saves_area(&prev.layout_report)
            })
        {
            return Some(report);
        }
        let (blueprint, mut report, verification) =
            finish_layout(bp, report, plan, self.store, self.ports, self.options);
        let passed = verification.passed;
        // Even the unfurled column can exceed the pipe extent. Retain
        // its dimensions for height splitting. Only a freshly routed
        // and verified candidate can replace the diagnostic result.
        let try_shorter = verification.pipeline_extent_exceeded.is_some();
        report.height_splits = plan.branches.len() - self.initial_count;
        if self.best.as_ref().is_none_or(|prev| {
            passed
                && (!prev.verification.passed
                    || (report.total_machines == prev.layout_report.total_machines
                        && report.has_fewer_risks_or_saves_area(&prev.layout_report)))
        }) {
            self.best = Some(GeneratedBlueprint {
                plan: plan.clone(),
                blueprint,
                layout_report: report.clone(),
                verification,
                balanced_bands: self.order != RoutingOrder::Compact,
                blueprint_string: String::new(),
            });
        }
        (passed || try_shorter).then_some(report)
    }

    fn try_packings(&mut self, plan: &BusPlan, alternatives: Option<&mut Vec<BusPlan>>) {
        let standard = std::iter::once(RowPacking::Spaced).chain(layout::packing_candidates(
            plan,
            self.ports,
            self.options,
        ));
        // A second split behind a multi-band tap can starve one pickup.
        // In a congested layout, require an isolated single-target line
        // with upstream-first ordering and shared-producer headroom.
        let allow_center = band_pressure(plan).split_transfers == 0
            || (self.order == RoutingOrder::Balanced(BusScope::Independent)
                && plan.target_outputs.len() == 1);
        let center = allow_center
            .then(|| layout::center_packing(plan, self.ports, self.options))
            .flatten();

        // Optimize column heights separately for ordinary and shared-center
        // rows. Either can win after a tall column is split.
        let mut choices: [Option<(RowPacking, LayoutReport)>; 2] = [None, None];
        for packing in standard.chain(center) {
            let choice = &mut choices[usize::from(Some(packing) == center)];
            if let Some(report) = self.attempt(plan, packing.into())
                && choice
                    .as_ref()
                    .is_none_or(|(_, prev)| report.has_fewer_risks_or_saves_area(prev))
            {
                *choice = Some((packing, report));
            }
        }
        let mut alternatives = alternatives;
        for (packing, initial) in choices.into_iter().flatten() {
            let narrow = layout::columns::narrow(plan, &initial, self.ports)
                .and_then(|mask| {
                    self.attempt(
                        plan,
                        RowPolicy {
                            packing,
                            narrow: &mask,
                        },
                    )
                })
                .filter(|next| next.has_fewer_risks_or_saves_area(&initial));
            let Some(others) = alternatives.as_deref_mut() else {
                continue;
            };
            for report in std::iter::once(&initial).chain(narrow.as_ref()) {
                if let Some(other) = extract::height_candidate(
                    plan,
                    report,
                    self.ports,
                    self.options.effective_belt_spec().items_per_sec,
                ) && !others.iter().any(|p| same_layout_inputs(p, &other))
                {
                    others.push(other);
                }
            }
        }
    }
}

pub(super) fn finish_blueprint(
    plan: BusPlan,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    order: RoutingOrder,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let mut search = Search {
        store,
        ports,
        options,
        order,
        initial_count: plan.branches.len(),
        cache: RouteCache::default(),
        best: None,
        first_error: None,
    };
    let mut alternatives = Vec::new();
    search.try_packings(&plan, Some(&mut alternatives));
    // Export filters need an empty side next to the outgoing belt. Swap
    // whole physical rows to preserve interval sharing and every tap.
    if let Some(p) = search.best.as_ref()
        && let Some(item) = p.layout_report.unsorted_exports.first()
        && let Some(track) = plan
            .bus_opt
            .item_tracks
            .iter()
            .find(|t| &t.resource == item)
    {
        let orig = track.physical_row;
        for row in [plan.bus_opt.packed_item_rows.saturating_sub(1), 0] {
            if row == orig {
                continue;
            }
            let mut alt = plan.clone();
            for t in &mut alt.bus_opt.item_tracks {
                if t.physical_row == row {
                    t.physical_row = orig;
                } else if t.physical_row == orig {
                    t.physical_row = row;
                }
            }
            search.try_packings(&alt, None);
        }
    }
    // One generation only. Repeated splitting can make startup and the
    // number of routing probes grow much faster than the machine count.
    for other in alternatives {
        search.try_packings(&other, None);
    }
    let mut best = search.best.ok_or_else(|| {
        BlueprintPipelineError::Layout(search.first_error.expect("at least the spaced layout ran"))
    })?;
    best.layout_report.routing_probes = search.cache.solved;
    best.layout_report.reused_routing_probes = search.cache.reused;
    best.blueprint_string =
        encode_blueprint_string(&best.blueprint).map_err(BlueprintPipelineError::Codec)?;
    Ok(best)
}
