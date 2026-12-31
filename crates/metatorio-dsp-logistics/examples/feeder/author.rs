//! Standalone authoring plugin. A compiler and an interpreter have separate
//! lifetimes. The former may disappear after writing a preview, the latter
//! must be active every time an order using the constraint is opened.
#[path = "native.rs"]
mod native;
use ecs_app::App;
use metatorio_dsp::{
    Document, GAME,
    catalog::{Belt, Item},
    constraint::{Constraints, Definition},
    mechanism::Capacity,
    order::Change,
    tools::parameters::Parameters,
};
use metatorio_dsp_logistics::{
    Transport,
    policy::{Feed, PROVIDER, VERSION},
};
use metatorio_forms::linked::{Compilers, ProfileOption};
use metatorio_games::{Capability, Editable, Operation, Provider, ReportView, Selected, Service};
use metatorio_lua::form::Program;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, path::Path, sync::Arc};

type Choices = BTreeMap<String, String>;

/// Reproducible input for this tool. No paths or executable instructions.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    item: i32,
    compilers: Choices,
    values: Choices,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    /// 新建或重编译一条共享进料限制。
    id: String,
    /// 计入所有工艺同种物料的进料口，包含循环和不同喷涂状态。
    item: i32,
    /// 只填要改动的字段，键与值使用预览返回的字符串。
    #[serde(default)]
    values: Choices,
}

#[derive(Serialize)]
struct Preview {
    fields: Vec<ProfileOption>,
    capacity: Capacity,
    change: Change,
}

fn compile(
    doc: &Document,
    registry: &Compilers,
    item: i32,
    values: Choices,
) -> Result<(Vec<ProfileOption>, Definition), String> {
    let ctx = doc.context();
    ctx.catalog.item(item)?;
    let mut belts = Vec::new();
    for (entity, b) in ctx.catalog.world().iter::<Belt>() {
        let belt = ctx
            .catalog
            .world()
            .get::<Item>(entity)
            .ok_or("传送带缺少对应物品")?;
        if ctx.equipment_unlocked(belt.id) {
            belts.push((b.cargo_per_second, belt));
        }
    }
    if belts.is_empty() {
        return Err("没有已解锁的传送带".into());
    }
    belts.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let options: Vec<_> = belts
        .into_iter()
        .map(|(_, b)| json!({"value":b.id.to_string(),"label":b.name}))
        .collect();
    let sources = BTreeMap::from([
        ("route".into(), json!({"belts":options})),
        ("allowance".into(), json!({"item":item})),
    ]);
    let lookup = |table: &str, id: &str| {
        if table != "belt-per-second" {
            return Err(format!("不支持 {table}"));
        }
        let belt = id.parse::<i32>().map_err(|e| e.to_string())?;
        Ok(json!(Transport { belt, stack: 1 }.capacity(ctx)?))
    };
    // The downstream provider can allocate capacity, never overwrite
    // the equipment chosen upstream or redirect the user's material.
    #[derive(Deserialize)]
    struct Route {
        belt: i32,
        lanes: u32,
    }
    #[derive(Deserialize)]
    struct Allowance {
        maximum_per_second: f64,
    }
    let mut route = None;
    let mut allowance = None;
    let fields = registry.compile(
        sources,
        std::convert::identity,
        &lookup,
        values
            .into_iter()
            .map(|(id, value)| metatorio_forms::Change { id, value })
            .collect(),
        |id, output| match id {
            "route" => {
                route = Some(metatorio_json::from_record::<Route>(output)?);
                Ok(())
            }
            "allowance" => {
                allowance = Some(metatorio_json::from_record::<Allowance>(output)?);
                Ok(())
            }
            _ => Err(format!("{id} 返回了无法处理的内容")),
        },
    )?;
    let Route { belt, lanes } = route.ok_or("缺少传送带配置")?;
    let Allowance { maximum_per_second } = allowance.ok_or("缺少进料约束")?;
    let feed = Feed {
        item,
        belt,
        lanes,
        maximum_per_second,
    };
    let authored = Record {
        item,
        compilers: revisions(registry)?,
        values: fields
            .iter()
            .map(|f| (f.field.id.clone(), f.field.value.clone()))
            .collect(),
    };
    let definition = Definition {
        provider: PROVIDER.into(),
        version: VERSION,
        data: serde_json::to_value(feed).map_err(|e| e.to_string())?,
        authoring: Some(serde_json::to_value(authored).map_err(|e| e.to_string())?),
    };
    Ok((fields, definition))
}

fn revisions(registry: &Compilers) -> Result<Choices, String> {
    ["route", "allowance"]
        .into_iter()
        .map(|id| {
            let compiler = registry
                .get(id)
                .ok_or_else(|| format!("缺少 {id} 编译器"))?;
            Ok((id.into(), compiler.revision().into()))
        })
        .collect()
}

fn preview(doc: &Document, registry: &Compilers, req: Request) -> Result<(Preview, bool), String> {
    let Request { id, item, values } = req;
    let mut saved = Choices::new();
    if let Some(active) = doc.project().constraint(&id) {
        let original = active
            .authoring
            .clone()
            .ok_or("该约束未记录原始选择，不能重编译")?;
        let prior: Record = metatorio_json::from_record(original)?;
        if active.provider != PROVIDER || active.version != VERSION || prior.item != item {
            return Err("约束编号已被其他规则或物品使用".into());
        }
        if prior.compilers != revisions(registry)? {
            return Err("编译器版本已改变，原冻结约束仍可参与求解".into());
        }
        // Replay before applying any override, even if it would mask the
        // changed quantity. Never silently repair edited or stale provenance.
        saved = prior.values;
        if compile(doc, registry, item, saved.clone())?.1 != *active {
            return Err("重放结果与冻结约束不一致".into());
        }
    }
    saved.extend(values);
    let (fields, definition) = compile(doc, registry, item, saved)?;
    let owner = definition.owner();
    let change = || Change {
        constraints: BTreeMap::from([(id.clone(), Some(definition.clone()))]),
        ..Default::default()
    };
    // Use the same pinned interpreter and World checks as the actual edit.
    // The preview is not an authorization to solve in a different host.
    let proposed = doc.propose(|draft| {
        draft.apply(change());
        Ok(())
    })?;
    let capacity = proposed
        .as_ref()
        .unwrap_or(doc)
        .candidates(false)?
        .capacities
        .into_iter()
        .find_map(|(key, capacity)| (key.owner == owner && key.key == id).then_some(capacity))
        .ok_or("工程未生成指定额度")?;
    Ok((
        Preview {
            fields,
            capacity,
            change: change(),
        },
        proposed.is_some(),
    ))
}

struct PlanFeed;
impl Capability for PlanFeed {
    const GAME: &'static str = GAME;
    const ID: &'static str = "author-feed";
    type Provider = Compilers;
}
impl Operation for PlanFeed {
    type Document = Document;
    type Input = Request;

    fn invoke<'a>(
        doc: &'a Document,
        selected: Selected<'a, Self>,
        input: Request,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let editor = selected.required::<Parameters>()?;
        let (output, changed) = preview(doc, selected.provider, input)?;
        Ok(metatorio_games::present(output, move |p| {
            let mut view = ReportView::default();
            view.fact(
                &p.capacity.label,
                format!("{} {}", p.capacity.maximum, p.capacity.unit),
            );
            view.table(
                "编译输入",
                ["字段", "名称", "取值", "单位或选项"],
                &p.fields,
                |f| {
                    [
                        f.field.id.clone(),
                        f.field.label.clone(),
                        f.field.value.clone(),
                        match &f.field.kind {
                            metatorio_forms::FieldKind::Number { unit } => unit.clone(),
                            metatorio_forms::FieldKind::Choice { options } => options
                                .iter()
                                .map(|o| format!("{} · {}", o.value, o.label))
                                .collect::<Vec<_>>()
                                .join("，"),
                        },
                    ]
                },
            );
            view.notes
                .push("未堆叠参考带的合计进料预算，逐次计入回流。未验证物理布线。".into());
            if changed {
                view.propose(editor, "应用进料额度", &p.change);
            } else {
                view.notes.push("现有额度与编译结果相同。".into());
            }
            view
        }))
    }
}

pub fn install(app: &mut App) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/feeder");
    let lua = Compilers::new([
        Program::linked(&root.join("allowance.json"), "dsp-feeder")?,
        Program::linked(&root.join("route.json"), "dsp-feeder")?,
    ])?;
    register(app, lua, native::compilers("1")?);
    Ok(())
}

fn register(app: &mut App, lua: Compilers, rust: Compilers) {
    app.provide::<Service>(
        Service::command::<PlanFeed>(
            "共享进料设置",
            "按传送带、并行数量和预留份额编译一个物品的总进料限制",
        )
        .requires::<Parameters>()
        .requires_provider::<Constraints>(PROVIDER),
    );
    app.provide::<Provider>(
        Provider::new::<PlanFeed>(
            "lua",
            "Lua 设置",
            "从两份独立脚本生成传送带选择和预留规则",
            Arc::new(lua),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<PlanFeed>(
        "native",
        "原生设置",
        "用独立 Rust 实现生成相同的进料限制",
        Arc::new(rust),
    ));
}
