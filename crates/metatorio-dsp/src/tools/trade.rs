//! One item at a time. This editor can be replaced or removed independently
//! of the batch editor, prototype browser, projection or pricing.
use crate::{
    Document, GAME,
    catalog::Item,
    order::{Draft, RuleChange, Supply, Target, Update},
};
use ecs_app::App;
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Deliver,
    Buy,
    RemoveTarget,
    StopBuying,
    AllowSurplus,
    Exact,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trade {
    /// 物品编号
    pub item: String,
    pub action: Action,
    /// 设置交付时必填。设置外供时为新上限，留空表示不限量。
    pub per_second: Option<f64>,
    /// 设置外供时必填。零表示免费。
    pub unit_cost: Option<f64>,
}

pub struct Boundary;
impl Capability for Boundary {
    const GAME: &'static str = GAME;
    const ID: &'static str = "trade";
    type Provider = dyn Fn(&Document, &mut Draft, Trade) -> Result<(), String> + Send + Sync;
}

impl Editor<Document> for Boundary {
    type Change = Trade;
    fn schema(doc: &Document, _: Selected<'_, Self>) -> Result<Value, String> {
        let mut schema = schemars::schema_for!(Trade).to_value();
        let properties = &mut schema["properties"];
        let mut notes = BTreeMap::<i32, String>::new();
        for (_, t) in doc.project().world().iter::<Target>() {
            notes
                .entry(t.item)
                .or_default()
                .push_str(&format!(" · 交付 {}/s", t.per_second));
        }
        for (_, s) in doc.project().world().iter::<Supply>() {
            let n = notes.entry(s.item).or_default();
            n.push_str(&format!(" · 外供单价 {}", s.cost));
            if let Some(cap) = s.max_per_second {
                n.push_str(&format!(" · 限 {cap}/s"));
            }
        }
        for &id in &doc.project().rules().allow_surplus {
            notes.entry(id).or_default().push_str(" · 允许余量");
        }
        let mut choices = doc
            .catalog()
            .world()
            .iter::<Item>()
            .map(|(_, it)| it)
            .collect::<Vec<_>>();
        choices.sort_by_key(|it| (!notes.contains_key(&it.id), it.id));
        let options = choices
            .into_iter()
            .map(|it| {
                json!({"const":it.id.to_string(),
            "title":format!("{} · {}{}",it.name,it.id,notes.get(&it.id).map_or("",String::as_str))})
            })
            .collect::<Vec<_>>();
        properties["item"] = json!({"type":"string","title":"物品与当前设置","oneOf":options});
        let actions = [
            (Action::Deliver, "设置交付目标"),
            (Action::Buy, "设置外供价格及上限"),
            (Action::RemoveTarget, "移除交付目标"),
            (Action::StopBuying, "移除外供"),
            (Action::AllowSurplus, "允许产生余量"),
            (Action::Exact, "要求精确平衡"),
        ];
        let options = actions.map(|(a, title)| json!({"const":a,"title":title}));
        properties["action"] =
            json!({"type":"string","title":"操作","oneOf":options,"default":Action::Deliver});
        properties["per_second"]["title"] = json!("交付量或外供上限（个/秒）");
        properties["unit_cost"]["title"] = json!("外供单价");
        Ok(schema)
    }
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        change: Trade,
    ) -> Result<(), String> {
        (selected.provider)(doc, draft, change)
    }
}

fn edit(doc: &Document, draft: &mut Draft, trade: Trade) -> Result<(), String> {
    let id = trade
        .item
        .parse::<i32>()
        .map_err(|_| "需要有效的物品编号")?;
    doc.catalog().item(id)?;
    if !matches!(trade.action, Action::Buy) && trade.unit_cost.is_some() {
        return Err("只有设置外供时才能指定单价".into());
    }
    if !matches!(trade.action, Action::Deliver | Action::Buy) && trade.per_second.is_some() {
        return Err("只有设置外供或交付时才能指定速率".into());
    }
    match trade.action {
        Action::Deliver => draft.target(id, Some(trade.per_second.ok_or("请指定交付量")?)),
        Action::RemoveTarget => draft.target(id, None),
        Action::Buy => draft.supply(
            id,
            Some((trade.unit_cost.ok_or("请指定外供单价")?, trade.per_second)),
        ),
        Action::StopBuying => draft.supply(id, None),
        Action::AllowSurplus | Action::Exact => {
            let mut allow_surplus = draft.project().rules().allow_surplus.clone();
            if matches!(trade.action, Action::Exact) {
                allow_surplus.retain(|&item| item != id);
            } else if !allow_surplus.contains(&id) {
                allow_surplus.push(id);
            }
            draft.update_rules(RuleChange {
                allow_surplus: Update::Set(allow_surplus),
                ..Default::default()
            });
        }
    }
    Ok(())
}

pub fn service() -> Service {
    Service::editor::<Document, Boundary>(
        "交付与外供",
        "按物品设置需求、购买或余量，其他物品保持原样",
    )
}

pub fn install(app: &mut App) {
    app.provide::<Service>(service());
    app.provide::<Provider>(
        Provider::new::<Boundary>(
            "item",
            "按物品编辑",
            "查看现有单价、上限和目标并修改",
            Arc::new(edit),
        )
        .preferred(),
    );
}
