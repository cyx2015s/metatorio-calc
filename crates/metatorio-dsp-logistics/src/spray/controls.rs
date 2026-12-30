//! Optional document editor, using the same typed family settings as the
//! JSON reader. Display names and available devices come from this World.
use super::{ID, Mode, Settings, Transport};
use ecs_app::App;
use metatorio_dsp::{
    Document, GAME,
    catalog::{Belt, Coater, Item, MAX_CARGO_STACK, Proliferator},
    mechanism::{Mechanisms, machines},
    order::{Draft, RuleChange, Update},
    vanilla::Make,
};
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub struct SpraySettings;
impl Capability for SpraySettings {
    const GAME: &'static str = GAME;
    const ID: &'static str = "spray-settings";
    type Provider = dyn Fn(&Document, &mut Draft, Adjustment) -> Result<(), String> + Send + Sync;
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Adjustment {
    pub mode: Update<String>,
    pub coater: Update<String>,
    pub agent: Update<String>,
    pub belt: Update<String>,
    pub stack: Update<String>,
    pub self_spray: Update<bool>,
}

fn current(doc: &Document) -> Result<Option<Settings>, String> {
    doc.project()
        .rules()
        .parameters
        .get(ID)
        .map(|v| serde_json::from_value(v.clone()).map_err(|e| e.to_string()))
        .transpose()
}

fn menu(
    title: &str,
    entries: impl IntoIterator<Item = (String, String)>,
    value: Option<String>,
) -> Value {
    let options = entries
        .into_iter()
        .map(|(key, label)| json!({"const":key,"title":label}))
        .collect::<Vec<_>>();
    let mut schema = json!({"type":"string","title":title,"oneOf":options});
    if let Some(value) = value {
        schema["default"] = json!(value);
    }
    schema
}

impl Editor for SpraySettings {
    type Document = Document;
    type Change = Adjustment;

    fn schema(doc: &Document, _: Selected<'_, Self>) -> Result<Value, String> {
        let ctx = doc.context();
        let old = current(doc)?;
        let active = old.as_ref();
        let mode = match active.map(|s| s.modes.as_slice()) {
            None => "off",
            Some([Mode::Extra]) => "extra",
            Some([Mode::Speed]) => "speed",
            Some(_) => "both",
        };
        let mut coaters = vec![];
        let mut agents = std::collections::BTreeSet::new();
        for (id, spec) in machines::<Coater>(ctx) {
            coaters.push((id.to_string(), ctx.catalog.item(id)?.name.clone()));
            agents.extend(spec.agents.iter().copied());
        }
        let mut belts = ctx
            .catalog
            .world()
            .iter::<Belt>()
            .filter_map(|(entity, b)| {
                let item = ctx.catalog.world().get::<Item>(entity)?;
                ctx.equipment_unlocked(item.id).then(|| {
                    (
                        item.id.to_string(),
                        format!("{} · {} 货位/秒", item.name, b.cargo_per_second),
                    )
                })
            })
            .peekable();
        let unavailable = if let Err(reason) = ctx.basis::<Make>(Make::KIND) {
            Some(reason)
        } else if coaters.is_empty() {
            Some("当前目录和科技限制下没有可用喷涂机".into())
        } else if belts.peek().is_none() {
            Some("当前目录和科技限制下没有可用传送带".into())
        } else {
            None
        };
        let mut schema = schemars::schema_for!(Adjustment).to_value();
        let properties = &mut schema["properties"];
        let off = ("off".into(), "关闭自动喷涂".into());
        if let Some(reason) = unavailable {
            if active.is_none() {
                return Err(reason);
            }
            // An installed provider may retain settings that can no longer
            // be configured. Offer removal without declaring an empty oneOf.
            *properties = json!({"mode":menu(&reason, [off], Some(mode.into()))});
            return Ok(schema);
        }
        properties["mode"] = menu(
            "规划时允许",
            [
                off,
                ("both".into(), "加速和额外产出".into()),
                ("speed".into(), "仅加速".into()),
                ("extra".into(), "仅额外产出".into()),
            ],
            Some(mode.into()),
        );
        let chosen = active
            .map(|s| s.coater.to_string())
            .or_else(|| (coaters.len() == 1).then(|| coaters[0].0.clone()));
        properties["coater"] = menu("喷涂设备", coaters, chosen);
        let mut options = vec![("all".into(), "使用所选喷涂机的全部兼容增产剂".into())];
        for id in agents {
            let a = ctx
                .catalog
                .item_component::<Proliferator>(id)
                .expect("checked agent");
            options.push((
                id.to_string(),
                format!(
                    "{} · {} 点 · {} 次",
                    ctx.catalog.item(id)?.name,
                    a.points,
                    a.charges
                ),
            ));
        }
        // The document stores a concrete ordered list. "all" is a command
        // evaluated against the newly selected coater, never a saved value.
        let chosen = active.map(|s| {
            if let [id] = s.agents.as_slice() {
                return id.to_string();
            }
            let names = s
                .agents
                .iter()
                .filter_map(|&id| ctx.catalog.item(id).ok())
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            options.push(("current".into(), format!("保留当前组合 · {names}")));
            "current".into()
        });
        properties["agent"] = menu("增产剂", options, chosen);
        properties["belt"] = menu(
            "通过喷涂机的传送带",
            belts,
            active.map(|s| s.transport.belt.to_string()),
        );
        properties["stack"] = menu(
            "每个货位的件数（假设可堆叠）",
            (1..=MAX_CARGO_STACK).map(|k| (k.to_string(), k.to_string())),
            Some(active.map_or(1, |s| s.transport.stack).to_string()),
        );
        properties["self_spray"] = json!({"type":"boolean","title":"增产剂也要喷涂（需启动库存）","default":active.is_some_and(|s|s.self_spray)});
        Ok(schema)
    }
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        change: Adjustment,
    ) -> Result<(), String> {
        (selected.provider)(doc, draft, change)
    }
}

fn id(value: &str) -> Result<i32, String> {
    value.parse().map_err(|_| format!("物品编号无效 {value}"))
}

fn change(doc: &Document, draft: &mut Draft, a: Adjustment) -> Result<(), String> {
    use Update::{Keep, Set};
    let old = current(doc)?;
    let previous = old.as_ref();
    let value = if matches!(&a.mode,Set(v) if v=="off") {
        if !matches!(
            (&a.coater, &a.agent, &a.belt, &a.stack, &a.self_spray),
            (Keep, Keep, Keep, Keep, Keep)
        ) {
            return Err("关闭喷涂时不能同时设置设备或耗材".into());
        }
        Value::Null
    } else {
        let modes = match a.mode {
            Keep => previous.ok_or("请先选择喷涂模式")?.modes.clone(),
            Set(m) => match m.as_str() {
                "both" => vec![Mode::Speed, Mode::Extra],
                "extra" => vec![Mode::Extra],
                "speed" => vec![Mode::Speed],
                _ => return Err("未知喷涂模式".into()),
            },
        };
        let coater = match a.coater {
            Set(v) => id(&v)?,
            Keep => match previous {
                Some(s) => s.coater,
                None => {
                    let mut choices = machines::<Coater>(doc.context());
                    let Some((only, _)) = choices.next() else {
                        return Err("没有可用喷涂机".into());
                    };
                    if choices.next().is_some() {
                        return Err("请选择喷涂设备".into());
                    }
                    only
                }
            },
        };
        let agents = match a.agent {
            Keep => previous.ok_or("请选择增产剂")?.agents.clone(),
            Set(v) if v == "current" => previous.ok_or("未指定增产剂组合")?.agents.clone(),
            Set(v) if v == "all" => doc
                .catalog()
                .item_component::<Coater>(coater)
                .ok_or("未知喷涂机")?
                .agents
                .clone(),
            Set(v) => vec![id(&v)?],
        };
        let belt = match a.belt {
            Keep => previous.ok_or("请选择传送带")?.transport.belt,
            Set(v) => id(&v)?,
        };
        let stack = match a.stack {
            Keep => previous.map_or(1, |s| s.transport.stack),
            Set(v) => v.parse().map_err(|_| "无效堆叠数")?,
        };
        let self_spray = match a.self_spray {
            Keep => previous.is_some_and(|s| s.self_spray),
            Set(v) => v,
        };
        serde_json::to_value(Settings {
            coater,
            transport: Transport { belt, stack },
            agents,
            modes,
            self_spray,
        })
        .map_err(|e| e.to_string())?
    };
    draft.update_rules(RuleChange {
        parameters: [(ID.to_owned(), value)].into(),
        ..Default::default()
    });
    Ok(())
}

pub fn install(app: &mut App) {
    app.provide::<Service>(Service::editor::<SpraySettings>(
        "自动喷涂","选择可用增产剂、设备和运行模式。自动规划仍可使用普通产线，耗材需自产或外供。关闭不会删除已采纳的产线。")
        .requires_provider::<Mechanisms>(ID)
        .requires_provider::<Mechanisms>(Make::KIND));
    app.provide::<Provider>(
        Provider::new::<SpraySettings>(
            "belt",
            "喷涂选择",
            "按当前设施和可用传送带配置",
            Arc::new(change),
        )
        .preferred(),
    );
}
