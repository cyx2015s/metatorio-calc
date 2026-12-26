# 外壳架构与宿主边界

维护工程编辑、求解、文件和扩展时，先确定**谁拥有状态，谁能提交变更，谁负责把结果交给用户**。同一宿主中的多个入口应共享一次工程会话。独立程序即使使用相同的数据目录，也不共享内存中的文档、撤销栈、任务或版本凭据。

## 入口与共享范围

| 入口 | 共享部分 | 宿主自己的职责 |
| --- | --- | --- |
| [Tauri 桌面端](../metatorio-app/src-tauri/src/lib.rs) | `TauriHost` 把同一份 `AppState` 交给桌面命令和启用的 MCP 服务 | 窗口、文件选择、系统打开请求、更新器和 [TypeScript 绑定](typed-ipc.md)。Svelte 保留选中对象、草稿与显示缓存 |
| [独立无界面服务](../crates/metatorio-headless/src/main.rs) | 默认启动同一套 [MCP 工具](../crates/metatorio-shell/src/mcp.rs)，从共享应用数据目录恢复上下文 | `HeadlessHost` 丢弃界面事件，工具调用者读取结构化回执。该二进制不链接 Tauri。桌面端的 `--headless` 仍使用桌面二进制 |
| [原生实验编辑器](../crates/metatorio-native/src/session.rs) | `NativeHost` 通过 `AppState::from_runtime` 建立独立会话，复用编辑、历史、求解与文件服务 | egui 帧内用 `try_read` 获取视图，锁忙时安排重绘，后台提交命令。工程以副本导入，另存后才绑定路径。运行桌面窗口需 `desktop` feature，范围见[原生编辑器](native-editor.md) |
| [离线活动命令](../crates/metatorio-headless/src/activities.rs) | `metatorio-headless activities` 直接装配内置扩展，与两个界面的试算台共用加载器 | 读文件或标准输入，向标准输出写结果。此分支不启动 MCP，不加载 Factorio 工程。原生端也可用 `--processes` 独立运行试算台 |

`metatorio-shell`、`metatorio-runtime` 及其领域依赖保持无 GUI。把窗口、WebView、egui 控件和系统对话框留在宿主。检查新的普通依赖时可用 `cargo tree -p metatorio-headless -e normal`，重点查看是否间接引入 Tauri、GTK、WebKit 或 egui。MCP 参数与部署见 [MCP 说明](mcp-design.md)，桌面与独立服务的发布渠道见[更新机制](updates.md)。

## 新功能应放在哪里

| 需求 | 先看这里 |
| --- | --- |
| 增加生产机制、改变流量或模型 | [领域展开](../crates/metatorio-core/src/lib.rs)、[求解器](../crates/metatorio-solver/src/lib.rs)和 [Runtime](../crates/metatorio-runtime/src/lib.rs)。手选、自动规划、预览与蓝图都要核对同一生产语义 |
| 修改工程、撤销、重做 | [AppMessage 与 RuntimeCommand](../crates/metatorio-runtime/src/message.rs)、[状态事务](../crates/metatorio-runtime/src/state.rs)和[编辑代次](../crates/metatorio-runtime/src/state/generations.rs)。普通与宇宙工厂均需检查[继承与本地覆盖](settings-scopes.md) |
| 查询游戏、检查设备、批量预览 | [app.rs](../crates/metatorio-shell/src/app.rs) 和 [app/flow.rs](../crates/metatorio-shell/src/app/flow.rs)。使用选定项目的有效上下文与工厂输入，避免从当前窗口的全局选择反推目标 |
| 调度求解、规划、分析或蓝图 | [solve_jobs.rs](../crates/metatorio-shell/src/solve_jobs.rs)、[app/analysis.rs](../crates/metatorio-shell/src/app/analysis.rs)、[app/blueprint.rs](../crates/metatorio-shell/src/app/blueprint.rs)。长任务读取快照，提交或展示前校验输入 |
| 导入、迁移、路径归属与保存 | [Runtime 文件解析](../crates/metatorio-runtime/src/solve/files.rs)负责格式与语义。[Shell 文件队列](../crates/metatorio-shell/src/app/project_io.rs)负责来源、保存目的地及磁盘变更检查 |
| 新游戏、专用参数表单、只读分析插件 | [扩展装配](../crates/metatorio-shell/src/extensions.rs)和[扩展开发指南](extension-development.md)。优先确认是否需要影响现有 Factorio 优化模型 |

## 写入与回执

[Host](../crates/metatorio-shell/src/host.rs) 通过 `state()` 借用宿主拥有的 `AppState`，通过 `app_data_dir()` 提供数据目录，通过 `emit()` 发送事件。需要跨任务保留宿主时使用 `Arc<dyn Host>`。`publish_solution` 默认把普通或宇宙求解结果序列化为事件。原生宿主覆盖此方法，直接从借用的 `Solution` 提取显示数据，避免整份解经 JSON 往返。只有该回调的借用期能直接访问这份结果。

以一次目标数量编辑为例。

1. 界面在开始编辑时捕获 `EditGuard` 和目标地址。Tauri 和原生端使用 `app::dispatch_edit`。MCP 的 `dispatch_message` 另管请求去重、分页和工具回执。带 `EditGuard` 的路径都在运行时锁内调用 [Runtime::dispatch_checked](../crates/metatorio-runtime/src/solve/edit.rs)，把校验和修改放在同一个临界区。进程内需要严格匹配整份输入的命令另有 `dispatch_at` 和 `InputVersion`。
2. 运行时根据操作核对项目、会话、游戏数据和相关行或范围的版本。目标、外供、机制以及表达式项可以有相同的数字 ID，必须带上种类和所属范围。批量修改、相对位置和跨行操作可能要求整个工厂未变。旧调用仍可省略凭据，这条兼容路径没有草稿冲突保护。
3. 文档事务返回 `DispatchResult` 和待执行的 `RuntimeCommand`。桌面与 MCP 共用 `run_dispatch_commands` 汇总副作用。新增命令应核对 `execute_guarded_command` 的分支、失败诊断和发布方式。部分兼容修复标记只保留调用轨迹，实际修复已在发布文档前完成。
4. 编辑成功与后续求解、落盘成功应分别处理。桌面 `finish_dispatch` 可以先广播 `document-changed`，命令失败再报告 `command-error`。最终回执的版本也可能已经包含其他编辑。MCP 调用者要检查 `errors`、`diagnostics` 和工具错误标志。收到失败后先重读相关状态，避免重复提交已生效的变更。

需要禁用不兼容设备时，先用 `app::machine_review` 检查启用行。MCP 对应 `get_planning_state(check_machines=true)`，同时指定项目和一个普通或宇宙工厂。让用户确认具体行后，用检查时的凭据提交一次 `disable-incompatible`。这个动作会进入历史，也可能触发自动保存。禁用后仍需检查求解可行性。

## 长任务与文件

- **计算与回写。** `AppState` 分开管理普通、宇宙工厂的求解与规划任务。数值重算可复用仍有效的结果。规划和清理涉及写入，必须核对原快照，不能换一份输入自动重放。超时会请求取消，若底层调用尚未退出，同一任务槽位仍可能在等待。锁与快照细节见 [Runtime 并发](runtime-concurrency.md)。
- **分析。** 通过同一 `AppState` 提交的工厂分析和活动查询共用任务标识空间。每次请求使用新 `run_id`，关闭或替换时调用 `cancel_analysis`。已完成的前沿预览仅在当前会话限量保留，应用时校验快照及调用方传入的预期预算。过期后重新计算。见[工厂分析](factory-analysis.md)。
- **文件。** `open_project_file` 可复用已打开项目，`import_project_copy` 导入不绑定保存路径的副本。读取 `ProjectFileOpen.projects`、`reused` 和 `notices`，不要用当前选中项猜测导入结果。合集与带迁移提示的来源文件不会成为单项目自动保存目的地。保存和另存共用会话内的队列。已绑定文件有磁盘版本检查，跨进程写入仍需协调。参见[工程文件](project-files.md)。

## 扩展装配与限制

`Extensions::bundled()` 通过 [ecs-app](../vendor/ecs-app/src/lib.rs) 组合内置提供者。`Extensions::assemble` 领取加载器、配套编辑器和前沿分析器，拒绝未被消费的注册项。自定义宿主可以用 `AppState::with_extensions` 注入成功装配的集合。注册表在启动时确定，工程事务、撤销和后台调度仍归 Runtime 与 Shell 管理。

[独立活动加载器](../crates/metatorio-activity-io/src/loaders.rs) 可以保留游戏自己的文档、资源键、编辑与导出规则，试算结果不会自动并入 Factorio 工厂。MCP 暂无对应的独立活动工具。[前沿分析器](../crates/metatorio-insights/src/lib.rs) 只读已求得的折点。若目标是在现有工厂中改变成本或约束，应先评估[线性指标](factory-analysis.md)能否表达。当前没有任意外部脚本热加载接口，也没有通过加载器注册新 Factorio 机制的通道。
