//! Apply the same site and unlock filters as the rest of energy planning.
//! A shortlist counts usable device types, not individual quality pairs.
use super::{
    CandidateCoverage, EnumerateOptions, OmittedMachine, SurfaceEnvironment, quality_name,
};
use metatorio_core::{Context, IdWithQuality, LocalActivity};
use metatorio_data::{AccumulatorComponent, SolarPanelComponent, store::PrototypeRecord};

#[derive(Default)]
pub(super) struct Devices<'a> {
    panels: Vec<(PrototypeRecord<'a>, f64)>,
    cells: Vec<(PrototypeRecord<'a>, f64)>,
}

impl<'a> Devices<'a> {
    pub fn collect(&mut self, ctx: &Context, record: PrototypeRecord<'a>, quality: &str) {
        if let Some(panel) = record.component::<SolarPanelComponent>() {
            self.panels.push((record, panel.production.amount));
        }
        if let Some(cell) = record.component::<AccumulatorComponent>()
            && let Some(joules) = metatorio_core::expand::accumulator_capacity(ctx, cell, quality)
        {
            self.cells.push((record, joules));
        }
    }

    pub fn emit(
        self,
        ctx: &Context,
        options: &EnumerateOptions,
        environment: &SurfaceEnvironment,
        out: &mut Vec<LocalActivity>,
    ) -> Result<CandidateCoverage, String> {
        let Self {
            mut panels,
            mut cells,
        } = self;
        if panels.is_empty() {
            return Ok(CandidateCoverage::default());
        }
        let rank = |list: &mut [(PrototypeRecord<'_>, f64)]| {
            list.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)))
        };
        rank(&mut panels);
        rank(&mut cells);
        let major_quality = quality_name(ctx, options.major_quality);
        let major_allowed = environment.preferred_qualities.contains(&major_quality);
        let storage: Vec<_> = cells
            .into_iter()
            .map(|(r, _)| (Some(r), IdWithQuality::new(&r.name, &major_quality)))
            .collect();
        let no_storage = (None, IdWithQuality::new("", metatorio_core::NORMAL_QUALITY));
        // The cycle depends on the panel and the site, not on the
        // capacity. Every stored cell has positive effective capacity.
        let cell = &storage.first().unwrap_or(&no_storage).1;
        let mut search = CandidateCoverage::default();
        let mut eligible = Vec::new();
        let max_panels = options.shortlist(panels.len());
        for (panel, _) in panels {
            if metatorio_tasks::check_cancelled().is_err() {
                return Ok(CandidateCoverage::default());
            }
            let mut grades = Vec::new();
            let mut cycles = false;
            for quality in &environment.preferred_qualities {
                if quality != &major_quality && !environment.automatic_qualities.contains(quality) {
                    continue;
                }
                let id = IdWithQuality::new(&panel.name, quality);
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
            let limit = options.shortlist(cells.len());
            let mut omitted = None;
            let mut available = 0;
            for &(record, ref base) in cells {
                let mut additional = Vec::new();
                if let (Some(device), Some(site)) = (record, &environment.variants) {
                    additional = site.for_device(
                        ctx,
                        options,
                        panel,
                        device,
                        &environment.preferred_qualities,
                    )?;
                    additional.retain(|other| other != base);
                    let cell = device
                        .component::<AccumulatorComponent>()
                        .expect("collected accumulator");
                    for other in &additional {
                        if metatorio_core::expand::accumulator_capacity(ctx, cell, &other.quality)
                            .is_none()
                        {
                            return Err(format!(
                                "蓄电器 {} / {} 的有效容量无效",
                                other.id, other.quality
                            ));
                        }
                    }
                }
                // A ban on the default battery leaves contributed storage
                // grades and panels that need no storage available.
                let mut pairs = (!cycles || major_allowed)
                    .then_some(base)
                    .into_iter()
                    .chain(&additional)
                    .flat_map(|cell| grades.iter().map(move |id| (id, cell)))
                    .filter(|(id, cell)| {
                        !environment
                            .exclusions
                            .blocks_solar(id, cycles.then_some(*cell))
                    })
                    .peekable();
                if pairs.peek().is_none() {
                    continue;
                }
                if available == 0 {
                    eligible.push(panel.identity().name.as_str());
                    if eligible.len() > max_panels {
                        break;
                    }
                }
                available += 1;
                if available > limit {
                    omitted.get_or_insert(base.id.as_str());
                    continue;
                }
                for (id, cell) in pairs {
                    out.push(LocalActivity::solar(metatorio_core::SolarMechanic {
                        solar_panel: id.clone(),
                        accumulator: cell.clone(),
                    }));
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
        Ok(search)
    }
}
