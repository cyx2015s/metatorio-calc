//! A catalog query keeps the original item, process, deposit and research
//! records. The display projection is optional and never used to plan.
use crate::{
    Document,
    catalog::*,
    mechanism::FamilyInfo,
    report::{IconKind, number},
};
use ecs_app::App;
use metatorio_browser::Lookup;
use metatorio_games::ReportView;
use serde::Serialize;

#[derive(Serialize)]
pub struct ItemMatch<'a> {
    #[serde(flatten)]
    pub equipment: EquipmentView<'a>,
    pub proliferator: Option<&'a Proliferator>,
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

pub struct Records;
impl metatorio_browser::Catalog for Records {
    type Document = Document;
    type Matches<'a> = Matches<'a>;
    fn kinds() -> Vec<&'static str> {
        vec!["item", "recipe", "fractionation", "vein", "technology"]
    }
    fn view(doc: &Document, records: &Matches<'_>) -> ReportView {
        records.view(doc)
    }
}

pub type CatalogBrowser = metatorio_browser::Browser<Records>;

fn browse(doc: &Document, input: Lookup) -> Result<Matches<'_>, String> {
    let catalog = doc.catalog();
    let w = catalog.world();
    let mut focus = input.search();
    for (e, r) in w.iter::<Item>() {
        focus.record(e, "item", &r.id.to_string(), &r.name);
    }
    for (e, r) in w.iter::<Recipe>() {
        focus.record(e, "recipe", &r.id.to_string(), &r.name);
    }
    for (e, r) in w.iter::<Fractionation>() {
        focus.record(e, "fractionation", &r.id.to_string(), &r.name);
    }
    for (e, r) in w.iter::<Vein>() {
        focus.record(e, "vein", &r.id.to_string(), &r.name);
    }
    for (e, r) in w.iter::<Technology>() {
        focus.record(e, "technology", &r.id.to_string(), &r.name);
    }
    if focus.has_context() {
        // These typed references have already been verified at catalog load.
        let grants = |e| {
            w.get::<UnlockedBy>(e)
                .into_iter()
                .flat_map(|u| &u.0)
                .map(|&id| catalog.technology_entity(id).expect("checked unlock"))
        };
        let item = |id| catalog.item_entity(id).expect("checked item");
        for (e, r) in w.iter::<Recipe>() {
            focus.activity(
                e,
                r.inputs.iter().chain(&r.outputs).map(|s| item(s.item)),
                grants(e),
            );
        }
        for (e, r) in w.iter::<Fractionation>() {
            focus.activity(e, [item(r.feed), item(r.product)], grants(e));
        }
        for (e, r) in w.iter::<Vein>() {
            focus.activity(e, [item(r.product)], std::iter::empty());
        }
    }
    let mut items = Vec::new();
    for (e, it) in focus.selected(w.iter::<Item>().map(|pair| (pair.0, pair))) {
        let construction = w.get::<BuiltBy>(e).map(|b| b.0.as_slice());
        items.push(ItemMatch {
            equipment: EquipmentView::inspect(w, e, it),
            proliferator: w.get(e),
            construction,
            equipment_unlocked: construction.map(|_| doc.context().equipment_unlocked(it.id)),
        });
    }
    Ok(Matches {
        items,
        recipes: focus.selected(w.iter::<Recipe>()),
        fractionation: focus.selected(w.iter::<Fractionation>()),
        veins: focus.selected(w.iter::<Vein>()),
        technologies: focus.selected(w.iter::<Technology>()),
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
        view.table_with_icons(
            "物品与设备",
            ["编号", "名称", "堆叠", "建造工艺"],
            &self.items,
            |it| {
                [
                    it.equipment.item.id.to_string(),
                    it.equipment.item.name.clone(),
                    it.equipment.item.stack.to_string(),
                    match it.equipment_unlocked {
                        None => "—",
                        _ if it.construction.is_some_and(|ids| ids.is_empty()) => "无直接制造工艺",
                        Some(true) => "可用",
                        Some(false) => "未解锁",
                    }
                    .to_owned(),
                ]
            },
            |it| doc.images.get(IconKind::Item, it.equipment.item.id),
        );
        let devices: Vec<_> = self
            .items
            .iter()
            .filter(|m| m.construction.is_some())
            .map(|m| &m.equipment)
            .collect();
        if !devices.is_empty() {
            view.table_with_icons(
                "设备接口与额定用电",
                [
                    "名称",
                    "直连口",
                    "分拣器位",
                    "附加接口",
                    "物流站",
                    "工作 / 待机",
                ],
                &devices,
                |it| {
                    let count = |get: fn(&Connections) -> u32| {
                        it.connections
                            .map_or_else(|| "—".to_owned(), |c| get(c).to_string())
                    };
                    let station = match it.station {
                        Some(s) if s.collector => "轨道采集",
                        Some(s) if s.vein_collector => "矿站",
                        Some(s) if s.stellar => "星际",
                        Some(_) => "行星内",
                        None => "—",
                    };
                    let load = match it.power {
                        None => "—".to_owned(),
                        Some(p) => match p.grid_kw() {
                            Some((run, idle)) => format!("{} / {} kW", number(run), number(idle)),
                            None if p.charger => "充电设施".to_owned(),
                            None => "非普通用电".to_owned(),
                        },
                    };
                    [
                        it.item.name.clone(),
                        count(|c| c.direct),
                        count(|c| c.inserters),
                        count(|c| c.attachments),
                        station.into(),
                        load,
                    ]
                },
                |it| doc.images.get(IconKind::Item, it.item.id),
            );
        }
        view.table_with_icons(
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
            |r| doc.images.get(IconKind::Recipe, r.id),
        );
        view.table_with_icons(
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
            |r| doc.images.get(IconKind::Recipe, r.id),
        );
        view.table_with_icons(
            "矿脉",
            ["编号", "名称", "产物"],
            &self.veins,
            |v| [v.id.to_string(), v.name.clone(), title(v.product)],
            |v| doc.images.get(IconKind::Vein, v.id),
        );
        view.table_with_icons(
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
            |t| doc.images.get(IconKind::Technology, t.id),
        );
        view
    }
}

pub fn install(app: &mut App) {
    CatalogBrowser::install(
        app,
        "按编号或名称查找物品、工艺、矿脉及解锁条件",
        "vanilla",
        "本地原型",
        browse,
    );
}
