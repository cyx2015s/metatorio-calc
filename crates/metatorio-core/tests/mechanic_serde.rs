//! 外部调用方通过生产角色读写本地活动。文件仍用历史标签和字段名。

use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    BeaconConfig, BoilerMechanic, GeneratorMechanic, IdWithQuality, LocalActivity, ModuleConfig,
    NORMAL_QUALITY, RecipeMechanic,
};

fn id(s: &str) -> IdWithQuality {
    IdWithQuality::new(s, NORMAL_QUALITY)
}

#[test]
fn recipe_mechanic_serde_roundtrip() {
    let m = LocalActivity::recipe(RecipeMechanic {
        recipe: id("iron-plate"),
        machine: id("assembling-machine-2"),
        module_config: ModuleConfig {
            modules: vec![id("productivity-module-2")],
            ..Default::default()
        },
        fuel: None,
    });
    let json = serde_json::to_string(&m).unwrap();
    assert!(json.contains(r#""type":"recipe""#), "json: {json}");
    assert!(
        json.contains(r#""recipe":{"id":"iron-plate","quality":"normal"}"#),
        "json: {json}"
    );
    let back: LocalActivity = serde_json::from_str(&json).unwrap();
    assert_eq!(m, back);
}

#[test]
fn generator_mechanic_serde_roundtrip() {
    let m = LocalActivity::generator(GeneratorMechanic {
        generator: id("steam-engine"),
        fluid: "steam".to_string(),
        temperature: None,
    });
    let json = serde_json::to_string(&m).unwrap();
    assert!(json.contains(r#""type":"generator""#), "json: {json}");
    let back: LocalActivity = serde_json::from_str(&json).unwrap();
    assert_eq!(m, back);
}

#[test]
fn fuel_serde_distinguishes_item_vs_fluid() {
    use metatorio_core::Fuel;
    let item = Fuel::Item { item: id("coal") };
    let json = serde_json::to_string(&item).unwrap();
    assert!(json.contains(r#""kind":"item""#), "json: {json}");
    let back: Fuel = serde_json::from_str(&json).unwrap();
    assert_eq!(item, back);

    let fluid = Fuel::Fluid {
        fluid: "steam".to_string(),
        temperature: Some(165.into()),
    };
    let json = serde_json::to_string(&fluid).unwrap();
    assert!(json.contains(r#""kind":"fluid""#), "json: {json}");
    let back: Fuel = serde_json::from_str(&json).unwrap();
    assert_eq!(fluid, back);
}

#[test]
fn missing_fields_default() {
    // struct 级 #[serde(default)]：缺字段容错（mod 数据污染场景）
    let m: LocalActivity = serde_json::from_str(r#"{"type": "mining"}"#).unwrap();
    assert_eq!(m.kind(), MechanicKind::Mining);
    let mining = m.components();
    assert_eq!(mining.resource.map(String::as_str), Some(""));
    assert_eq!(mining.machine, Some(&IdWithQuality::default()));
    assert_eq!(mining.fuel, Some(&None));
    assert_eq!(mining.modules, Some(&ModuleConfig::default()));
    assert!(mining.recipe.is_none());
    // 组件级缺字段容错
    let b: BoilerMechanic =
        serde_json::from_str(r#"{"boiler": {"id": "boiler", "quality": "normal"}}"#).unwrap();
    assert!(b.fuel.is_none());
}

#[test]
fn every_layout_keeps_its_tag_and_exact_roles() {
    for kind in MechanicKind::ALL {
        let activity = kind.default_activity().unwrap();
        let saved = serde_json::to_value(&activity).unwrap();
        assert_eq!(saved["type"], serde_json::to_value(kind).unwrap());
        let restored: LocalActivity = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.kind(), kind);
        assert_eq!(restored.components(), kind.defaults().unwrap());
        assert!(restored.components().valid_shape());
    }
    assert!(MechanicKind::Unsupported.default_activity().is_none());
    assert!(serde_json::from_str::<LocalActivity>(r#"{"type":"unknown"}"#).is_err());
}

#[test]
fn file_names_and_optional_heat_match_legacy_boiler_records() {
    let mut row: LocalActivity = serde_json::from_str(
        r#"{"type":"boiler","boiler":{"id":"exchanger","quality":"normal"},"fluid":"water","temperature":15}"#,
    ).unwrap();
    let fields = row.components();
    assert_eq!(fields.machine, Some(&id("exchanger")));
    assert_eq!(fields.input, Some(&Some(15.into())));
    assert_eq!(fields.heat, Some(&None));
    let mut expected = serde_json::json!({
        "type":"boiler","boiler":{"id":"exchanger","quality":"normal"},"fluid":"water",
        "temperature":15,"output_temperature":null,"fuel":null
    });
    assert_eq!(serde_json::to_value(&row).unwrap(), expected);
    *row.components_mut().heat.unwrap() = Some(500.25);
    expected["heat_temperature"] = serde_json::json!(500.25);
    assert_eq!(serde_json::to_value(&row).unwrap(), expected);
}

#[test]
fn sibling_loadouts_keep_their_selection_and_mutate_independently() {
    use metatorio_core::Fuel;
    let base = LocalActivity::recipe(RecipeMechanic {
        machine: id("mill"),
        recipe: id("plate"),
        ..Default::default()
    });
    let mut variant = base
        .with_loadout(
            ModuleConfig {
                modules: vec![id("speed")],
                ..Default::default()
            },
            Some(Fuel::Item { item: id("coal") }),
        )
        .unwrap();
    let machine = base.components().machine.unwrap();
    assert!(std::ptr::eq(machine, variant.components().machine.unwrap()));
    let prior = variant.clone();
    variant
        .modules_mut()
        .unwrap()
        .modules
        .push(id("efficiency"));
    *variant.fuel_mut().unwrap() = None;
    assert!(std::ptr::eq(machine, variant.components().machine.unwrap()));
    variant.components_mut().machine.unwrap().quality = "rare".into();
    assert_eq!(machine, &id("mill"));
    assert_eq!(prior.components().machine, Some(machine));
    assert_eq!(prior.components().modules.unwrap().modules, [id("speed")]);
    assert_eq!(
        prior.components().fuel,
        Some(&Some(Fuel::Item { item: id("coal") }))
    );
    assert_eq!(variant.components().fuel, Some(&None));
    assert_eq!(variant.components().machine.unwrap().quality, "rare");
    assert_eq!(base.components().modules, Some(&ModuleConfig::default()));
    assert!(
        LocalActivity::reactor(Default::default())
            .with_loadout(ModuleConfig::default(), None)
            .is_none()
    );
}

#[test]
fn id_with_quality_uses_string() {
    let a = IdWithQuality::new("iron-ore", "uncommon");
    let json = serde_json::to_string(&a).unwrap();
    assert_eq!(json, r#"{"id":"iron-ore","quality":"uncommon"}"#);
    let back: IdWithQuality = serde_json::from_str(&json).unwrap();
    assert_eq!(back, a);
    // From<&str> 默认 normal 品质
    let n: IdWithQuality = "copper-ore".into();
    assert_eq!(n, IdWithQuality::new("copper-ore", "normal"));
}

#[test]
fn beacon_config_fields() {
    // BeaconConfig 迁移完整性：module/beacon/count/share 都在
    let b = BeaconConfig {
        modules: vec![(id("speed-module-3"), 2)],
        beacon: id("beacon"),
        count: 4,
        share: 0.5,
    };
    let json = serde_json::to_string(&b).unwrap();
    let back: BeaconConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(b, back);
}

#[test]
fn beacon_config_default_is_usable() {
    // "添加插件塔"推入的默认配置：1 座插件塔、覆盖 1 台机器、normal 品质。
    // 不能是 count 0（无加成/无耗电）、share 0（被 max(1.0) 静默掩盖）、
    // 空品质（显示不出角标）。
    let b = BeaconConfig::default();
    assert_eq!(b.count, 1);
    assert_eq!(b.share, 1.0);
    assert_eq!(b.beacon.quality, NORMAL_QUALITY);
    assert!(b.modules.is_empty());
}
