# 外壳架构与宿主边界

维护工程编辑、求解、文件和扩展时，先确定**谁拥有状态，谁能提交变更，谁负责把结果交给用户**。同一宿主中的多个入口应共享一次工程会话。独立程序即使使用相同的数据目录，也不共享内存中的文档、撤销栈、任务或版本凭据。

## 入口与共享范围

| 入口 | 共享部分 | 宿主自己的职责 |
| --- | --- | --- |
| [Tauri 桌面端](../metatorio-app/src-tauri/src/lib.rs) | 通过 `metatorio-factorio-tauri` 的 `TauriHost` 把同一份 `FactorioEditor` 交给桌面命令和启用的 MCP 服务，通用文档命令复用 `metatorio-game-tauri`。`--headless` 仍使用桌面二进制，跳过建窗 | 窗口、文件选择、系统打开请求、更新器和 [TypeScript 绑定](typed-ipc.md)。Svelte 保留选中对象、草稿与显示缓存 |
| [独立游戏服务](../crates/metatorio-game-mcp/src/lib.rs) | `GameServer` 提供游戏工具。已有服务可用 `GameTools` 复用相同的发现、执行、另存副本、编辑和取消处理。每次处理调用者提交的原文 | 宿主提供游戏注册和传输，可单独编译，见[第三方接入](Metatorio-2.0-Games.md) |
| [独立无界面服务](../crates/metatorio-headless/src/main.rs) | 在 [workspace.rs](../crates/metatorio-headless/src/workspace.rs) 挂载与桌面相同的 [Factorio MCP 提供者](../crates/metatorio-factorio-host/src/mcp.rs) 与 [通用 MCP 传输](../crates/metatorio-game-mcp/src/lib.rs)。恢复默认游戏数据时可握手和列工具，实际工具调用等待恢复完成 | `HeadlessHost` 丢弃界面事件，工具调用者读结构化回执。更新用 `--check-update` 或 `--self-update` |
| [原生实验编辑器](../crates/metatorio-factorio-native/src/session.rs) | `NativeHost` 嵌入独立的 Runtime，复用编辑、历史、求解与文件服务。工程以副本导入，另存后才绑定路径 | egui 帧内用 `try_read` 固定只读视图，锁外检索和绘制。锁忙时沿用上一帧并安排重绘。窗口需要 `desktop` feature，`--processes` 可单独打开试算台。见[原生编辑器](native-editor.md) |
| 无界面单次命令 | `metatorio-headless` 的 `games`、`game`、`game-edit` 和 `game-copy` 处理原生文档，`activities` 处理独立模型，`analyze` 做工程分析，`exchange` 联合试算，`profile` 检查和派生游戏数据 | 按子命令读取输入及所需的扩展，完成后退出，跳过 MCP 服务和应用数据恢复 |

`metatorio-workspace`、`metatorio-game-mcp`、`metatorio-factorio-host`、`metatorio-runtime` 及其领域依赖保持无 GUI。把窗口、WebView、egui 控件和系统对话框留在宿主（Tauri 适配层为 `metatorio-game-tauri` 与 `metatorio-factorio-tauri`）。检查新的普通依赖时可用 `cargo tree -p metatorio-headless -e normal`，重点查看是否间接引入 Tauri、GTK、WebKit 或 egui。MCP 参数与部署见 [MCP 说明](mcp-design.md)，桌面与独立服务的发布渠道见[更新机制](updates.md)。

## 新功能应放在哪里

| 需求 | 先看这里 |
| --- | --- |
| 修改 Factorio 生产机制、流量或模型 | [领域展开](../crates/metatorio-core/src/lib.rs)、[求解器](../crates/metatorio-solver/src/lib.rs)和 [Runtime](../crates/metatorio-runtime/src/lib.rs)。手选、自动规划、预览与物料分析都要核对同一生产语义 |
| 修改工程、撤销、重做 | [AppMessage 与 RuntimeCommand](../crates/metatorio-runtime/src/message.rs)、[状态事务](../crates/metatorio-runtime/src/state.rs)和 [World 中的代际](../crates/metatorio-runtime/src/state/world/guard.rs)。普通与宇宙工厂均需检查[继承与本地覆盖](settings-scopes.md) |
| 查询游戏、检查设备、批量预览 | [app.rs](../crates/metatorio-factorio-host/src/app.rs) 和 [app/flow.rs](../crates/metatorio-factorio-host/src/app/flow.rs)。使用选定项目的有效上下文与工厂输入，避免从当前窗口的全局选择反推目标 |
| 调度求解、规划和分析 | [solve_jobs.rs](../crates/metatorio-factorio-host/src/solve_jobs.rs)、[app/analysis.rs](../crates/metatorio-factorio-host/src/app/analysis.rs)。长任务读取快照，提交或展示前校验输入 |
| 导入、迁移、路径归属与保存 | [Runtime 文件解析](../crates/metatorio-runtime/src/solve/files.rs)负责格式与语义。[工作区文件队列](../crates/metatorio-workspace/src/files.rs)与 [Factorio 文件协调](../crates/metatorio-factorio-host/src/app/project_io.rs)负责来源、保存目的地及磁盘变更检查 |
| 安装原生游戏或声明字段 | [游戏 SDK](../crates/metatorio-games/src/lib.rs)、[表单](../crates/metatorio-forms/src/lib.rs)和[产品装配](../crates/metatorio-bundle/src/lib.rs)。独立调用无需引入工作区宿主 |
| 扩展现有工作区、只读分析插件 | [扩展装配](../crates/metatorio-extensions/src/lib.rs)和[扩展开发指南](extension-development.md)。优先确认是否需要影响现有 Factorio 优化模型 |

## 写入与回执

[FactorioHost](../crates/metatorio-factorio-host/src/host.rs) 通过 `state()` 借用 `FactorioEditor`，通过 `app_data_dir()` 提供数据目录，通过 `emit()` 发送事件。跨任务持有 `Arc<dyn FactorioHost>`。`publish_solution` 默认把数值解序列化为事件，原生宿主在回调内从借用的解提取显示数据。

Runtime 的 World 持有已提交的工程状态。原生帧直接读取 `ReadSnapshot`，桌面端通过 `sync_document` 接收文件形态的投影及其差量。窗口与工具只提交意图，避免从显示副本反向覆盖整个工厂。

以一次目标数量编辑为例。

1. 界面开始编辑时捕获 `EditGuard` 和目标地址。Tauri 用 `app::dispatch_desktop`，原生端用 `app::dispatch_edit`。MCP 的 `dispatch` 另管请求去重和工具回执。三条路径在 [commit_edit](../crates/metatorio-factorio-host/src/app/dispatch.rs) 汇合。
2. 宿主先准备需要的游戏数据，再持运行时锁调用 [Runtime::dispatch_checked](../crates/metatorio-runtime/src/solve/edit.rs)。它在同一事务中核对会话、项目、游戏数据和目标行或范围，执行编辑并做一致性修正。目标、外供、机制和表达式项可以使用相同的数字 ID，必须保留种类和所属范围。省略项目凭据的普通编辑缺少这层草稿保护。
3. 运行时返回 `DispatchResult`，锁外由 `run_dispatch_commands` 按序执行 `RuntimeCommand`，汇总求解、保存等结果。新增命令要检查 `execute_guarded_command` 和错误回传。已有路径的自动保存用 `Persist`，显式 `SaveProject` 在没有保存路径时报错。
4. 桌面 `finish_dispatch` 可以先广播 `document-changed`，命令失败再报告 `command-error`。最终回执的版本可能已包含其他编辑。MCP 调用者要检查 `errors`、`diagnostics` 和工具错误标志。收到失败后先重读相关状态，避免重复提交已生效的变更。

**撤销与重做操作整个工作区。** 桌面端要求 `DocumentCursor`，原生端用 `dispatch_at` 和 `InputVersion`。MCP 的 `dispatch` 允许无凭据提交历史动作，作用于执行时的栈顶。多个客户端同时编辑时应先协调撤销，避免撤掉其他人的操作。

需要禁用不兼容设备时，先用 `app::machine_review` 检查启用行。MCP 对应 `get_planning_state(check_machines=true)`，同时指定项目和一个普通或宇宙工厂。让用户确认具体行后，用检查时的凭据提交一次 `disable-incompatible`。这个动作会进入历史，也可能触发自动保存。禁用后仍需检查求解可行性。

## 长任务与文件

- **计算与回写。** `FactorioEditor` 为两类工厂分别管理现状求解队列，自动规划共用一组带作用域的队列。两边均可复用相同输入的数值结果，也各有一份在交付量变化时可复用的 LP 模板。规划、清理和最优插件搜索都用原快照复核后再提交。见 [Runtime 并发](runtime-concurrency.md)。
- **独立任务。** 工厂分析、联合试算和活动查询共用分析任务标识空间。新任务使用新 `run_id`，续读价格保留原标识，关闭时用 `cancel_analysis` 取消及释放。自动规划使用自己的调度和状态。
- **文件。** `open_project_file` 可复用已打开项目，`import_project_copy` 导入不绑定保存路径的副本。读取 `ProjectFileOpen.projects`、`reused` 和 `notices`，不要用当前选中项猜测导入结果。合集与带迁移提示的来源文件不会成为单项目自动保存目的地。保存和另存共用会话内的队列。常规写回和另存为都核对磁盘版本与最终路径归属，跨进程写入仍需协调。参见[工程文件](project-files.md)。

## 游戏数据与扩展

[原型目录](../crates/metatorio-factorio-host/src/app/catalog.rs)在运行时锁外读语言表和构建索引。每个宿主缓存一份近期目录，按原型库实例和语言表的注册身份区分，弱引用原型库。MCP 多页共享索引，桌面端保留自己的索引。删除后用相同 ID 重建目录时，旧读取要重新核对身份。这里的本地化文本只用于查询与展示。

[扩展装配](../crates/metatorio-extensions/src/lib.rs)使用 [ecs-app](../vendor/ecs-app/src/lib.rs)。产品入口显式调用 `FactorioEditor::configured(metatorio_bundle::BUNDLED)`，分组读取宿主配置的绝对路径。独立宿主用 `Extensions::assemble` 接收注册项，拒绝多余的提供者，再用 `FactorioEditor::with_extensions` 注入。已有运行时通过 `with_workspace` 挂载。要读取原型文件，`with_local_dump` 使用当前装配的目录步骤。独立的 `load_context_dump` 只负责裸读，挂载到要求溯源标记的宿主前应改用 `load_context_dump_with` 并传入相应的 `CatalogPasses`。工程和远程请求只能选择已安装的能力。

| 配置 | 作用范围 |
| --- | --- |
| `METATORIO_LUA_ADAPTERS` | [独立活动加载器](../crates/metatorio-activity-io/src/loaders.rs)负责原生文档、参数、求解与导出。桌面和原生试算台、`activities` 命令及 [MCP 活动工具](mcp-design.md#独立活动模型)均可使用。与普通工厂联算需显式配置[交换端口](factory-exchange.md)，仅返回报告 |
| `METATORIO_LUA_INSPECTORS` | [前沿分析器](../crates/metatorio-extensions/src/inspection.rs)读取已求出的折点。要让指标参与优化，另看[工厂分析的预算](factory-analysis.md) |
| `METATORIO_LUA_PROFILES` | [规则编译器](factorio-profile-extensions.md)把已确认的选择编译成可重放的规则。MCP 可用 `preview_profile` 和 `publish_profile` 创建独立的游戏数据副本，项目是否绑定由后续编辑决定 |
