//! Per-receiver throughput in units of the original solved machine.
//! Only material-equivalent operating points can enter the floor search.
use metatorio_core::{
    Context, DualVar, Flow, ModuleConfig, expand::recipe_port_flows_components,
    mechanic::MechanicComponents,
};

#[derive(Clone, Debug)]
pub(crate) struct Curve {
    // Index is physical coverage, holes are forbidden. Never extrapolate a
    // profile, even when two neighbouring counts appear to be linear.
    pub ratios: Vec<Option<f64>>,
}

pub(crate) fn material_ratios(original: [&Flow; 2], changed: [&Flow; 2]) -> Option<f64> {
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

/// Rate changes from an existing neighbouring column. Evaluate the full
/// recipe at each discrete hit count. A speed increase by itself is not
/// evidence of an unchanged yield (in particular for quality modules).
#[derive(Debug)]
pub(crate) struct Exposure {
    name: String,
    quality: String,
    modules: Vec<(String, String)>,
    ratios: Vec<Option<f64>>,
}

impl Exposure {
    pub(crate) fn ratio(&self, field: &super::BranchBeaconSpec, hits: usize) -> Option<f64> {
        if self.name != field.beacon
            || self.quality != field.quality
            || self.modules != field.modules_per_beacon
        {
            return None;
        }
        self.ratios.get(hits).copied().flatten()
    }

    pub(super) fn new(
        fields: MechanicComponents<'_>,
        flows: &[Flow],
        ctx: &Context<'_>,
        field: &metatorio_core::mechanic::BeaconConfig,
    ) -> Option<Self> {
        let [inputs, outputs] = flows else {
            return None;
        };
        if fields.fuel?.is_some()
            || field.count == 0
            || field.modules.iter().any(|(_, n)| n % field.count != 0)
        {
            return None;
        }
        let installed = fields.modules?;
        let nominal = installed
            .placed_beacons(ctx.prototype, &fields.machine?.id)
            .map(|c| c.count)
            .sum::<usize>();
        if nominal > 64 {
            return None;
        }
        let mut variant = ModuleConfig {
            modules: installed.modules.clone(),
            beacons: vec![field.clone()],
        };
        let mut modules = Vec::new();
        for (id, total) in &field.modules {
            let n = total / field.count;
            if n > 64 {
                return None;
            }
            modules.extend(std::iter::repeat_n((id.id.clone(), id.quality.clone()), n));
        }
        // A column can be shared with its immediate neighbour. This
        // bounds optional probes, not the number of allowed beacons.
        let limit = (nominal + field.count.max(8)).min(64);
        let mut ratios = vec![None; limit + 1];
        for (hits, out) in ratios.iter_mut().enumerate() {
            let cfg = &mut variant.beacons[0];
            cfg.count = hits;
            for ((_, count), (_, total)) in cfg.modules.iter_mut().zip(&field.modules) {
                *count = total / field.count * hits;
            }
            let candidate = MechanicComponents {
                modules: Some(&variant),
                ..fields
            };
            if let Some((a, b)) = recipe_port_flows_components(candidate, ctx) {
                *out = material_ratios([inputs, outputs], [&a, &b]);
            }
        }
        // Check the reference point too. Reject a different target
        // or fuel allocation even if one other profile looks plausible.
        if ratios[nominal].is_none_or(|r| (r - 1.).abs() > 1e-9) {
            return None;
        }
        ratios[nominal] = Some(1.);
        ratios
            .iter()
            .enumerate()
            .any(|(i, v)| i != nominal && v.is_some())
            .then(|| Self {
                name: field.beacon.id.clone(),
                quality: field.beacon.quality.clone(),
                modules,
                ratios,
            })
    }
}

impl Exposure {
    /// Keep the index space intact. Row searches look up the full
    /// profile by hardware count and treat a missing value as infeasible.
    pub(crate) fn limit_receivers(&mut self, max: usize) {
        for point in self.ratios.iter_mut().skip(max.saturating_add(1)) {
            *point = None;
        }
    }

    pub(crate) fn curve(&self) -> Curve {
        Curve {
            ratios: self.ratios.clone(),
        }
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
    fn a_modded_profile_can_fall_then_rise_but_must_not_change_yields() {
        use metatorio_core::{GameState, RecipeMechanic, mechanic::BeaconConfig};
        use metatorio_data::store::PrototypeStore;
        let dump = serde_json::json!({
            "recipe":{"loop":{
                "name":"loop","category":"crafting","energy_required":1.0,
                "allow_productivity":true,
                "ingredients":[{"type":"item","name":"feed","amount":3}],
                "results":[{"type":"item","name":"part","amount":2},
                    {"type":"item","name":"feed","amount":1,"ignored_by_productivity":1}]
            }},
            "assembling-machine":{"unit":{
                "name":"unit","crafting_categories":["crafting"],"crafting_speed":1.0,
                "energy_usage":"100kW","energy_source":{"type":"electric"},
                "allowed_effects":["speed","productivity"]
            }},
            "beacon":{"field":{
                "name":"field","module_slots":2,"distribution_effectivity":1.0,
                "profile":[1.0,0.2,0.6,0.3],
                "energy_usage":"100kW","energy_source":{"type":"electric"}
            }},
            "module":{
                "boost":{"name":"boost","category":"speed","tier":1,"effect":{"speed":0.5}},
                "yield":{"name":"yield","category":"productivity","tier":1,"effect":{"productivity":0.1}}
            },
            "quality":{"normal":{"name":"normal","level":0}}
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let game = GameState {
            qualities: vec!["normal".into()],
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let id = |k| IdWithQuality::new(k, "normal");
        let curve = |module, count| {
            let mut rm = RecipeMechanic {
                machine: id("unit"),
                recipe: id("loop"),
                ..Default::default()
            };
            rm.module_config.beacons.push(BeaconConfig {
                beacon: id("field"),
                count: 4,
                share: 2.,
                modules: vec![(id(module), count)],
            });
            let fields = MechanicComponents::recipe(&rm);
            let (a, b) = recipe_port_flows_components(fields, &ctx).unwrap();
            Exposure::new(fields, &[a, b], &ctx, &rm.module_config.beacons[0]).map(|e| e.curve())
        };
        let c = curve("boost", 8).unwrap();
        for (i, expected) in [1., 2., 1.4, 2.8, 2.2].into_iter().enumerate() {
            assert!(
                (c.ratios[i].unwrap() - expected / 2.2).abs() < 1e-6,
                "{c:?}"
            );
        }
        assert!(curve("yield", 8).is_none(), "new input/output ratio");
        assert!(curve("boost", 7).is_none(), "unequal module inventories");

        // A bare recipe next to a speed column may use more than the
        // planned zero hits, but only while each gross port scales equally.
        let bare = RecipeMechanic {
            machine: id("unit"),
            recipe: id("loop"),
            ..Default::default()
        };
        let fields = MechanicComponents::recipe(&bare);
        let (a, b) = recipe_port_flows_components(fields, &ctx).unwrap();
        let field = |module| BeaconConfig {
            beacon: id("field"),
            count: 1,
            share: 1.,
            modules: vec![(id(module), 2)],
        };
        let ports = [a, b];
        let p = Exposure::new(fields, &ports, &ctx, &field("boost")).unwrap();
        assert!((p.ratios[3].unwrap() - 2.8).abs() < 1e-6);
        let original = p.curve();
        let mut restricted = p;
        restricted.limit_receivers(1);
        assert_eq!(restricted.ratios[..2], original.ratios[..2]);
        assert!(restricted.curve().ratios[2..].iter().all(Option::is_none));
        assert!(Exposure::new(fields, &ports, &ctx, &field("yield")).is_none());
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
            temperature: metatorio_core::Temperature::from(t).point(),
        };
        a[0].insert(fluid(165), -5.);
        b[0].insert(fluid(500), -5.);
        assert_eq!(material_ratios(a.each_ref(), b.each_ref()), None);
        b[0].insert(DualVar::Heat, -2.);
        assert_eq!(material_ratios(b.each_ref(), b.each_ref()), None);
    }
}
