//! Compare complete multi-product layouts. A single set of solved
//! fractions can give several shapes. Route each distinct panel once,
//! then validate every candidate against the original factory.
use crate::{
    BlueprintPipelineError, BusPlan, BusScope, FluidPortRegistry, GeneratedBlueprint, LayoutError,
    LayoutOptions, band_pressure, encode_blueprint_string,
    extract::lines::{Design, DesignKind, Partitions},
    finish_layout,
    layout::production::{self, Panel},
    single_bus,
};
use metatorio_data::store::PrototypeStore;
use rayon::prelude::*;

type Built = Result<GeneratedBlueprint, BlueprintPipelineError>;

fn suitable(
    candidate: &GeneratedBlueprint,
    base: Option<&GeneratedBlueprint>,
    kind: DesignKind,
) -> bool {
    let report = &candidate.layout_report;
    if !candidate.verification.passed
        || !report.unmetered_inputs.is_empty()
        || !report.unsorted_exports.is_empty()
    {
        return false;
    }
    let Some(base) = base.filter(|bp| bp.verification.passed) else {
        return true;
    };
    let before = band_pressure(&base.plan);
    let after = band_pressure(&candidate.plan);
    if after.reverse_tracks > before.reverse_tracks
        || after.split_transfers > before.split_transfers
        || report.total_machines > base.layout_report.total_machines * 9 / 8
        || report.area() >= base.layout_report.area()
    {
        return false;
    }
    // Replicating an already balanced line does not remove a crossing.
    // In that case require a material area saving to pay for extra ports,
    // even when the number of machines stays the same.
    after.split_transfers < before.split_transfers
        || (kind == DesignKind::EqualShares && report.area() * 9 <= base.layout_report.area() * 8)
}

fn assemble(
    plan: BusPlan,
    panels: Vec<Panel>,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Built {
    let balanced_bands = panels.iter().any(|p| p.plan.bus_opt.allocation.balanced());
    let (plan, bp, report) =
        production::join(plan, panels, options).map_err(BlueprintPipelineError::Layout)?;
    let (blueprint, layout_report, verification) =
        finish_layout(bp, report, &plan, store, ports, options);
    let blueprint_string =
        encode_blueprint_string(&blueprint).map_err(BlueprintPipelineError::Codec)?;
    Ok(GeneratedBlueprint {
        plan,
        blueprint,
        layout_report,
        verification,
        balanced_bands,
        blueprint_string,
    })
}

/// Lower bound for this router's dry, one-bus layout. Every input
/// needs a lane at cut zero. The columns (at least one machine plus
/// pickup and unloading arms each) sit below those rows. A fold may
/// overlap their x ranges, but puts the machines on opposite sides of
/// the bus. Splitting a column to reduce its height never removes one.
fn bus_floor(plan: &BusPlan, speed: f64) -> Option<(i64, usize)> {
    if !plan.bus_fluids.is_empty()
        || plan.external_items.is_empty()
        || !plan.branches.iter().all(|b| {
            (1..=2).contains(&b.item_inputs.len())
                && b.item_outputs.len() == 1
                && b.footprint.0 >= 3
                && b.footprint.1 >= 3
                && b.beacon.is_none()
                && !b.is_direct_drop
                && !b.is_spoil_buffer
                && b.catalyst_items.is_empty()
        })
    {
        return None;
    }
    let rows = plan
        .external_items
        .iter()
        .map(|(_, r)| (r / speed - 1e-6).ceil() as i64)
        .sum::<i64>();
    let width = plan
        .branches
        .iter()
        .map(|b| i64::from(b.footprint.0.min(b.footprint.1)) + 2)
        .sum::<i64>();
    let area = width.checked_mul(rows + (rows - 1) / 6 + 3)?;
    Some((area, plan.branches.iter().map(|b| b.machine_count).sum()))
}

/// For a wide set of saturated, independent transfers, try the smallest
/// template first. An actually verified solution can sometimes beat even
/// the bus footprint bound. Then routing the enormous full width bus is
/// unnecessary. Otherwise run the ordinary comparison with its fallback.
fn repeat_if_smaller(
    plan: &BusPlan,
    parts: &Partitions,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    clean: &LayoutOptions,
) -> Option<GeneratedBlueprint> {
    use crate::extract::{grouping, lines};
    let design = parts.designs.last()?;
    let copies = design.templates.len();
    if design.kind != DesignKind::EqualShares
        || copies <= lines::MAX_LINES
        || !plan.cold_start_loops.is_empty()
        || band_pressure(plan) != crate::extract::BandPressure::default()
        || !design.templates.iter().all(|i| *i == design.templates[0])
    {
        return None;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    let (mut area, mut budget) = bus_floor(plan, speed)?;
    if let Some(grouped) = grouping::proposed(plan, ports, options, grouping::Placement::Local) {
        let (a, m) = bus_floor(&grouped, speed)?;
        area = area.min(a);
        budget = budget.min(m);
    }
    let line = parts.lines.get(design.templates[0])?;
    let bp = single_bus(line.clone(), store, ports, clean, BusScope::Independent).ok()?;
    if !bp.verification.passed
        || bp.layout_report.total_machines * copies > budget
        || band_pressure(&bp.plan) != crate::extract::BandPressure::default()
    {
        return None;
    }
    let panel = Panel {
        plan: bp.plan,
        blueprint: bp.blueprint,
        report: bp.layout_report,
    };
    let bp = assemble(plan.clone(), vec![panel; copies], store, ports, options).ok()?;
    (suitable(&bp, None, design.kind)
        && i128::from(bp.layout_report.area()) * 9 <= i128::from(area) * 8)
        .then_some(bp)
}

pub(crate) fn compose(
    plan: BusPlan,
    parts: Partitions,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Built {
    let clean = LayoutOptions {
        include_port_labels: false,
        include_sandbox_io: false,
        ..options.clone()
    };
    if let Some(bp) = repeat_if_smaller(&plan, &parts, store, ports, options, &clean) {
        return Ok(bp);
    }
    // A renewable loop has its own cold-start inventory and safety
    // check in the caller. Never compare it to a different set of seeds.
    let renewable = !plan.cold_start_loops.is_empty();
    let Partitions { lines, designs } = parts;
    let (base, panels) = rayon::join(
        || (!renewable).then(|| single_bus(plan.clone(), store, ports, options, BusScope::Factory)),
        || {
            lines
                .into_par_iter()
                .map(|line| {
                    let bp = single_bus(line, store, ports, &clean, BusScope::Independent).ok()?;
                    bp.verification.passed.then_some(Panel {
                        plan: bp.plan,
                        blueprint: bp.blueprint,
                        report: bp.layout_report,
                    })
                })
                .collect::<Vec<_>>()
        },
    );
    // Keep a stable order even when the solver and the router share
    // Rayon workers. A failed panel rules out only designs using it.
    let baseline = base.as_ref().and_then(|result| result.as_ref().ok());
    let mut best: Option<GeneratedBlueprint> = None;
    for Design {
        templates: ids,
        kind,
    } in designs
    {
        let Some(selected) = ids
            .iter()
            .map(|&i| panels[i].clone())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let Ok(candidate) = assemble(plan.clone(), selected, store, ports, options) else {
            continue;
        };
        if !suitable(&candidate, baseline, kind) {
            continue;
        }
        if let Some(old) = &best {
            // Charge for duplicating every line's ports. The replicated
            // factory has to pay for up to 9/8 as many machines by using
            // at most the reciprocal fraction of the floor area.
            let (a, b) = if kind == DesignKind::DuplicateProducts {
                (9, 8)
            } else {
                (1, 1)
            };
            if candidate.layout_report.area() * a >= old.layout_report.area() * b {
                continue;
            }
        }
        best = Some(candidate);
    }
    if let Some(bp) = best {
        return Ok(bp);
    }
    base.unwrap_or(Err(BlueprintPipelineError::Layout(
        LayoutError::InvalidProductionLines,
    )))
}
