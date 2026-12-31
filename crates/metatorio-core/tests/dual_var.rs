//! DualVar 流标识的测试：serde 往返、FluidHeat 纯筛选、ItemFuel 燃尽产物标记。

use metatorio_core::{DualVar, IdWithQuality};

#[test]
fn fluid_serde_roundtrip() {
    // 流体流承载温度
    let f = DualVar::fluid("steam".to_string(), [165.into(); 2]);
    let json = serde_json::to_string(&f).unwrap();
    assert!(json.contains(r#""Fluid""#), "json: {json}");
    assert!(json.contains("temperature"), "json: {json}");
    let back: DualVar = serde_json::from_str(&json).unwrap();
    assert_eq!(f, back);
}

#[test]
fn fluid_heat_pure_filter() {
    // 纯筛选：绑定流体
    let h = DualVar::fluid_heat("steam".to_string());
    let json = serde_json::to_string(&h).unwrap();
    assert!(json.contains(r#""FluidHeat""#), "json: {json}");
    assert!(json.contains(r#""filter":"steam""#), "json: {json}");
    let back: DualVar = serde_json::from_str(&json).unwrap();
    assert_eq!(h, back);
}

#[test]
fn item_fuel_has_burnt_result() {
    let f = DualVar::item_fuel(["chemical"].into(), true);
    let json = serde_json::to_string(&f).unwrap();
    assert!(json.contains(r#""has_burnt_result":true"#), "json: {json}");
    let back: DualVar = serde_json::from_str(&json).unwrap();
    assert_eq!(f, back);

    // 缺 has_burnt_result → false（serde default）
    let f: DualVar = serde_json::from_str(r#"{"ItemFuel": {"category": ["chemical"]}}"#).unwrap();
    assert_eq!(f, DualVar::item_fuel(["chemical"].into(), false));
}

#[test]
fn fuel_ports_round_trip_as_sets_of_opaque_category_ids() {
    use serde_json::json;
    for port in ["ItemFuel", "ItemFuelSupply"] {
        let raw = json!({(port):{"category":["z","a,b","","a,b","A","a"]}});
        let key: DualVar = serde_json::from_value(raw).unwrap();
        assert_eq!(
            serde_json::to_value(key).unwrap(),
            json!({(port):{"category":["","A","a","a,b","z"],"has_burnt_result":false}})
        );
    }
}

#[test]
fn is_energy() {
    assert!(DualVar::heat().is_energy());
    assert!(DualVar::electricity().is_energy());
    assert!(DualVar::fluid_heat("steam".to_string()).is_energy());
    assert!(DualVar::item_fuel(["chemical"].into(), false).is_energy());
    assert!(!DualVar::item(IdWithQuality::default()).is_energy());
    assert!(!DualVar::fluid("water".to_string(), [15.into(); 2]).is_energy());
    assert!(!DualVar::rocket_slots().is_energy());
}

#[test]
fn item_serde_roundtrip() {
    let i = DualVar::item(IdWithQuality::new("iron-plate", "normal"));
    let json = serde_json::to_string(&i).unwrap();
    let back: DualVar = serde_json::from_str(&json).unwrap();
    assert_eq!(i, back);
}
