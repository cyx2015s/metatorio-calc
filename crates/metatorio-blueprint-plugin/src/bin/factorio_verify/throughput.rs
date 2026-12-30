//! Optional high-throughput fixtures. Material flows are normal quality.
//! Only the equipment is legendary. Keep these goals separate from S25;
//! scaling its targets alone would keep red belts and ordinary machines.
use super::{BeltTier, IdWithQuality, ScenarioConfig, two_speed3_beacons};

pub(super) const SCIENCES: [(&str, &str); 6] = [
    ("h01_automation", "automation-science-pack"),
    ("h02_logistic", "logistic-science-pack"),
    ("h03_military", "military-science-pack"),
    ("h04_chemical", "chemical-science-pack"),
    ("h05_production", "production-science-pack"),
    ("h06_utility", "utility-science-pack"),
];

pub(super) fn scenarios() -> Vec<ScenarioConfig<'static>> {
    let base = |slug, name| {
        let mut c = ScenarioConfig::default_nauvis(slug, name);
        c.external_entities = vec!["iron-ore", "copper-ore", "coal", "crude-oil", "stone"];
        c.external_items = vec!["calcite"];
        c.electricity_penalty = 1e-6;
        c.equipment_quality = "legendary";
        c.modules = vec!["productivity-module-3"];
        c.machine_prefs_override = Some(vec![
            "assembling-machine-3",
            "foundry",
            "electromagnetic-plant",
            "cryogenic-plant",
            "oil-refinery",
            "chemical-plant",
            "electric-furnace",
        ]);
        c.belt_tier = BeltTier::Turbo;
        c.stack_size = 4;
        c.beacons = two_speed3_beacons();
        let b = &mut c.beacons[0].module_config.beacons[0];
        b.beacon = IdWithQuality::new("beacon", c.equipment_quality);
        b.modules = vec![(IdWithQuality::new("speed-module-3", c.equipment_quality), 2)];
        c
    };
    let mut all = base("h07_six_sciences", "Nauvis 六色科研包满带");
    let mut cases = Vec::new();
    for (slug, item) in SCIENCES {
        let mut c = base(slug, item);
        c.targets.push((item, 240.));
        all.targets.push((item, 240.));
        cases.push(c);
    }
    cases.push(all);
    cases
}
