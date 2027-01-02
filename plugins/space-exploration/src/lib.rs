//! Project-scoped Space Exploration logistics. Only this provider interprets
//! zones, link permissions, vehicle payloads and launch research. Each selected
//! service becomes one cycle of physical ports at their actual inventories.
mod catalog;
mod editor;
mod freight;
mod geography;
mod schedule;
pub use catalog::*;
pub use editor::*;
pub use geography::*;
pub use schedule::*;

use ecs_app::{App, order::Node};
use metatorio_data::store::PrototypeCatalog;
use metatorio_factorio_catalog::{CatalogPass, processes::*};
use serde::{Deserialize, Serialize};

pub const ID: &str = "space-exploration";
pub const REVISION: u32 = 1;
pub const TITLE: &str = "太空探索物流";
pub const SUMMARY: &str = "从势力星图和运输班次编译跨区域生产活动";

pub fn install(app: &mut App) {
    let provider = project_provider(
        ID,
        REVISION,
        TITLE,
        SUMMARY,
        |catalog| catalog.resource::<Equipment>().is_some(),
        |catalog, plan: FlightPlan| build(catalog, &plan).map(|result| result.0),
        query,
    )
    .menu_group("太空物流")
    .prepare(|slots| slots.provide::<dyn CatalogPass>(Node::new(ID, Box::new(EquipmentPass))));
    app.provide::<metatorio_games::Provider>(provider);
}

/// Read-only helper, bundled with the adapter that understands its schema.
pub const COMPANION: (&str, &[(&str, &str)]) = (
    "metatorio-se_0.1.0",
    &[
        ("info.json", include_str!("../metatorio-se_0.1.0/info.json")),
        (
            "control.lua",
            include_str!("../metatorio-se_0.1.0/control.lua"),
        ),
        (
            "snapshot.lua",
            include_str!("../metatorio-se_0.1.0/snapshot.lua"),
        ),
        ("links.lua", include_str!("../metatorio-se_0.1.0/links.lua")),
    ],
);
