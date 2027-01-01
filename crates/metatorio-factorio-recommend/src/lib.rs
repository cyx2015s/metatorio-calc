//! 供需编辑器的目录级建议。核对品质、燃料类别和温度端口，未核对工厂品质上限、
//! 配方所用机器、科技、地表条件或最终供需平衡。

use metatorio_core::{
    Context, DualVar, IdWithQuality, Resource,
    dual_var::role as port,
    expand::{item_fuel_supply, recipe_ingredient_quality, recipe_output_quality},
};
use metatorio_data::{
    EntityComponent, ItemComponent, RecipeComponent, ResourceEntityComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::{Ingredient, Product},
};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{
    MechanicAction as Field, NewMechanic, Suggestion, Suggestions,
};

use metatorio_core::GameState;
use metatorio_core::mechanic::MechanicKind as Kind;
use metatorio_factorio_catalog::preset::{RecommendationSource, Recommender};
mod ports;

#[cfg(test)]
mod port_tests;

/// Recommend catalog choices and any installed project points made available by the caller.
pub fn install_provider<C: metatorio_games::Capability<Provider = Recommender>>(
    app: &mut ecs_app::App,
) {
    use metatorio_games::Provider;
    app.provide::<Provider>(
        Provider::new::<C>(
            "catalog",
            "原型端口",
            "按端口净流量匹配目录和工程绑定的工作点，不保证整条生产链可行",
            std::sync::Arc::new(visit_for_flow),
        )
        .preferred(),
    );
}

/// 获取完整的供需建议列表。只需部分结果时可直接使用 [visit_for_flow]。
pub fn suggest_for_flow(store: &PrototypeStore, flow: impl Into<Resource>) -> Vec<Suggestion> {
    let mut rows = Vec::new();
    catalog(store, &flow.into(), &mut |row| rows.push(row));
    rows
}

/// 先按目录顺序提供静态候选，再按工程中的地点、连接和温度提供具体工作点。
///
/// 物品和流体按两侧端口分别收集，能量只列生产者。已知确切回流量的工作点
/// 按净供需推荐，包含污染物。两侧相等时只报告回流，不能修复供给不足。
pub fn visit_for_flow(
    source: RecommendationSource<'_>,
    resource: Resource,
    out: &mut dyn Suggestions,
) -> Result<(), String> {
    catalog(source.store, &resource, out);
    if let Some(bound) = source.bindings {
        bound(&resource, &mut |key, binding| {
            ports::offer(key, &resource, binding, &mut Default::default(), out);
        })?;
    }
    Ok(())
}

fn catalog(store: &PrototypeStore, resource: &Resource, out: &mut dyn Suggestions) {
    // Stock devices operate in a single unqualified local inventory.
    if resource.dimensions.is_empty()
        && !resource
            .location
            .as_ref()
            .is_some_and(|p| p.custom_id().is_some())
    {
        native(store, &resource.flow, out);
    }
    ports::processes(store, resource, out);
}

fn native(store: &PrototypeStore, flow: &DualVar, out: &mut dyn Suggestions) {
    let emit = &mut |row| out.push(row);
    let item = |kind, name: &str| Suggestion {
        host: None,
        matched_end: None,
        preset: NewMechanic::new(kind).with(Field::Select(SelectionEdit::Item(name.into()))),
        name: name.to_string(),
        role: "producer".into(),
        note: None,
    };
    if let Some(port::VirtualScience(name)) = flow.get::<port::VirtualScience>() {
        emit(item(Kind::VirtualScience, name));
    } else if let Some(wanted) = flow.item_id() {
        item_suggestions(store, wanted, emit);
    } else if flow.is::<port::Fluid>() || flow.is::<port::Electricity>() {
        ports::suggest(store, flow, emit);
    } else if flow.is::<port::ItemFuel>() || flow.is::<port::ItemFuelSupply>() {
        for record in store.group(PrototypeGroup::Item) {
            // Supply rows have exact identities. Only a burner demand
            // can be matched through the one-way compatibility link.
            if let Some((supply, _)) = record
                .component::<ItemComponent>()
                .and_then(item_fuel_supply)
                && (&supply == flow || supply.supplies_burner(flow))
            {
                emit(item(Kind::ItemFuel, &record.name));
            }
        }
    }
}

fn item_suggestions(
    store: &PrototypeStore,
    item: &IdWithQuality,
    emit: &mut dyn FnMut(Suggestion),
) {
    let mut game = GameState::catalog(store);
    game.max_quality = game.qualities.len().saturating_sub(1);
    let ctx = Context::new(store, &game);
    let wanted = game
        .qualities
        .iter()
        .position(|quality| quality == &item.quality);
    let target = item.id.as_str();
    for record in store.group(PrototypeGroup::Recipe) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        if record.recipe_inlets().is_err() {
            continue;
        }
        let products = recipe.results.iter().filter_map(|port| match port {
            Product::Item(p) if p.name == target && port.has_output() => Some(p),
            _ => None,
        });
        if let Some(row) = item_recipe(
            &game.qualities,
            wanted,
            &record.name,
            "producer",
            products,
            |p, base, level| recipe_output_quality(&ctx, base, p, base) == level,
        ) {
            emit(row);
        }
        let ingredients = recipe.ingredients.iter().filter_map(|port| match port {
            Ingredient::Item(i) if i.name == target && i.amount > 0 => Some(i),
            _ => None,
        });
        if let Some(row) = item_recipe(
            &game.qualities,
            wanted,
            &record.name,
            "consumer",
            ingredients,
            |i, base, level| recipe_ingredient_quality(&ctx, base, i) == level,
        ) {
            emit(row);
        }
    }
    for record in store.group(PrototypeGroup::Entity) {
        if record.component::<ResourceEntityComponent>().is_none() {
            continue;
        }
        let Some(minable) = record
            .component::<EntityComponent>()
            .and_then(|entity| entity.minable())
        else {
            continue;
        };
        let yields_item = minable.mining_time > 0.
            && minable
                .results
                .iter()
                .any(|p| matches!(p, Product::Item(i) if i.name == target) && p.has_output());
        if yields_item {
            emit(Suggestion {
                host: None,
                matched_end: None,
                preset: NewMechanic::new(Kind::Mining)
                    .with(Field::Select(SelectionEdit::Resource(record.name.clone()))),
                name: record.name.clone(),
                role: "producer".into(),
                note: Some("仅按物品名匹配。采矿产物的品质需结合矿机和插件配置核对。".into()),
            });
        }
    }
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
        host: None,
        matched_end: None,
        preset: NewMechanic::new(Kind::Recipe).with(Field::Select(SelectionEdit::Recipe(
            IdWithQuality::new(name, &qualities[selected.unwrap_or(0)]),
        ))),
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
        let mut game = GameState::catalog(&store);
        assert_eq!(game.qualities, ["normal", "middle", "rare"]);
        game.max_quality = 2;
        let ctx = Context::new(&store, &game);
        for wanted in ["normal", "middle", "rare", "unknown"] {
            let flow = DualVar::item(IdWithQuality::new("gear", wanted));
            let suggestions = suggest_for_flow(&store, flow.clone());
            assert_eq!(suggestions.len(), 8);
            for pair in suggestions.chunks_exact(2) {
                assert_eq!(pair[0].name, pair[1].name);
                assert_eq!(pair[0].role, "producer");
                assert_eq!(pair[1].role, "consumer");
            }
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
                        actual.preset,
                        NewMechanic::new(Kind::Recipe).with(Field::Select(SelectionEdit::Recipe(
                            IdWithQuality::new(name, quality)
                        ))),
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
            "resource": {
                "vein": {"minable": {"mining_time":1,"result":"gear"}},
                "empty": {"minable": {"mining_time":1,"result":"gear","results":[]}},
                "dead": {"minable": {"mining_time":1,"result":"gear","count":0}}
            },
            "recipe": {
                "stamp": {"results": [{"type":"item","name":"gear","amount":1}]},
                "impossible": {"results": [{"type":"item","name":"gear","amount":10,"probability":0}]}
            }
        }))
        .unwrap();
        for level in ["normal", "rare"] {
            let choices =
                suggest_for_flow(&store, DualVar::item(IdWithQuality::new("gear", level)));
            assert_eq!(choices.len(), 2);
            assert_eq!(
                choices[0].preset,
                NewMechanic::new(Kind::Recipe)
                    .with(Field::Select(SelectionEdit::Recipe("stamp".into())))
            );
            let json = serde_json::to_value(&choices[0]).unwrap();
            assert_eq!(json.get("note").is_some(), level != "normal");
            assert_eq!(
                choices[1].preset,
                NewMechanic::new(Kind::Mining)
                    .with(Field::Select(SelectionEdit::Resource("vein".into())))
            );
            assert!(choices[1].note.is_some());
        }
    }
}
