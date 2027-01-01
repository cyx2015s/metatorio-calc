# Rust / TypeScript IPC 合约

## 游戏文档的编辑与结果期限

两份绑定都由 [Tauri 命令注册](../metatorio-app/src-tauri/src/bindings.rs)生成。独立游戏入口和完整桌面共用 `ipc_builder`，为行编辑导出 `RowEdit`。`GameDocumentTicket.unavailable` 记录当前文档的能力限制。`GameQuery.worksheet` 携带编辑投影，不把全量文档装入表单，原生求解参数仍按原文传回。宿主通过编辑票据识别文档，通过动作 ID 识别预览。过时结果既不能替换新结果，也不能采纳。在脚本或复杂原生参数超出表格能力时保留原文通道。

[桌面工作表](../metatorio-app/src/lib/documents/GameSheet.svelte)选择已有选项后提交，改数字后延迟提交，增加记录需确认整行。未完成草稿阻止下载和无提示退出。求解错误与编辑错误分别处理。另见[游戏 SDK](Metatorio-2.0-Games.md)。工作区中的前沿预览另有 `frontier_ticket`，调用名被复用时仍须匹配发布的那次结果，详见[分析说明](factory-analysis.md)。

## 工作区绑定

这条协议连接 Tauri 与 Svelte。Rust 定义命令、事件和数据结构，[tauri-specta](https://github.com/specta-rs/tauri-specta) 生成 TypeScript。生成器检查接口形状，文档版本、任务取消和迟到回执仍需调用方处理。[原生编辑器](native-editor.md) 直接调用 Rust，[MCP](mcp-design.md) 有自己的工具参数和返回格式。三个入口的共享边界见[外壳架构](shell-architecture.md)。

## 修改接口

1. 先确定业务归属。文档事务改 [Runtime 消息](../crates/metatorio-runtime/src/message.rs) 和相应处理器。共享查询和长任务改 [Factorio 宿主](../crates/metatorio-factorio-host/src/app.rs)。Tauri 命令和事件桥接放在 [Factorio Tauri 适配](../crates/metatorio-factorio-tauri/src/lib.rs) 与 [通用 Tauri 适配](../crates/metatorio-game-tauri/src/lib.rs)，窗口、文件对话框和启动装配留在[桌面端](../metatorio-app/src-tauri/src/lib.rs)。
2. 在 Rust DTO 上派生 `specta::Type`。业务 crate 使用可选的 `specta` feature，并检查依赖的 feature 转发。为桌面命令添加 `#[tauri::command]` 和 `#[specta::specta]`，Factorio 命令在 [metatorio-factorio-tauri/src/bindings.rs](../crates/metatorio-factorio-tauri/src/bindings.rs) 的 `factorio_commands!` 注册，通用文档命令在 [metatorio-game-tauri/src/lib.rs](../crates/metatorio-game-tauri/src/lib.rs) 的 `game_commands!` 注册。[桌面端 bindings.rs](../metatorio-app/src-tauri/src/bindings.rs) 统一导出并校验 `bindings.ts`、`game-bindings.ts` 与 `activity-bindings.ts`。运行时 `invoke_handler` 与导出测试共用同一份注册表。
3. 新事件在同一文件的 `event_contracts!` 登记名称和载荷。生产端尽量直接构造[共享事件类型](../crates/metatorio-factorio-host/src/events.rs)。生成器不会检查每个 `FactorioHost::emit` 的字符串和 JSON 是否与注册表一致，需测试真实事件名、错误和取消订阅。
4. 在 `metatorio-app` 目录生成并审阅工作区 [bindings.ts](../metatorio-app/src/lib/runtime/bindings.ts) 与通用文档 [game-bindings.ts](../metatorio-app/src/lib/runtime/game-bindings.ts) 的差异，随 Rust 改动一起提交。禁止手改生成文件。[client.ts](../metatorio-app/src/lib/runtime/client.ts) 处理浏览器环境检查、参数顺序、事件解包和 PNG 编码。[types.ts](../metatorio-app/src/lib/runtime/types.ts) 选择协议类型并提供展示投影。新增字段从绑定派生，避免另写一份线协议。

```sh
pnpm bindings
pnpm bindings:check
pnpm check
node --test tests/ipc.test.mjs tests/snapshot.test.mjs
```

[生成脚本](../metatorio-app/package.json) 用 `--no-default-features` 运行指定的 Rust 测试，无需构建 HiGHS 和 SoPlex，仍需 Tauri 平台依赖和 Rust 工具链。只有显式执行忽略的导出测试会重写源码。检查测试生成临时文件，统一换行后比较。[发布工作流](../.github/workflows/build-and-release.yml) 也执行该检查。生成成功不能证明当前二进制已编入某个求解后端。 同一个注册表还导出 `SETTINGS_CATALOG` 和 `MECHANIC_FLOW_BATCH_LIMIT`，前端直接引用。

## 一次编辑的生命周期

以用户打开目标流选择器、随后 MCP 客户端修改工厂为例。

1. **显示已发布的值。** [store.svelte.ts](../metatorio-app/src/lib/runtime/store.svelte.ts) 调用 `syncDocument(base)`。初次传 `null`，后续用最近应用到界面的文档修订号。`document-changed` 的载荷可以是修订号或 `null`。事件和命令回执中的修订号可能领先于已显示的文档，拿它做差量基准会跳过尚未接收的编辑。
2. **打开时固定对象。** 记录项目、普通工厂或宇宙工厂、稳定行 ID 和 `runtime.captureEdit(project)`。数字框可复用 [edit-guard.ts](../metatorio-app/src/lib/ui/edit-guard.ts)。`EditGuard` 包含会话、项目、已发布修订号和游戏数据代次。离线代次也来自同一快照。不要等用户确认后才重新取凭据。
3. **带原凭据提交。** `runtime.send(message, expected)` 经生成的 `dispatch(message, expected)` 进入 [dispatch_desktop](../crates/metatorio-factorio-host/src/app/dispatch.rs)。已有项目的桌面编辑、保存、另存和关闭都要求凭据，缺少时返回 `stale-edit`。只读重算可在队首取最新输入。立即点击使用发送入口捕获的当前版本。输入框、文件选择器、地点和行操作菜单沿用打开时的版本，`disable-incompatible` 保留检查结果中的版本。Rust 按动作检查相关行或范围，允许无关行发生变化。遇到冲突，刷新并让用户核对。见[目标](../metatorio-app/tests/target-edit-browser.cjs)与[宇宙工厂菜单](../metatorio-app/tests/universe-workspace-browser.cjs)回归。
4. **区分提交、求解和写盘。** `changed=false` 也可能是有效回应。例如重复添加外供会返回 `existing_external_input` 并保留旧价。文档提交后，求解和自动保存仍可能失败。保留 `command-error` 和求解错误的处理，勿把 Promise 成功直接显示为保存成功。

### 项目结构、设置与继承

写入项目名称、绑定游戏数据或增删工厂用 `scope: "project"`。内置设置统一用 `scope: "settings"`。`target` 必填，项目默认值显式传 `null`，局部设置传 `{factory: id}` 或 `{universe: id}`。最内层 `action` 直接传 `SettingAction`。在[前端类型投影](../metatorio-app/src/lib/runtime/types.ts)中，结构操作和设置操作分别从生成的 `AppMessage` 对应分支读出。

```json
{"scope":"settings","action":{"project":1,"target":null,"action":{"set-value":{"field":"quality_limit","value":null}}}}
```

`value: null` 清空指定范围的品质上限，不能省略。复制项目设置或恢复继承时，使用 `scope: "edit"` 的 `localize-settings` 或 `inherit-settings`，传具体工厂和 `fields`。多字段合为一次操作。只读分析插件的 `inspection` 另有协议。见[设置作用域与消息示例](settings-scopes.md)。

### 撤销与重做

桌面端的历史操作保护整个工作区。`dispatch({scope: "history", action: "undo"}, cursor)` 和 `redo` 必须携带 `DocumentCursor`，只含 `session` 与当前显示的 `revision`，无需选中项目。`expected` 的两种对象都拒绝未知字段。历史操作传项目凭据、漏传游标或使用过期的栈顶会被拒绝。

命令执行期间另一个窗口也可能完成写入。界面先同步，再检查回执确实发生变更、仍属同一会话、修订号恰好前进一步且仍为最新显示版本。只有全部符合时才按 `history.focus` 切换选中项。原生与 MCP 的调用差异见[并发规则](runtime-concurrency.md)。

### 应用同步结果

[快照合并](../metatorio-app/src/lib/runtime/snapshot.ts) 接收服务端已经提交的值。`full` 提供只含项目的 `EditorDocument`。磁盘工程的能力声明由[写入器](project-files.md)从内容重建，不跟随编辑器同步。其余更新都要求同一会话和相同的 `base`。

`syncDocument` 返回的 `WorkspaceSync` 同时带回 `project_paths`、`active_context` 和已安装目录的 `catalog_stamps`。`dirty_projects` 和 `[项目 ID, 路径]` 列表来自一次读取。保存或绑定路径可以只改变元数据，`document-changed` 的 `null` 载荷也要触发同步。收到 `current` 仍须更新红点和路径。分页数据或项目文档指针是否改变不能用来推断磁盘状态。

工作区决定项目使用的目录。固定项目优先取自己的绑定，未固定的项目使用同步帧中的 `active_context`。`listContexts` 只补充路径和名称。`catalog_index` 返回 `PublishedCatalog`，前端核对会话、目录 ID、安装代次和语言版本才发布。首次加载会触发安装，此时用原修订号同步一次以取得编辑凭据，同一安装可直接使用刚读到的索引。编辑凭据另有项目代次，所以即使 A → B → A 沿用同一份 A 目录，第一次打开的选择器也不能提交。

| `update.kind` | 核对与应用 |
| --- | --- |
| `current` | 修订号不变，保留文档 |
| `revision-only` | 仅会话组件变动，保留文档并推进修订号 |
| `factory-row`、`universe-row` | 核对项目、工厂、行位置和 ID，再替换整行 |
| `factory-table`、`universe-table` | 核对基准、工厂和表的种类，整体替换一张表。对同一表的连续结构与单元格改动可合并，无法证明连续时重取完整文档 |
| `scalar` | 核对项目、作用域、表内位置与 ID，写入有限数。`amount` 改目标量，`penalty` 改外供价格，`constant` 改表达式常数，`coefficient` 还要核对 `term_index` 与 `term` |

每次都应用同帧的历史、游戏数据代次和各工厂的[求解代次](../metatorio-app/src/lib/runtime/solve-versions.ts)，包括 `current`。`solve_generations` 按 `[project, target, generation]` 携带两种工厂的代次。`implicit_quality` 按 `[project, target, quality]` 携带需要提升的实际品质上限。`target` 为 `AnalysisScope`，只带 `factory` 或 `universe` 其中之一。`inspection_catalog` 为空时可省略。客户端按请求顺序丢弃迟到结果。差量拼接失败或 `solve_generations` 不完整时用 `syncDocument(null)` 重取一次，完整响应仍无效就报告错误。新会话必须从完整文档开始，可以从较小的修订号重新计数。

从仓库根目录执行 `pnpm --dir metatorio-app test:world-sync` 可校验差量语义。脚本用 HiGHS 构建并运行 [Rust 同步回归](../crates/metatorio-runtime/tests/document_sync.rs)，把上次读帧、基线版本、本次响应和同期全量文档交给[客户端实际使用的合并函数](../metatorio-app/src/lib/runtime/snapshot.ts)。旧对象在合并前递归冻结，合并结果要与全量文档深度相等。脚本还会检查八类响应和四类标量都曾出现。普通 `cargo test` 无需 Node，只有脚本显式设置 `METATORIO_TRACE_SYNC=1` 时才输出这些内存样本。这个检查不启动 WebView，也不能代替 `bindings:check`。

### 求解与发布

`solveScope(project, target)` 和后台任务返回的 `SolutionEvent` 都含 `session`、`scope` 和 `result`。输入 `target` 的对象形状与输出 `scope` 的字符串标签不同。先确认会话，按 `scope` 选择普通或宇宙结果，核对项目、工厂和求解代次，再发布。路由键必须区分同号的两种工厂。界面改变焦点、旧自动规划完成、工作区重开时不能凭一个项目编号接收旧结果。见[客户端](../metatorio-app/src/lib/runtime/store.svelte.ts)和[作业队列](../crates/metatorio-factorio-host/src/solve_jobs.rs)。

### 目标、外供与表达式

普通和宇宙工厂共用[流表动作](../crates/metatorio-runtime/src/message/tables.rs)，分别填 `DualVar` 和 `LocatedDualVar`。使用具名参数。新增行可省略 `id` 让服务端分配，显式 `null` 会报错。下例把目标 5 的数量改为 12，展示的是内层动作。

```json
{"target":{"set-amount":{"target":5,"amount":12}}}
```

`external-input.add` 遇到相同资源保留原价。有意调价时按行用 `set-penalty`，批量新增或改价用 `set-prices`。`target-expression.add` 需要明确的 `constant` 和 `terms`，每项提供 `flow` 与 `coefficient`。编辑协议不再接受 `flow.add-to-target` 或 `flow.add-to-external-input`。一条表达式内的同一资源只能出现一次，改变流造成重复时也拒绝。多个直接目标仍可要求同一资源。旧文件遇到重复外供或重复系数时的警告与保护规则见[工程文件](project-files.md)。

### 生产字段与整行替换

`PRODUCTION_FORMS` 随绑定从 [Rust 角色定义](../crates/metatorio-runtime/src/editor.rs)生成一次。行只携带实际组件。缺少字段表示没有该槽位，显式 `null` 可以表示自动选择，`0` 和空名称也不能在合并时丢掉。文件中的 `seed`、`generator` 等旧字段分别映射到 `item`、`machine`。宿主不需要对文件标签做逆变换。

生产、带地点的生产和货运共用 `MechanicAction`。原型选择统一用 `select`，`role` 决定 `value` 的类型。带品质的选择由 `graded` 标识，流体、矿物资源和地格只接受名称。`process` 提交注册者签发的整组键，设备随选择联动。标量消息只提出要修改的字段。Rust 在目标实体上验证角色、原型和当前配置。下面两条分别是普通工厂与宇宙工厂的 `action` 内层值，外层的会话和版本凭据照常发送。

```json
{"mechanic":{"mechanic":3,"action":{"select":{"role":"machine","value":{"id":"assembling-machine-2","quality":"normal"}}}}}
```

```json
{"mechanic":{"mechanic":7,"action":{"select":{"role":"item","value":{"id":"iron-plate","quality":"normal"}}}}}
```

`commands.mechanicOptions(request, id, {prototype: "item"})` 查询当前行可选物品。第二个参数也可传 `{create: kind}` 来查询还没有分配行号的首选项。种植行读写 `item`。货运行允许运输铁板等没有发射产物的物品。设备的工作口查 `{prototype: "fluid"}`，供能口查 `"fuel"`。`null` 表示无需附加名称限制，`names: []` 表示没有符合条件的项。仅在当前请求仍有效时显示结果。搜索和里程碑筛选不改变 [Rust 角色校验](../crates/metatorio-runtime/src/validate/picker.rs)。

例如选择[分拣机扩展](../example/extensions/sorter/README.md)的工作点，键以当前目录返回的值为准。

```json
{"mechanic":{"mechanic":8,"action":{"select":{"role":"process","value":{"provider":"sorter","revision":3,"id":"quiet-fine"}}}}}
```

固定工质的空值继承设备过滤器，显示名称不会写回项目。对设备参数完整的发电机和锅炉，选择器与枚举使用同一工质可用温区。保留一个名字只说明存在某个工作温度，仍需为具体温度、供给、燃料和电力配平。没有额定功率也没有固定过滤器的发电机允许手工指定工质，自动发现跳过并说明原因。

设备事实用 `editorFacts` 的 `{device:{kind, fluid}}` 查询。`fluid` 传显式名称或 `null`。`controls.working` 含可用温度、默认入口、分口信息，`working_error` 说明无法组成工作温区的原因。修改工质必须重新查询，不能把同一设备上一种流体的温区用于另一种流体。

有原型时，新选物品燃料需同时具有热值和类别，变质物品需有正变质时间，允许没有具名产物。流体提热要求正比热容。零比热的旧行若指定了高温，原有展开可能只消耗流体，无法供热。导入保留原行，旧模型和自动枚举逻辑不变。无目录时仍可先填写草稿。[普通和宇宙工厂回归](../crates/metatorio-runtime/tests/machine_categories/inputs.rs)核对同一份输入在选择、试改、正式编辑和整行替换中的判定。

使用 `scope: "edit"`，在 `target` 中给出 `{factory: id}` 或 `{universe: id}`。新建用 `{"add-mechanic":{"mechanic":{"kind":"recipe"}}}`，宇宙行另在 `add-mechanic` 内提供 `location`。推荐提供者给出的 `preset` 可以直接作为 `mechanic`。省略 `fields` 时请求草稿。`required_selection` 非空的模板必须一次提交且只提交该选择，例如带品质的货物或完整的生产方式。创建设备、选择任务、依次配置其余字段在同一事务内进行。没有指定设备的生产任务会按偏好选机。拖动合并组时用 `mechanic-list.set-order` 提交全排列。[拖动回归](../metatorio-app/tests/reorder-browser.cjs)覆盖迟到的动画与操作回执。只传顺序，不能用拖动开始时的行值覆盖已提交的新值。

`replace-mechanic` 用 `mechanic` 指定原行 ID，把与新建相同的模板放入 `with`。它只重建生产或货运组件，保留实体、序号、地点、启用状态和第三方组件。星球上的宇宙工厂行可在生产、发运和投送之间切换。普通工厂与太空行不能换成货运。提交时使用原行的编辑凭据，不能附带一个新地点。任何一步失败都不发布工作副本。

```json
{"replace-mechanic":{"mechanic":3,"with":{"kind":"generator","fields":[{"select":{"role":"machine","value":{"id":"steam-engine","quality":"normal"}}},{"select":{"role":"fluid","value":"steam"}},{"set-temperature":{"input":165}}]}}}
```

编辑命令已删除按机制嵌套的消息、`set-local-mechanic` 中的字符串 JSON、`set-transport-item` 以及宿主指定上限的 `clamp-modules`。`request-suggestions`、`replace-from-location` 和 `replace-external-inputs` 也已退役。读取目录建议用 `commands.suggest(contextId, flow, provider)`，接受建议时另行提交编辑。`check-for-update`、`install-update` 与 `restart-after-update` 已由桌面端的更新流程取代。工程文件继续按其版本和原生机制形态读取。见[协议回归](../crates/metatorio-runtime/tests/ipc_shapes.rs)、[字段回归](../crates/metatorio-runtime/tests/command_fields.rs)和[实体角色回归](../crates/metatorio-runtime/tests/mechanism_roles.rs)。

派发后要继续打开选择器时，直接使用本次 `created.mechanics` 中的 ID。并发追加会破坏按列表尾项猜新行的假设。运输选择器要把宇宙工厂、位置和凭据一起捕获。首次 `solveScope(project, target)` 仍在进行时，纯外供重排不能丢掉求解结果。若有在途编辑或尚未合并的更新，先核对快照和求解输入，再发布成功或错误，仅本次请求可以结束自己的加载状态。

## 容易混用的入口

| 场景 | 调用与约束 |
| --- | --- |
| 项目默认与本地覆盖 | `accessibility`、`milestonesOrdered`、`productivity` 的第二个参数是 `target`。项目默认传 `null`，本地传 `{factory: id}` 或 `{universe: id}`。`effectiveQualityLimit(expected, target)` 严格匹配当前凭据后返回实际计算上限，无可验证的游戏数据时可为 `null`。不要把提示值写回旧档。见[设置作用域](settings-scopes.md) |
| 按行预览 | `mechanicPreviewBatch(request, rows)` 对两类工厂共用。`request` 包含会话、项目、作用域、修订号与数据代次，每页最多 512 对位置与 ID。过期请求拒绝整批。单项 `null` 表示行缺失或已移动，行上 `error` 表示配置错误，`flows: null` 且无错误表示尚未展开的草稿。`flows: []` 表示成功且没有非零净流。每项是 `[地点或 null, 流, 每秒有符号量]` |
| 试算换配方、换设备或资源 | `previewLocalEdit(message, expected)` 接受指向本地生产行的 `scope: 'edit'` 消息。`machine`、`removed_modules`、`cleared_fields` 和 `issues` 告知连带影响。确认时仍提交原消息和原凭据。试算不更改历史，也不证明整厂可行 |
| 查询机制的可选值 | `mechanicOptions(request, mechanic, field)` 接受原型角色、`"module"`、`{"beacon":{"beacon":null}}`、`{"beacon-module":{"beacon":0}}`、`"fuel"` 和 `"launch-silo"`。可新增的塔和替换第 0 组塔的结果可能不同，按 `id` 和 `quality` 成对使用。`catalogIndex` 返回的 `process_menu` 以行号引用同帧的 `processes`，不能拼接不同目录的筛选条件 |
| 检查设备 | `machineReview(project, target)` 仅读取已启用设备。明确选择冲突行后，用检查结果中的 `guard` 提交一次 `disable-incompatible`。不兼容检查通过也不能证明工厂可行 |
| 分析并应用 | `analyzeFactory` 的进度按 `run_id` 区分。`applyFrontier(runId, index, expected)` 和 `set-budgets` 动作中的 `expected` 指原预算列表，与 `dispatch` 的凭据分开。候选机制由服务端根据有效的预览写入。见[工厂分析](factory-analysis.md) |
| 大批量配方价格 | 只有返回 `quote_window` 才能用同一 `runId` 调 `recipeQuoteWindow(runId, offset, limit, recipe)`。`recipe` 对原型 ID 作区分大小写的子串筛选。`total` 统计匹配的物理配置，窗口内排序不能代表全局最佳。取全传 `offset=0` 和 `limit=null`，关闭时用 `cancelAnalysis` 释放 |
| 创建规则副本 | `previewProfile(base, input, changes)` 生成预览，仅在 `rules` 有值且用户确认后把该文本传给 `installProfile(base, rules)`。创建和切换工程绑定分开进行。`profileRules(context)` 读取已发布的规则文本。见[规则扩展](factorio-profile-extensions.md) |
| 独立生产模型 | `activityLoaders` 返回加载器与编辑能力。`configureActivity` 和 `evaluateActivityCatalog` 接收加载器定义的 UTF-8 原文，避免先经 JavaScript 数值转换或合并重复键。使用独立任务 ID，关闭时可调用 `cancelAnalysis`。结果不进入 Factorio 工程。见[扩展指南](extension-development.md) |
| 下载独立模型 | `prepareActivityFile(runId, loader, document, expectedRevision, output)` 的输出选择 `catalog` 或 `project`。直接下载返回的文本。重新解析再序列化可能改变负零。已经验证过的冻结包则用原始字节和 `inspectActivityProject` 返回的 `catalog`。见[工程包](activity-projects.md) |

## 类型和验证边界

- 传给 Rust 的值优先使用 `_Deserialize`，接收的值使用 `_Serialize`。保留 serde 的默认、缺省和显式空值差异。`FlowTarget<F>`、`TargetTerm<F>` 和 `TargetExpression<F>` 在展示层显式选择 `DualVar` 或 `LocatedDualVar`。生成的 `number | null` 需要区分不可用和真实零值。
- `ErrorHandlingMode::Throw` 保留 Promise 拒绝语义。错误可能是字符串或结构化 `Diagnostic`。`dangerously_cast_bigints_to_number` 延续 ID 和修订号的数字协议，超过 `Number.MAX_SAFE_INTEGER` 不能保证精确。升级依赖时同时检查[工作区](../Cargo.toml)与[桌面端](../metatorio-app/src-tauri/Cargo.toml)锁定的 Specta 系列版本。
- 改动同步逻辑时运行 `node tests/document-sync-browser.cjs`，改动编辑器时按需运行 `pnpm test:settings-scope-browser`、`pnpm test:target-edit-browser` 或 `pnpm test:machine-review-browser`。这些测试依赖 Playwright 和 Chromium，使用真实页面与模拟 IPC。服务端的并发和事务保证另查 [edit_guard.rs](../crates/metatorio-runtime/tests/edit_guard.rs) 与 [document_sync.rs](../crates/metatorio-runtime/tests/document_sync.rs)。

## 用实际 WebView2 核对脚本设备

Windows 的普通绑定检查不编译自定义协议窗口测试。以下命令从仓库根目录运行，使用独立目录及仓库的[示例清单](../example/extensions/sorter)。应在没有覆盖 `WEBVIEW2_USER_DATA_FOLDER` 的新 PowerShell 会话中执行。

```powershell
$env:METATORIO_LUA_PROCESSES = (Resolve-Path -LiteralPath 'example/extensions/sorter/manifest.json').Path
pnpm.cmd --dir metatorio-app build
cargo test --locked -p metatorio-app --no-default-features --features workspace,factorio-lua,highs,tauri/custom-protocol --lib workspace_smoke::sorter_workspace -- --ignored --exact --nocapture --test-threads=1
```

[测试](../metatorio-app/src-tauri/src/workspace_smoke.rs)通过真实 IPC 创建和替换工作点、切换工厂和撤销重做，最后直接核对 World 里的行身份、位置和工作点。窗口在后台运行，不使用现有用户的配置目录。
