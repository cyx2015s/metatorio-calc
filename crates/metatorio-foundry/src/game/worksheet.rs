//! An optional row editor for a single mixing order. A provider can replace
//! the sheet and use the parameter editor pinned to the same installation.
use super::{Document, Parameters};
use crate::{Item, LOADER_ID, Project, Supply};
use ecs_app::App;
use metatorio_forms::number_text;
use metatorio_games::{
    Capability, Editor, Provider, Selected,
    worksheet::{
        RowEdit, SheetChoice, SheetField, SheetGroup, SheetRow, SolvePreset, Worksheet,
        WorksheetEditor,
    },
};
use std::{collections::BTreeMap, sync::Arc};

pub struct Orders;

impl Capability for Orders {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "worksheet";
    type Provider = dyn OrderEditor;
}

/// An independent editor may use a different set of parameter controls.
/// Reject incompatible pairings before either reading or changing an order.
pub trait OrderEditor: Send + Sync {
    fn supports(&self, _: Selected<'_, Parameters>) -> Result<(), String> {
        Ok(())
    }
    fn worksheet(
        &self,
        document: &Document,
        parameters: Selected<'_, Parameters>,
    ) -> Result<Worksheet, String>;
    fn edit(
        &self,
        document: &Document,
        draft: &mut Project,
        parameters: Selected<'_, Parameters>,
        changes: Vec<RowEdit>,
    ) -> Result<(), String>;
}

impl WorksheetEditor for Orders {
    fn worksheet(document: &Document, selected: Selected<'_, Self>) -> Result<Worksheet, String> {
        selected
            .provider
            .worksheet(document, selected.required::<Parameters>()?)
    }
}

impl Editor for Orders {
    type Document = Document;
    type Change = Vec<RowEdit>;

    fn supports(_: &Document, selected: Selected<'_, Self>) -> Result<(), String> {
        selected
            .provider
            .supports(selected.required::<Parameters>()?)
    }

    fn edit(
        document: &Document,
        draft: &mut Project,
        selected: Selected<'_, Self>,
        changes: Vec<RowEdit>,
    ) -> Result<(), String> {
        selected
            .provider
            .edit(document, draft, selected.required::<Parameters>()?, changes)
    }
}

struct Standard;

pub(super) fn install(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Orders>(
            "standard",
            "混料订单",
            "按物料变体采购，自动组合或指定混料设备",
            Arc::new(Standard),
        )
        .preferred(),
    );
}

fn material(item: &Item) -> String {
    format!("{} · {}", item.id, item.variant)
}

// One fixed row per native item, including missing inputs, shared fuel
// and unused purchases. Keep the original supply slots and their order.
fn materials(order: &Project) -> BTreeMap<&Item, Option<usize>> {
    let mut items = BTreeMap::new();
    for stack in &order.recipe.inputs {
        items.insert(&stack.item, None);
    }
    items.insert(&order.fuel.item, None);
    for (index, supply) in order.supplies.iter().enumerate() {
        items.insert(&supply.item, Some(index));
    }
    items
}

impl OrderEditor for Standard {
    fn supports(&self, parameters: Selected<'_, Parameters>) -> Result<(), String> {
        // A replacement may intentionally expose just one parameter.
        if Parameters::is_standard(&parameters) {
            Ok(())
        } else {
            Err("混料订单需配套的参数编辑器，请使用当前安装提供的参数表".into())
        }
    }

    fn worksheet(
        &self,
        document: &Document,
        _: Selected<'_, Parameters>,
    ) -> Result<Worksheet, String> {
        let order = document.project();
        let machines = order
            .machine_choices()
            .into_iter()
            .map(|c| SheetChoice {
                icon: None,
                value: c.value,
                title: c.label,
            })
            .collect();
        let output = SheetGroup {
            id: "order".into(),
            title: "生产目标".into(),
            description: "自动模式可混用兼容设备。指定设备后只用该机型，受应力上限约束。".into(),
            fields: vec![
                SheetField::number("target", "目标产量", "件/s", "", false),
                SheetField::choice("machine", "混料设备", "machines", ""),
            ],
            rows: vec![SheetRow {
                id: order.recipe.id.clone(),
                title: material(&order.recipe.output.item),
                values: BTreeMap::from([
                    ("target".into(), number_text(order.target_per_second)),
                    (
                        "machine".into(),
                        order.selected_machine.clone().unwrap_or_default(),
                    ),
                ]),
                ..Default::default()
            }],
            expanded: true,
            ..Default::default()
        };
        let supplies = SheetGroup {
            id: "supplies".into(),
            title: "原料与燃料采购".into(),
            description: "留空表示不外购，填 0 表示可免费外购。相同物料和变体共用一份单价。".into(),
            fields: vec![SheetField::number(
                "price",
                "采购单价",
                "信用点/件",
                "",
                true,
            )],
            rows: materials(order)
                .into_iter()
                .enumerate()
                .map(|(i, (item, slot))| {
                    let price = slot
                        .map(|j| number_text(order.supplies[j].cost_per_unit))
                        .unwrap_or_default();
                    SheetRow {
                        id: i.to_string(),
                        title: if item == &order.fuel.item {
                            format!("{}（供热）", material(item))
                        } else {
                            material(item)
                        },
                        values: BTreeMap::from([("price".into(), price)]),
                        ..Default::default()
                    }
                })
                .collect(),
            expanded: true,
            ..Default::default()
        };
        let stress = SheetGroup {
            id: "stress".into(),
            title: "应力网络".into(),
            fields: vec![SheetField::number("capacity", "应力上限", "SU", "", false)],
            rows: order
                .networks
                .iter()
                .map(|network| SheetRow {
                    id: network.id.clone(),
                    title: network.id.clone(),
                    values: BTreeMap::from([("capacity".into(), number_text(network.capacity))]),
                    ..Default::default()
                })
                .collect(),
            expanded: true,
            ..Default::default()
        };
        Ok(Worksheet {
            presets: vec![SolvePreset {
                id: "steady".into(),
                title: "稳态估算".into(),
                description: "在目标产量和应力上限下最小化设备与采购总成本。".into(),
                input: r#"{"allow_approximate":true}"#.into(),
                consent: Some(
                    "按连续台数和平均燃料用量估算，假设工具无限且无磨损，不检查启动库存和布局。"
                        .into(),
                ),
            }],
            lists: BTreeMap::from([("machines".into(), machines)]),
            groups: vec![output, supplies, stress],
        })
    }

    fn edit(
        &self,
        document: &Document,
        draft: &mut Project,
        parameters: Selected<'_, Parameters>,
        changes: Vec<RowEdit>,
    ) -> Result<(), String> {
        let source = document.project();
        let mut fields = BTreeMap::new();
        let mut remove = Vec::new();
        let items = std::cell::OnceCell::new();
        for change in changes {
            let RowEdit::Set {
                group,
                row: Some(row),
                mut values,
            } = change
            else {
                return Err("订单只允许修改已有行".into());
            };
            match group.as_str() {
                "order" => fields.append(&mut values),
                "stress" => {
                    let network = source
                        .networks
                        .iter()
                        .find(|n| n.id == row)
                        .ok_or("未知应力网络")?;
                    let value = values.remove("capacity").ok_or("缺少应力上限")?;
                    fields.insert(network.capacity_field(), value);
                }
                "supplies" => {
                    // All indices address the *original* worksheet. Defer
                    // removal until we have applied every in-place change.
                    let index = row.parse::<usize>().map_err(|_| "无效物料行")?;
                    let &(item, slot) = items
                        .get_or_init(|| materials(source).into_iter().collect::<Vec<_>>())
                        .get(index)
                        .ok_or("未知物料行")?;
                    let price = values.remove("price").ok_or("缺少采购单价")?;
                    if price.is_empty() {
                        remove.extend(slot);
                    } else {
                        let cost_per_unit = metatorio_activity_io::parse_number(&price)?;
                        if let Some(i) = slot {
                            draft.supplies[i].cost_per_unit = cost_per_unit;
                        } else {
                            draft.supplies.push(Supply {
                                item: item.clone(),
                                cost_per_unit,
                            });
                        }
                    }
                }
                _ => return Err("订单行或字段与当前工作表不符".into()),
            }
        }
        remove.sort_unstable();
        for index in remove.into_iter().rev() {
            draft.supplies.remove(index);
        }
        Parameters::edit(document, draft, parameters, fields)
    }
}
