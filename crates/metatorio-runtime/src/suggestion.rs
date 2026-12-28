//! 供需编辑器的目录级建议。核对品质、燃料类别和温度端口，未核对工厂品质上限、
//! 配方所用机器、科技、地表条件或最终供需平衡。

use crate::{MechanicAction as Field, MechanicKind as Kind};
use metatorio_core::{
    Context, DualVar, IdWithQuality,
    expand::{item_fuel_supply, recipe_ingredient_quality, recipe_output_quality},
};
use metatorio_data::{
    EntityComponent, ItemComponent, RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::{Ingredient, Product},
};
use serde::Serialize;

mod ports;

#[cfg(test)]
mod port_tests;

pub struct Recommendations;

impl metatorio_games::Capability for Recommendations {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "recommend";
    type Provider =
        dyn Fn(&PrototypeStore, DualVar) -> Result<Vec<Suggestion>, String> + Send + Sync;
}

impl metatorio_games::Operation for Recommendations {
    type Document = crate::factorio::Project;
    type Input = DualVar;
    fn invoke<'a>(
        document: &'a Self::Document,
        recommend: metatorio_games::Selected<'a, Self>,
        flow: DualVar,
    ) -> Result<impl Serialize + 'a, String> {
        Ok(document.answer((recommend.provider)(document.store(), flow)?))
    }
}

pub(crate) fn install_services(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::command::<Recommendations>(
        "供需推荐",
        "按指定目录中的流查找生产和消耗机制，不修改工厂",
    ));
}

pub(crate) fn install_providers(app: &mut ecs_app::App) {
    use metatorio_games::Provider;
    app.provide::<Provider>(
        Provider::new::<Recommendations>(
            "catalog",
            "原型端口",
            "按物品品质和流体端口筛选目录候选，不判断工厂可达性",
            std::sync::Arc::new(|store, flow| Ok(suggest_for_flow(store, flow))),
        )
        .preferred(),
    );
}

/// 目录中的候选机制。仅按名称匹配或需要额外编辑、降温时在 note 中说明。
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
/// 物品和流体按两侧端口分别收集，能量只列生产者。
pub fn suggest_for_flow(store: &PrototypeStore, flow: DualVar) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut push_item = |kind, name: &str| {
        out.push(Suggestion {
            kind,
            initial: Field::SetItem(name.into()),
            name: name.to_string(),
            role: "producer".into(),
            note: None,
        });
    };
    match flow {
        DualVar::VirtualScience(name) => push_item(Kind::VirtualScience, &name),
        DualVar::Item(item) => return item_suggestions(store, &item),
        DualVar::Fluid { .. } | DualVar::Electricity => return ports::suggest(store, &flow),
        DualVar::ItemFuel { .. } | DualVar::ItemFuelSupply { .. } => {
            for record in store.group(PrototypeGroup::Item) {
                // Supply rows have exact identities. Only a burner demand
                // can be matched through the one-way compatibility link.
                if let Some((supply, _)) = record
                    .component::<ItemComponent>()
                    .and_then(item_fuel_supply)
                    && (supply == flow || supply.supplies_burner(&flow))
                {
                    push_item(Kind::ItemFuel, &record.name);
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
        if record.recipe_inlets().is_err() {
            continue;
        }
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
