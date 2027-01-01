//! Prepare, validate and publish an automatic plan in one transaction.
use super::*;

// Keep the public defaults, but reject misspelled fields before creating a
// project. Shared game types also need a strict read at this command boundary.
metatorio_json::json_record! {
    /// 一个目标：**物品或流体**（原型 id 或本地化名）+ 可选品质 + 可选温度区间 + 每秒速率。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    pub(super) struct AutoPlanTarget {
        /// 目标名：原型 id（`iron-plate` / `steam`）或本地化名（`铁板` / `蒸汽`）都行；
        /// 优先精确 id，其次按忽略分隔符的名字唯一匹配。同名时用 quality 指定物品，temperature 指定流体。
        pub(super) item: String,
        /// 品质（`normal` / `uncommon` / …）；省略 = `normal`。仅物品有意义。
        #[serde(default)]
        pub(super) quality: Option<String>,
        /// 流体目标的温度闭区间 `[下限, 上限]`。端点可含小数，省略时取原型默认温度至最高温度。
        /// 显式区间属于流的身份，`[500, 500]` 只接受 500°C。
        #[serde(default)]
        pub(super) temperature: Option<[metatorio_core::Temperature; 2]>,
        /// 目标速率（每秒，time_scale 只影响显示）。
        pub(super) amount: f64,
    }
}

metatorio_json::json_record! {
    /// 插件策略。
    #[derive(Debug, Default, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanModules {
        /// 用「每类别 tier 最高的插件」填充枚举列表（需要 `quality`）。
        #[serde(default)]
        best: bool,
        /// `best` 使用的品质，省略时沿用新项目主品质。
        #[serde(default)]
        quality: Option<String>,
        /// 从枚举列表里剔除的插件（原型 id + 品质，在 `best` 之后应用）。
        #[serde(default, deserialize_with = "metatorio_json::reject_unknown")]
        exclude: Vec<IdWithQuality>,
    }
}

metatorio_json::json_record! {
    /// 插件塔方案（自动规划叠加的插件塔配置）。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanBeacon {
        /// 插件塔本体（id + 品质）。
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        beacon: IdWithQuality,
        /// 插件塔数量；省略 = 1。
        #[serde(default)]
        count: Option<usize>,
        /// 共享比例（平均一个塔覆盖几台机器）；省略 = 1.0。
        #[serde(default)]
        share: Option<f64>,
        /// 塔内插件（数量是「塔内插件数」，不是塔数量）。
        #[serde(default)]
        modules: Vec<AutoPlanBeaconModule>,
    }
}

metatorio_json::json_record! {
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanBeaconModule {
        /// 塔内插件的原型 id 和品质。
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        module: IdWithQuality,
        #[serde(default)]
        count: Option<usize>,
    }
}

metatorio_json::json_record! {
    /// 外部输入：手动指定原料来源（**这才是「放宽严格供给」的正确做法**——
    /// 自动规划总是严格供给，缺什么就在这里声明什么，而不是关掉严格供给）。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanExternalInput {
        /// 流中的原型使用原始 id（`{"Item":{"id":"iron-plate","quality":"normal"}}` / `{"Fluid":{…}}` / `"Electricity"`）。
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        flow: DualVar,
        /// 惩罚系数；省略 = 1.0。
        #[serde(default)]
        penalty: Option<f64>,
    }
}

/// `auto_plan` 的参数：把群里 bot 实际用过的配置序列收敛成**一个入口**。
///
/// 一次调用内部依次执行：新建项目 → （可选绑定上下文）→ 新建工厂 →
/// 星球/主品质 → 目标（多个）→ 外部输入 → 插件策略 → 插件塔方案 → 触发自动规划。
/// 与逐条 `dispatch` 相比，人只需记一个工具、AI 只需一次调用。
#[derive(Debug, Clone, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct AutoPlanParams {
    /// 目标列表（至少一个）。
    pub(super) targets: Vec<AutoPlanTarget>,
    /// 项目名；省略 = “自动规划”。
    #[serde(default)]
    project_name: Option<String>,
    /// 工厂名；省略 = “主工厂”。
    #[serde(default)]
    factory_name: Option<String>,
    /// 星球（工厂设置，如 `nauvis` / `vulcanus`）；省略 = 保持新工厂默认（nauvis）。
    #[serde(default)]
    planet: Option<String>,
    /// 新项目的默认主品质，省略时为 `normal`。
    #[serde(default)]
    major_quality: Option<String>,
    /// 新项目默认的插件策略（最佳 / 剔除）。
    #[serde(default)]
    modules: Option<AutoPlanModules>,
    /// 新项目默认的枚举插件塔方案。
    #[serde(default)]
    beacons: Vec<AutoPlanBeacon>,
    /// 外部输入（手动指定原料来源）。
    #[serde(default)]
    external_inputs: Vec<AutoPlanExternalInput>,
    /// 绑定到某个游戏上下文 id；省略 = 当前激活上下文。
    #[serde(default)]
    context_id: Option<String>,
    /// 幂等键：同一个 id 的重复调用只应用一次，重试直接拿回上次载荷。
    #[serde(default)]
    request_id: Option<String>,
}

/// 组装 `auto_plan` 在「项目与工厂都已建好」之后要依次执行的消息序列
/// （纯函数：`project`/`factory` id 由工具按 `created` 回填后传入）。
///
/// **这里不建工厂**：工厂必须由工具先建，才能拿到 id 去组装工厂级消息；本函数若
/// 再发一条 `add-factory`，一个 `auto_plan` 调用就会给项目留下两个工厂（一个是
/// 刚配好的、一个是空模板）——实测踩到过：项目里凭空多出一个 12 机制的 `主工厂`。
///
/// 顺序有讲究：
/// 1. **星球/主品质在目标之前**：它们决定求解环境（太阳能系数、允许的品质档）；
/// 2. 目标 → 外部输入：先确定「要什么」，再声明「从哪来」；
/// 3. `best` 模块（整体替换枚举列表）**在剔除之前**，否则剔除会被覆盖；
/// 4. 配置插件塔。只有整份草稿发布成功后，才能用正式 ID 启动规划。
pub(super) fn auto_plan_body_messages(
    params: &AutoPlanParams,
    project: ProjectId,
    factory: FactoryId,
    targets: &[(DualVar, f64)],
) -> Vec<AppMessage> {
    let mut messages = Vec::new();
    let edit = |action| AppMessage::edit(project, factory, action);
    if let Some(planet) = &params.planet {
        messages.push(edit(ScopeAction::Context(
            FactoryContextAction::SetPlanet {
                planet: Some(planet.clone()),
            },
        )));
    }
    let defaults = |action| AppMessage::Settings {
        project,
        target: None,
        action,
    };
    if let Some(quality) = &params.major_quality {
        messages.push(defaults(SettingAction::replace::<fields::MajorQuality>(
            quality.clone(),
        )));
    }
    if !targets.is_empty() {
        messages.push(edit(ScopeAction::Target(TargetAction::AddMany {
            targets: targets
                .iter()
                .map(|(flow, amount)| NewTarget {
                    resource: flow.clone().into(),
                    amount: *amount,
                })
                .collect(),
        })));
    }
    if !params.external_inputs.is_empty() {
        let prices = params
            .external_inputs
            .iter()
            .map(|input| ExternalPrice {
                resource: input.flow.clone().into(),
                penalty: input.penalty.unwrap_or(1.0),
            })
            .collect();
        messages.push(edit(ScopeAction::ExternalInput(
            ExternalInputAction::SetPrices { prices },
        )));
    }
    let planning = |action| defaults(SettingAction::Planning(action));
    if let Some(modules) = &params.modules {
        if modules.best {
            let quality = modules
                .quality
                .clone()
                .or_else(|| params.major_quality.clone())
                .unwrap_or_else(|| "normal".to_string());
            messages.push(planning(PlanningAction::UseBestModules { quality }));
        }
        for module in &modules.exclude {
            messages.push(planning(PlanningAction::RemoveEnumeratedModule {
                module: module.clone(),
            }));
        }
    }
    for (index, beacon) in params.beacons.iter().enumerate() {
        // 新项目的枚举插件塔列表从空开始，因此这里逐个 append，index 即序号。
        messages.push(planning(PlanningAction::AddEnumeratedBeacon));
        let plan = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![BeaconConfig {
                    beacon: beacon.beacon.clone(),
                    count: beacon.count.unwrap_or(1),
                    share: beacon.share.unwrap_or(1.0),
                    modules: beacon
                        .modules
                        .iter()
                        .map(|entry| (entry.module.clone(), entry.count.unwrap_or(1)))
                        .collect(),
                }],
            },
        };
        messages.push(planning(PlanningAction::SetEnumeratedBeacon {
            beacon: index,
            plan,
        }));
    }
    messages
}

/// Literal item / fluid IDs have precedence over every search alias. A type
/// mismatch on a real ID must never retarget the request to another prototype.
fn target_identity<'a>(
    target: &AutoPlanTarget,
    candidates: impl Iterator<Item = (PrototypeGroup, &'a str)>,
) -> Result<Option<(PrototypeGroup, String)>, String> {
    let mut matched: Option<(PrototypeGroup, &str)> = None;
    let mut mismatch = None;
    for (kind, name) in candidates {
        if kind == PrototypeGroup::Item && target.temperature.is_some() {
            mismatch = Some("物品不接受 temperature");
            continue;
        }
        if kind == PrototypeGroup::Fluid && target.quality.is_some() {
            mismatch = Some("流体不接受 quality");
            continue;
        }
        if let Some((other, id)) = matched
            && (other, id) != (kind, name)
        {
            return Err(format!(
                "目标「{}」有多个匹配：{id} [{}]、{name} [{}]。请用原型 id，同名物品指定 quality，流体指定 temperature",
                target.item,
                other.key(),
                kind.key()
            ));
        }
        matched = Some((kind, name));
    }
    match (matched, mismatch) {
        (Some((kind, id)), _) => Ok(Some((kind, id.to_owned()))),
        (None, Some(reason)) => Err(format!("目标「{}」的{reason}", target.item)),
        (None, None) => Ok(None),
    }
}

/// Only a name without an exact ID needs the localized catalog lookup. Keep
/// typo/partial matches for diagnostics, never as candidates for a write.
pub(super) fn resolve_auto_plan_targets(
    index: &CatalogIndex,
    store: &PrototypeStore,
    targets: &[AutoPlanTarget],
) -> Result<Vec<(DualVar, f64)>, String> {
    let search = std::cell::LazyCell::new(|| name_resolver(index.entries.iter(), 8));
    let mut resolved = Vec::with_capacity(targets.len());
    for target in targets {
        if !(target.amount.is_finite() && target.amount > 0.0) {
            return Err(format!(
                "目标「{}」的 amount 必须是正数（每秒速率）",
                target.item
            ));
        }
        let groups = [PrototypeGroup::Item, PrototypeGroup::Fluid];
        let native = groups
            .into_iter()
            .filter(|group| store.get(*group, &target.item).is_some())
            .map(|group| (group, target.item.as_str()));
        let (kind, name) = if let Some(identity) = target_identity(target, native)? {
            identity
        } else {
            let outcome = search(&target.item);
            let aliases = outcome.exact.iter().filter_map(|hit| {
                let group = groups.into_iter().find(|group| group.key() == hit.kind)?;
                Some((group, hit.name.as_str()))
            });
            target_identity(target, aliases)?.ok_or_else(|| {
                format!("找不到物品或流体「{}」{}", target.item, name_hint(&outcome))
            })?
        };
        let flow = if kind == PrototypeGroup::Fluid {
            let temperature = match target.temperature {
                Some(range) => range,
                None => {
                    let fluid = store
                        .get(PrototypeGroup::Fluid, &name)
                        .and_then(|record| record.component::<FluidComponent>())
                        .ok_or_else(|| format!("无法读取流体「{name}」的原型"))?;
                    fluid_temperature_range(fluid).ok_or_else(|| {
                        format!("流体「{name}」的原型温度范围无效，无法推断 temperature")
                    })?
                }
            };
            let flow = DualVar::fluid(name, temperature);
            metatorio_runtime::validate::require_flow(store, &flow)
                .map_err(|err| err.to_string())?;
            flow
        } else {
            let quality = target
                .quality
                .clone()
                .unwrap_or_else(|| "normal".to_string());
            DualVar::item(IdWithQuality::new(name, quality))
        };
        resolved.push((flow, target.amount));
    }
    Ok(resolved)
}

/// 「近似候选」提示：把精确/模糊/错拼命中压成短标签，附在报错里。
fn name_hint(outcome: &ResolvedQuery) -> String {
    let mut hints: Vec<String> = outcome
        .exact
        .iter()
        .chain(outcome.partial.iter())
        .take(5)
        .map(|hit| format!("{} [{}]", hit.name, hit.kind))
        .collect();
    hints.extend(outcome.typo.iter().take(3).map(|hit| {
        format!(
            "{} [{}]（错拼? d={}）",
            hit.name,
            hit.kind,
            hit.distance.unwrap_or(0)
        )
    }));
    if hints.is_empty() {
        "，请用 localized_names 核对原型 id".into()
    } else {
        format!("，近似候选：{}", hints.join("、"))
    }
}

/// Only after the transaction fails, find a missing ID to suggest corrections.
/// Component, quality, price and flow validation live in the runtime.
fn missing_plan_id<'a>(store: &PrototypeStore, params: &'a AutoPlanParams) -> Option<&'a str> {
    use PrototypeGroup::{Entity, Fluid, Item};
    let modules = params
        .modules
        .iter()
        .flat_map(|m| &m.exclude)
        .chain(
            params
                .beacons
                .iter()
                .flat_map(|b| b.modules.iter().map(|m| &m.module)),
        )
        .map(|m| (Item, m.id.as_str()));
    let beacons = params
        .beacons
        .iter()
        .map(|b| (Entity, b.beacon.id.as_str()));
    let inputs = params.external_inputs.iter().filter_map(|input| {
        let flow = &input.flow;
        if let Some(item) = flow.item_id() {
            Some((Item, item.id.as_str()))
        } else if let Some(entity) = flow.entity_id() {
            Some((Entity, entity.id.as_str()))
        } else {
            flow.get::<port::Fluid>()
                .map(|fluid| (Fluid, fluid.name.as_str()))
        }
    });
    modules
        .chain(beacons)
        .chain(inputs)
        .find_map(|(kind, id)| store.get(kind, id).is_none().then_some(id))
}

#[tool_router(router = plan_tools, vis="pub(super)")]
impl FactoryTools {
    /// 一站式入口：建项目/工厂 + 配好目标/星球/品质/插件/插件塔/外部输入，然后
    /// **立刻返回**并异步跑自动规划。
    ///
    /// 群里的实测反馈：每次手拼 `dispatch` 序列既费人又费 AI（而且容易漏配严格
    /// 供给）。这个入口把那条序列固定下来，并把「跑得久」的规划甩到后台。
    #[tool(
        description = "**权威一站式入口**：一条调用建好项目 + 工厂，配好目标 / 星球 / \
        主品质 / 插件 / 插件塔 / 外部输入，然后**异步**开跑自动规划并**立刻返回**。  \
        规划工厂请用这个入口，**不要**一个个配方手工往里加——规划器的强项是从目标\
        反推整条链，手工拼装既费力又容易漏配严格供给。  \
        必填 `targets` = [{ item, quality?, temperature?, amount }]：`item` 可给原型 id\
        （`iron-plate` / `steam`）或本地化名（`铁板` / `蒸汽`）。原型 id 优先，找不到时\
        才按忽略分隔符的名字查找。物品和流体同名时请用 `quality` 指定物品或用\
        `temperature` 指定流体。无法唯一确定时拒绝建项。**物品和\
        流体都接受**：流体目标用 `temperature: [下限, 上限]` 指定闭温区，支持小数。\
        省略时取原型默认温度至最高温度的完整闭区间。\
        `[500,500]` 只要 500°C 的蒸汽。拼错、或给了不存在的类型会被拒绝并附候选（拿不准先用 `localized_names`\
        查）；物品给 `temperature`、流体给 `quality` 会**显式报错**，不静默忽略。  \
        只有目标 `item` 支持按名字查找。`modules.exclude`、`beacons[].beacon`、\
        `beacons[].modules[].module`、`external_inputs[].flow` 内的原型必须使用原始 id。\
        配置未通过校验时不会创建项目。  \
        可选：`planet`、`major_quality`、`modules` = {best, quality, exclude[]}、\
        `beacons` = [{beacon:{id,quality}, count?, share?, modules:[{module,count?}]}]、\
        `external_inputs` = [{flow, penalty?}]（**缺原料就在这里声明外部输入**——\
        自动规划**永远**严格供给，没有开关）、`project_name`、`factory_name`、\
        `context_id`、`request_id`（幂等重试）。  \
        返回新建的 `project`/`factory` id、`{\"auto_plan\": {\"status\": \"running\"}}`\
        与 `poll` 提示；稍后用 `get_planning_state` 带 poll.arguments 所给项目和 target 读\
        `auto_plan.status`（`running`/`done`/`failed`），done 时还要检查 diagnostics 中的保存错误。  \
        所有流量都是「每秒」。"
    )]
    pub(super) async fn auto_plan(
        &self,
        Parameters(params): Parameters<AutoPlanParams>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        if params.targets.is_empty() {
            return Err(McpError::invalid_params(
                "targets 至少给一个目标".to_string(),
                None,
            ));
        }
        let request =
            match Write::begin(&host, RequestKind::AutoPlan, params.request_id.as_deref()).await? {
                Admission::Replay(payload, error) => return Ok(self.plan_reply(payload, error)),
                Admission::Start(request) => request,
            };
        // A disabled capability must not leave an empty project or job.
        metatorio_runtime::solve::planning::check_available(
            &host
                .state()
                .games()
                .map_err(|e| McpError::invalid_params(e, None))?,
        )
        .map_err(|e| McpError::invalid_params(e, None))?;
        // Resolve target aliases and stage the private project against the same installation.
        let state = host.state();
        let context_id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|error| McpError::invalid_params(error, None))?;
        ensure_context_loaded_offlock(state, &context_id)
            .await
            .map_err(|error| McpError::invalid_params(format!("读取原型库失败: {error}"), None))?;
        let task = with_runtime(state, |runtime| {
            runtime
                .new_project_task(&context_id)
                .map_err(|e| e.to_string())
        })
        .map_err(|error| McpError::invalid_params(error, None))?;
        let store = task.store().clone();
        let index = catalog_for_store(state, &context_id, store.clone())
            .await
            .map_err(|error| McpError::invalid_params(format!("读取目录失败: {error}"), None))?;
        // Only stage the draft on a worker. If the caller drops this future
        // at the await, nobody can publish the abandoned draft.
        let (prepared, params, targets) = tokio::task::spawn_blocking(move || {
            let targets = resolve_auto_plan_targets(&index, &store, &params.targets)?;
            let prepared = task
                .build(
                    params
                        .project_name
                        .clone()
                        .unwrap_or_else(|| "自动规划".into()),
                    params
                        .factory_name
                        .clone()
                        .unwrap_or_else(|| "主工厂".into()),
                    |p, f| auto_plan_body_messages(&params, p, f, &targets),
                )
                .map_err(|error| {
                    // The transaction validates typed IDs and prices. Search is
                    // only a diagnostic aid and can never authorize a write.
                    let hint = missing_plan_id(&store, &params)
                        .map(|name| {
                            let result = resolve_index_entry(&index.entries, name, 8);
                            format!("。请核对原型 id「{name}」{}", name_hint(&result))
                        })
                        .unwrap_or_default();
                    format!("auto_plan 配置失败: {error}{hint}")
                })?;
            Ok::<_, String>((prepared, params, targets))
        })
        .await
        .map_err(|error| McpError::internal_error(format!("准备自动规划失败: {error}"), None))?
        .map_err(|error| McpError::invalid_params(error, None))?;

        // No suspension point between publication, scheduling and completion
        // of the idempotency claim. No public rollback edits.
        let (published, guard) = with_runtime(state, |runtime| {
            writes::require_workspace(request.workspace, runtime).map_err(|e| e.to_string())?;
            metatorio_runtime::solve::planning::check_available(runtime.games())?;
            let receipt = prepared.publish(runtime).map_err(|e| e.to_string())?;
            let guard = runtime
                .edit_guard(receipt.created.projects[0])
                .map_err(|e| e.to_string())?;
            Ok((receipt, guard))
        })
        .map_err(|error| McpError::invalid_params(error, None))?;
        let project = guard.project;
        let factory = published
            .created
            .single_factory()
            .expect("published planning factory");
        let created_targets = published.created.targets;
        let created_inputs = published.created.external_inputs;
        let status = "running";
        spawn_auto_plan(host.clone(), factory.into(), guard);
        host.state().changed(Some(published.revision));
        let modules_best = params.modules.as_ref().is_some_and(|modules| modules.best);
        let modules_excluded = params
            .modules
            .as_ref()
            .map(|modules| modules.exclude.len())
            .unwrap_or(0);
        let payload = serde_json::json!({
            "project": project.0,
            "factory": factory.0,
            "created": {
                "project": project.0,
                "factory": factory.0,
                "targets": created_targets,
                "external_inputs": created_inputs,
            },
            "applied": {
                "planet": params.planet,
                "major_quality": params.major_quality,
                "context_id": params.context_id,
                // 目标是**流**（物品或带温度的流体），原样回显 `DualVar`：
                // `{"Item":{"id":..,"quality":..}}` 或 `{"Fluid":{"name":..,"temperature":[lo,hi]}}`。
                "targets": targets.iter().map(|(flow, amount)| serde_json::json!({
                    "flow": flow,
                    "amount": amount,
                })).collect::<Vec<_>>(),
                "external_inputs": created_inputs.len(),
                "modules_best": modules_best,
                "modules_excluded": modules_excluded,
                "beacons": params.beacons.len(),
            },
            "auto_plan": { "status": status },
            "poll": {"arguments": { "project": project, "target": factory }},
        });
        request.finish(&payload, true, false);
        Ok(self.plan_reply(payload, false))
    }

    // The publication belongs to the workspace. A retry can arrive through
    // another selection of tools, so only advertise the current poll route.
    fn plan_reply(&self, mut payload: serde_json::Value, error: bool) -> CallToolResult {
        let tool = "get_planning_state";
        let (query, hint) = if self.server.has_tool(tool) {
            (
                Some(tool),
                "用 get_planning_state 查询本次规划的 auto_plan.status。done 时读取已分页的 auto_plan.result。",
            )
        } else {
            (
                None,
                "此连接未启用 get_planning_state。请在同一工作区启用该工具后查询本次规划。",
            )
        };
        payload["poll"]["tool"] = serde_json::json!(query);
        payload["poll"]["hint"] = hint.into();
        writes::response(payload, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "highs")]
    #[test]
    fn auto_plan_rejects_unknown_keys_before_defaults_can_change_the_request() {
        use serde_json::json;

        let valid = json!({
            "targets":[{"item":"steam","amount":1}],
            "modules":{"exclude":[{"id":"efficiency-module","quality":"normal"}]},
            "beacons":[{"beacon":{"id":"beacon","quality":"normal"},
                "modules":[{"module":{"id":"speed-module","quality":"normal"}}]}],
            "external_inputs":[{"flow":"Electricity"},
                {"flow":{"Item":{"id":"coal","quality":"normal"}},"penalty":0}]
        });
        let params: AutoPlanParams = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(params.targets[0].temperature, None);
        assert!(!params.modules.unwrap().best);
        assert_eq!(params.beacons[0].modules[0].count, None);
        assert_eq!(params.external_inputs[0].penalty, None);
        assert_eq!(params.external_inputs[1].penalty, Some(0.));

        for (owner, key) in [
            ("", "external_input"),
            ("/targets/0", "temprature"),
            ("/external_inputs/0", "price"),
            ("/external_inputs/1/flow/Item", "rank"),
            ("/modules", "bset"),
            ("/modules/exclude/0", "tier"),
            ("/beacons/0", "shares"),
            ("/beacons/0/beacon", "rank"),
            ("/beacons/0/modules/0", "counts"),
            ("/beacons/0/modules/0/module", "rank"),
        ] {
            let mut bad = valid.clone();
            bad.pointer_mut(owner).unwrap()[key] = json!(2);
            let error = serde_json::from_value::<AutoPlanParams>(bad).unwrap_err();
            assert!(error.to_string().contains(key), "{error}");
        }
        let mut positional = valid;
        positional["external_inputs"][0] = json!(["Heat", 7]);
        assert!(serde_json::from_value::<AutoPlanParams>(positional).is_err());
    }

    fn target_catalog() -> (PrototypeStore, CatalogIndex) {
        let store = PrototypeStore::load(&serde_json::json!({
            "item": {"iron-plate":{"stack_size":100}, "processing-unit":{"stack_size":100}},
            "recipe": {"processing-unit":{}},
            "fluid": {"steam":{"default_temperature":15,"max_temperature":500}}
        }))
        .unwrap();
        let entries = catalog_index_from_store(
            &store,
            &[
                ("item/iron-plate".into(), "铁板".into()),
                ("item/processing-unit".into(), "处理器".into()),
                ("recipe/processing-unit".into(), "处理器".into()),
                ("fluid/steam".into(), "蒸汽".into()),
            ]
            .into(),
        );
        (
            store,
            CatalogIndex {
                entries,
                ..Default::default()
            },
        )
    }

    #[test]
    fn auto_plan_targets_resolve_strictly_with_hints() {
        let (store, index) = target_catalog();
        let target = |item: &str, amount: f64| AutoPlanTarget {
            item: item.to_string(),
            quality: None,
            temperature: None,
            amount,
        };

        // id / 本地化名 / 分隔符变体都能解析到物品原型。
        for name in ["iron-plate", "铁板", "IRON_PLATE", "iron plate"] {
            let resolved =
                resolve_auto_plan_targets(&index, &store, &[target(name, 1.0)]).expect(name);
            assert_eq!(
                resolved,
                [(DualVar::item("iron-plate".into()), 1.0)],
                "{name}"
            );
        }
        // 同名跨 item/recipe 时取物品（目标同时接受物品与流体）。
        let resolved =
            resolve_auto_plan_targets(&index, &store, &[target("processing unit", 5.0)]).unwrap();
        assert_eq!(resolved, [(DualVar::item("processing-unit".into()), 5.0)]);
        // 品质原样带上。
        let resolved = resolve_auto_plan_targets(
            &index,
            &store,
            &[AutoPlanTarget {
                item: "铁板".to_string(),
                quality: Some("legendary".to_string()),
                temperature: None,
                amount: 2.0,
            }],
        )
        .unwrap();
        assert_eq!(
            resolved,
            [(
                DualVar::item(IdWithQuality::new("iron-plate", "legendary")),
                2.0
            )]
        );
        // 拼错 → 报错并附错拼候选，不猜。
        let error =
            resolve_auto_plan_targets(&index, &store, &[target("iron-plte", 1.0)]).unwrap_err();
        assert!(error.contains("iron-plate"), "{error}");
        // 完全不认识 → 提示去查名字。
        let error =
            resolve_auto_plan_targets(&index, &store, &[target("nonsense-xyz", 1.0)]).unwrap_err();
        assert!(error.contains("localized_names"), "{error}");
        // amount 必须是正数。
        assert!(resolve_auto_plan_targets(&index, &store, &[target("iron-plate", 0.0)]).is_err());
    }

    #[test]
    fn auto_plan_accepts_fluid_targets() {
        let (store, index) = target_catalog();
        let target =
            |name: &str, temperature: Option<[i32; 2]>, quality: Option<&str>| AutoPlanTarget {
                item: name.to_string(),
                quality: quality.map(str::to_string),
                temperature: temperature.map(|t| t.map(Into::into)),
                amount: 1.0,
            };
        let fluid = |temperature: [i32; 2]| {
            DualVar::fluid("steam".to_string(), temperature.map(Into::into))
        };

        // 本地化名 + 温度区间。
        let resolved =
            resolve_auto_plan_targets(&index, &store, &[target("蒸汽", Some([15, 500]), None)])
                .unwrap();
        assert_eq!(resolved[0].0, fluid([15, 500]));
        // 精确温度也是合法的区间。
        let resolved =
            resolve_auto_plan_targets(&index, &store, &[target("steam", Some([500, 500]), None)])
                .unwrap();
        assert_eq!(resolved[0].0, fluid([500, 500]));
        let resolved =
            resolve_auto_plan_targets(&index, &store, &[target("steam", None, None)]).unwrap();
        assert_eq!(resolved[0].0, fluid([15, 500]));
        for invalid in [
            target("steam", Some([500, 15]), None),
            target("steam", Some([15, 500]), Some("legendary")),
            target("iron-plate", Some([1, 2]), None),
        ] {
            assert!(resolve_auto_plan_targets(&index, &store, &[invalid]).is_err());
        }
    }
}
