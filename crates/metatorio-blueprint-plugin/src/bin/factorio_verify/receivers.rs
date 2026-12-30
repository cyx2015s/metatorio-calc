//! Independent check of the physical receivers in a variable-coverage layout.
//! Feed the game the scheduled *ingredient rate*, never the optimiser's speed
//! curve. Its own recipe and entity prototypes provide the time and speed.
use std::fmt::Write;

use metatorio_blueprint::GeneratedBlueprint;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct Reading {
    branch: usize,
    #[serde(default)]
    ordinal: usize,
    coverage: usize,
    min_speed: f64,
    required_speed: Option<f64>,
    samples: usize,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    mode_ticks: std::collections::BTreeMap<String, u64>,
}

pub(super) struct Target {
    branch: usize,
    ordinal: usize,
    x: f64,
    y: f64,
    machine: String,
    quality: String,
    recipe: String,
    coverage: usize,
    input: Option<(String, &'static str, f64)>,
    modes: Vec<(String, String, f64)>,
}

pub(super) fn targets(bp: &GeneratedBlueprint) -> Result<Vec<Target>, &'static str> {
    let mut result = vec![];
    for row in &bp.layout_report.beacon_adjustments {
        for load in &row.receivers {
            let b = bp
                .plan
                .branches
                .get(load.branch)
                .ok_or("missing receiver")?;
            let layout = bp
                .layout_report
                .branch_layouts
                .get(load.branch)
                .ok_or("missing receiver layout")?;
            let machine = load
                .entity(&bp.blueprint, &bp.layout_report.branch_layouts)
                .ok_or("missing physical receiver")?;
            if load.ordinal >= b.machine_count
                || b.recipe != row.recipe
                || layout.machine != b.machine
            {
                return Err("inconsistent receiver layout");
            }
            let input = [("item", &b.item_inputs), ("fluid", &b.fluid_inputs)]
                .into_iter()
                .find_map(|(kind, ports)| {
                    let (name, _) = ports.first()?;
                    let key = name.split('@').next()?;
                    let rate = ports
                        .iter()
                        .filter(|(k, _)| k.split('@').next() == Some(key))
                        .map(|(_, rate)| rate)
                        .sum::<f64>()
                        / b.machine_count as f64;
                    Some((key.to_owned(), kind, rate))
                });
            result.push(Target {
                branch: load.branch,
                ordinal: load.ordinal,
                coverage: load.coverage,
                input,
                x: machine.position.x,
                y: machine.position.y,
                machine: b.machine.clone(),
                quality: b.machine_quality.clone(),
                recipe: b.recipe.clone(),
                modes: vec![],
            });
        }
    }
    // A furnace can switch even when its beacon coverage never changed.
    for (branch, b) in bp
        .plan
        .branches
        .iter()
        .enumerate()
        .filter(|(_, b)| !b.furnace_modes.is_empty())
    {
        let row = bp
            .layout_report
            .branch_layouts
            .get(branch)
            .ok_or("missing shared bank")?;
        let modes: Vec<_> = b
            .furnace_modes
            .iter()
            .map(|m| {
                (
                    m.recipe.clone(),
                    m.input.0.split('@').next().unwrap().to_string(),
                    m.input.1 / b.machine_count as f64,
                )
            })
            .collect();
        let mut count = 0;
        for e in bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == b.machine && row.contains_machine(e.position.x, e.position.y))
        {
            result.push(Target {
                branch,
                ordinal: count,
                x: e.position.x,
                y: e.position.y,
                machine: b.machine.clone(),
                quality: b.machine_quality.clone(),
                recipe: b.recipe.clone(),
                coverage: b.beacon.as_ref().map_or(0, |t| t.count_per_machine),
                modes: modes.clone(),
                input: None,
            });
            count += 1;
        }
        if count != b.machine_count {
            return Err("inconsistent shared machine count");
        }
    }
    Ok(result)
}

pub(super) fn write_lua(out: &mut String, targets: &[Target]) {
    if targets.is_empty() {
        return;
    }
    out.push_str("      receivers = {\n");
    for t in targets {
        write!(
            out,
            "        {{branch={}, ordinal={}, x={}, y={}, machine={:?}, quality={:?}, recipe={:?}, coverage={}",
            t.branch, t.ordinal, t.x, t.y, t.machine, t.quality, t.recipe, t.coverage
        )
        .unwrap();
        if let Some((name, kind, rate)) = &t.input {
            write!(out, ", input={name:?}, kind={kind:?}, rate={rate:?}").unwrap();
        }
        if !t.modes.is_empty() {
            out.push_str(", modes={");
            for (recipe, item, rate) in &t.modes {
                write!(out, "[{recipe:?}]={{item={item:?}, rate={rate:?}}},").unwrap();
            }
            out.push('}');
        }
        out.push_str("},\n");
    }
    out.push_str("      },\n");
    if targets.iter().any(|t| !t.modes.is_empty()) {
        out.push_str("      shared_furnaces = true,\n");
    }
}

pub(super) fn check(
    targets: &[Target],
    readings: &[Reading],
    samples: usize,
    errors: &mut Vec<String>,
) {
    for t in targets {
        let Some(r) = readings
            .iter()
            .find(|r| r.branch == t.branch && r.ordinal == t.ordinal)
        else {
            errors.push(format!("missing receiver {} ({})", t.branch, t.recipe));
            continue;
        };
        if r.coverage != t.coverage || r.samples != samples {
            errors.push(format!(
                "receiver {} ({}) expected {} beacons at {} boundaries, saw {} at {}",
                t.branch, t.recipe, t.coverage, samples, r.coverage, r.samples
            ));
        }
        if (t.input.is_some() || !t.modes.is_empty()) && r.required_speed.is_none() {
            errors.push(format!(
                "missing recipe speed for {} ({})",
                t.branch, t.recipe
            ));
        } else if let Some(speed) = r.required_speed
            && r.min_speed + 1e-7 < speed
        {
            errors.push(format!(
                "receiver {} ({}) runs at {:.6}, needs {:.6}",
                t.branch, t.recipe, r.min_speed, speed
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_missing_samples_wrong_coverage_and_insufficient_live_speed() {
        let targets = [Target {
            branch: 3,
            ordinal: 0,
            x: 1.5,
            y: 5.5,
            machine: "assembler".into(),
            quality: "legendary".into(),
            recipe: "cable".into(),
            coverage: 2,
            input: Some(("plate".into(), "item", 2.)),
            modes: vec![],
        }];
        let errors = |readings: &[Reading]| {
            let mut errors = vec![];
            check(&targets, readings, 4, &mut errors);
            errors
        };
        let mut readings = [Reading {
            branch: 3,
            ordinal: 0,
            coverage: 2,
            samples: 4,
            min_speed: 1.5,
            required_speed: Some(1.5),
            mode_ticks: Default::default(),
        }];
        assert!(errors(&readings).is_empty());
        assert!(!errors(&[]).is_empty());
        readings[0].min_speed = 1.45;
        assert!(!errors(&readings).is_empty());
        readings[0].min_speed = 2.;
        readings[0].coverage = 3;
        assert!(!errors(&readings).is_empty());
        readings[0].coverage = 2;
        readings[0].samples = 3;
        assert!(!errors(&readings).is_empty());
        readings[0].samples = 4;
        readings[0].required_speed = None;
        assert!(!errors(&readings).is_empty());
    }
}
