//! Progress and equipment restrictions are optional lists. An explicit
//! empty list and an unrestricted order have different effects.
use super::{Document, Field, RuleChange, SheetChoice, SheetGroup, Update, Worksheet, row};
use crate::catalog::{BuiltBy, Catalog, Fractionation, Item, Recipe, Technology};

fn machines(catalog: &Catalog) -> impl Iterator<Item = (i32, &str)> {
    let world = catalog.world();
    world.iter::<BuiltBy>().map(move |(entity, _)| {
        let item = world.get::<Item>(entity).expect("equipment is an item");
        (item.id, item.name.as_str())
    })
}

fn technologies(catalog: &Catalog) -> impl Iterator<Item = &Technology> {
    catalog
        .world()
        .iter::<Technology>()
        .map(|(_, t)| t)
        .filter(|t| t.can_record())
}

fn technology_choice(t: &Technology) -> SheetChoice {
    let mut title = match (t.level, t.max_level) {
        (0, 0) => t.name.clone(),
        (low, high) if low == high => format!("{} · {low} 级", t.name),
        (low, high) => format!("{} · {low}–{high} 级", t.name),
    };
    if !t.unlocks.is_empty() {
        title.push_str(&format!(" · 解锁 {} 项工艺", t.unlocks.len()));
    }
    SheetChoice {
        value: t.id.to_string(),
        title,
    }
}

pub(super) fn choices<'a>(entries: impl Iterator<Item = (i32, &'a str)>) -> Vec<SheetChoice> {
    let mut entries: Vec<_> = entries.collect();
    entries.sort_unstable_by_key(|&(id, _)| id);
    entries
        .into_iter()
        .map(|(id, name)| SheetChoice {
            value: id.to_string(),
            title: name.into(),
        })
        .collect()
}

pub(super) fn members(group: &str, field: Field, ids: &[i32]) -> SheetGroup {
    SheetGroup {
        id: group.into(),
        rows: ids
            .iter()
            .map(|id| row(id, [(field.id.as_str(), id.to_string())], true))
            .collect(),
        fields: vec![field],
        ..Default::default()
    }
}

pub(super) fn append(doc: &Document, sheet: &mut Worksheet) {
    let rules = doc.project().rules();
    let catalog = doc.catalog();
    let world = catalog.world();
    sheet.lists.insert(
        "scopes".into(),
        [
            ("unrestricted", "不限制"),
            ("list", "仅使用清单（首次为空）"),
            ("catalog", "将当前目录全部列入清单"),
        ]
        .into_iter()
        .map(|(value, title)| SheetChoice {
            value: value.into(),
            title: title.into(),
        })
        .collect(),
    );
    let scope = |id: &str, title: &str, limited: bool| {
        let mode = if limited { "list" } else { "unrestricted" };
        let mut entry = row(id, [("mode", mode.into())], false);
        entry.title = title.into();
        entry
    };
    sheet.groups.push(SheetGroup {
        id: "access".into(),
        title: "机型与科技".into(),
        description:
            "改为不限制会清除对应清单。已有产线需要多种机型或科技时，可先列入全部，再逐项移除。"
                .into(),
        fields: vec![Field::choice("mode", "限制方式", "scopes", "unrestricted")],
        rows: vec![
            scope("machines", "允许机型", rules.machines.is_some()),
            scope("researched", "已研究科技", rules.researched.is_some()),
        ],
        ..Default::default()
    });
    let mut list = |id: &str, field: &str, label: &str, ids: &[i32], options: Vec<SheetChoice>| {
        let add = (ids.len() < options.len()).then(|| format!("添加{label}"));
        sheet.lists.insert(id.into(), options);
        SheetGroup {
            add,
            ..members(id, Field::choice(field, label, id, ""), ids)
        }
    };
    if let Some(ids) = &rules.machines {
        sheet.groups.push(SheetGroup {
            title: "允许机型".into(),
            description: "仅允许使用列出的机型。空清单禁用所有机型，设备仍须满足科技条件。".into(),
            ..list(
                "machines",
                "machine",
                "机型",
                ids,
                choices(machines(catalog)),
            )
        });
    }
    if let Some(ids) = &rules.researched {
        let mut techs: Vec<_> = technologies(catalog).collect();
        techs.sort_unstable_by_key(|t| (t.unlocks.is_empty(), t.id));
        sheet.groups.push(SheetGroup {
            title: "已研究科技".into(),
            description:
                "空清单表示尚未研究。原版按所列科技解锁工艺和设备，不自动补前置科技或调整采集倍率。多级科技按目录编号记录，等级范围仅供辨认。"
                    .into(),
            ..list("researched", "technology", "科技", ids, techs.into_iter().map(technology_choice).collect())
        });
    }
    let methods = world
        .iter::<Recipe>()
        .map(|(_, r)| (r.id, r.name.as_str()))
        .chain(
            world
                .iter::<Fractionation>()
                .map(|(_, f)| (f.id, f.name.as_str())),
        );
    let methods = choices(methods);
    if !methods.is_empty() {
        sheet.groups.push(SheetGroup {
            title: "排除工艺".into(),
            description: "生产时不使用这些工艺。排除设备的制造配方不会撤销建造权限。".into(),
            ..list("exclude", "method", "工艺", &rules.exclude, methods)
        });
    }
}

pub(super) fn change_scope(doc: &Document, row: &str, mode: &str) -> Result<RuleChange, String> {
    fn selection(
        mode: &str,
        limited: bool,
        ids: impl Iterator<Item = i32>,
    ) -> Result<Update<Option<Vec<i32>>>, String> {
        Ok(match mode {
            "unrestricted" => Update::Set(None),
            "list" if limited => Update::Keep,
            "list" => Update::Set(Some(vec![])),
            "catalog" => {
                let mut ids: Vec<_> = ids.collect();
                ids.sort_unstable();
                Update::Set(Some(ids))
            }
            _ => return Err("未知的限制方式".into()),
        })
    }
    let rules = doc.project().rules();
    let mut change = RuleChange::default();
    match row {
        "machines" => {
            change.machines = selection(
                mode,
                rules.machines.is_some(),
                machines(doc.catalog()).map(|(id, _)| id),
            )?
        }
        "researched" => {
            change.researched = selection(
                mode,
                rules.researched.is_some(),
                technologies(doc.catalog()).map(|t| t.id),
            )?
        }
        _ => return Err("未知的清单".into()),
    }
    Ok(change)
}
