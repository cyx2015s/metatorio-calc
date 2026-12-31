//! 二级组装机制作电子电路，核对配方品质、插件与品质上限共同决定的每秒物流。
#[path = "../../../tests/support/factorio.rs"]
mod factorio;

use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocalActivity, ModuleConfig, expand::expand,
    mechanic::RecipeMechanic,
};

#[test]
fn quality_module_splits_circuits_but_preserves_the_recipe_input_grade() {
    let store = &*factorio::VANILLA;
    let grades = ["normal", "uncommon", "rare", "epic", "legendary"];
    let check = |grade: &str, module: bool, max_quality: usize, outputs: [f64; 5]| {
        let game = GameState {
            qualities: store.quality_order().to_vec(),
            max_quality,
            ..Default::default()
        };
        let mut config = ModuleConfig::default();
        if module {
            config.modules.push("quality-module-2".into());
        }
        let machine = LocalActivity::recipe(RecipeMechanic {
            recipe: IdWithQuality::new("electronic-circuit", grade),
            machine: "assembling-machine-2".into(),
            module_config: config,
            ..Default::default()
        });
        let expanded = expand([((), &machine)], &Context::new(store, &game));
        let [variable] = expanded.variables.as_slice() else {
            panic!("expected one circuit assembler");
        };
        let flow = &variable.flow;
        assert_eq!(
            flow.keys().filter(|key| key.item_id().is_some()).count(),
            2 + outputs.iter().filter(|&&amount| amount > 0.).count(),
            "{flow:?}"
        );
        let rate = |name: &str, quality: &str, expected: f64| {
            let item = DualVar::item(IdWithQuality::new(name, quality));
            assert!(
                (flow[&item] - expected).abs() < 1e-10,
                "{item:?}: expected {expected}/s, got {flow:?}"
            );
        };
        // 0.75 / 0.5 = 1.5 次/秒。二级品质插件减速 5%，每秒只做 1.425 次。
        let crafts = if module { 1.425 } else { 1.5 };
        rate("iron-plate", grade, -crafts);
        rate("copper-cable", grade, -3. * crafts);
        for (quality, amount) in grades.into_iter().zip(outputs) {
            if amount > 0. {
                rate("electronic-circuit", quality, amount);
            }
        }
        assert!((variable.items_per_second - 5. * crafts).abs() < 1e-10);
    };

    check("uncommon", false, 4, [0., 1.5, 0., 0., 0.]);
    check("normal", true, 0, [1.425, 0., 0., 0., 0.]);
    check("uncommon", true, 2, [0., 1.3965, 0.0285, 0., 0.]);
    // 2% 首次升级，后续各级继续升级 10%。封顶时剩余产量归入最高可用品质。
    check(
        "normal",
        true,
        4,
        [1.3965, 0.02565, 0.002565, 0.0002565, 0.0000285],
    );
    check(
        "uncommon",
        true,
        4,
        [0., 1.3965, 0.02565, 0.002565, 0.000285],
    );
}
