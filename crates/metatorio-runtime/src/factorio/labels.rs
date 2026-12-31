//! Plain-text captions shared by native results and portable analysis
//! previews. All actions and joins keep using the original structured IDs.
use crate::{
    editor::{self, PrototypeRole, Reference},
    state::read::ReadContent,
};
use metatorio_core::{AIndexMap, DualVar, Fuel, IdWithQuality, LaunchChoice, NORMAL_QUALITY};
use metatorio_data::store::PrototypeStore;

pub fn qualified(id: &IdWithQuality) -> String {
    id.to_string()
}

pub fn flow(flow: &DualVar) -> String {
    flow.label()
}

pub fn unit(flow: &DualVar) -> &'static str {
    if flow.is_energy() { "W" } else { "/s" }
}

pub fn resource(row: &crate::analysis::Resource) -> String {
    use std::fmt::Write;

    let text = flow(&row.flow);
    let mut label = match &row.location {
        Some(site) => format!("{site} · {text}"),
        None => text,
    };
    for d in row.dimensions.iter() {
        write!(&mut label, " · {}={}", d.axis, d.member).unwrap();
    }
    label
}

/// A row and an unpublished planner choice have the same presentation.
/// Titles borrow the primary selection in the game's own form order.
pub fn activity(content: ReadContent<'_>) -> &'static str {
    editor::form(content.activity_kind()).map_or("未知机制", |form| form.label)
}

pub fn title(content: ReadContent<'_>) -> &str {
    let primary = editor::form(content.activity_kind()).and_then(|f| f.selectors.first());
    match primary.and_then(|s| s.reference(content)) {
        Some(Reference::Name(s, _)) if !s.is_empty() => s,
        Some(Reference::Graded(id, _)) if !id.id.is_empty() => &id.id,
        // A complete operating point owns the machine instead of offering
        // a second selector. Its opaque key is still displayed below.
        None if let Some(machine) = content.local().and_then(|m| m.machine)
            && !machine.id.is_empty() =>
        {
            &machine.id
        }
        _ => "未配置",
    }
}

/// Selection details, not a claim about realized effects. For example an
/// installed module may be inactive in this recipe's receiving machine.
pub fn details(content: ReadContent<'_>, store: Option<&PrototypeStore>) -> Vec<String> {
    let mut parts = vec![];
    let local = content.local();
    if let Some(form) = editor::form(content.activity_kind()) {
        for (index, selector) in form.selectors.iter().enumerate() {
            match selector.reference(content) {
                Some(Reference::Graded(id, _)) => {
                    if index != 0 && !id.id.is_empty() {
                        parts.push(format!("{} {}", selector.label, qualified(id)));
                    } else if id.quality != NORMAL_QUALITY {
                        parts.push(format!("{}品质 {}", selector.label, id.quality));
                    }
                }
                Some(Reference::Name(s, _)) if index != 0 && !s.is_empty() => {
                    let label = if selector.role == PrototypeRole::Fluid
                        && local.is_some_and(|m| !m.has_working_fluid(store))
                    {
                        "未用流体"
                    } else {
                        selector.label
                    };
                    parts.push(format!("{label} {s}"));
                }
                _ => {}
            }
        }
    }
    let Some(m) = local else {
        return parts;
    };
    if let Some(key) = m.process {
        if let Some(machine) = m.machine
            && machine.quality != NORMAL_QUALITY
        {
            parts.push(format!("机器品质 {}", machine.quality));
        }
        if let Some(mode) = store.and_then(|s| key.get(s).ok()) {
            parts.push(mode.caption());
            if let Some(tile) = mode.required_tile() {
                parts.push(format!("地格 {tile}"));
            }
        }
        parts.push(key.to_string());
    }
    if let Some(categories) = store.and_then(|store| m.converted_fuel(store)) {
        parts.push(format!("燃料转换 {}", categories.join(" / ")));
    }
    if m.fluid.is_some_and(String::is_empty)
        && let Some(default) = store.and_then(|store| m.inlet_filter(store))
    {
        parts.push(format!("流体 {default}（跟随设备）"));
    }
    if let Some(launch) = m.launch {
        parts.push(match launch {
            LaunchChoice::Slots => "火箭槽位".to_owned(),
            LaunchChoice::Weight => "火箭载重".to_owned(),
            LaunchChoice::Silo(silo) => format!("发射井 {silo}"),
        });
    }
    if let Some(Some(n)) = m.neighbours {
        parts.push(format!("相邻反应堆 {n}"));
    }
    let fields = m.temperature_fields(store);
    for (label, value) in [
        ("入口", fields.input),
        ("出口", fields.output),
        ("燃料", fields.fuel),
    ] {
        if let Some(Some(t)) = value {
            parts.push(format!("{label} {t} °C"));
        }
    }
    if let Some((Some(t), _)) = fields.heat {
        parts.push(format!("热网 {t} °C"));
    }
    if let Some(fuel) = m.references().fuel {
        let name = match fuel {
            Fuel::Item { item } => qualified(item),
            Fuel::Fluid { fluid, .. } => fluid.clone(),
        };
        parts.push(format!("燃料 {name}"));
    }
    if let Some(loadout) = m.modules {
        if !loadout.modules.is_empty() {
            let mut counts = AIndexMap::default();
            for module in &loadout.modules {
                *counts.entry(module).or_insert(0usize) += 1;
            }
            parts.push(format!("插件 {}", module_counts(counts)));
        }
        for group in &loadout.beacons {
            let modules = module_counts(group.modules.iter().map(|(m, n)| (m, *n)));
            parts.push(format!(
                "信标 {} ×{}（共享 {}） {modules}",
                qualified(&group.beacon),
                group.count,
                group.share
            ));
        }
    }
    parts
}

fn module_counts<'a>(entries: impl IntoIterator<Item = (&'a IdWithQuality, usize)>) -> String {
    entries
        .into_iter()
        .map(|(module, n)| format!("{} ×{n}", qualified(module)))
        .collect::<Vec<_>>()
        .join("、")
}
