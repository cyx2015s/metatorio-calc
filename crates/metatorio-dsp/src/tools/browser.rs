//! A catalog query keeps the original item, process, deposit and research
//! records. The display projection is optional and never used to plan.
use crate::{Document, GAME, catalog::*, mechanism::FamilyInfo, report::number};
use ecs_app::App;
use metatorio_games::{Capability, Operation, Provider, ReportView, Selected, Service, present};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    /// 按名称片段或编号查找物品、科技、工艺和矿脉
    #[serde(default)]
    pub query: String,
}

#[derive(Serialize)]
pub struct ItemMatch<'a> {
    pub item: &'a Item,
    pub assembler: Option<&'a Assembler>,
    pub miner: Option<&'a Miner>,
    pub power: Option<&'a Power>,
    pub belt: Option<&'a Belt>,
    pub fractionator: Option<&'a Fractionator>,
    pub proliferator: Option<&'a Proliferator>,
    pub coater: Option<&'a Coater>,
    pub exchanger: Option<&'a Exchanger>,
    pub connections: Option<&'a Connections>,
    pub construction: Option<&'a [i32]>,
    pub equipment_unlocked: Option<bool>,
}

#[derive(Serialize)]
pub struct Matches<'a> {
    pub items: Vec<ItemMatch<'a>>,
    pub recipes: Vec<&'a Recipe>,
    pub fractionation: Vec<&'a Fractionation>,
    pub veins: Vec<&'a Vein>,
    pub technologies: Vec<&'a Technology>,
    pub mechanisms: Vec<FamilyInfo>,
}

pub struct CatalogBrowser;
impl Capability for CatalogBrowser {
    const GAME: &'static str = GAME;
    const ID: &'static str = "catalog";
    type Provider =
        dyn for<'a> Fn(&'a Document, Lookup) -> Result<Matches<'a>, String> + Send + Sync;
}
impl Operation for CatalogBrowser {
    type Document = Document;
    type Input = Lookup;
    fn invoke<'a>(
        doc: &'a Document,
        selected: Selected<'a, Self>,
        input: Lookup,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let results = (selected.provider)(doc, input)?;
        Ok(present(results, |r| r.view(doc)))
    }
}

fn browse(doc: &Document, input: Lookup) -> Result<Matches<'_>, String> {
    let w = doc.catalog().world();
    let q = input.query.trim().to_lowercase();
    let matches = |id: i32, name: &str| {
        q.is_empty() || id.to_string() == q || name.to_lowercase().contains(&q)
    };
    let mut items = Vec::new();
    let mut found = BTreeSet::new();
    let mut methods = BTreeSet::new();
    for (e, it) in w.iter::<Item>().filter(|(_, i)| matches(i.id, &i.name)) {
        found.insert(it.id);
        let construction = w.get::<BuiltBy>(e).map(|b| b.0.as_slice());
        items.push(ItemMatch {
            item: it,
            assembler: w.get(e),
            miner: w.get(e),
            power: w.get(e),
            belt: w.get(e),
            fractionator: w.get(e),
            proliferator: w.get(e),
            coater: w.get(e),
            exchanger: w.get(e),
            connections: w.get(e),
            construction,
            equipment_unlocked: construction.map(|_| doc.context().equipment_unlocked(it.id)),
        });
    }
    for (_, t) in w
        .iter::<Technology>()
        .filter(|(_, t)| matches(t.id, &t.name))
    {
        methods.extend(t.unlocks.iter().copied());
    }
    let recipes: Vec<_> = w
        .iter::<Recipe>()
        .map(|(_, r)| r)
        .filter(|r| {
            methods.contains(&r.id)
                || matches(r.id, &r.name)
                || r.inputs
                    .iter()
                    .chain(&r.outputs)
                    .any(|s| found.contains(&s.item))
        })
        .collect();
    let fractionation: Vec<_> = w
        .iter::<Fractionation>()
        .map(|(_, r)| r)
        .filter(|r| {
            methods.contains(&r.id)
                || matches(r.id, &r.name)
                || found.contains(&r.feed)
                || found.contains(&r.product)
        })
        .collect();
    let veins = w
        .iter::<Vein>()
        .map(|(_, v)| v)
        .filter(|v| matches(v.id, &v.name) || found.contains(&v.product))
        .collect();
    methods.extend(recipes.iter().map(|r| r.id));
    methods.extend(fractionation.iter().map(|r| r.id));
    let technologies = w
        .iter::<Technology>()
        .map(|(_, t)| t)
        .filter(|t| matches(t.id, &t.name) || t.unlocks.iter().any(|id| methods.contains(id)))
        .collect();
    Ok(Matches {
        items,
        recipes,
        fractionation,
        veins,
        technologies,
        mechanisms: doc.mechanisms(),
    })
}

impl Matches<'_> {
    fn view(&self, doc: &Document) -> ReportView {
        let mut view = ReportView::default();
        let c = doc.catalog();
        let progress = doc.context();
        let title = |id| {
            c.item(id)
                .map_or_else(|_| id.to_string(), |it| it.name.clone())
        };
        let stacks = |o: &[Stack]| {
            o.iter()
                .map(|s| format!("{} × {}", title(s.item), s.units))
                .collect::<Vec<_>>()
                .join(" + ")
        };
        let research = |method| {
            let label = c.process::<UnlockedBy>(method).map_or_else(
                || "初始".into(),
                |g| {
                    g.0.iter()
                        .map(|&id| {
                            c.technology(id)
                                .map_or_else(|_| id.to_string(), |t| format!("{} · {id}", t.name))
                        })
                        .collect::<Vec<_>>()
                        .join(" / ")
                },
            );
            if !progress.researched(method) {
                format!("未解锁 · {label}")
            } else if !progress.permits_process(method) {
                format!("已排除 · {label}")
            } else {
                label
            }
        };
        view.fact("物品", self.items.len());
        view.fact("定时制造", self.recipes.len());
        view.fact("分馏", self.fractionation.len());
        view.fact("相关科技", self.technologies.len());
        view.table(
            "物品与设备",
            ["编号", "名称", "堆叠", "设备解锁"],
            &self.items,
            |it| {
                [
                    it.item.id.to_string(),
                    it.item.name.clone(),
                    it.item.stack.to_string(),
                    match it.equipment_unlocked {
                        None => "—",
                        Some(true) => "可用",
                        Some(false) => "未解锁",
                    }
                    .to_owned(),
                ]
            },
        );
        view.table(
            "制造工艺",
            ["编号", "名称", "原料", "产物", "基础秒数", "科技条件"],
            &self.recipes,
            |r| {
                [
                    r.id.to_string(),
                    r.name.clone(),
                    stacks(&r.inputs),
                    stacks(&r.outputs),
                    number(f64::from(r.ticks) / TICKS_PER_SECOND),
                    research(r.id),
                ]
            },
        );
        view.table(
            "分馏回路",
            ["编号", "进料", "产物", "单次成功率", "科技条件"],
            &self.fractionation,
            |r| {
                [
                    r.id.to_string(),
                    title(r.feed),
                    title(r.product),
                    format!("{}/{}", r.successes, r.trials),
                    research(r.id),
                ]
            },
        );
        view.table("矿脉", ["编号", "名称", "产物"], &self.veins, |v| {
            [v.id.to_string(), v.name.clone(), title(v.product)]
        });
        view.table(
            "科技",
            ["编号", "名称", "解锁工艺", "工程进度"],
            &self.technologies,
            |t| {
                let status = if t.obsolete || !t.published {
                    "不可用"
                } else if let Some(ids) = &doc.project().rules().researched {
                    if ids.contains(&t.id) {
                        "已研究"
                    } else {
                        "未研究"
                    }
                } else {
                    "未限定"
                };
                [
                    t.id.to_string(),
                    t.name.clone(),
                    t.unlocks
                        .iter()
                        .map(i32::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                    status.into(),
                ]
            },
        );
        view
    }
}

pub fn service() -> Service {
    Service::command::<CatalogBrowser>(
        "原型查询",
        "按名称或编号查找工艺、设备、矿脉、解锁科技和扩展参数",
    )
}

pub fn install(app: &mut App) {
    app.provide::<Service>(service());
    app.provide::<Provider>(
        Provider::new::<CatalogBrowser>(
            "vanilla",
            "本地原型",
            "查询当前加载的原版配套数据",
            Arc::new(browse),
        )
        .preferred(),
    );
}
