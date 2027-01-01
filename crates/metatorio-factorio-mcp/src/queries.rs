//! Read from a single planning snapshot and paginate only its selected rows.
use super::*;

#[tool_router(router = query_tools, vis="pub(super)")]
impl FactoryTools {
    /// 读取当前规划状态（共享文档快照）。它是 `dispatch` 的读取对应物：让 agent 在
    /// 动手前先看到项目 / 工厂 / 目标 / 机制以及它们分配到的 id。
    #[tool(description = "逐层读取当前规划的共享文档快照。  \
        不给 `project` → 项目索引（含所有工厂的合计行数）、共享历史 `history` 和 `history_cursor`。  \
        给 `project` → 默认设置、规划偏好及按项目顺序分页的 `scopes` 索引。每行的 `id` 是工厂编号。\
        mechanics（含停用行）、targets、target_expressions、external_inputs、budgets 都是数量。  \
        再给 `target`（直接传入索引行的 `id`）→ `scope` 工厂文档，含各表的行明细。  \
        项目级 inspection_catalog 是已装分析插件的设置目录，inspection_settings 保存显式设置，值为 JSON 文本。  \
        指定 target 时，effective 包含继承后的 settings、planning 和 inspection_settings，overrides 只记录本地字段。  \
        若有 context_error，目录不可用，effective 仅按工程合并，未验证隐式品质上限。  \
        再加 `mechanic`（该工厂 `mechanics` 列表里的 id）→ **聚焦到这一个机制**：\
        `mechanic` 与表格中的行相同，`controls` 给出设备的生效字段与工作温区。\
        `expansion` 为空表示尚无生产列，error 表示配置有冲突，此时仍可用原配置与 edit_guard 修复。\
        `expansion.inputs` 和 `expansion.outputs` 为单位负荷每秒的净消耗和净产出，分别分页，\
        数值均为正，每条流显示结算地点与附加维度（如有）。两表总数都为零的生产列仍有效。实际燃料会修正基础排放。  \
        索引、工厂表、设置和偏好中的列表及邻居数映射按相同 `offset` 和 `limit`（默认 50、上限 1000）\
        独立分页。查 `page.totals` 获取各集合总数，查 `page.truncated` 了解哪些集合被截断。\
        字段名清单、单行内的配置和表达式项保持完整。  \
        单独给 `forms=true` 分页读取模板。components 包含所有配置槽。selectors 按序列出可选引用，required_selection 为必选项。\
        mechanic 也可为 {\"template\":{\"kind\":\"plant\",\"fields\":[]}}，可在同层提供 location。依照 add-mechanic 规则试配，\
        不插入行、不求解。返回 configuration、controls 和 expansion。工作点另含 site。\
        试配和已保存的本地机制都用 returns 单独分页列出同时输入和产出的流，每项为 [流, 负输入, 正输出]，净额为零也保留。\
        `picker` 需要 project、target、mechanic。模板可用空 fields 查第一个选择器，或携已选字段查后续候选。\
        用 picker={\"prototype\":\"item\"} 查询种子等，prototype 对应 selector.role。模板查询不创建行。\
        查 picker={\"prototype\":\"process\"} 时 options.choices 列出已安装的完整选项，select 的 value 用其中的 process 原键。\
        查插件塔用 picker={\"beacon\":{\"beacon\":null}}，替换时把 null 换成组序号。options.choices 按型号和品质成对返回。\
        options=null 表示无需名称过滤，options.names 为空且总数为零表示没有候选。返回时的 edit_guard 用于提交。  \
        `check_machines=true` 只检查启用的设备配置，需 project 及 target。\
        结果 issues 分页，确认后以原 edit_guard 作为 expected 提交 disable-incompatible。  \
        `recompute`（需 project 和 target）额外同步跑一次求解并附上结果（它的\
        mechanics/flows 同样分页）。  \
        给 `project`+`target` 时若该工厂有异步自动规划（`auto_plan` 工具发起），\
        返回里还会带 `auto_plan`：`{status: running|done|failed, current?, revision?, result?,\
        error?, diagnostic?}`。done 时检查 current。若 failed 且 diagnostic.code 为 \
        stale-plan，方案已应用但重解时输入已变化，可用 recompute 读取当前解。  \
        所有流量都是「每秒」（time_scale 只影响显示）。")]
    pub(super) async fn get_planning_state(
        &self,
        Parameters(params): Parameters<PlanningStateParams>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        let page = PageParams {
            limit: params.limit,
            offset: params.offset,
        }
        .resolve();
        let project = params.project.map(ProjectId);
        let target = params.target;
        if params.forms {
            if project.is_some()
                || target.is_some()
                || params.mechanic.is_some()
                || params.picker.is_some()
                || params.check_machines
                || params.recompute
            {
                return Err(McpError::invalid_params(
                    "forms 只能与 offset、limit 合用，查询模板候选请改用 mechanic 和 picker",
                    None,
                ));
            }
            return Ok(CallToolResult::structured(planning::forms(page)));
        }
        let trial = matches!(&params.mechanic, Some(PickerTarget::Template { .. }));
        if params.check_machines || params.picker.is_some() || trial {
            let invalid = || {
                let message = if params.picker.is_some() || trial {
                    "picker 或模板试配需要 project、target 以及 mechanic，不能与 check_machines 或 recompute 合用"
                } else {
                    "check_machines 需要 project 与 target，不能与 recompute 或 mechanic 合用"
                };
                McpError::invalid_params(message, None)
            };
            let project = project.ok_or_else(invalid)?;
            let target = target.ok_or_else(invalid)?;
            if params.recompute {
                return Err(invalid());
            }
            if params.picker.is_some() || trial {
                let mechanic = params
                    .mechanic
                    .filter(|_| !params.check_machines)
                    .ok_or_else(invalid)?;
                let value =
                    planning::inspect(&host, project, target, mechanic, params.picker, page)
                        .await?;
                return Ok(CallToolResult::structured(value));
            }
            if params.mechanic.is_some() {
                return Err(invalid());
            }
            let review = metatorio_factorio_host::app::machine_review(&host, project, target)
                .await
                .map_err(|e| McpError::invalid_params(e, None))?;
            let mut report = PageReport::default();
            let (issues, total) = page.slice(&review.issues);
            report.record("issues", total, issues.len());
            return Ok(CallToolResult::structured(serde_json::json!({
                "project": project, "target": target, "issues": issues,
                "revision": review.guard.revision, "edit_guard": review.guard,
                "page": report.value(page),
            })));
        }
        let mechanic = match params.mechanic {
            Some(PickerTarget::Row(id)) => Some(id.0),
            Some(PickerTarget::Template { .. }) => unreachable!("handled by template inspection"),
            None => None,
        };
        if target.is_some() && project.is_none() {
            return Err(McpError::invalid_params("target 需要 project", None));
        }
        if (params.recompute || mechanic.is_some()) && target.is_none() {
            return Err(McpError::invalid_params(
                "recompute 和 mechanic 需要同时提供 project 与 target",
                None,
            ));
        }
        let solve = match (project, target, params.recompute) {
            (Some(p), Some(t), true) => {
                Some(solve_with_origin(&host, p, t).await.map_err(|error| {
                    McpError::invalid_params(format!("recompute failed: {error}"), None)
                })?)
            }
            _ => None,
        };

        // Pin a single publication after the solve. Never attach results to
        // a newer row page, even when the numeric scope ID is unchanged.
        let (read, row) = PlanningRead::query(&host, project, target, mechanic, page).await?;
        let revision = read.view.revision();
        let guard = &read.guard;
        let solve = if let Some((result, origin)) = solve {
            verify_solve_read(
                guard.as_ref().expect("project guard"),
                read.workspace,
                origin,
            )?;
            Some(result)
        } else {
            None
        };
        let mut report = PageReport::default();

        if let Some(row) = row {
            let p = project.expect("checked project");
            let t = target.expect("checked target");
            let scope = read.scope(p, t)?;
            let value = serde_json::Value::Object(
                mechanic_level_value(&host, p, t, scope, row, page, &mut report).await?,
            );
            let mut value =
                solutions::finish_read(report, value, solve.as_deref(), revision, page)?;
            let guard = guard.as_ref().expect("project guard");
            verify_expansion_read(&host, guard)?;
            value["edit_guard"] = serde_json::json!(guard);
            return Ok(CallToolResult::structured(value));
        }

        let mut planning_generation = None;
        let mut value = match (project, target) {
            (None, _) => planning::document_index(&read.view, page, &mut report),
            (Some(p), None) => planning::project_index(&read.view, p, page, &mut report)?,
            (Some(p), Some(t)) => {
                let scope = read.scope(p, t)?;
                planning_generation = Some(scope.planning_version());
                let mut value = planning::scope_value(p, t, scope, page, &mut report)?;
                read.add_effective(&mut value, p, t, &mut report, page)?;
                value
            }
        };
        read.add_notices(&mut value, &mut report);
        if let Some(guard) = guard {
            value["edit_guard"] = serde_json::json!(guard);
        } else if let Some(history) = &read.history {
            value["history"] = serde_json::json!(history);
            value["history_cursor"] = serde_json::json!(DocumentCursor {
                session: read.workspace.wire_session(),
                revision,
            });
        }
        // A recomputation and the last planning run can refer to different revisions.
        if let (Some(p), Some(t)) = (project, target) {
            let status = self.session.plans.status(p, t);
            if let Some(status) = status
                && (guard.as_ref().is_some_and(|g| g.session == status.session)
                    || matches!(status.state, AutoPlanState::Done(_)))
            {
                let mut auto_plan = match &status.state {
                    AutoPlanState::Running => serde_json::json!({ "status": "running" }),
                    AutoPlanState::Failed(error) => {
                        let mut value =
                            serde_json::json!({ "status": "failed", "error": error.message });
                        value["diagnostic"] = solutions::plan_failure(&mut report, error, page);
                        value
                    }
                    AutoPlanState::Done(result) => {
                        let revision = result.revision;
                        let current = guard.as_ref().is_some_and(|g| {
                            status.session == g.session
                                && revision <= g.revision
                                && result.report.context_generation == Some(g.context_generation)
                                && planning_generation.is_some_and(|last| last <= revision)
                        });
                        let mut value = serde_json::json!({
                            "status": "done",
                            "current": current,
                            "revision": revision,
                        });
                        value["result"] =
                            solutions::solution(&mut report, result, page, "auto_plan").map_err(
                                |error| {
                                    McpError::internal_error(
                                        format!("自动规划结果序列化失败 {error}"),
                                        None,
                                    )
                                },
                            )?;
                        value
                    }
                };
                if !matches!(status.state, AutoPlanState::Running) {
                    auto_plan["changed"] = serde_json::json!(status.changed);
                    if !status.diagnostics.is_empty() {
                        auto_plan["diagnostics"] = serde_json::json!(status.diagnostics);
                    }
                }
                if let Some(object) = value.as_object_mut() {
                    object.insert("auto_plan".to_string(), auto_plan);
                }
            }
        }
        Ok(CallToolResult::structured(solutions::finish_read(
            report,
            value,
            solve.as_deref(),
            revision,
            page,
        )?))
    }
}

// Do not publish a read guard for a mixture of two different snapshots.
pub(super) fn verify_solve_read(
    guard: &metatorio_runtime::EditGuard,
    workspace: metatorio_runtime::solve::WorkspaceId,
    origin: metatorio_factorio_host::app::SolveOrigin,
) -> Result<(), McpError> {
    if origin.workspace == workspace
        && origin.revision == guard.revision
        && origin.context_generation == Some(guard.context_generation)
    {
        return Ok(());
    }
    Err(stale_read())
}

pub(super) fn stale_read() -> McpError {
    McpError::invalid_params(
        "读取期间工程或游戏数据已更改，请重试 get_planning_state",
        Some(serde_json::json!({"code":"stale-read"})),
    )
}

pub(super) fn verify_expansion_read(
    host: &Arc<FactorioEditor>,
    guard: &metatorio_runtime::EditGuard,
) -> Result<(), McpError> {
    let current = host
        .read(|runtime| runtime.edit_guard(guard.project).map_err(|e| e.to_string()))
        .and_then(std::convert::identity)
        .map_err(|e| McpError::invalid_params(e, None))?;
    if current != *guard {
        return Err(stale_read());
    }
    Ok(())
}

/// The same setting may appear as a default, an effective value or a
/// sparse override (where its JSON slot is always named "value").
fn page_setting(
    report: &mut PageReport,
    object: &mut serde_json::Map<String, serde_json::Value>,
    slot: &str,
    name: &str,
    owner: &str,
    page: Page,
) {
    use metatorio_factorio_project::settings::SettingField as _;
    let path = format!("{owner}.{name}");
    if name == fields::ReactorNeighbours::KEY.name() {
        // The remaining object-valued fields are records, not dynamic maps.
        if let Some(map) = object.get_mut(slot) {
            report.field_map(map, &path, page);
        }
    } else {
        report.page_key(object, slot, &path, page);
    }
}

pub(super) fn page_settings(
    report: &mut PageReport,
    value: &mut serde_json::Value,
    prefix: &str,
    page: Page,
) {
    for section in ["settings", "planning"] {
        if let Some(fields) = value[section].as_object_mut() {
            let owner = format!("{prefix}{section}");
            for key in fields.keys().cloned().collect::<Vec<_>>() {
                page_setting(report, fields, &key, &key, &owner, page);
            }
        }
    }
}

pub(super) fn effective_page(
    settings: &metatorio_factorio_project::ResolvedSettings,
    report: &mut PageReport,
    page: Page,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "settings": settings.settings,
        "planning": settings.planning
    });
    if !settings.extensions.is_empty() {
        value["inspection_settings"] = serde_json::json!(
            metatorio_factorio_project::settings::InspectionSettings::effective(settings)
        );
        report.field_map(
            &mut value["inspection_settings"],
            "effective.inspection_settings",
            page,
        );
    }
    page_settings(report, &mut value, "effective.", page);
    value
}

pub(super) fn page_overrides(
    document: &mut serde_json::Map<String, serde_json::Value>,
    prefix: &str,
    report: &mut PageReport,
    page: Page,
) {
    if let Some(fields) = document.get_mut("inspection_settings") {
        report.field_map(fields, &format!("{prefix}.inspection_settings"), page);
    }
    if let Some(entries) = document.get_mut("overrides").and_then(|v| v.as_array_mut()) {
        let owner = format!("{prefix}.overrides");
        for entry in entries.iter_mut().filter_map(|v| v.as_object_mut()) {
            if let Some(field) = entry
                .get("field")
                .and_then(|f| f.as_str())
                .map(str::to_owned)
            {
                page_setting(report, entry, "value", &field, &owner, page);
            }
        }
    }
}

/// `get_planning_state` 的参数（都可选；全不给 = 整个文档的项目索引）。
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanningStateParams {
    /// 只读编辑器模板和字段，独立于文档及目录。仅与 limit、offset 合用。
    #[serde(default)]
    forms: bool,
    /// 只检查启用行的设备兼容性。不求解，issues 按 offset 和 limit 分页。
    #[serde(default)]
    check_machines: bool,
    /// 项目 id。省略即返回项目索引。
    #[serde(default)]
    project: Option<u64>,
    /// 项目索引返回的工厂地址，例如 2 或 3。需要 project。
    #[serde(default)]
    target: Option<FactoryId>,
    /// 机制 id，或待试配的配置，例如 {"template":{"kind":"plant"}}。
    /// 可在模板同层指定 location。不带 picker 时返回生效配置及单位流量。
    #[serde(default)]
    mechanic: Option<PickerTarget>,
    /// 只读物理选择器。插件塔编号从 0 开始。不会执行展开、求解或按科技进度过滤。
    #[serde(default)]
    picker: Option<metatorio_factorio_project::validate::MechanicPicker>,
    /// 同时指定项目和工厂时，执行一次相应的普通或宇宙求解并附上结果。
    #[serde(default)]
    recompute: bool,
    // As for dispatch, avoid flatten so a misspelled picker is rejected.
    /// 每个集合最多返回多少条（默认 50，上限 1000）。
    limit: Option<usize>,
    /// 分页起点，默认 0。
    offset: Option<usize>,
}

const PREVIEW_RATES: &str = "单位负荷每秒的名义流量，含机器速度、插件与插件塔。计算实际流量时，先乘以求解行的 amount，再按完整资源地址加上该行各 fuel_draws 的 emission_delta，修正量已经包含负荷。";

/// All hosts retain a real column even when every resource cancels.
async fn mechanic_level_value(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    target: FactoryId,
    scope: metatorio_factorio_project::state::read::ReadScope<'_>,
    row: planning::RowTask,
    page: Page,
    report: &mut PageReport,
) -> Result<serde_json::Map<String, serde_json::Value>, McpError> {
    use serde_json::json;
    let index = scope
        .index(row.id)
        .ok_or_else(|| McpError::invalid_params("机制不在该工厂中", None))?;
    let detail = focus_row(&host, row.task, index)
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
    let (configuration, mut value) = production_detail(detail, page, report);
    let saved = scope.row(index);
    let published = metatorio_factorio_project::editor::ProductionRow {
        id: saved.id,
        enabled: saved.enabled,
        location: saved.location.cloned(),
        mechanic: configuration,
    };
    value.insert("level".into(), json!("mechanic"));
    value.insert("project".into(), json!(project));
    value.insert("target".into(), json!(target));
    value.insert("mechanic".into(), json!(published));
    Ok(value)
}

/// Identical rate convention and pagination for a proposed and a saved row.
pub(super) fn production_detail(
    detail: ProductionPreview,
    page: Page,
    report: &mut PageReport,
) -> (
    metatorio_core::mechanic::ComponentValues,
    serde_json::Map<String, serde_json::Value>,
) {
    use serde_json::json;
    let preview = detail.expansion;
    let expansion = if let Some(error) = preview.error {
        json!({"error":error})
    } else if let Some(flow) = preview.flows {
        let (inputs, outputs) = split_mechanic_flow(flow);
        let mut section = |name: &str, ports: &MechanicColumn| {
            let (slice, total) = page.slice(ports);
            report.record(&format!("expansion.{name}"), total, slice.len());
            slice
                .into_iter()
                .map(|(key, amount)| {
                    let mut port = json!({"flow":key.flow,"amount":amount});
                    if let Some(location) = key.location {
                        port["location"] = json!(location);
                    }
                    if !key.dimensions.is_empty() {
                        port["dimensions"] = json!(key.dimensions);
                    }
                    port
                })
                .collect::<Vec<_>>()
        };
        json!({"inputs":section("inputs",&inputs),"outputs":section("outputs",&outputs),"solar_balance":preview.solar_balance})
    } else {
        serde_json::Value::Null
    };
    let mut value = serde_json::Map::from_iter([
        ("controls".into(), json!(detail.controls)),
        ("expansion".into(), expansion),
        ("rate_note".into(), json!(PREVIEW_RATES)),
    ]);
    if detail.site.is_some() || !preview.returns.is_empty() {
        let mut ports = preview.returns;
        report.trim(&mut ports, "returns", page);
        value.insert("returns".into(), json!(ports));
    }
    if let Some(site) = detail.site {
        value.insert("site".into(), json!(site));
    }
    (detail.configuration, value)
}

/// The side of the table carries the sign. Never throw away a small
/// but nonzero rate or merge inputs at different sites.
fn split_mechanic_flow(flow: MechanicColumn) -> (MechanicColumn, MechanicColumn) {
    let (mut inputs, outputs): (MechanicColumn, MechanicColumn) =
        flow.into_iter().partition(|(_, v)| *v < 0.);
    for (_, amount) in &mut inputs {
        *amount = -*amount;
    }
    (inputs, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{DualVar, IdWithQuality};
    use metatorio_factorio_project::document::{
        AppDocument, FactoryDocument, FlowTarget, ProjectDocument,
    };
    use metatorio_factorio_project::id::{FactoryId, ProjectId, TargetId};

    /// 索引工具必须「小而有信息」：只给规模与关键字段，不含机制明细。
    #[test]
    fn summaries_are_compact_and_informative() {
        let mut factory = FactoryDocument {
            id: FactoryId(2),
            name: "f".to_string(),
            ..Default::default()
        };
        factory.targets.push(FlowTarget {
            id: TargetId(3),
            flow: DualVar::item(IdWithQuality::new("iron-plate", "normal")).into(),
            amount: 60.0,
        });
        let project = ProjectDocument {
            id: ProjectId(1),
            name: "p".to_string(),
            scopes: vec![factory.into()],
            ..Default::default()
        };
        let document = AppDocument::from_projects(vec![project]);

        let state = metatorio_factorio_project::RuntimeState::new(document).unwrap();
        let view = state.read_snapshot();
        let page = PageParams::default().resolve();
        let document = planning::document_index(&view, page, &mut PageReport::default());
        let projects = document["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["id"], 1);
        assert_eq!(projects[0]["scopes"], 1);
        assert_eq!(projects[0]["targets"], 1);

        let project =
            planning::project_index(&view, ProjectId(1), page, &mut PageReport::default()).unwrap();
        let scopes = project["scopes"].as_array().unwrap();
        assert_eq!(scopes.len(), 1);
        let summary = &scopes[0];
        assert_eq!(summary["id"], serde_json::json!(2));
        assert_eq!(summary["targets"], 1);
        assert_eq!(summary["mechanics"], 0);
        let target = serde_json::from_value(summary["id"].clone()).unwrap();
        let scope = view.scope(ProjectId(1), target).unwrap();
        let document = planning::scope_page(scope, page, &mut PageReport::default()).unwrap();
        assert_eq!(document["targets"][0]["amount"], 60.0);
        assert_eq!(document["targets"][0]["flow"]["Item"]["id"], "iron-plate");
    }

    /// 展开结果是**带符号**的一串流（正=产出、负=消耗），直接给 LLM 看 `-2.0` 容易
    /// 被读成「产出 2」。这里按数组名承载方向、数值一律正数。
    #[test]
    fn mechanic_flow_splits_into_positive_inputs_and_outputs() {
        let iron = DualVar::item(IdWithQuality::new("iron-plate", "normal"));
        let gear = DualVar::item(IdWithQuality::new("iron-gear-wheel", "normal"));
        let water = DualVar::fluid("water".to_string(), [15.into(); 2]);

        let (inputs, outputs) = split_mechanic_flow(vec![
            (iron.clone().into(), -2.0),
            (gear.clone().into(), 1.0),
            (
                metatorio_core::Resource::new(metatorio_core::Location::space(), water.clone()),
                -0.5,
            ),
        ]);
        assert_eq!(inputs.len(), 2);
        assert_eq!(outputs.len(), 1);
        // 消耗是正数（方向由 inputs 数组承载）。
        assert_eq!(inputs[0], (iron.into(), 2.0));
        assert_eq!(
            inputs[1],
            (
                metatorio_core::Resource::new(metatorio_core::Location::space(), water),
                0.5
            )
        );
        assert_eq!(outputs[0], (gear.into(), 1.0));

        // 只有消耗（例如采矿机吃电）或只有产出（例如太阳能）都不能丢。
        let (inputs, outputs) = split_mechanic_flow(vec![(DualVar::electricity().into(), -0.09)]);
        assert_eq!(inputs.len(), 1);
        assert!(outputs.is_empty());
    }

    /// `get_planning_state` 逐层只给下一层索引，最内层才给细节并分页——这是
    /// 「一条查询把上下文撑爆」的结构性修法（原来读整个文档会把每层工厂的每条
    /// 机制一起倒出来）。
    #[test]
    fn planning_state_is_level_by_level_and_paged() {
        let document: AppDocument = serde_json::from_value(serde_json::json!({
            "schema_version": {"game":"factorio","requires":["ordered-scopes","unified-factories"]},
            "projects": [{
                "id": 1,
                "name": "p",
                "scopes": [{
                    "id": 2,
                    "name": "f",
                    "targets": [
                        { "id": 3, "flow": {"flow":{ "Item": { "id": "iron-plate", "quality": "normal" } }}, "amount": 1.0 },
                        { "id": 4, "flow": {"flow":{ "Item": { "id": "copper-plate", "quality": "normal" } }}, "amount": 2.0 },
                    ],
                    "mechanics": [
                        { "id": 5, "mechanic": {"activity":{ "type": "recipe" }} },
                        { "id": 6, "mechanic": {"activity":{ "type": "recipe" }} },
                        { "id": 7, "mechanic": {"activity":{ "type": "mining" }} },
                    ]
                }]
            }]
        }))
        .unwrap();
        let state = metatorio_factorio_project::RuntimeState::new(document).unwrap();
        let view = state.read_snapshot();
        let project = ProjectId(1);
        let factory = FactoryId(2);
        let page = PageParams {
            limit: Some(2),
            offset: None,
        }
        .resolve();

        // 文档层：项目索引（没有工厂/机制明细）。
        let mut report = PageReport::default();
        let value = planning::document_index(&view, page, &mut report);
        assert_eq!(value["level"], "document");
        assert_eq!(value["projects"].as_array().unwrap().len(), 1);
        assert!(
            value["projects"][0]["mechanics"].is_number(),
            "项目索引里的 mechanics 是数量而不是明细数组：{}",
            value["projects"][0]
        );
        assert_eq!(report.totals["projects"], 1);
        assert!(report.truncated.is_empty(), "1 条项目不该被截断");

        // 项目层：设置/规划偏好 + 工厂索引（同样没有机制明细）。
        let value =
            planning::project_index(&view, project, page, &mut PageReport::default()).unwrap();
        assert_eq!(value["level"], "project");
        assert_eq!(value["name"], "p");
        assert!(value.get("settings").is_some() && value.get("planning").is_some());
        assert_eq!(value["scopes"].as_array().unwrap().len(), 1);
        assert_eq!(value["scopes"][0]["mechanics"], 3);
        assert_eq!(value["scopes"][0]["targets"], 2);

        // 工厂层：给细节，但重复集合按 page 截断且如实上报（3 条机制 → 2 条）。
        let mut report = PageReport::default();
        let scope = view.scope(project, factory).unwrap();
        let value =
            planning::scope_value(project, factory.into(), scope, page, &mut report).unwrap();
        assert_eq!(value["level"], "scope");
        let document = &value["scope"];
        assert_eq!(document["id"], value["target"]);
        assert_eq!(document["mechanics"].as_array().unwrap().len(), 2);
        assert_eq!(document["targets"].as_array().unwrap().len(), 2);
        assert_eq!(report.totals["scope.mechanics"], 3);
        assert_eq!(report.totals["scope.targets"], 2);
        assert!(
            report.truncated.contains(&"scope.mechanics".to_string()),
            "{:?}",
            report.truncated
        );
        assert!(
            !report.truncated.contains(&"scope.targets".to_string()),
            "刚好放得下就不该标成截断"
        );
        assert!(
            document["mechanics_hint"]
                .as_str()
                .unwrap()
                .contains("共 3 条"),
            "被截断的集合要带收窄提示：{}",
            document["mechanics_hint"]
        );
        // page 元信息本身要能自证：截断前总数 + 被截断的集合名。
        let meta = report.value(page);
        assert_eq!(meta["limit"], 2);
        assert_eq!(meta["totals"]["scope.mechanics"], 3);
        assert_eq!(meta["truncated"][0], "scope.mechanics");
    }

    #[test]
    fn factory_index_preserves_the_scope_for_mechanic_queries() {
        let document = AppDocument::from_projects(vec![
            serde_json::from_value(
                serde_json::json!({"id":1,"scopes":[{"discover_sites":true,"id":3,"name":"宇宙"}]}),
            )
            .unwrap(),
        ]);
        let state = metatorio_factorio_project::RuntimeState::new(document).unwrap();
        let index = planning::project_index(
            &state.read_snapshot(),
            ProjectId(1),
            PageParams::default().resolve(),
            &mut PageReport::default(),
        )
        .unwrap();
        let universe = &index["scopes"][0];
        assert_eq!(universe["name"], "宇宙");
        let params: PlanningStateParams = serde_json::from_value(
            serde_json::json!({"project":1,"target":universe["id"],"mechanic":9,"recompute":true}),
        )
        .unwrap();
        assert_eq!(
            params.target,
            Some(metatorio_factorio_project::FactoryId(3))
        );
    }
}
