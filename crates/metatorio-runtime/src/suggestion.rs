//! 供需编辑器的目录级建议。按目录品质序列匹配物品端口，未核对工厂品质上限、
//! 设备、科技、地表条件或品质加成。

use crate::{MechanicAction as Field, MechanicKind as Kind};
use metatorio_core::{
    Context, DualVar, IdWithQuality,
    expand::{recipe_ingredient_quality, recipe_output_quality},
};
use metatorio_data::{
    EntityComponent, FusionGeneratorComponent, FusionReactorComponent, ItemComponent,
    RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::{Ingredient, Product},
};
use serde::Serialize;

/// 目录中的候选机制。仅按名称匹配的物品建议在 note 中说明。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub kind: Kind,
    /// A typed initial selection, passed unchanged to the shared list command.
    pub initial: Field,
    pub name: String,
    /// "producer" = 产出该流；"consumer" = 消耗该流（作为原料）。
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 生成编辑器的供需建议。自动规划按可达性、地点和配置独立枚举。
///
/// 对物品/流体同时收集：
/// - producer：产出该流的配方 / 产出矿点
/// - consumer：把该流作为原料的配方
///
/// 其余能量类流沿用旧逻辑（只列生产者）。
pub fn suggest_for_flow(store: &PrototypeStore, flow: DualVar) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut push = |kind, name: &str, role: &str, field: fn(&str) -> Field| {
        out.push(Suggestion {
            kind,
            initial: field(name),
            name: name.to_string(),
            role: role.to_string(),
            note: None,
        });
    };
    let set_machine = |name: &str| Field::SetMachine(name.into());
    let set_recipe = |name: &str| Field::SetRecipe(name.into());
    let set_item = |name: &str| Field::SetItem(name.into());
    match flow {
        DualVar::VirtualScience(name) => push(Kind::VirtualScience, &name, "producer", set_item),
        DualVar::Item(item) => return item_suggestions(store, &item),
        DualVar::Fluid { name, .. } => {
            for record in store.group(PrototypeGroup::Entity) {
                if let Some(r) = record.component::<FusionReactorComponent>() {
                    if r.output_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push(Kind::FusionReactor, &record.name, "producer", set_machine);
                    }
                    if r.input_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push(Kind::FusionReactor, &record.name, "consumer", set_machine);
                    }
                }
                if let Some(g) = record.component::<FusionGeneratorComponent>() {
                    if g.output_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push(Kind::FusionGenerator, &record.name, "producer", set_machine);
                    }
                    if g.input_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push(Kind::FusionGenerator, &record.name, "consumer", set_machine);
                    }
                }
            }
            for record in store.group(PrototypeGroup::Recipe) {
                let Some(recipe) = record.component::<RecipeComponent>() else {
                    continue;
                };
                if recipe
                    .results
                    .iter()
                    .any(|product| matches!(product, Product::Fluid(p) if p.name == *name))
                {
                    push(Kind::Recipe, &record.name, "producer", set_recipe);
                }
                if recipe
                    .ingredients
                    .iter()
                    .any(|ingredient| matches!(ingredient, Ingredient::Fluid(p) if p.name == *name))
                {
                    push(Kind::Recipe, &record.name, "consumer", set_recipe);
                }
            }
        }
        DualVar::Electricity => {
            for record in store.group(PrototypeGroup::Entity) {
                if record.has("FusionGeneratorComponent") {
                    push(Kind::FusionGenerator, &record.name, "producer", set_machine);
                }
                if record.has("GeneratorComponent") || record.has("BurnerGeneratorComponent") {
                    push(Kind::Generator, &record.name, "producer", set_machine);
                }
            }
        }
        DualVar::ItemFuel { category, .. } | DualVar::ItemFuelSupply { category, .. } => {
            for record in store.group(PrototypeGroup::Item) {
                let Some(item) = record.component::<ItemComponent>() else {
                    continue;
                };
                if item.fuel_value().amount > 0.0
                    && category
                        .iter()
                        .any(|candidate| item.fuel_categories.contains(candidate))
                {
                    push(Kind::ItemFuel, &record.name, "producer", set_item);
                }
            }
        }
        _ => {}
    }
    out
}

fn item_suggestions(store: &PrototypeStore, item: &IdWithQuality) -> Vec<Suggestion> {
    let mut game = crate::solve::catalog_game(store);
    game.max_quality = game.qualities.len().saturating_sub(1);
    let ctx = Context::new(store, &game);
    let wanted = game
        .qualities
        .iter()
        .position(|quality| quality == &item.quality);
    let target = item.id.as_str();
    let mut out = Vec::new();
    for record in store.group(PrototypeGroup::Recipe) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        let products = recipe.results.iter().filter_map(|port| match port {
            Product::Item(p) if p.name == target => Some(p),
            _ => None,
        });
        out.extend(item_recipe(
            &game.qualities,
            wanted,
            &record.name,
            "producer",
            products,
            |p, base, level| {
                p.normalized_output().base > 0.0
                    && recipe_output_quality(&ctx, base, p, base) == level
            },
        ));
        let ingredients = recipe.ingredients.iter().filter_map(|port| match port {
            Ingredient::Item(i) if i.name == target => Some(i),
            _ => None,
        });
        out.extend(item_recipe(
            &game.qualities,
            wanted,
            &record.name,
            "consumer",
            ingredients,
            |i, base, level| i.amount > 0 && recipe_ingredient_quality(&ctx, base, i) == level,
        ));
    }
    for record in store.group(PrototypeGroup::Entity) {
        if record.type_ != "resource" {
            continue;
        }
        let Some(minable) = record
            .component::<EntityComponent>()
            .and_then(|entity| entity.minable())
        else {
            continue;
        };
        let yields_item = minable.result.as_deref() == Some(target)
            || minable
                .results
                .iter()
                .any(|product| matches!(product, Product::Item(p) if p.name == target));
        if yields_item {
            out.push(Suggestion {
                kind: Kind::Mining,
                initial: Field::SetResource(record.name.clone()),
                name: record.name.clone(),
                role: "producer".into(),
                note: Some("仅按物品名匹配。采矿产物的品质需结合矿机和插件配置核对。".into()),
            });
        }
    }
    out
}

// 同一物品可在同一侧出现多次。先试请求的等级，再按目录顺序找第一个匹配项。
// 只有名称匹配时保留普通配方作为起点，不能把它标成已匹配该品质。
fn item_recipe<T>(
    qualities: &[String],
    wanted: Option<usize>,
    name: &str,
    role: &str,
    ports: impl Iterator<Item = T> + Clone,
    matches: impl Fn(T, usize, usize) -> bool,
) -> Option<Suggestion> {
    ports.clone().next()?;
    let selected = wanted.and_then(|level| {
        std::iter::once(level)
            .chain((0..qualities.len()).filter(|&base| base != level))
            .find(|&base| ports.clone().any(|port| matches(port, base, level)))
    });
    Some(Suggestion {
        kind: Kind::Recipe,
        initial: Field::SetRecipe(IdWithQuality::new(name, &qualities[selected.unwrap_or(0)])),
        name: name.into(),
        role: role.into(),
        note: selected.is_none().then(|| {
            "仅按物品名匹配。按目录品质且不计品质加成，未找到满足该品质的配方等级。".into()
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{expand::recipe_port_flows, mechanic::RecipeMechanic};
    use serde_json::json;

    #[test]
    fn recipe_suggestions_match_each_physical_port_before_netting() {
        let store = PrototypeStore::load(&json!({
            "quality": {
                "normal": {"level": 0, "next": "middle"},
                "middle": {"level": 1, "next": "rare"},
                "rare": {"level": 2}
            },
            "assembling-machine": {"press": {
                "crafting_categories": ["crafting"], "crafting_speed": 1.0,
                "energy_usage": "1W", "energy_source": {"type": "void"}
            }},
            "item": {"gear": {"stack_size": 10}},
            "recipe": {
                "plain": {
                    "category": "crafting",
                    "ingredients": [{"type":"item","name":"gear","amount":1}],
                    "results": [{"type":"item","name":"gear","amount":1}]
                },
                "shift": {
                    "category": "crafting",
                    "ingredients": [{"type":"item","name":"gear","amount":1,"quality_change":1}],
                    "results": [{"type":"item","name":"gear","amount":1,"quality_change":-1,
                                 "affected_by_quality":false}]
                },
                "limited": {
                    "category": "crafting",
                    "ingredients": [{"type":"item","name":"gear","amount":1,"quality_max":"middle"}],
                    "results": [{"type":"item","name":"gear","amount":1,
                                 "quality_min":"middle","quality_max":"middle"}]
                },
                "multiple": {
                    "category": "crafting",
                    "ingredients": [{"type":"item","name":"gear","amount":1,"quality_change":-1},
                                    {"type":"item","name":"gear","amount":1}],
                    "results": [{"type":"item","name":"gear","amount":1,"quality_change":1},
                                {"type":"item","name":"gear","amount":1}]
                }
            }
        })).unwrap();
        let mut game = crate::solve::catalog_game(&store);
        assert_eq!(game.qualities, ["normal", "middle", "rare"]);
        game.max_quality = 2;
        let ctx = Context::new(&store, &game);
        for wanted in ["normal", "middle", "rare", "unknown"] {
            let flow = DualVar::Item(IdWithQuality::new("gear", wanted));
            let suggestions = suggest_for_flow(&store, flow.clone());
            assert_eq!(suggestions.len(), 8);
            for name in ["plain", "shift", "limited", "multiple"] {
                for role in ["producer", "consumer"] {
                    let actual = suggestions
                        .iter()
                        .find(|s| s.name == name && s.role == role)
                        .unwrap();
                    let expected = game
                        .qualities
                        .iter()
                        .filter(|level| {
                            let row = RecipeMechanic {
                                recipe: IdWithQuality::new(name, level.as_str()),
                                machine: "press".into(),
                                ..Default::default()
                            };
                            let (inputs, outputs) = recipe_port_flows(&row, &ctx).unwrap();
                            if role == "producer" {
                                outputs.get(&flow).is_some_and(|v| *v > 0.0)
                            } else {
                                inputs.get(&flow).is_some_and(|v| *v < 0.0)
                            }
                        })
                        .min_by_key(|level| level.as_str() != wanted);
                    assert_eq!(
                        actual.note.is_some(),
                        expected.is_none(),
                        "{name} {role} {wanted}"
                    );
                    let quality = expected.map(String::as_str).unwrap_or("normal");
                    assert_eq!(
                        actual.initial,
                        Field::SetRecipe(IdWithQuality::new(name, quality)),
                        "{name} {role} {wanted}"
                    );
                    if wanted == "middle" && name == "shift" {
                        assert_eq!(quality, if role == "producer" { "rare" } else { "normal" });
                    }
                }
            }
        }
    }

    #[test]
    fn without_quality_prototypes_only_plain_recipes_can_confirm_normal() {
        let store = PrototypeStore::load(&json!({
            "item": {"gear": {"stack_size": 10}},
            "resource": {"vein": {"minable": {"mining_time":1,"result":"gear"}}},
            "recipe": {"stamp": {"results": [{"type":"item","name":"gear","amount":1}]}}
        }))
        .unwrap();
        for level in ["normal", "rare"] {
            let choices =
                suggest_for_flow(&store, DualVar::Item(IdWithQuality::new("gear", level)));
            assert_eq!(choices.len(), 2);
            assert_eq!(choices[0].initial, Field::SetRecipe("stamp".into()));
            let json = serde_json::to_value(&choices[0]).unwrap();
            assert_eq!(json.get("note").is_some(), level != "normal");
            assert_eq!(choices[1].initial, Field::SetResource("vein".into()));
            assert!(choices[1].note.is_some());
        }
    }
}
