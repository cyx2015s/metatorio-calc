//! Factorio prototype browsing contract. Hosts can share labels, rich text and
//! the response model without installing any provider. The optional details
//! feature supplies the standard calculation and projection.

use ecs_app::App;
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Capability, Service};
use std::collections::HashMap;

mod model;
pub use model::*;
pub mod rich_text;

#[cfg(feature = "details")]
mod details;
#[cfg(feature = "details")]
mod prototype_calculation;
#[cfg(feature = "details")]
pub use details::{details, install};
#[cfg(feature = "details")]
pub use prototype_calculation::calculation_detail;

pub struct Browser;
impl Capability for Browser {
    const GAME: &'static str = metatorio_runtime::factorio::ID;
    const ID: &'static str = "browse";
    type Provider = dyn Fn(Prototype<'_>) -> Result<Option<PrototypeDetail>, String> + Send + Sync;
}

pub struct Prototype<'a> {
    pub store: &'a PrototypeStore,
    pub locale: &'a HashMap<String, String>,
    pub kind: &'a str,
    pub name: &'a str,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    pub kind: String,
    pub name: String,
}

impl metatorio_games::Operation for Browser {
    type Document = metatorio_runtime::factorio::Project;
    type Input = Lookup;
    fn invoke<'a>(
        document: &'a Self::Document,
        inspect: metatorio_games::Selected<'a, Self>,
        input: Lookup,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let details = (inspect.provider)(Prototype {
            store: document.store(),
            locale: &HashMap::new(),
            kind: &input.kind,
            name: &input.name,
        })?;
        Ok(document.answer(details))
    }
}

pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::command::<Browser>(
        "原型浏览",
        "查看目录原型的属性和计算依据",
    ));
}

/// 按 kind 查询本地化名。
///
/// 目录索引里的 `kind` 是**界面归类**（`machine` / `module` / `resource` / `planet` …），
/// 而 locale 的 section 用的是**游戏的类型名**，两者不总一致，所以要映射：
/// - `planet` → `space-location`（星球原型的汉化就存在 `space-location-name.*` 里，
///   实测 locale.json 里只有 `space-location/nauvis`，**没有** `planet/…`）；
/// - 其余没有映射的 kind（`machine`/`module`/`resource`/`beacon`/…）按归类回退到
///   `entity` / `item` / `recipe` / `fluid` / `technology`。
///
/// 都查不到时返回空串（调用方自己决定显示原 id）。
pub fn localized_name(map: &HashMap<String, String>, kind: &str, name: &str) -> String {
    let section = match kind {
        "planet" => "space-location",
        other => other,
    };
    let direct = format!("{section}/{name}");
    if let Some(label) = map.get(&direct) {
        return label.clone();
    }
    for fallback in [
        "entity",
        "item",
        "recipe",
        "fluid",
        "technology",
        "space-location",
    ] {
        let key = format!("{fallback}/{name}");
        if let Some(label) = map.get(&key) {
            return label.clone();
        }
    }
    String::new()
}
