//! Per-receiver throughput in units of the original solved machine.
//! Only material-equivalent operating points can enter the floor search.
use metatorio_core::{Context, DualVar, Flow, RecipeMechanic, expand::recipe_port_flows};

#[derive(Clone, Debug)]
pub(crate) struct Curve {
    // Index is physical coverage, holes are forbidden. Never extrapolate a
    // profile, even when two neighbouring counts appear to be linear.
    pub ratios: Vec<Option<f64>>,
}

fn material_ratios(original: [&Flow; 2], changed: [&Flow; 2]) -> Option<f64> {
    let mut ratio: Option<f64> = None;
    for (old, new) in original.into_iter().zip(changed) {
        for key in old.keys().chain(new.keys()) {
            match key {
                // Electricity and pollution are external to the physical
                // production boundary. Unmodelled fuel/heat is not.
                DualVar::Electricity | DualVar::Pollution { .. } => continue,
                DualVar::Item(_) | DualVar::Fluid { .. } => {}
                _ => return None,
            }
            let a = *old.get(key)?;
            let b = *new.get(key)?;
            if a == 0. && b == 0. {
                continue;
            }
            let r = b / a;
            if !r.is_finite() || r <= 0. {
                return None;
            }
            let first = *ratio.get_or_insert(r);
            if (r - first).abs() > 1e-9 * first.min(r) {
                return None;
            }
        }
    }
    ratio
}

impl Curve {
    pub(super) fn new(rm: &RecipeMechanic, flows: &[Flow], ctx: &Context<'_>) -> Option<Self> {
        let [inputs, outputs] = flows else {
            return None;
        };
        let [beacon] = rm.module_config.beacons.as_slice() else {
            return None;
        };
        let nominal = beacon.count;
        // Keep a fixed loadout when fuel was allocated by another LP row,
        // or when enumerating the full mod profile would exceed our budget.
        if rm.fuel.is_some()
            || !(2..=64).contains(&nominal)
            || beacon.modules.iter().any(|(_, n)| n % nominal != 0)
        {
            return None;
        }
        let mut ratios = vec![None; nominal + 1];
        let mut variant = rm.clone();
        for (n, slot) in ratios.iter_mut().enumerate().skip(1) {
            let b = &mut variant.module_config.beacons[0];
            b.count = n;
            for ((_, count), (_, total)) in b.modules.iter_mut().zip(&beacon.modules) {
                *count = total / nominal * n;
            }
            if let Some((a, b)) = recipe_port_flows(&variant, ctx) {
                *slot = material_ratios([inputs, outputs], [&a, &b]);
            }
        }
        if ratios[nominal].is_none_or(|v| (v - 1.).abs() > 1e-9)
            || ratios[..nominal].iter().all(Option::is_none)
        {
            return None;
        }
        ratios[nominal] = Some(1.);
        Some(Self { ratios })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::IdWithQuality;

    fn item(key: &str, q: &str) -> DualVar {
        DualVar::Item(IdWithQuality::new(key, q))
    }
    fn ports(rate: f64) -> [Flow; 2] {
        [
            [
                (item("seed", "normal"), -rate),
                (DualVar::Electricity, -100.),
            ]
            .into_iter()
            .collect(),
            [
                (item("seed", "normal"), 2. * rate),
                (item("product", "normal"), rate * 3.),
            ]
            .into_iter()
            .collect(),
        ]
    }
    #[test]
    fn compare_gross_ports_and_the_full_quality_distribution() {
        let a = ports(1.);
        let mut b = ports(0.625);
        let ratio = |pair: &[Flow; 2]| material_ratios(a.each_ref(), pair.each_ref());
        assert_eq!(ratio(&b), Some(0.625));
        // Same net seed rate, different gross circulation.
        b[0].insert(item("seed", "normal"), -1.);
        b[1].insert(item("seed", "normal"), 1.625);
        assert_eq!(ratio(&b), None);
        let mut b = ports(1.);
        b[1].insert(item("product", "rare"), 0.00001);
        assert_eq!(ratio(&b), None);
        let mut b = ports(1.);
        b[1].insert(item("product", "normal"), 3.1);
        assert_eq!(ratio(&b), None);
        assert_eq!(ratio(&ports(f64::NAN)), None);
    }
    #[test]
    fn temperature_and_fuel_are_part_of_the_contract() {
        let mut a = ports(1.);
        let mut b = a.clone();
        let fluid = |t| DualVar::Fluid {
            name: "steam".into(),
            temperature: [t, t],
        };
        a[0].insert(fluid(165), -5.);
        b[0].insert(fluid(500), -5.);
        assert_eq!(material_ratios(a.each_ref(), b.each_ref()), None);
        b[0].insert(DualVar::Heat, -2.);
        assert_eq!(material_ratios(b.each_ref(), b.each_ref()), None);
    }
}
