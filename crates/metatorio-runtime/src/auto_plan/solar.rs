//! Apply the same site and unlock filters as the rest of energy planning.
//! A shortlist counts usable device types, not individual quality pairs.
use super::{
    CandidateCoverage, EnumerateOptions, OmittedMachine, existing::Exclusions, quality_name,
};
use metatorio_core::{Context, IdWithQuality, Mechanic};
use metatorio_data::{AccumulatorComponent, SolarPanelComponent, store::PrototypeRecord};

#[derive(Default)]
pub(super) struct Devices<'a> {
    panels: Vec<(&'a str, f64)>,
    cells: Vec<(&'a str, f64)>,
}

impl<'a> Devices<'a> {
    pub fn collect(&mut self, ctx: &Context, record: PrototypeRecord<'a>, quality: &str) {
        if let Some(panel) = record.component::<SolarPanelComponent>() {
            self.panels
                .push((&record.identity().name, panel.production.amount));
        }
        if let Some(cell) = record.component::<AccumulatorComponent>()
            && let Some(joules) = metatorio_core::expand::accumulator_capacity(ctx, cell, quality)
        {
            self.cells.push((&record.identity().name, joules));
        }
    }

    pub fn emit(
        self,
        ctx: &Context,
        options: &EnumerateOptions,
        major_quality: &str,
        exclusions: &Exclusions,
        out: &mut Vec<Mechanic>,
    ) -> CandidateCoverage {
        let Self {
            mut panels,
            mut cells,
        } = self;
        if panels.is_empty() {
            return CandidateCoverage::default();
        }
        let rank = |list: &mut [(&str, f64)]| {
            list.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)))
        };
        rank(&mut panels);
        rank(&mut cells);
        let storage: Vec<_> = cells
            .into_iter()
            .map(|(name, _)| IdWithQuality::new(name, major_quality))
            .collect();
        let no_storage = IdWithQuality::new("", major_quality);
        // The cycle depends on the panel and the site, not on the
        // capacity. Every stored cell has positive effective capacity.
        let cell = storage.first().unwrap_or(&no_storage);
        let mut search = CandidateCoverage::default();
        let mut eligible = Vec::new();
        let max_panels = options.shortlist(panels.len());
        for (panel, _) in &panels {
            if metatorio_tasks::check_cancelled().is_err() {
                return CandidateCoverage::default();
            }
            let mut grades = Vec::new();
            let mut cycles = false;
            for q in 0..=options.quality_limit {
                let id = IdWithQuality::new(*panel, quality_name(ctx, q));
                let Some(balance) = metatorio_core::solar_balance(
                    ctx,
                    &metatorio_core::SolarMechanic {
                        solar_panel: id.clone(),
                        accumulator: cell.clone(),
                    },
                ) else {
                    continue;
                };
                if balance.average_power > 0. {
                    cycles = balance.surplus_per_cycle > 0.;
                    grades.push(id);
                }
            }
            if grades.is_empty() {
                continue;
            }
            // Disabled pairs may cover an entire panel or cell type. Count
            // a device only after finding a live combination at this site.
            let cells = if cycles {
                storage.as_slice()
            } else {
                std::slice::from_ref(&no_storage)
            };
            let mut viable = cells
                .iter()
                .filter(|cell| {
                    grades
                        .iter()
                        .any(|id| !exclusions.blocks_solar(id, cycles.then_some(*cell)))
                })
                .peekable();
            if viable.peek().is_none() {
                continue;
            }
            eligible.push(*panel);
            if eligible.len() > max_panels {
                continue;
            }
            let limit = options.shortlist(cells.len());
            let mut omitted = None;
            let mut available = 0;
            for cell in viable {
                available += 1;
                if available > limit {
                    omitted.get_or_insert(cell.id.as_str());
                    continue;
                }
                for id in &grades {
                    if !exclusions.blocks_solar(id, cycles.then_some(cell)) {
                        out.push(Mechanic::Solar(metatorio_core::SolarMechanic {
                            solar_panel: id.clone(),
                            accumulator: cell.clone(),
                        }));
                    }
                }
            }
            search.record(
                "蓄电器",
                omitted.map(|first| OmittedMachine {
                    first,
                    selected: limit,
                    available,
                }),
            );
        }
        search.record(
            "太阳能板",
            eligible.get(max_panels).map(|first| OmittedMachine {
                first,
                selected: max_panels,
                available: eligible.len(),
            }),
        );
        search
    }
}
