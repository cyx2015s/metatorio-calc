//! Pair only active layouts with a measured area. The original suite
//! recorded geometry even for skipped cold-start scenarios.
use super::ScenarioMetrics;
use std::collections::BTreeMap;

fn status(m: &ScenarioMetrics) -> &'static str {
    m.factorio
        .as_ref()
        .map_or("-", |g| if g.passed { "PASS" } else { "FAIL" })
}

fn delta(before: i128, after: i128) -> f64 {
    100. * (after - before) as f64 / before as f64
}

pub(super) fn print(
    old: &[ScenarioMetrics],
    new: &[ScenarioMetrics],
) -> Result<(i128, i128), &'static str> {
    let mut base = BTreeMap::new();
    for case in old {
        if base.insert(case.slug.as_str(), case).is_some() {
            return Err("duplicate scenario in comparison report");
        }
    }
    println!("\n====================== BASELINE COMPARISON ======================");
    println!(
        "  {:38} | {:>11} -> {:>11} | {:>8} | {:>7} -> {:>7}",
        "Scenario", "Base WxH", "New WxH", "Area %", "BaseF", "NewF"
    );
    let mut before = 0;
    let mut after = 0;
    for case in new {
        let Some(b) = base.get(case.slug.as_str()) else {
            continue;
        };
        if b.skipped_cold_start
            || case.skipped_cold_start
            || b.clean_area <= 0
            || case.clean_area <= 0
        {
            continue;
        }
        let (x, y) = (i128::from(b.clean_area), i128::from(case.clean_area));
        before += x;
        after += y;
        println!(
            "  {:38} | {:>4}x{:<4}    -> {:>4}x{:<4}    | {:>+7.1}% | {:>7} -> {:>7}",
            case.slug,
            b.clean_width,
            b.clean_height,
            case.clean_width,
            case.clean_height,
            delta(x, y),
            status(b),
            status(case)
        );
    }
    if before == 0 {
        return Err("no common scenarios with measured areas in comparison report");
    }
    println!(
        "  TOTAL AREA: {before} -> {after} ({:+.1}%)",
        delta(before, after)
    );
    Ok((before, after))
}
