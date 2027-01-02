use super::*;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct GroupCount {
    pub name: String,
    pub count: usize,
}

/// 目录索引条目：一次性下发到前端，筛选/分组/排序全部前端本地做。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<metatorio_core::planet::TileCapabilities>,
    pub kind: String,
    pub name: String,
    /// 本地化显示名（来自 `--dump-prototype-locale`；无翻译时为空串）。
    pub localized_name: String,
    pub group: String,
    pub subgroup: String,
    pub icon_type: String,
    pub module_slots: Option<u16>,
    /// 兼容性类别：machine→crafting_categories、recipe→categories、
    /// mining-machine→resource_categories、resource→category。
    pub categories: Vec<String>,
    /// 物品燃料类别（可多个；非燃料物品为空数组）；供前端燃料选择筛选。
    pub fuel_categories: Vec<String>,
    /// 物品/流体燃料热值（焦耳；非燃料为 null）；供前端燃料选择筛选。
    pub fuel_value_j: Option<f64>,
    /// 科技等级上限：`U32(n)` → `Some(n)`，`Infinite` → `None`（无限）。
    /// 仅 technology 条目填充；其余为 None。前端据此筛选"可多次研究"的科技。
    pub technology_max_level: Option<u32>,
    /// 科技最低等级（名字 `-<number>` 后缀；无后缀为 0）。仅 technology 条目填充。
    /// max_level 与 base 共同决定该科技是否可配置（max > base 或无限）。
    pub technology_base_level: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct CatalogIndex {
    pub context_id: String,
    /// 可用品质（normal 起，按 order）。
    pub qualities: Vec<String>,
    /// 参加设备偏好排序的实际机型和品质。与配方机器选择器独立。
    pub ranked_machines: Vec<metatorio_core::IdWithQuality>,
    /// **不在 `entries` 里的本地化名**：`"<section>/<name>" → 中文名`。
    /// 包含分组、燃料/插件/配方/资源类别、表面属性等辅助原型，严格保留所属命名空间。
    pub names: std::collections::BTreeMap<String, String>,
    pub entries: Vec<IndexEntry>,
}

/// The part of a catalog a project compiler can change. Prototype rows and
/// their translations belong to the installed game, not to a flight plan.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessInventory {
    pub process_menu: ProcessDirectory,
    pub locations: Vec<metatorio_core::Location>,
    pub places: Vec<metatorio_core::process::Place>,
    pub relations: Vec<metatorio_core::process::Relation>,
    pub dimensions: Vec<metatorio_core::dimensions::DimensionValue>,
}

/// Physical identity of a desktop catalog. An installation may acquire a
/// locale without replacing the prototype store. Detached stores have no locale.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogStamp {
    pub installation: u64,
    pub locale: Option<u64>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PublishedCatalog {
    pub session: String,
    pub stamp: CatalogStamp,
    #[serde(flatten)]
    pub inventory: ProcessInventory,
    pub project: Option<CatalogProject>,
    #[serde(flatten)]
    pub index: CatalogIndex,
}

/// 一次「名字 ↔ 本地化名」查询命中的条目。
///
/// `matched_by` 说明命中方式，便于调用方区分「就是它」和「只是像」：
/// `name-exact` / `localized-exact` / `localized-prefix` / `name-prefix` /
/// `localized-contains` / `name-contains` / `typo`。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedName {
    pub kind: String,
    pub name: String,
    pub localized_name: String,
    pub group: String,
    pub matched_by: &'static str,
    /// 仅 `typo` 命中带距离（其它命中为 null，序列化时省略）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
}

/// 科技的最低等级：名字以 `-<number>` 结尾时取该数字（Factorio 规则），
/// 否则为 0（非升级档科技）。
pub fn technology_base_level(name: &str) -> u32 {
    name.rsplit_once('-')
        .and_then(|(_, suffix)| suffix.parse::<u32>().ok())
        .unwrap_or(0)
}

/// 科技等级上限 → 前端 `Option<u32>`。
/// - `None`：无限科技（无上限）。
/// - `Some(n)`：有效上限 n。
///
/// max_level 未显式声明时默认等于该科技的最低等级（自身），即单次研究。
pub fn technology_max_level_value(tech: &TechnologyComponent, name: &str) -> Option<u32> {
    match tech.max_level {
        Some(TechnologyMaxLevel::Infinite) => None,
        Some(TechnologyMaxLevel::U32(level)) => Some(level),
        None => Some(technology_base_level(name)),
    }
}

pub(crate) fn catalog_index_from_store(
    store: &PrototypeStore,
    locale: &HashMap<String, String>,
) -> Vec<IndexEntry> {
    let mut out: Vec<IndexEntry> = Vec::new();
    // 有 order_info 的组：大组 → 小组 → 条目（recipe/entity fallback 已在
    // order_info 中生效）
    for group in [
        PrototypeGroup::Item,
        PrototypeGroup::Fluid,
        PrototypeGroup::Recipe,
        PrototypeGroup::Technology,
        PrototypeGroup::Planet,
        PrototypeGroup::SpaceLocation,
        PrototypeGroup::Surface,
    ] {
        let kind = group.key();
        let Some(order) = store.order_info().get(&group) else {
            continue;
        };
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let mut entry = IndexEntry {
                        kind: kind.to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, kind, name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: kind.to_string(),
                        ..Default::default()
                    };
                    match group {
                        PrototypeGroup::Recipe => {
                            if let Some(recipe) = store
                                .get(group, name)
                                .and_then(|record| record.component::<RecipeComponent>())
                            {
                                entry.categories = effective_recipe_categories(recipe);
                            }
                        }
                        PrototypeGroup::Item => {
                            entry.categories = item_tags(store, name);
                            (entry.fuel_categories, entry.fuel_value_j) =
                                item_fuel_info(store, name);
                        }
                        PrototypeGroup::Fluid => {
                            entry.categories = fluid_tags(store, name);
                            (entry.fuel_categories, entry.fuel_value_j) =
                                fluid_fuel_info(store, name);
                        }
                        PrototypeGroup::Technology => {
                            entry.technology_base_level = technology_base_level(name);
                            entry.technology_max_level = store
                                .get(group, name)
                                .and_then(|record| record.component::<TechnologyComponent>())
                                .and_then(|tech| technology_max_level_value(tech, name));
                        }
                        _ => {}
                    }
                    out.push(entry);
                }
            }
        }
    }

    // Resolve the ordering to borrowed rows once. A machine can be
    // offered in several catalogues, each with the same display order.
    struct OrderedEntity<'a> {
        record: PrototypeRecord<'a>,
        group: &'a str,
        subgroup: &'a str,
    }
    let mut entities = Vec::new();
    if let Some(order) = store.order_info().get(&PrototypeGroup::Entity) {
        for (group, subgroups) in order {
            for (subgroup, names) in subgroups {
                for name in names {
                    if let Some(record) = store.entity(name) {
                        entities.push(OrderedEntity {
                            record,
                            group,
                            subgroup,
                        });
                    }
                }
            }
        }
    }
    let entity_entry = |kind: &str, row: &OrderedEntity<'_>| {
        let name = &row.record.name;
        IndexEntry {
            kind: kind.to_string(),
            name: name.clone(),
            localized_name: localized_name(locale, kind, name),
            group: row.group.to_owned(),
            subgroup: row.subgroup.to_owned(),
            icon_type: "entity".to_string(),
            ..Default::default()
        }
    };
    // Equipment membership is shared with validation and manual pickers.
    for family in metatorio_factorio_catalog::prototype::EQUIPMENT {
        for row in &entities {
            if !family.accepts(row.record) {
                continue;
            }
            let mut entry = entity_entry(family.catalog, row);
            if let Some(machine) = row.record.component::<CraftingMachineComponent>() {
                entry.module_slots = machine.module_slots;
                entry.categories = machine.crafting_categories.clone();
            } else if let Some(drill) = row.record.component::<MiningDrillComponent>() {
                entry.categories = drill.resource_categories.clone();
            }
            out.push(entry);
        }
    }
    let mut extra = |kind: &str, accepts: fn(PrototypeRecord<'_>) -> bool| {
        for row in &entities {
            if accepts(row.record) {
                out.push(entity_entry(kind, row));
            }
        }
    };
    extra("accumulator", |r| {
        r.component::<AccumulatorComponent>().is_some()
    });
    extra("beacon", |r| r.component::<BeaconComponent>().is_some());
    extra("entity", |r| r.component::<EntityComponent>().is_some());

    // 地格的能力供通用设备面板及物品倾倒选择器使用。
    // 能力随索引一起下发；前端按用途过滤，不为每块地格发送详情请求。
    for record in store.group(PrototypeGroup::Tile) {
        out.push(IndexEntry {
            tile: metatorio_core::planet::tile_capabilities(store, &record.name),
            kind: "tile".to_string(),
            name: record.name.clone(),
            localized_name: localized_name(locale, "tile", &record.name),
            icon_type: "tile".to_string(),
            ..Default::default()
        });
    }

    // module：Item order_info 过滤 ModuleComponent
    if let Some(order) = store.order_info().get(&PrototypeGroup::Item) {
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let Some(record) = store.get(PrototypeGroup::Item, name) else {
                        continue;
                    };
                    let Some(module) = record.component::<ModuleComponent>() else {
                        continue;
                    };
                    out.push(IndexEntry {
                        kind: "module".to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, "module", name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: "item".to_string(),
                        categories: if module.category.is_empty() {
                            Vec::new()
                        } else {
                            vec![module.category.clone()]
                        },
                        ..Default::default()
                    });
                }
            }
        }
    }

    for row in &entities {
        if let Some(resource) = row.record.component::<ResourceEntityComponent>() {
            let mut entry = entity_entry("resource", row);
            entry.categories.push(effective_resource_category(resource));
            out.push(entry);
        }
    }

    // quality
    for name in store.quality_order() {
        out.push(IndexEntry {
            kind: "quality".to_string(),
            name: name.clone(),
            localized_name: localized_name(locale, "quality", name),
            group: "quality".to_string(),
            icon_type: "quality".to_string(),
            ..Default::default()
        });
    }

    out
}
