//! Edit the actual order. A change to an item replaces that row in place.
//! The UI never merges an export, edits a solution or fabricates a supply.
use crate::{
    Document, GAME,
    catalog::{Extraction, Item, Miner, Vein},
    model::{Gap, Solve},
    order::{Coverage, Deposit, Draft, Line, Replay, RuleChange, Site, Supply, Target, Update},
    report::IconKind,
};
use ecs_app::App;
use metatorio_games::{
    Capability, Editor, Provider, Selected, Service,
    worksheet::{
        RowEdit, SheetChoice, SheetField as Field, SheetGroup, SheetHint, SheetProblem, SheetRow,
        SolvePreset, Worksheet, WorksheetEditor,
    },
};
use std::{
    cell::LazyCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod access;

fn prototype_choice(
    doc: &Document,
    kind: IconKind,
    id: i32,
    title: impl Into<String>,
) -> SheetChoice {
    SheetChoice {
        value: id.to_string(),
        title: title.into(),
        icon: doc.images.get(kind, id),
    }
}

pub struct Planning;
pub trait Planner: Send + Sync {
    fn sheet(&self, doc: &Document) -> Result<Worksheet, String>;
    fn edit(&self, doc: &Document, draft: &mut Draft, edits: Vec<RowEdit>) -> Result<(), String>;

    /// A replacement worksheet owns its own addresses and interaction model.
    fn suggest(&self, _: &Document, _: bool, _: &Gap) -> Result<Vec<SheetHint>, String> {
        Ok(Vec::new())
    }
}
impl Capability for Planning {
    const GAME: &'static str = GAME;
    const ID: &'static str = "worksheet";
    type Provider = dyn Planner;
}
impl Editor<Document> for Planning {
    type Change = Vec<RowEdit>;
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        change: Vec<RowEdit>,
    ) -> Result<(), String> {
        selected.provider.edit(doc, draft, change)
    }
}
impl WorksheetEditor<Document> for Planning {
    fn solve<'a>(
        doc: &'a Document,
        selected: Selected<'a, Self>,
        input: Solve,
    ) -> Result<impl metatorio_games::Response + 'a, SheetProblem> {
        let automatic = input.automatic;
        doc.solve_report(input).map_err(|failure| {
            let mut problem = SheetProblem::from(failure.message);
            if let Some(gap) = failure.gap {
                match selected.provider.suggest(doc, automatic, &gap) {
                    Ok(hints) => problem.hints = hints,
                    Err(reason) => problem
                        .message
                        .push_str(&format!("\n无法定位相关设置。{reason}")),
                }
            }
            problem
        })
    }

    fn worksheet(doc: &Document, selected: Selected<'_, Self>) -> Result<Worksheet, String> {
        selected.provider.sheet(doc)
    }
}
pub fn install(app: &mut App) {
    app.provide::<Service>(Service::worksheet::<Document, Planning>(
        "生产规划",
        "修改需求或可用资源，实时检查生产方案",
    ));
    app.provide::<Provider>(
        Provider::new::<Planning>(
            "order",
            "生产订单",
            "目标、外供、联产、采集条件、机型与科技限制",
            Arc::new(Order),
        )
        .preferred(),
    );
}

fn row<const N: usize>(
    id: impl ToString,
    values: [(&str, String); N],
    removable: bool,
) -> SheetRow {
    SheetRow {
        id: id.to_string(),
        values: values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        removable,
        ..Default::default()
    }
}
fn opt(n: Option<impl ToString>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

struct Order;
const SUPPLIES: &str = "supplies";

impl Planner for Order {
    fn suggest(
        &self,
        doc: &Document,
        automatic: bool,
        gap: &Gap,
    ) -> Result<Vec<SheetHint>, String> {
        let mut hints = doc.context().settings_hints(automatic, gap)?;
        // External supply is an uncoated item. Never erase proliferator points
        // when suggesting a source, or invent a replacement price or limit.
        if let Gap::Material {
            material,
            purchase_limit,
            ..
        } = gap
            && material.points == 0
        {
            let item = material.item.to_string();
            let name = material.label(doc.catalog())?;
            hints.push(if purchase_limit.is_some() {
                SheetHint::reveal(format!("查看{name}的外供上限"), SUPPLIES, item)
            } else {
                SheetHint::insert(
                    format!("添加{name}外供…"),
                    SUPPLIES,
                    BTreeMap::from([("item".into(), item)]),
                )
            });
        }
        Ok(hints)
    }

    fn sheet(&self, doc: &Document) -> Result<Worksheet, String> {
        let world = doc.project().world();
        let rules = doc.project().rules();
        let item_choices = access::choices(
            doc,
            IconKind::Item,
            doc.catalog()
                .world()
                .iter::<Item>()
                .map(|(_, i)| (i.id, i.name.as_str())),
        );
        let item = || Field::choice("item", "物品", "items", "");
        let multiple = world.iter::<Target>().nth(1).is_some();
        let mut lines = Vec::new();
        for (index, (entity, line)) in world.iter::<Line>().enumerate() {
            let replay = world
                .get::<Replay>(entity)
                .expect("published line was checked");
            let mut entry = row(index, [("max_machines", opt(line.max_machines))], true);
            entry.title = format!("#{} · {}", index + 1, replay.description(doc.catalog())?);
            lines.push(entry);
        }
        // A configured estimate requires consent even when its limit is zero.
        // Optional candidates alone must never opt the order into estimates.
        let (automatic, configured, consent) = match &doc.configured_estimates {
            None => (r#"{"automatic":true}"#, "{}", None),
            Some(reasons) => (
                r#"{"automatic":true,"allow_approximate":true}"#,
                r#"{"allow_approximate":true}"#,
                Some(format!(
                    "已有产线包含估算，须确认以下假设，即使产线已暂停。\n{reasons}"
                )),
            ),
        };
        let mut sheet = Worksheet {
            presets: vec![
                SolvePreset {
                    id: "auto".into(),
                    title: "自动规划".into(),
                    description: if rules.researched.is_none() && rules.machines.is_none() {
                        "全科技、全机型，保留已有产线上限。按运行负荷规划，不计设备建造用料。"
                            .into()
                    } else {
                        "按工程的科技和机型限制规划，保留已有产线上限，不计设备建造用料。".into()
                    },
                    input: automatic.into(),
                    consent: consent.as_ref().map(|notice| {
                        format!("自动规划还可选用其他估算工艺。只核算现有配置时，请切换到「已有产线」。\n{notice}")
                    }),
                },
                SolvePreset {
                    id: "configured".into(),
                    title: format!("已有产线 · {}", lines.len()),
                    description: "仅核算工程中已配置的产线与外供。".into(),
                    input: configured.into(),
                    consent,
                },
            ],
            lists: BTreeMap::from([("items".into(), item_choices)]),
            groups: vec![
                SheetGroup {
                    id: "targets".into(),
                    title: "生产目标".into(),
                    expanded: true,
                    fields: vec![item(), Field::number("rate", "交付量", "个/秒", "1", false)],
                    rows: world
                        .iter::<Target>()
                        .map(|(_, t)| {
                            row(
                                t.item,
                                [
                                    ("item", t.item.to_string()),
                                    ("rate", t.per_second.to_string()),
                                ],
                                multiple,
                            )
                        })
                        .collect(),
                    add: Some("添加目标".into()),
                    ..Default::default()
                },
                SheetGroup {
                    id: SUPPLIES.into(),
                    title: "外部供应".into(),
                    description: "仅列出的物品可以外购。上限留空表示不限量，单价为 0 表示免费。"
                        .into(),
                    fields: vec![
                        item(),
                        Field::number("cost", "单价", "每件", "1", false),
                        Field::number("limit", "上限", "个/秒", "", true),
                    ],
                    rows: world
                        .iter::<Supply>()
                        .map(|(_, s)| {
                            row(
                                s.item,
                                [
                                    ("item", s.item.to_string()),
                                    ("cost", s.cost.to_string()),
                                    ("limit", opt(s.max_per_second)),
                                ],
                                true,
                            )
                        })
                        .collect(),
                    add: Some("添加外供".into()),
                    ..Default::default()
                },
                SheetGroup {
                    title: "允许余量".into(),
                    description: "其余物品要求精确平衡。多出的联产物需要在游戏中持续消纳。".into(),
                    add: Some("允许其他物品有余量".into()),
                    ..access::members("surplus", item(), &rules.allow_surplus)
                },
                SheetGroup {
                    id: "rates".into(),
                    title: "采集与用电".into(),
                    description:
                        "采集倍率含科技加成。功率只计设备实际工作负荷，上限留空表示不限制。".into(),
                    fields: vec![
                        Field::number("speed", "采集速度", "倍", "1", false),
                        Field::number("power", "额定上限", "kW", "", true),
                        Field::number("cost", "功率成本", "每 kW", "0", false),
                    ],
                    rows: vec![row(
                        "rates",
                        [
                            ("speed", rules.mining_speed.to_string()),
                            ("power", opt(rules.max_rated_kw)),
                            ("cost", rules.cost_per_kw.to_string()),
                        ],
                        false,
                    )],
                    ..Default::default()
                },
            ],
        };
        access::append(doc, &mut sheet);
        sites(doc, &mut sheet)?;
        if !lines.is_empty() {
            sheet.groups.push(SheetGroup {
                id: "lines".into(),
                title: "已配置产线".into(),
                description: "包含手动配置和已采纳的产线。设备上限留空表示不限，填 0 暂停这条产线。移除配置后，自动规划仍可重新选用。".into(),
                fields: vec![Field::number("max_machines", "设备上限", "台", "", true)],
                rows: lines,
                ..Default::default()
            });
        }
        doc.context().append_settings(&mut sheet)?;
        Ok(sheet)
    }

    fn edit(&self, doc: &Document, draft: &mut Draft, edits: Vec<RowEdit>) -> Result<(), String> {
        // Every address was checked on this ticket. Resolve it in the same
        // snapshot even when another edit removes a row or reuses its key.
        let world = doc.project().world();
        let lines = LazyCell::new(|| world.iter::<Line>().map(|(e, _)| e).collect::<Vec<_>>());
        let mut new_sites = BTreeSet::new();
        let mut changes = RuleChange::default();
        let mut surplus = access::Members::default();
        let mut excluded = access::Members::default();
        let mut machines = access::Members::default();
        let mut researched = access::Members::default();

        for edit in edits {
            let (group, id, set) = edit.parts();
            match group {
                "targets" => {
                    let old = record_id(id)?.and_then(|item| {
                        world
                            .iter::<Target>()
                            .find_map(|(e, t)| (t.item == item).then_some(e))
                    });
                    let next = set
                        .map(|v| -> Result<_, String> {
                            Ok(Target {
                                item: number(v, "item")?,
                                per_second: number(v, "rate")?,
                            })
                        })
                        .transpose()?;
                    draft.write_row(old, next);
                }
                SUPPLIES => {
                    let old = record_id(id)?.and_then(|item| {
                        world
                            .iter::<Supply>()
                            .find_map(|(e, s)| (s.item == item).then_some(e))
                    });
                    let next = set
                        .map(|v| -> Result<_, String> {
                            Ok(Supply {
                                item: number(v, "item")?,
                                cost: number(v, "cost")?,
                                max_per_second: optional(v, "limit")?,
                            })
                        })
                        .transpose()?;
                    draft.write_row(old, next);
                }
                "access" => access::change_scope(
                    doc,
                    &mut changes,
                    id.ok_or("请选择清单")?,
                    set.and_then(|v| v.get("mode")).ok_or("请选择限制方式")?,
                )?,
                "surplus" => surplus.edit(id, set, "item")?,
                "exclude" => excluded.edit(id, set, "method")?,
                "machines" => machines.edit(id, set, "machine")?,
                "researched" => researched.edit(id, set, "technology")?,
                "rates" => {
                    let v = set.ok_or("不能移除采集与用电设置")?;
                    changes.mining_speed = Update::Set(number(v, "speed")?);
                    changes.max_rated_kw = Update::Set(optional(v, "power")?);
                    changes.cost_per_kw = Update::Set(number(v, "cost")?);
                }
                "ores" | "oil" | "ocean" => {
                    let old = id.and_then(|id| {
                        world
                            .iter::<Site>()
                            .find_map(|(e, s)| (s.id == id).then_some(e))
                    });
                    let next = set
                        .map(|v| site(doc, group, id, v, &mut new_sites))
                        .transpose()?;
                    draft.write_row(old, next);
                }
                "lines" => {
                    let entity = id
                        .and_then(|row| row.parse::<usize>().ok())
                        .and_then(|i| lines.get(i))
                        .copied()
                        .ok_or("请指定已有产线")?;
                    match set {
                        Some(v) => draft.set_line_limit(entity, optional(v, "max_machines")?),
                        None => draft.write_row::<Line>(Some(entity), None),
                    }
                }
                _ => doc.context().edit_settings(draft, edit)?,
            }
        }

        let rules = doc.project().rules();
        changes.allow_surplus = surplus.apply(&rules.allow_surplus);
        changes.exclude = excluded.apply(&rules.exclude);
        machines.apply_list(rules.machines.as_deref(), &mut changes.machines)?;
        researched.apply_list(rules.researched.as_deref(), &mut changes.researched)?;
        draft.update_rules(changes);
        Ok(())
    }
}

type Values = BTreeMap<String, String>;
fn record_id(row: Option<&str>) -> Result<Option<i32>, String> {
    row.map(|id| id.parse().map_err(|_| "记录编号无效".into()))
        .transpose()
}
fn number<T: std::str::FromStr>(values: &Values, key: &str) -> Result<T, String> {
    values
        .get(key)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("无效的数值或编号 {key}，数量与覆盖数请用整数"))
}
fn optional<T: std::str::FromStr>(values: &Values, key: &str) -> Result<Option<T>, String> {
    if values.get(key).is_some_and(String::is_empty) {
        Ok(None)
    } else {
        number(values, key).map(Some)
    }
}

fn drills(doc: &Document) -> impl Iterator<Item = &Item> {
    let world = doc.catalog().world();
    world.iter::<Miner>().filter_map(move |(e, m)| {
        if m.source == Extraction::Vein {
            world.get::<Item>(e)
        } else {
            None
        }
    })
}
fn sites(doc: &Document, sheet: &mut Worksheet) -> Result<(), String> {
    let choices = doc
        .catalog()
        .world()
        .iter::<Vein>()
        .filter(|(_, v)| v.product != 1007)
        .map(|(_, v)| prototype_choice(doc, IconKind::Vein, v.id, v.name.as_str()))
        .collect();
    sheet.lists.insert("veins".into(), choices);
    let oceans = [1000, 1116]
        .into_iter()
        .filter_map(|i| doc.catalog().item(i).ok())
        .filter(|it| it.fluid)
        .map(|i| prototype_choice(doc, IconKind::Item, i.id, i.name.as_str()))
        .collect();
    sheet.lists.insert("oceans".into(), oceans);
    let positions = || Field::number("positions", "位置上限", "台", "", true);
    let mut ore = SheetGroup {
        id: "ores".into(),
        title: "矿脉".into(),
        description: "位置留空表示暂不限制矿机数量。按机型填写单台覆盖数，留空禁用该机型。".into(),
        fields: vec![Field::choice("vein", "矿脉", "veins", ""), positions()],
        add: Some("添加矿区".into()),
        ..Default::default()
    };
    for it in drills(doc) {
        ore.fields.push(Field::number(
            &it.id.to_string(),
            &it.name,
            "矿点",
            "6",
            true,
        ));
    }
    let mut oil = SheetGroup {
        id: "oil".into(),
        title: "油井".into(),
        description: "填单口基础产量。位置留空表示暂不限制油井数量。".into(),
        fields: vec![
            Field::number("yield", "基础产量", "个/秒", "1", false),
            positions(),
        ],
        add: Some("添加油井".into()),
        ..Default::default()
    };
    let mut ocean = SheetGroup {
        id: "ocean".into(),
        title: "海洋".into(),
        description: "位置留空表示暂不限制抽水站数量。".into(),
        fields: vec![Field::choice("item", "资源", "oceans", ""), positions()],
        add: Some("添加海洋".into()),
        ..Default::default()
    };
    for (_, s) in doc.project().world().iter::<Site>() {
        let mut record = row(&s.id, [("positions", opt(s.positions))], true);
        record.title = s.id.clone();
        let vals = &mut record.values;
        match &s.deposit {
            Deposit::Ore { vein, coverage } => {
                vals.insert("vein".into(), vein.to_string());
                for it in drills(doc) {
                    vals.insert(
                        it.id.to_string(),
                        opt(coverage
                            .iter()
                            .find(|c| c.machine == it.id)
                            .map(|c| c.nodes)),
                    );
                }
                ore.rows.push(record);
            }
            Deposit::Oil { base_per_second } => {
                vals.insert("yield".into(), base_per_second.to_string());
                oil.rows.push(record);
            }
            Deposit::Ocean { item } => {
                vals.insert("item".into(), item.to_string());
                ocean.rows.push(record);
            }
        }
    }
    if !sheet.lists["veins"].is_empty() && ore.fields.len() > 2 {
        sheet.groups.push(ore);
    }
    if doc.catalog().item(1007).is_ok_and(|i| i.fluid) {
        sheet.groups.push(oil);
    }
    if !sheet.lists["oceans"].is_empty() {
        sheet.groups.push(ocean);
    }
    Ok(())
}

fn site(
    doc: &Document,
    group: &str,
    id: Option<&str>,
    v: &Values,
    new_sites: &mut BTreeSet<String>,
) -> Result<Site, String> {
    let (deposit, name) = match group {
        "ores" => {
            let vein = number(v, "vein")?;
            let mut coverage = vec![];
            for it in drills(doc) {
                if let Some(nodes) = optional(v, &it.id.to_string())? {
                    coverage.push(Coverage {
                        machine: it.id,
                        nodes,
                    });
                }
            }
            (
                Deposit::Ore { vein, coverage },
                doc.catalog().vein(vein)?.name.as_str(),
            )
        }
        "ocean" => {
            let item = number(v, "item")?;
            (
                Deposit::Ocean { item },
                doc.catalog().item(item)?.name.as_str(),
            )
        }
        _ => (
            Deposit::Oil {
                base_per_second: number(v, "yield")?,
            },
            "油井",
        ),
    };
    let id = id.map(str::to_owned).unwrap_or_else(|| {
        let mut name_id = name.to_owned();
        let mut index = 1;
        // Even a deleted site's ID may still be referenced by a configured
        // line. Reserve old names as well as inserts earlier in this edit.
        while doc
            .project()
            .world()
            .iter::<Site>()
            .any(|(_, s)| s.id == name_id)
            || !new_sites.insert(name_id.clone())
        {
            index += 1;
            name_id = format!("{name} {index}");
        }
        name_id
    });
    Ok(Site {
        id,
        deposit,
        positions: optional(v, "positions")?,
    })
}
