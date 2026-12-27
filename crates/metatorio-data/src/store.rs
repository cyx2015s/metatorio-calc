//! 原型仓库（PrototypeStore）。
//!
//! 把游戏 dump 反序列化为**按 (type, name) 唯一**的组件化原型记录：
//! - 每个原型按 `COMPONENT_LIST`（继承链组件 + 组合组件）反序列化，
//!   结果存入 `components: AIndexMap<String, ComponentValue>`
//! - **聚合标签**（参考游戏 `LuaPrototypes`）：含 `EntityComponent` → `Entity` 组、
//!   含 `ItemComponent` → `Item` 组，其余按原始 type_ 记录为 `Other(type_)`
//! - 主键语义 = `(PrototypeGroup, name)`：同名跨组是不同原型
//!   （如 "assembling-machine-1" 的 item 与 entity 是两条记录；"speed-module" 的
//!   recipe/module/technology 是三条记录）；存储上**先按组分类**（外层 map 的 key
//!   是 PrototypeGroup，内层是 name → 记录），组内查询与排序（如按 order 排序）更直接
//! - 惰性派生（加载后不可变，`OnceLock` 惰性构建）：组内 order 排序、科技反向依赖

use crate::generated_components::prototype_groups::prototype_group_from_type;
use crate::generated_components::{
    BoilerComponent, COMPONENT_LIST, Component, ComponentValue, CraftingMachineComponent,
    FluidComponent, GeneratorComponent, ItemComponent, ItemSubGroupComponent,
    PrototypeBaseComponent, QualityComponent, RecipeComponent, SpentFluidSpecification,
    TechnologyComponent, deserialize_component,
};
use crate::types::Product;
use serde_json::Value;
use std::{
    fmt,
    sync::{Arc, OnceLock},
};

mod pollutants;

/// 带 ahash 的索引 Map（与 metatorio_egui 的 AIndexMap 同构）。
pub type AIndexMap<K, V> = indexmap::IndexMap<K, V, ahash::RandomState>;

/// 聚合组（生成器生成：Entity/Item + 每个关注类型一个变体 + Unknown 兜底）。
pub use crate::generated_components::prototype_groups::PrototypeGroup;

/// 单个原型记录：组件集合 + 聚合标签。
#[derive(Debug, Clone)]
pub struct PrototypeRecord {
    /// 原型名（dump 内唯一）。
    pub name: String,
    /// 原始 dump 键名（如 "assembling-machine"、"recipe"）。
    pub type_: String,
    /// 聚合标签（组件推导）。
    pub group: PrototypeGroup,
    /// 组件集合：组件名（COMPONENT_LIST 条目）→ 反序列化后的组件。
    pub components: AIndexMap<&'static str, ComponentValue>,
}

impl PrototypeRecord {
    /// 是否含某组件（按组件名，如 "CraftingMachineComponent"）。
    pub fn has(&self, component: &str) -> bool {
        self.components.contains_key(component)
    }

    /// 取组件（按组件名）。
    pub fn get(&self, component: &str) -> Option<&ComponentValue> {
        self.components.get(component)
    }

    /// 类型安全地取组件（`component::<CraftingMachineComponent>()`）。
    /// 组件缺失 → None；类型不匹配 → panic（插入时已保证变体正确）。
    pub fn component<T: Component>(&self) -> Option<&T> {
        self.components.get(T::TYPENAME).and_then(T::as_ref_opt)
    }

    /// 类型安全地取组件，缺失时 panic（带记录名与组件名）。
    #[track_caller]
    pub fn component_required<T: Component>(&self) -> &T {
        match self.components.get(T::TYPENAME) {
            Some(cv) => T::as_ref(cv),
            None => panic!(
                "原型 {} ({}) 缺少组件 {}",
                self.name,
                self.type_,
                T::TYPENAME
            ),
        }
    }
}

/// 加载失败汇总（不 panic：收集全部失败，由调用方决定处理）。
#[derive(Debug, Clone)]
pub struct LoadError {
    /// 失败的 (type_, name, 组件名 + 错误信息)。
    pub failures: Vec<(String, String, String)>,
    /// 尝试反序列化的原型总数。
    pub total: usize,
    /// 成功数。
    pub succeeded: usize,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "原型加载失败 {}/{}：\n{}",
            self.failures.len(),
            self.total,
            self.failures
                .iter()
                .map(|(t, n, e)| format!("  {t}/{n}: {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

impl std::error::Error for LoadError {}

fn product_name(product: &Product) -> &str {
    match product {
        Product::Item(item) => &item.name,
        Product::Fluid(fluid) => &fluid.name,
    }
}

/// 排序信息：大组 → 小组 → 组内条目名（大组/小组/条目均按 order 排序）。
///
/// 用于选择器渲染：大组分 tab，每个小组渲染完换行（参考原始 get_order_info）。
pub type OrderInfo = AIndexMap<String, AIndexMap<String, Vec<String>>>;

/// 反查索引：条目名 → (大组索引, 小组索引, 条目索引)。
///
/// 用于按顺序渲染配方预览中的原料和产物（参考原始 get_reverse_order_info）。
pub type ReverseOrderInfo = AIndexMap<String, (usize, usize, usize)>;

/// A force can retire a recipe without changing the game's item masses.
/// Keep those records out of every prototype index and derived gameplay cache.
#[derive(Debug)]
struct ProjectedCatalog {
    id: crate::profile::ProfileId,
    replacements: std::collections::BTreeMap<String, String>,
    retired: Vec<PrototypeRecord>,
    restrictions: crate::profile::Restrictions,
    scripted: std::collections::BTreeMap<String, crate::types::Effect>,
}

/// 原型仓库：按 (PrototypeGroup, name) 索引的全部原型记录。
#[derive(Debug, Clone, Default)]
pub struct PrototypeStore {
    pub(crate) item_weights: OnceLock<AIndexMap<String, crate::item_weight::ItemWeight>>,
    pub(crate) weight_constants: crate::item_weight::WeightConstants,
    projection: Option<Arc<ProjectedCatalog>>,
    science_packs: OnceLock<std::collections::BTreeSet<String>>,
    referenced_pollutants: std::collections::BTreeSet<String>,
    /// 按聚合组分类：组 → (name → 记录)。主键语义 (PrototypeGroup, name) 不变。
    pub mut(self) groups: AIndexMap<PrototypeGroup, AIndexMap<String, PrototypeRecord>>,
    /// 惰性派生：每组的排序信息（大组 → 小组 → 条目，加载后不可变）。
    order_info: OnceLock<AIndexMap<PrototypeGroup, OrderInfo>>,
    /// 惰性派生：每组的反查索引（条目名 → 三层索引）。
    reverse_order_info: OnceLock<AIndexMap<PrototypeGroup, ReverseOrderInfo>>,
    /// 惰性派生：按 order 排序的品质名列表（0 = normal；品质等级 ↔ 名字映射）。
    quality_order: OnceLock<Vec<String>>,
    /// BeaconPrototype.module_slots is mandatory (u16), but old partial
    /// extracts may omit it. The generated decoder gives both cases zero.
    /// Only these incomplete prototypes need extra storage.
    beacons_without_slots: std::collections::BTreeSet<String>,
    /// 惰性派生：流体可用温度表（流体名 → 排序去重的温度集合，i32 精度妥协）。
    fluid_temps: OnceLock<AIndexMap<String, Vec<i32>>>,
    /// 惰性派生：科技反向依赖（科技原型只声明 prerequisites，这里预处理"谁依赖我"）。
    technology_dependents: OnceLock<AIndexMap<String, Vec<String>>>,
}

impl PrototypeStore {
    /// A retired recipe is absent from the catalog. This lookup is for
    /// diagnosing stale references, never an implicit alias during expansion.
    pub fn recipe_replacement(&self, old: &str) -> Option<&str> {
        self.projection
            .as_ref()?
            .replacements
            .get(old)
            .map(String::as_str)
    }

    pub fn has_recipe_replacements(&self) -> bool {
        self.projection
            .as_ref()
            .is_some_and(|p| !p.replacements.is_empty())
    }

    pub fn profile_id(&self) -> Option<crate::profile::ProfileId> {
        self.projection.as_ref().map(|p| p.id)
    }

    pub fn restrictions(&self) -> Option<&crate::profile::Restrictions> {
        self.projection.as_ref().map(|p| &p.restrictions)
    }

    pub fn recipe_retired(&self, name: &str) -> bool {
        self.projection.as_ref().is_some_and(|p| {
            p.replacements.contains_key(name) || p.restrictions.disabled_recipes.contains(name)
        })
    }

    pub fn scripted_beacon_effect(&self, machine: &str) -> Option<crate::types::Effect> {
        self.projection.as_ref()?.scripted.get(machine).copied()
    }

    pub(crate) fn weight_recipes(&self) -> impl Iterator<Item = &PrototypeRecord> {
        self.group(PrototypeGroup::Recipe)
            .chain(self.projection.iter().flat_map(|profile| &profile.retired))
    }

    pub fn beacon_slots_missing(&self, name: &str) -> bool {
        self.beacons_without_slots.contains(name)
    }

    /// 精简 dump 可能只保留排放或吸收字典，省略污染物原型表。
    /// 名称已知不代表当前工厂一定有对应的非零流量。
    pub fn knows_pollutant(&self, name: &str) -> bool {
        !name.trim().is_empty()
            && (self.get(PrototypeGroup::AirbornePollutant, name).is_some()
                || self.referenced_pollutants.contains(name))
    }

    /// 从游戏 dump（data-raw-dump.json 的顶层对象）加载。
    ///
    /// 遍历 `COMPONENT_LIST` 的关注键，每个原型按组件清单反序列化，
    /// 推导聚合标签，按 `(group, name)` 合并（同键重复时组件并集，罕见）。
    /// 任一原型反序列化失败 → 返回 [`LoadError`]（含全部失败明细）。
    ///
    /// 加载前先做 [`crate::adapt::normalize_dump`]，迁移历史字段到当前 schema。
    /// 只有检测到旧字段时才克隆并改写，当前版本的 dump 直接复用。
    pub fn load(dump: &Value) -> Result<Self, LoadError> {
        let projection = crate::profile::read_projection(dump).map_err(|message| LoadError {
            failures: vec![("profile".into(), "projection".into(), message)],
            total: 1,
            succeeded: 0,
        })?;
        let mut normalized;
        let dump = if crate::adapt::needs_adaptation(dump) {
            normalized = dump.clone();
            crate::adapt::normalize_dump(&mut normalized);
            &normalized
        } else {
            dump
        };
        // EntityPrototype.collision_mask 省略时按实体类型取 utility constants；
        // 显式 layers = {} 必须保留，不能被默认掩码覆盖。
        let default_collision_masks: std::collections::BTreeMap<
            String,
            crate::CollisionMaskConnector,
        > = dump
            .get("utility-constants")
            .and_then(Value::as_object)
            .and_then(|constants| constants.values().next())
            .and_then(|constants| constants.get("default_collision_masks"))
            .and_then(|masks| serde_json::from_value(masks.clone()).ok())
            .unwrap_or_default();
        let mut records: AIndexMap<PrototypeGroup, AIndexMap<String, PrototypeRecord>> =
            AIndexMap::default();
        let mut failures: Vec<(String, String, String)> = Vec::new();
        let mut total = 0usize;
        let mut retired_recipes = Vec::new();

        for (typename, component_list) in COMPONENT_LIST {
            let entries = dump.get(*typename).and_then(Value::as_object);
            // Projection saves already-normalized recipes. Decode them with
            // exactly the same components and diagnostics as active recipes.
            let retired = projection
                .as_ref()
                .filter(|_| *typename == "recipe")
                .map(|profile| profile.retired);
            let visible = entries.into_iter().flatten().map(|entry| (entry, false));
            let archived = retired.into_iter().flatten().map(|entry| (entry, true));
            for ((name, value), retired) in visible.chain(archived) {
                total += 1;
                let mut components: AIndexMap<&'static str, ComponentValue> = AIndexMap::default();
                let mut ok = true;
                for comp in *component_list {
                    match deserialize_component(comp, value) {
                        Ok(mut cv) => {
                            let receiver = match &cv {
                                ComponentValue::CraftingMachineComponent(m) => {
                                    m.effect_receiver.as_ref()
                                }
                                ComponentValue::MiningDrillComponent(m) => {
                                    m.effect_receiver.as_ref()
                                }
                                _ => None,
                            };
                            if let Some(receiver) = receiver
                                && let Err(e) = receiver.validate_effect_limits()
                            {
                                failures.push((
                                    (*typename).to_string(),
                                    name.clone(),
                                    format!("{comp}: {e}"),
                                ));
                                ok = false;
                                break;
                            }
                            if let ComponentValue::EntityComponent(entity) = &mut cv
                                && entity.collision_mask.is_none()
                            {
                                entity.collision_mask =
                                    default_collision_masks.get(*typename).cloned();
                            }
                            if let ComponentValue::ItemComponent(item) = &mut cv
                                && item.spoil_ticks.unwrap_or_default() == 0
                            {
                                item.spoil_result = None;
                            }
                            components.insert(comp, cv);
                        }
                        Err(e) => {
                            failures.push((
                                (*typename).to_string(),
                                name.clone(),
                                format!("{comp}: {e}"),
                            ));
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                let group = derive_group(typename, &components);
                let record = PrototypeRecord {
                    name: name.clone(),
                    type_: (*typename).to_string(),
                    group,
                    components,
                };
                if retired {
                    retired_recipes.push(record);
                    continue;
                }
                match records.entry(group) {
                    indexmap::map::Entry::Vacant(v) => {
                        let mut inner = AIndexMap::default();
                        inner.insert(name.clone(), record);
                        v.insert(inner);
                    }
                    indexmap::map::Entry::Occupied(mut o) => {
                        match o.get_mut().entry(name.clone()) {
                            indexmap::map::Entry::Vacant(v) => {
                                v.insert(record);
                            }
                            indexmap::map::Entry::Occupied(mut e) => {
                                // 同 (group, name) 重复（罕见）：组件并集（后到覆盖）
                                e.get_mut().components.extend(record.components);
                            }
                        }
                    }
                }
            }
        }

        if failures.is_empty() {
            Ok(Self {
                item_weights: OnceLock::new(),
                weight_constants: crate::item_weight::WeightConstants::from_dump(dump),
                projection: projection.map(|profile| {
                    Arc::new(ProjectedCatalog {
                        id: profile.id,
                        replacements: profile.replacements,
                        retired: retired_recipes,
                        restrictions: profile.restrictions,
                        scripted: profile.scripted,
                    })
                }),
                science_packs: OnceLock::new(),
                referenced_pollutants: pollutants::references(&records),
                groups: records,
                order_info: OnceLock::new(),
                reverse_order_info: OnceLock::new(),
                quality_order: OnceLock::new(),
                beacons_without_slots: dump
                    .get("beacon")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter(|(_, value)| value.get("module_slots").is_none())
                    .map(|(id, _)| id.clone())
                    .collect(),
                fluid_temps: OnceLock::new(),
                technology_dependents: OnceLock::new(),
            })
        } else {
            Err(LoadError {
                succeeded: total - failures.len(),
                failures,
                total,
            })
        }
    }

    /// 实验室或科技声明使用的科研包原型名（缓存，不带品质）。
    pub fn science_pack_names(&self) -> &std::collections::BTreeSet<String> {
        self.science_packs.get_or_init(|| {
            let mut names = std::collections::BTreeSet::new();
            for record in self.group(PrototypeGroup::Entity) {
                if let Some(lab) = record.component::<crate::LabComponent>() {
                    names.extend(lab.inputs.iter().cloned());
                }
            }
            for record in self.group(PrototypeGroup::Technology) {
                if let Some(tech) = record.component::<TechnologyComponent>()
                    && let Some(unit) = &tech.unit
                {
                    names.extend(
                        unit.ingredients
                            .iter()
                            .map(|ingredient| ingredient.0.clone()),
                    );
                }
            }
            names.retain(|name| self.item(name).is_some());
            names
        })
    }

    /// 按名字查 Entity 组记录。
    pub fn entity(&self, name: &str) -> Option<&PrototypeRecord> {
        self.groups.get(&PrototypeGroup::Entity)?.get(name)
    }

    /// 按名字查 Item 组记录。
    pub fn item(&self, name: &str) -> Option<&PrototypeRecord> {
        self.groups.get(&PrototypeGroup::Item)?.get(name)
    }

    /// 按 (组变体, name) 查记录（统一入口：`get(&PrototypeGroup::Recipe, "iron-plate")`）。
    pub fn get(&self, group: PrototypeGroup, name: &str) -> Option<&PrototypeRecord> {
        self.groups.get(&group)?.get(name)
    }

    /// 取某组的 name → 记录 map（按组分类的直接入口）。
    pub fn group_map(&self, group: PrototypeGroup) -> Option<&AIndexMap<String, PrototypeRecord>> {
        self.groups.get(&group)
    }

    /// 遍历某组的所有记录。
    pub fn group(&self, group: PrototypeGroup) -> impl Iterator<Item = &PrototypeRecord> {
        self.groups.get(&group).into_iter().flat_map(|m| m.values())
    }

    /// 惰性派生：每组的排序信息（大组 → 小组 → 条目，均按 order 排序）。
    pub fn order_info(&self) -> &AIndexMap<PrototypeGroup, OrderInfo> {
        self.order_info.get_or_init(|| {
            let mut out: AIndexMap<PrototypeGroup, OrderInfo> = AIndexMap::default();
            for (group, _) in &self.groups {
                out.insert(*group, self.build_order_info(*group));
            }
            out
        })
    }

    /// 惰性派生：每组的反查索引（条目名 → (大组, 小组, 条目) 三层索引）。
    pub fn reverse_order_info(&self) -> &AIndexMap<PrototypeGroup, ReverseOrderInfo> {
        self.reverse_order_info.get_or_init(|| {
            let mut out: AIndexMap<PrototypeGroup, ReverseOrderInfo> = AIndexMap::default();
            for (group, order) in self.order_info() {
                let mut rev: ReverseOrderInfo = AIndexMap::default();
                for (gi, (_, subgroups)) in order.iter().enumerate() {
                    for (si, (_, items)) in subgroups.iter().enumerate() {
                        for (ii, name) in items.iter().enumerate() {
                            rev.insert(name.clone(), (gi, si, ii));
                        }
                    }
                }
                out.insert(*group, rev);
            }
            out
        })
    }

    /// 复刻原始实现：recipe 自身缺 order/subgroup 时，从主产物派生
    /// （单产物 → main_product → 与配方同名的产物），优先 item，其次 fluid。
    pub(crate) fn recipe_derived_order(
        &self,
        record: &PrototypeRecord,
    ) -> (Option<String>, String) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            return (None, String::new());
        };
        let candidate: Option<&str> = if recipe.results.len() == 1 {
            recipe.results.first().map(product_name)
        } else if let Some(main) = recipe
            .main_product
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            Some(main)
        } else {
            recipe
                .results
                .iter()
                .find(|product| product_name(product) == record.name)
                .map(product_name)
        };
        let Some(candidate) = candidate else {
            return (None, String::new());
        };
        if let Some(base) = self
            .get(PrototypeGroup::Item, candidate)
            .and_then(|item| item.component::<PrototypeBaseComponent>())
        {
            return (base.subgroup.clone(), base.order.clone());
        }
        if let Some(base) = self
            .get(PrototypeGroup::Fluid, candidate)
            .and_then(|fluid| fluid.component::<PrototypeBaseComponent>())
        {
            return (base.subgroup.clone(), base.order.clone());
        }
        (None, String::new())
    }

    /// 构建某组的排序信息（参考原始 get_order_info 的三层结构）。
    fn build_order_info(&self, group: PrototypeGroup) -> OrderInfo {
        // 小组 → 大组 映射、小组 order、大组 order（原型数据）
        let mut subgroup_group: AIndexMap<String, String> = AIndexMap::default();
        let mut subgroup_order: AIndexMap<String, String> = AIndexMap::default();
        if let Some(sgs) = self.groups.get(&PrototypeGroup::ItemSubgroup) {
            for (name, r) in sgs {
                let group_name = r
                    .component::<ItemSubGroupComponent>()
                    .map(|c| c.group.clone())
                    .unwrap_or_default();
                let order = r
                    .component::<PrototypeBaseComponent>()
                    .map(|b| b.order.clone())
                    .unwrap_or_default();
                subgroup_group.insert(name.clone(), group_name);
                subgroup_order.insert(name.clone(), order);
            }
        }
        let mut group_order: AIndexMap<String, String> = AIndexMap::default();
        if let Some(gs) = self.groups.get(&PrototypeGroup::ItemGroup) {
            for (name, r) in gs {
                let order = r
                    .component::<PrototypeBaseComponent>()
                    .map(|b| b.order.clone())
                    .unwrap_or_default();
                group_order.insert(name.clone(), order);
            }
        }

        // 条目分组：大组 → 小组 → Vec<(order, name)>
        // order/subgroup 支持 fallback（复刻原始 get_order_info 前的派生逻辑）：
        // - recipe：自身 order/subgroup 为空时，从主产物（单产物 → main_product →
        //   同名产物）的 item/fluid 派生
        // - entity：从 place_result 指向该实体的 item 派生
        let other = "other".to_string();
        let place_result_map: Option<AIndexMap<String, String>> = if group == PrototypeGroup::Entity
        {
            Some(
                self.group(PrototypeGroup::Item)
                    .filter_map(|record| {
                        let place = record.component::<ItemComponent>()?.place_result.clone();
                        (!place.is_empty()).then_some((place, record.name.clone()))
                    })
                    .collect(),
            )
        } else {
            None
        };
        let mut grouped: AIndexMap<String, AIndexMap<String, Vec<(String, String)>>> =
            AIndexMap::default();
        if let Some(records) = self.groups.get(&group) {
            for (name, r) in records {
                let base = r.component::<PrototypeBaseComponent>();
                let own_subgroup = base.and_then(|b| b.subgroup.clone());
                let own_order = base.map(|b| b.order.clone()).unwrap_or_default();
                let (subgroup, order) = if own_order.is_empty() || own_subgroup.is_none() {
                    match group {
                        PrototypeGroup::Recipe => self.recipe_derived_order(r),
                        PrototypeGroup::Entity => place_result_map
                            .as_ref()
                            .and_then(|map| map.get(name))
                            .and_then(|item_name| self.get(PrototypeGroup::Item, item_name))
                            .and_then(|item| item.component::<PrototypeBaseComponent>())
                            .map(|base| (base.subgroup.clone(), base.order.clone()))
                            .unwrap_or_else(|| (own_subgroup, own_order)),
                        _ => (own_subgroup, own_order),
                    }
                } else {
                    (own_subgroup, own_order)
                };
                let (g, sg) = match &subgroup {
                    Some(sg_name) => (
                        subgroup_group
                            .get(sg_name)
                            .cloned()
                            .unwrap_or_else(|| other.clone()),
                        sg_name.clone(),
                    ),
                    None => (other.clone(), String::new()),
                };
                grouped
                    .entry(g)
                    .or_default()
                    .entry(sg)
                    .or_default()
                    .push((order, name.clone()));
            }
        }

        // 排序输出：大组按 order、小组按 order、条目按 (order, name)
        // （无 order 记录的组排最前，与原始 Option 比较一致）
        let mut out: OrderInfo = AIndexMap::default();
        let mut group_keys: Vec<String> = grouped.keys().cloned().collect();
        group_keys.sort_by(|a, b| group_order.get(a).cmp(&group_order.get(b)));
        for gk in group_keys {
            let subgroups = &grouped[&gk];
            let mut sg_keys: Vec<String> = subgroups.keys().cloned().collect();
            sg_keys.sort_by(|a, b| subgroup_order.get(a).cmp(&subgroup_order.get(b)));
            let mut sg_map: AIndexMap<String, Vec<String>> = AIndexMap::default();
            for sk in sg_keys {
                let mut items = subgroups[&sk].clone();
                items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                sg_map.insert(sk, items.into_iter().map(|(_, n)| n).collect());
            }
            out.insert(gk, sg_map);
        }
        out
    }

    /// 按 order 排序的品质名列表（0 = normal）。
    ///
    /// 品质等级 ↔ 名字的稳定映射（品质原型加载后不可变），供
    /// 品质分布计算与品质倍率查询复用——避免每次调用重复排序。
    pub fn quality_order(&self) -> &[String] {
        self.quality_order.get_or_init(|| {
            let qualities = self.groups.get(&PrototypeGroup::Quality);
            let Some(qualities) = qualities else {
                return Vec::new();
            };
            // name → next 链映射（品质等级顺序由 next 链定义，非 order）
            let next_of: AIndexMap<String, String> = qualities
                .iter()
                .filter_map(|(name, record)| {
                    record
                        .component::<QualityComponent>()
                        .and_then(|q| q.next.clone())
                        .map(|next| (name.clone(), next))
                })
                .collect();
            // 链头：内置 "normal"；否则第一个不是任何 next 目标的品质
            let head = qualities
                .keys()
                .find(|n| *n == "normal")
                .cloned()
                .or_else(|| {
                    qualities
                        .keys()
                        .find(|n| !next_of.values().any(|v| v == *n))
                        .cloned()
                });
            let Some(mut current) = head else {
                return Vec::new();
            };
            let mut order = Vec::new();
            let mut visited: std::collections::HashSet<String> = Default::default();
            // 沿 next 链遍历（visited 防 mod 数据成环）
            while visited.insert(current.clone()) {
                order.push(current.clone());
                match next_of.get(&current) {
                    Some(next) => current = next.clone(),
                    None => break,
                }
            }
            // 链外品质（无 next 关系的独立品质不用管）
            // let mut extra: Vec<(String, String)> = qualities
            //     .keys()
            //     .filter(|n| !visited.contains(*n))
            //     .map(|name| {
            //         let order = qualities
            //             .get(name)
            //             .and_then(|r| r.component::<PrototypeBaseComponent>())
            //             .map(|b| b.order.clone())
            //             .unwrap_or_default();
            //         (order, name.clone())
            //     })
            //     .collect();
            // extra.sort_by(|a, b| a.0.cmp(&b.0));
            // order.extend(extra.into_iter().map(|(_, n)| n));
            order
        })
    }

    /// SpentFluidSpecification.temperature defaults to 0 in schema 2.1.22.
    /// The generated type cannot distinguish an omitted value from explicit
    /// 0 °C. Keep the existing output-fluid default in this ambiguous case.
    pub fn spent_fluid_temperature(&self, spent: &SpentFluidSpecification) -> f64 {
        if spent.temperature != 0. {
            return spent.temperature;
        }
        self.get(PrototypeGroup::Fluid, &spent.name)
            .and_then(PrototypeRecord::component::<FluidComponent>)
            .map_or(0., |fluid| fluid.default_temperature)
    }

    /// An unfiltered inlet can draw any compatible fluid. Collect the possible
    /// outputs once in the temperature index, never in the pricing loop.
    fn visit_spent_temperatures<'a>(
        &'a self,
        filter: Option<&str>,
        effective: impl Fn(&'a FluidComponent) -> Option<&'a SpentFluidSpecification>,
        mut include: impl FnMut(&str, f64),
    ) {
        let mut visit = |record: &'a PrototypeRecord| {
            if let Some(spent) = record.component::<FluidComponent>().and_then(&effective) {
                include(&spent.name, self.spent_fluid_temperature(spent));
            }
        };
        if let Some(name) = filter {
            if let Some(record) = self.get(PrototypeGroup::Fluid, name) {
                visit(record);
            }
        } else {
            self.group(PrototypeGroup::Fluid).for_each(visit);
        }
    }

    /// 流体的可用温度表：流体名 → 排序去重的温度集合。
    ///
    /// 收集点（报告制）：
    /// ① 配方的流体温度——**输入**（ingredient）的 temperature / minimum_temperature
    ///    / maximum_temperature（下游配方真正接受的温度区间上下界，heat-fluid-inside
    ///    的锅炉要加热对齐的目标；区间内部的点永远不如边界划算）与**产物**（result）
    ///    的 temperature；
    /// ② 机器及流体能量源的输入温度限制、废液出口温度以及 Boiler.target_temperature；
    /// ③ 流体自身的默认温度与最高温度。
    /// 调用方可据此构造温度区间子类型或显式候选流；仓库本身不展开决策。
    pub fn fluid_temperatures(&self) -> &AIndexMap<String, Vec<i32>> {
        self.fluid_temps.get_or_init(|| {
            let mut out: AIndexMap<String, Vec<i32>> = AIndexMap::default();
            let add = |out: &mut AIndexMap<String, Vec<i32>>, name: &str, temp: f64| {
                let t = temp as i32;
                if let Some(list) = out.get_mut(name) {
                    if !list.contains(&t) {
                        list.push(t);
                    }
                } else {
                    out.insert(name.to_string(), vec![t]);
                }
            };
            let add_bounds = |out: &mut AIndexMap<String, Vec<i32>>,
                              box_: &crate::generated_components::FluidBox,
                              minimum: Option<f64>,
                              maximum: Option<f64>| {
                let Some(filter) = &box_.filter else {
                    return;
                };
                if let Some(t) = minimum {
                    add(out, filter, t);
                }
                if let Some(t) = maximum {
                    add(out, filter, t);
                }
            };
            // 收集点 1：配方的流体温度——输入区间上下界（ingredient）+ 产物温度（result）
            for record in self
                .groups
                .get(&PrototypeGroup::Recipe)
                .into_iter()
                .flat_map(|m| m.values())
            {
                if let Some(recipe) = record.component::<RecipeComponent>() {
                    for ingredient in &recipe.ingredients {
                        if let crate::types::Ingredient::Fluid(fluid) = ingredient {
                            if let Some(t) = fluid.temperature {
                                add(&mut out, &fluid.name, t);
                            }
                            if let Some(t) = fluid.minimum_temperature {
                                add(&mut out, &fluid.name, t);
                            }
                            if let Some(t) = fluid.maximum_temperature {
                                add(&mut out, &fluid.name, t);
                            }
                        }
                    }
                    for result in &recipe.results {
                        if let crate::types::Product::Fluid(f) = result
                            && let Some(t) = f.temperature
                        {
                            add(&mut out, &f.name, t);
                        }
                    }
                }
            }
            // 收集点 2：2.1.22 的消费者输入温度筛选（不再位于 FluidBox）。
            for record in self
                .groups
                .get(&PrototypeGroup::Entity)
                .into_iter()
                .flat_map(|m| m.values())
            {
                if let Some(b) = record.component::<BoilerComponent>() {
                    add_bounds(
                        &mut out,
                        &b.fluid_box,
                        b.minimum_input_temperature,
                        b.maximum_input_temperature,
                    );
                    if let Some(t) = b.target_temperature
                        && let Some(filter) = &b.output_fluid_box.filter
                    {
                        add(&mut out, filter, t);
                    }
                }
                if let Some(g) = record.component::<GeneratorComponent>() {
                    add_bounds(
                        &mut out,
                        &g.fluid_box,
                        g.minimum_input_temperature,
                        g.maximum_input_temperature,
                    );
                    if let Some(filter) = &g.fluid_box.filter {
                        add(&mut out, filter, g.maximum_temperature);
                    }
                    if g.output_fluid_box.is_some() {
                        self.visit_spent_temperatures(
                            g.fluid_box.filter.as_deref(),
                            |input| g.effective_spent_fluid(input),
                            |name, temp| add(&mut out, name, temp),
                        );
                    }
                }
                macro_rules! input_bounds {
                    ($($component:ty),*) => {$(
                        if let Some(c) = record.component::<$component>() {
                            add_bounds(
                                &mut out, &c.input_fluid_box,
                                c.minimum_input_temperature, c.maximum_input_temperature,
                            );
                        }
                    )*};
                }
                input_bounds!(
                    crate::FusionGeneratorComponent,
                    crate::FusionReactorComponent
                );
                if let Some(c) = record.component::<crate::MiningDrillComponent>()
                    && let Some(box_) = &c.input_fluid_box
                {
                    add_bounds(
                        &mut out,
                        box_,
                        c.minimum_input_temperature,
                        c.maximum_input_temperature,
                    );
                }
                if let Some(c) = record.component::<crate::ThrusterComponent>() {
                    add_bounds(
                        &mut out,
                        &c.fuel_fluid_box,
                        c.minimum_fuel_temperature,
                        c.maximum_fuel_temperature,
                    );
                    add_bounds(
                        &mut out,
                        &c.oxidizer_fluid_box,
                        c.minimum_oxidizer_temperature,
                        c.maximum_oxidizer_temperature,
                    );
                }
                macro_rules! source_bounds {
                    ($($component:ty),*) => {$(
                        if let Some(c) = record.component::<$component>()
                            && let crate::types::EnergySource::Fluid(source) = &c.energy_source
                        {
                            add_bounds(
                                &mut out, &source.fluid_box,
                                source.minimum_input_temperature, source.maximum_input_temperature,
                            );
                            if source.output_fluid_box.is_some() {
                                self.visit_spent_temperatures(
                                    source.fluid_box.filter.as_deref(),
                                    |input| source.effective_spent_fluid(input),
                                    |name, temp| add(&mut out, name, temp),
                                );
                            }
                        }
                    )*};
                }
                source_bounds!(
                    BoilerComponent,
                    CraftingMachineComponent,
                    crate::MiningDrillComponent,
                    crate::ReactorComponent,
                    crate::OffshorePumpComponent,
                    crate::AgriculturalTowerComponent
                );
            }
            // 收集点 ③：流体自身的默认温度与最高温度。
            //
            // 少了这两项，`BoilerMechanic.temperature: None`（语义 = 用流体默认温度）
            // 连自己工作在哪一档都不在表里，枚举层就没有落点；而发电机的可行温度
            // 区间上界也来自这里。
            for (name, record) in self
                .groups
                .get(&PrototypeGroup::Fluid)
                .into_iter()
                .flat_map(|group| group.iter())
            {
                if let Some(fluid) = record.component::<FluidComponent>() {
                    add(&mut out, name, fluid.default_temperature);
                    add(&mut out, name, fluid.max_temperature());
                }
            }
            self.add_fusion_temperatures(&mut out, &Default::default());
            for list in out.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
            out
        })
    }
    /// 惰性派生：科技反向依赖（科技只声明 `prerequisites`，这里预处理"谁依赖我"）。
    pub fn technology_dependents(&self) -> &AIndexMap<String, Vec<String>> {
        self.technology_dependents.get_or_init(|| {
            let mut out: AIndexMap<String, Vec<String>> = AIndexMap::default();
            if let Some(techs) = self.groups.get(&PrototypeGroup::Technology) {
                for (tech_name, record) in techs {
                    if let Some(tech) = record.component::<TechnologyComponent>() {
                        for prereq in &tech.prerequisites {
                            out.entry(prereq.clone())
                                .or_default()
                                .push(tech_name.clone());
                        }
                    }
                }
            }
            out
        })
    }

    /// 记录总数。
    pub fn len(&self) -> usize {
        self.groups.values().map(|m| m.len()).sum()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

/// 聚合标签推导：组件集合 → 组。
///
/// 含 EntityComponent → Entity；含 ItemComponent → Item；
/// 否则 → Other(原始 type_)。与游戏 `LuaPrototypes` 的聚合一致。
pub fn derive_group(
    type_: &str,
    components: &AIndexMap<&'static str, ComponentValue>,
) -> PrototypeGroup {
    if components.contains_key("EntityComponent") {
        PrototypeGroup::Entity
    } else if components.contains_key("ItemComponent") {
        PrototypeGroup::Item
    } else {
        prototype_group_from_type(type_)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comp(name: &'static str) -> AIndexMap<&'static str, ComponentValue> {
        let mut m = AIndexMap::default();
        m.insert(
            name,
            deserialize_component(name, &serde_json::json!({})).unwrap(),
        );
        m
    }

    #[test]
    fn derive_group_by_components() {
        // EntityComponent → Entity（组装机等实体子类型）
        assert_eq!(
            derive_group("assembling-machine", &comp("EntityComponent")),
            PrototypeGroup::Entity
        );
        // ItemComponent → Item
        assert_eq!(
            derive_group("item", &comp("ItemComponent")),
            PrototypeGroup::Item
        );
        // 无 Entity/Item 组件 → 强类型变体（关注类型）
        assert_eq!(
            derive_group("recipe", &comp("RecipeComponent")),
            PrototypeGroup::Recipe
        );

        // 同时含 Entity 与 Item（物品实体）→ Entity 优先（LuaPrototypes 语义）
        let mut m = comp("EntityComponent");
        m.insert(
            "ItemComponent",
            deserialize_component("ItemComponent", &serde_json::json!({})).unwrap(),
        );
        assert_eq!(derive_group("item", &m), PrototypeGroup::Entity);
    }

    #[test]
    fn order_info_falls_back_to_item_for_recipes_and_entities() {
        let dump = serde_json::json!({
            "item-group": {
                "intermediate-products": { "name": "intermediate-products", "order": "d" }
            },
            "item-subgroup": {
                "smelting": { "name": "smelting", "group": "intermediate-products", "order": "a" },
                "raw-material": { "name": "raw-material", "group": "intermediate-products", "order": "b" },
                "production-machine": { "name": "production-machine", "group": "intermediate-products", "order": "c" }
            },
            "item": {
                "iron-plate": {
                    "name": "iron-plate",
                    "subgroup": "smelting",
                    "order": "b[smelting]-2",
                    "stack_size": 100
                },
                "assembling-machine-1": {
                    "name": "assembling-machine-1",
                    "subgroup": "production-machine",
                    "order": "a[assembling-machine-1]",
                    "stack_size": 50,
                    "place_result": "assembling-machine-1"
                }
            },
            "recipe": {
                // 缺 order/subgroup：应从唯一产物 iron-plate 派生
                "iron-plate": {
                    "name": "iron-plate",
                    "category": "smelting",
                    "energy_required": 3.2,
                    "results": [{ "type": "item", "name": "iron-plate", "amount": 1 }]
                }
            },
            "assembling-machine": {
                // 缺 order/subgroup：应从 place_result 对应的 item 派生
                "assembling-machine-1": { "name": "assembling-machine-1" }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();

        let recipe_order = &store.order_info()[&PrototypeGroup::Recipe];
        assert!(
            recipe_order["intermediate-products"]["smelting"].contains(&"iron-plate".to_string()),
            "recipe 应落入主产物 iron-plate 的 组/小组：{recipe_order:?}"
        );

        let entity_order = &store.order_info()[&PrototypeGroup::Entity];
        assert!(
            entity_order["intermediate-products"]["production-machine"]
                .contains(&"assembling-machine-1".to_string()),
            "entity 应落入 place_result 对应 item 的 组/小组：{entity_order:?}"
        );
    }

    /// 温度表必须收**流体自身**的默认温度与最高温度（收集点 ③）。
    ///
    /// 少了这两项，`BoilerMechanic.temperature: None`（语义 = 用流体默认温度）
    /// 连自己工作在哪一档都不在表里，枚举层就没有落点；发电机的可行温度区间
    /// 上下界也来自这里。
    #[test]
    fn fluid_temperatures_include_fluid_default_and_max() {
        let dump = serde_json::json!({
            "fluid": {
                "steam": {
                    "type": "fluid", "name": "steam",
                    "default_temperature": 15, "max_temperature": 5000
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("steam")
            .cloned()
            .unwrap_or_default();
        assert!(temps.contains(&15), "缺流体默认温度：{temps:?}");
        assert!(temps.contains(&5000), "缺流体最高温度：{temps:?}");
    }

    /// 锅炉的输出温度（`target_temperature`，挂在 output_fluid_box 的 filter 上）
    /// 必须进表：它是「某个温度到底有没有产出点」的唯一来源。
    #[test]
    fn fluid_temperatures_include_boiler_target_temperature() {
        let dump = serde_json::json!({
            "fluid": {
                "steam": { "type": "fluid", "name": "steam", "default_temperature": 15 }
            },
            "boiler": {
                "heat-exchanger": {
                    "type": "boiler", "name": "heat-exchanger",
                    "target_temperature": 415,
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" }
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("steam")
            .cloned()
            .unwrap_or_default();
        assert!(temps.contains(&415), "缺锅炉 target_temperature：{temps:?}");
    }

    /// 配方**输入**流体的温度区间上下界必须进表。
    ///
    /// heat-fluid-inside 的锅炉要把流体加热到下游配方真正接受的温度上，而温度区间
    /// 内部的点永远不如边界划算（升温单调变贵）：下界是"刚够用"，上界是"最高可用"，
    /// 区间之外要么不被接受、要么更贵。所以打表只需收这两个边界。
    #[test]
    fn fluid_temperatures_include_recipe_input_bounds() {
        let dump = serde_json::json!({
            "fluid": {
                "naphtha": {
                    "type": "fluid", "name": "naphtha",
                    "default_temperature": 25, "max_temperature": 500
                }
            },
            "recipe": {
                "reforming": {
                    "type": "recipe", "name": "reforming",
                    "ingredients": [{
                        "type": "fluid", "name": "naphtha", "amount": 1,
                        "minimum_temperature": 350, "maximum_temperature": 450
                    }],
                    "results": []
                }
            }
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let temps = store
            .fluid_temperatures()
            .get("naphtha")
            .cloned()
            .unwrap_or_default();
        for temperature in [25, 350, 450, 500] {
            assert!(
                temps.contains(&temperature),
                "缺输入区间边界/流体温度 {temperature}：{temps:?}"
            );
        }
    }
}
