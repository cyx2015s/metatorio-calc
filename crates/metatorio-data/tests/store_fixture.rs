//! 用游戏原型样本验证生成的注册表、组件继承和 (group, name) 索引。

mod fixtures;

use fixtures::FIXTURE;
use metatorio_data::{
    AssemblingMachineComponent, CraftingMachineComponent, EntityComponent, FurnaceComponent,
    ItemComponent, MiningDrillComponent, ModuleComponent, PROTOTYPES, PrototypeBaseComponent,
    RecipeComponent, TechnologyComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::{Value, json};
use std::sync::LazyLock;

static STORE: LazyLock<PrototypeStore> =
    LazyLock::new(|| PrototypeStore::load(&FIXTURE).expect("fixture 加载失败"));

#[test]
fn registry_decodes_inherited_columns_only_for_their_own_classes() {
    for (class, name, crafting) in [
        ("assembling-machine", "assembling-machine-1", true),
        ("furnace", "stone-furnace", true),
        ("mining-drill", "electric-mining-drill", false),
    ] {
        let spec = PROTOTYPES.iter().find(|spec| spec.name == class).unwrap();
        assert_eq!(spec.group, PrototypeGroup::Entity);
        assert_eq!(
            spec.columns
                .iter()
                .any(|col| col.is::<CraftingMachineComponent>()),
            crafting,
            "{class}"
        );
        let row = STORE.entity(name).unwrap();
        assert!(row.component::<EntityComponent>().is_some());
        assert_eq!(
            row.component::<CraftingMachineComponent>().is_some(),
            crafting,
            "{name}"
        );
        assert_eq!(
            row.component::<AssemblingMachineComponent>().is_some(),
            class == "assembling-machine",
            "{name}"
        );
        assert_eq!(
            row.component::<FurnaceComponent>().is_some(),
            class == "furnace",
            "{name}"
        );
        assert_eq!(
            row.component::<MiningDrillComponent>().is_some(),
            class == "mining-drill",
            "{name}"
        );
    }
}

#[test]
fn assembling_machine_has_distinct_entity_item_and_recipe_records() {
    let name = "assembling-machine-1";
    let entity = STORE.entity(name).unwrap();
    assert!(entity.is_exact::<AssemblingMachineComponent>());
    let crafter = entity.component_required::<CraftingMachineComponent>();
    assert_eq!(crafter.crafting_speed, 0.5);
    // 动态查看器和强类型读取应返回同一份组件。
    assert!(std::ptr::eq(
        (entity.get("CraftingMachineComponent").unwrap() as &dyn std::any::Any)
            .downcast_ref::<CraftingMachineComponent>()
            .unwrap(),
        crafter
    ));

    let item = STORE.item(name).unwrap();
    let recipe = STORE.get(PrototypeGroup::Recipe, name).unwrap();
    assert_eq!(
        item.component_required::<ItemComponent>().place_result,
        name
    );
    assert!(recipe.component::<RecipeComponent>().is_some());
    assert_ne!(item.id(), entity.id());
    assert_ne!(item.id(), recipe.id());
    assert_ne!(recipe.id(), entity.id());
}

#[test]
fn speed_module_is_three_records() {
    let recipe = STORE.get(PrototypeGroup::Recipe, "speed-module").unwrap();
    let module = STORE.item("speed-module").unwrap();
    let technology = STORE
        .get(PrototypeGroup::Technology, "speed-module")
        .unwrap();
    assert!(module.is_exact::<ModuleComponent>());
    assert!(!module.is_exact::<ItemComponent>());
    assert_eq!(
        module.component_required::<ModuleComponent>().category,
        "speed"
    );
    assert_eq!(module.component_required::<ItemComponent>().stack_size, 50);
    assert!(technology.component::<TechnologyComponent>().is_some());
    assert!(recipe.component::<RecipeComponent>().is_some());
    assert!(recipe.component::<ModuleComponent>().is_none());
    assert!(module.component::<RecipeComponent>().is_none());
}

#[test]
fn registry_covers_every_fixture_class_and_record() {
    let mut count = 0;
    for (class, entries) in FIXTURE.as_object().unwrap() {
        let spec = PROTOTYPES
            .iter()
            .find(|spec| spec.name == class.as_str())
            .unwrap_or_else(|| panic!("未注册的原型类: {class}"));
        for name in entries.as_object().unwrap().keys() {
            let record = STORE
                .get(spec.group, name)
                .unwrap_or_else(|| panic!("未加载的原型: {class}/{name}"));
            assert_eq!(record.type_, class.as_str(), "{name}");
            count += 1;
        }
    }
    assert!(count > 0);
    assert_eq!(STORE.len(), count);
    assert_eq!(STORE.groups().map(|(_, n)| n).sum::<usize>(), count);
}

#[test]
fn crafting_machine_distinguishes_unset_optional_tables_from_invalid_fields() {
    // casting_ladle 等模组把 effect_receiver 设为 0 来关闭建筑自带产能。
    let load = |receiver: Value, energy: Value| {
        PrototypeStore::load(&json!({"assembling-machine": {"foundry": {
            "crafting_speed": 2.5, "effect_receiver": receiver, "energy_source": energy
        }}}))
    };
    let electric = json!({"type": "electric"});
    for sentinel in [json!(null), json!(false), json!(0)] {
        let store = load(sentinel.clone(), electric.clone()).unwrap();
        let foundry = store
            .entity("foundry")
            .unwrap()
            .component_required::<CraftingMachineComponent>();
        assert!(foundry.effect_receiver.is_none(), "{sentinel}");
        assert_eq!(foundry.crafting_speed, 2.5);
        assert!(
            load(sentinel.clone(), sentinel.clone()).is_err(),
            "energy_source = {sentinel}"
        );
    }
    let valid = load(json!({"uses_module_effects": false}), electric.clone()).unwrap();
    let machine = valid
        .entity("foundry")
        .unwrap()
        .component_required::<CraftingMachineComponent>();
    let receiver = machine.effect_receiver.as_ref().unwrap();
    assert!(!receiver.uses_module_effects);
    let bad = load(json!({"speed_limits":{"low":"invalid"}}), electric).unwrap_err();
    assert!(
        matches!(bad.failures.as_slice(), [(class, name, _)] if class == "assembling-machine" && name == "foundry")
    );
}

#[test]
fn load_error_reports_failures() {
    // 非法 dump（原型 JSON 不是对象）→ 加载报错且含失败明细
    let bad = json!({
        "item": {
            "broken-item": "not an object",
        }
    });
    let err = PrototypeStore::load(&bad).expect_err("非法 dump 应加载失败");
    assert!(!err.failures.is_empty());
    assert!(
        err.failures
            .iter()
            .any(|(t, n, _)| t == "item" && n == "broken-item")
    );
    assert_eq!(err.total, 1);
    assert_eq!(err.succeeded, 0);
}

#[test]
fn a_malformed_recipe_lock_never_unlocks_a_machine() {
    for kind in ["assembling-machine", "rocket-silo"] {
        let load = |mut source: Value| {
            source["crafting_categories"] = json!(["crafting"]);
            source["crafting_speed"] = json!(1);
            PrototypeStore::load(&json!({(kind):{"mill":source}}))
        };
        for (source, unrestricted) in [
            (json!({}), true),
            (json!({"fixed_recipe":""}), true),
            (json!({"fixed_recipe":"only"}), false),
        ] {
            let store = load(source).unwrap();
            let host = store.entity("mill").unwrap();
            let eligible = |name| {
                host.candidate_for_recipe(name, &RecipeComponent::default())
                    .is_some()
            };
            assert!(eligible("only"));
            assert_eq!(eligible("other"), unrestricted);
        }
        for lock in [
            json!(false),
            json!(0),
            json!(null),
            json!({"name":"only"}),
            json!(["only"]),
        ] {
            let error = load(json!({"fixed_recipe":lock})).expect_err("malformed recipe lock");
            assert!(
                matches!(error.failures.as_slice(), [(category,name,_)] if category==kind && name=="mill")
            );
        }
    }
}

#[test]
fn order_info_three_levels() {
    let store = &*STORE;
    let order_info = store.order_info();
    let reverse = store.reverse_order_info();
    // 三层结构：大组 → 小组 → 条目名
    let item_order = order_info
        .get(&PrototypeGroup::Item)
        .expect("Item 组应有排序信息");
    assert!(!item_order.is_empty(), "Item 组排序信息不应为空");
    for (group_name, subgroups) in item_order {
        assert!(!group_name.is_empty(), "大组名不应为空");
        for (subgroup_name, items) in subgroups {
            assert!(!items.is_empty(), "小组 {subgroup_name} 不应为空");
        }
    }

    // 反查索引：所有条目名都能查到三层索引，且索引与正查一致
    for (group, order) in order_info {
        let rev = &reverse[group];
        for (gi, (_, subgroups)) in order.iter().enumerate() {
            for (si, (_, items)) in subgroups.iter().enumerate() {
                for (ii, name) in items.iter().enumerate() {
                    assert_eq!(
                        rev.get(name),
                        Some(&(gi, si, ii)),
                        "反查索引与正查不一致：{name}"
                    );
                }
            }
        }
    }

    // 组内条目按 (order, name) 排序：取 Item 组第一个小组验证
    let first_subgroup = item_order.values().next().expect("有小组");
    let names = first_subgroup.values().next().expect("有条目");
    let orders: Vec<String> = names
        .iter()
        .map(|n| {
            store
                .item(n)
                .and_then(|r| r.component::<PrototypeBaseComponent>())
                .map(|b| b.order.clone())
                .unwrap_or_default()
        })
        .collect();
    assert!(
        orders.array_windows::<2>().all(|w| w[0] <= w[1]),
        "小组内条目应按 order 非降序排序"
    );
}

#[test]
fn technology_dependents_derivation() {
    let store = &*STORE;
    let dependents = store.technology_dependents();

    // 科技只声明 prerequisites；反向依赖应被预处理出来
    assert_eq!(
        dependents
            .get("automation-science-pack")
            .map(|v| v.as_slice()),
        Some(&["automation".to_string(), "logistics".to_string()][..])
    );
    assert_eq!(
        dependents.get("modules").map(|v| v.as_slice()),
        Some(&["speed-module".to_string()][..])
    );
    // 惰性：再次调用返回同一实例
    assert!(std::ptr::eq(
        store.technology_dependents(),
        store.technology_dependents()
    ));
}
