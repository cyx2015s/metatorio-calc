//! Plain-text captions shared by native results and portable analysis
//! previews. All actions and joins keep using the original structured IDs.
use metatorio_core::{DualVar, IdWithQuality};

fn filtered(s: &str) -> &str {
    if s.is_empty() { "不限" } else { s }
}

pub fn qualified(id: &IdWithQuality) -> String {
    if id.quality == metatorio_core::NORMAL_QUALITY {
        id.id.clone()
    } else {
        format!("{} · {}", id.id, id.quality)
    }
}

pub fn flow(flow: &DualVar) -> String {
    match flow {
        DualVar::Item(id) => qualified(id),
        DualVar::Entity(id) => format!("实体 · {}", qualified(id)),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } if lo == hi => format!("{name} · {lo} °C"),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } => format!("{name} · {lo}–{hi} °C"),
        DualVar::Electricity => "电力".into(),
        DualVar::Heat => "热量".into(),
        DualVar::HeatSupply => "外供热量 · 不限温级".into(),
        DualVar::HeatAt { temperature } => format!("热量 · {} °C", temperature.0),
        DualVar::Pollution { name } => format!("排放 · {name}"),
        DualVar::RocketSlotCapacity => "火箭槽位".into(),
        DualVar::RocketWeightCapacity => "火箭载重".into(),
        DualVar::VirtualScience(name) => format!("科研 · {name}"),
        DualVar::Custom { name } => format!("自定义 · {name}"),
        DualVar::FluidHeat { filter } => format!("流体热量 · {}", filtered(filter)),
        DualVar::FluidFuel { filter } => format!("流体燃料 · {}", filtered(filter)),
        DualVar::ItemFuel {
            category,
            has_burnt_result,
        }
        | DualVar::ItemFuelSupply {
            category,
            has_burnt_result,
        } => {
            let role = if matches!(flow, DualVar::ItemFuel { .. }) {
                "燃料需求"
            } else {
                "燃料供给"
            };
            let residue = if *has_burnt_result {
                " · 有燃尽产物"
            } else {
                ""
            };
            format!("{role} · {}{residue}", category.join(" / "))
        }
        // Unknown or private rows should not cross the report boundary.
        other => format!("{other:?}"),
    }
}
pub fn unit(flow: &DualVar) -> &'static str {
    if flow.is_energy() { "W" } else { "/s" }
}

pub fn resource(row: &crate::analysis::Resource) -> String {
    let text = flow(&row.flow);
    match &row.location {
        Some(site) => format!("{site} · {text}"),
        None => text,
    }
}
