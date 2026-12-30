//! 在生成器侧校验官方 schema 与生成范围。实际编译出的字段类型、
//! 注册与解码行为由 metatorio-data 的 deserialize_fixture 和 store_fixture 验证。

use metatorio_data_codegen::{Config, Schema, config::DEFAULT_CONCERNED_TYPENAMES, generate};
use std::sync::LazyLock;

static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../metatorio-data/schema/prototype-api.json");
    let json = std::fs::read_to_string(path).expect("schema 文件不存在");
    Schema::parse(&json).expect("schema 解析失败")
});

#[test]
fn schema_version_is_pinned() {
    let schema = &*SCHEMA;
    // 版本锚定：游戏升级或 schema 格式变化时，此测试失败提醒重新审视生成代码
    assert_eq!(schema.application, "factorio");
    assert_eq!(schema.application_version, "2.1.22");
    assert_eq!(schema.api_version, 6);
    assert_eq!(schema.stage, "prototype");
}

#[test]
fn schema_has_expected_shape() {
    let schema = &*SCHEMA;
    assert!(
        schema.prototypes.len() > 200,
        "prototypes: {}",
        schema.prototypes.len()
    );
    assert!(schema.types.len() > 500, "types: {}", schema.types.len());
    assert!(
        schema.defines.len() > 20,
        "defines: {}",
        schema.defines.len()
    );
}

#[test]
fn inheritance_chain_matches_game_hierarchy() {
    let schema = &*SCHEMA;
    let chain = |name: &str| {
        let p = schema.prototype(name).expect(name);
        schema
            .prototype_chain(p)
            .iter()
            .map(|x| x.base.name.as_str())
            .collect::<Vec<_>>()
    };

    // 组装机与电炉共享 CraftingMachinePrototype（语义层归一化的依据）
    assert_eq!(
        chain("AssemblingMachinePrototype"),
        vec![
            "AssemblingMachinePrototype",
            "CraftingMachinePrototype",
            "EntityWithOwnerPrototype",
            "EntityWithHealthPrototype",
            "EntityPrototype",
            "Prototype",
            "PrototypeBase",
        ]
    );
    assert!(chain("FurnacePrototype").contains(&"CraftingMachinePrototype"));
    // 插件是物品的子类（ModulePrototype → ItemPrototype）
    assert!(chain("ModulePrototype").contains(&"ItemPrototype"));
    // 矿机不是制造机
    assert!(!chain("MiningDrillPrototype").contains(&"CraftingMachinePrototype"));
}

#[test]
fn generation_stats_are_reasonable() {
    let schema = &*SCHEMA;
    for &class in DEFAULT_CONCERNED_TYPENAMES {
        assert!(
            schema.prototype_by_typename(class).is_some(),
            "缺少原型 {class}"
        );
    }
    let (_, stats) = generate(schema, &Config::default());

    // 关注类型数（DEFAULT_CONCERNED_TYPENAMES 的数量）
    assert_eq!(stats.concerned_typenames, DEFAULT_CONCERNED_TYPENAMES.len());
    // 组件数：原型继承链组件 + 嵌套 struct 组件（死类型修剪后显著小于全量）
    assert!(
        stats.component_structs > 70,
        "组件数: {}",
        stats.component_structs
    );
    // 字段数：足以覆盖计算所需（死类型修剪后为实际引用字段）
    assert!(stats.fields > 500, "字段数: {}", stats.fields);
    // 忽略集生效：视觉/音频字段被跳过
    assert!(
        stats.skipped_fields > 150,
        "忽略字段数: {}",
        stats.skipped_fields
    );
    assert!(
        stats.lenient_struct_fields > 0,
        "应有可选表字段走宽松反序列化"
    );
}
