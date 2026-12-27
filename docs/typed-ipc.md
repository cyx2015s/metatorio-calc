# Rust / TypeScript IPC 合约

这条协议连接 Tauri 与 Svelte。Rust 定义命令、事件和数据结构，[tauri-specta](https://github.com/specta-rs/tauri-specta) 生成 TypeScript。生成器检查接口形状，文档版本、任务取消和迟到回执仍需调用方处理。[原生编辑器](native-editor.md) 直接调用 Rust，[MCP](mcp-design.md) 有自己的工具参数和返回格式。三个入口的共享边界见[外壳架构](shell-architecture.md)。

## 修改接口

1. 先确定业务归属。文档事务改 [Runtime 消息](../crates/metatorio-runtime/src/message.rs) 和相应处理器。共享查询和长任务改 [Shell](../crates/metatorio-shell/src/app.rs)。窗口、文件对话框和 Tauri 参数转换留在[桌面端](../metatorio-app/src-tauri/src/lib.rs)。
2. 在 Rust DTO 上派生 `specta::Type`。业务 crate 使用可选的 `specta` feature，并检查依赖的 feature 转发。为桌面命令添加 `#[tauri::command]` 和 `#[specta::specta]`，在 [bindings.rs](../metatorio-app/src-tauri/src/bindings.rs) 的 `collect_commands!` 注册。运行时 `invoke_handler` 与导出测试共用这份注册表。
3. 新事件在同一文件的 `event_contracts!` 登记名称和载荷。生产端尽量直接构造[共享事件类型](../crates/metatorio-shell/src/events.rs)。生成器不会检查每个 `Host::emit` 的字符串和 JSON 是否与注册表一致，需测试真实事件名、错误和取消订阅。
4. 在 `metatorio-app` 目录生成并审阅 [bindings.ts](../metatorio-app/src/lib/runtime/bindings.ts) 的差异，随 Rust 改动一起提交。禁止手改生成文件。[client.ts](../metatorio-app/src/lib/runtime/client.ts) 处理浏览器环境检查、参数顺序、事件解包和 PNG 编码。[types.ts](../metatorio-app/src/lib/runtime/types.ts) 选择协议类型并提供展示投影。新增字段从绑定派生，避免另写一份线协议。

```sh
pnpm bindings
pnpm bindings:check
pnpm check
node --test tests/ipc.test.mjs tests/snapshot.test.mjs
```

[生成脚本](../metatorio-app/package.json) 用 `--no-default-features` 运行指定的 Rust 测试，无需构建 HiGHS 和 SoPlex，仍需 Tauri 平台依赖和 Rust 工具链。只有显式执行忽略的导出测试会重写源码。检查测试生成临时文件，统一换行后比较。[发布工作流](../.github/workflows/build-and-release.yml) 也执行该检查。生成成功不能证明当前二进制已编入某个求解后端。

## 一次编辑的生命周期

以用户打开目标流选择器、随后 MCP 客户端修改工厂为例。

1. **显示已发布的值。** [store.svelte.ts](../metatorio-app/src/lib/runtime/store.svelte.ts) 调用 `syncDocument(base)`。初次传 `null`，后续用最后成功安装的文档修订号。`document-changed` 的载荷可以是修订号或 `null`。事件和命令回执中的修订号可能领先于已显示的文档，拿它做差量基准会跳过尚未接收的编辑。
2. **打开时固定对象。** 记录项目、普通工厂或宇宙工厂、稳定行 ID 和 `runtime.captureEdit(project)`。数字框可复用 [edit-guard.ts](../metatorio-app/src/lib/ui/edit-guard.ts)。`EditGuard` 包含会话、项目、已发布修订号和游戏数据代次。离线代次也来自同一快照。不要等用户确认后才重新取凭据。
3. **带原凭据提交。** 使用 `runtime.send(message, expected)` 或相应的作用域方法。生成命令是 `dispatch(message, expected)`。兼容旧调用的 `null` 会放弃该前置检查。Rust 按操作涉及的行或范围验证，别的行变化可以与当前编辑无关。遇到 `stale-edit` 时刷新并让用户核对，禁止用新版本自动重放旧草稿。见[并发规则](runtime-concurrency.md)和[目标编辑回归](../metatorio-app/tests/target-edit-browser.cjs)。
4. **区分提交、求解和写盘。** `changed=false` 也可能是有效回应。例如重复添加外供会返回 `existing_external_input` 并保留旧价。文档提交后，求解和自动保存仍可能失败。保留 `command-error` 和求解错误的处理，勿把 Promise 成功直接显示为保存成功。

[快照合并](../metatorio-app/src/lib/runtime/snapshot.ts) 对 `factory-row` 和 `universe-row` 校验会话、`base`、位置和 ID，再替换整行。`revision-only` 只推进历史版本，仍须匹配基线。结构变更返回 `full`。发生版本断层、会话变动或缺少求解代次时，重新请求完整快照。即使返回 `current`，也要处理游戏数据代次。服务端签发每座工厂的[求解版本](../metatorio-app/src/lib/runtime/solve-versions.ts)，客户端不再复刻数值输入的签名。旧的 `tracked` 字段和可选的求解版本均已退役。

### 生产字段与整行替换

生产、带地点的生产和货运共用 `MechanicAction`。标量消息只提出要修改的字段。Rust 在目标实体上验证角色、原型和当前配置。下面两条分别是普通工厂与宇宙工厂的 `action` 内层值，外层的会话和版本凭据照常发送。

```json
{"mechanic":{"mechanic":3,"action":{"set-machine":{"id":"assembling-machine-2","quality":"normal"}}}}
```

```json
{"mechanic":{"mechanic":7,"action":{"set-item":{"id":"iron-plate","quality":"normal"}}}}
```

`replace-mechanic` 只替换本地生产内容，保留行 ID、位置、启用状态和第三方组件。机器最多指定一次，先选定设备，再按序应用其余字段。空 `fields` 显式请求空白草稿。货运行不能转成生产行。任何一步失败都不发布工作副本。

```json
{"replace-mechanic":{"mechanic":3,"kind":"generator","fields":[{"set-machine":{"id":"steam-engine","quality":"normal"}},{"set-fluid":"steam"},{"set-temperature":{"input":165}}]}}
```

已删除按机制嵌套的消息、`set-local-mechanic` 中的字符串 JSON、`set-transport-item` 以及宿主传入任意上限的 `clamp-modules`。这些属于编辑命令。工程文件继续按其版本和原生机制形态读取。参见[协议回归](../crates/metatorio-runtime/tests/command_fields.rs)和[实体角色回归](../crates/metatorio-runtime/tests/mechanism_roles.rs)。

派发后要继续打开选择器时，直接使用本次 `created.mechanics` 中的 ID。并发追加会破坏按列表尾项猜新行的假设。运输选择器要把宇宙工厂、位置和凭据一起捕获。首次 `solveUniverse` 仍在进行时，纯外供重排不能丢掉求解结果。若有在途编辑或尚未合并的更新，先核对快照和求解输入，再发布成功或错误，仅本次请求可以结束自己的加载状态。

## 容易混用的入口

| 场景 | 调用与约束 |
| --- | --- |
| 项目默认与本地覆盖 | `accessibility`、`milestonesOrdered`、`productivity` 的第二个参数是 `target`。项目默认传 `null`，本地传 `{factory: id}` 或 `{universe: id}`。`effectiveQualityLimit(expected, target)` 严格匹配当前凭据后返回实际计算上限，无可验证的游戏数据时可为 `null`。不要把提示值写回旧档。见[设置作用域](settings-scopes.md) |
| 预览普通工厂机制 | `mechanicFlowBatch(project, factory, revision, rows)` 的每项是位置与 ID 对。按导出的 `MECHANIC_FLOW_BATCH_LIMIT` 分页。返回的 `null` 行表示位置或 ID 已失效，空数组表示展开成功且没有流。宇宙工厂走 `universePreview` |
| 检查设备 | `machineReview(project, target)` 仅读取已启用设备。明确选择冲突行后，用检查结果中的 `guard` 提交一次 `disable-incompatible`。不兼容检查通过也不能证明工厂可行 |
| 分析并应用 | `analyzeFactory` 的进度按 `run_id` 区分。`applyFrontier(runId, index, expected)` 的第三参是预期预算列表，类型与 `dispatch` 的编辑凭据不同。失效或已取消的预览需要重算。见[工厂分析](factory-analysis.md) |
| 独立生产模型 | `activityLoaders` 返回加载器与编辑能力。`configureActivity` 和 `evaluateActivityCatalog` 接收加载器定义的 UTF-8 原文，避免先经 JavaScript 数值转换或合并重复键。使用独立任务 ID，关闭时可调用 `cancelAnalysis`。结果不进入 Factorio 工程。见[扩展指南](extension-development.md) |
| 下载独立模型 | `prepareActivityFile(runId, loader, document, expectedRevision, output)` 的输出选择 `catalog` 或 `project`。直接下载返回的文本。重新解析再序列化可能改变负零。已经验证过的冻结包则用原始字节和 `inspectActivityProject` 返回的 `catalog`。见[工程包](activity-projects.md) |

## 类型和验证边界

- 传给 Rust 的值优先使用 `_Deserialize`，接收的值使用 `_Serialize`。保留 serde 的默认、缺省和显式空值差异。`FlowTarget<F>`、`TargetTerm<F>` 和 `TargetExpression<F>` 在展示层显式选择 `DualVar` 或 `LocatedDualVar`。生成的 `number | null` 需要区分不可用和真实零值。
- `ErrorHandlingMode::Throw` 保留 Promise 拒绝语义。错误可能是字符串或结构化 `Diagnostic`。`dangerously_cast_bigints_to_number` 延续 ID 和修订号的数字协议，超过 `Number.MAX_SAFE_INTEGER` 不能保证精确。升级依赖时同时检查[工作区](../Cargo.toml)与[桌面端](../metatorio-app/src-tauri/Cargo.toml)锁定的 Specta 系列版本。
- 改动同步逻辑时运行 `node tests/document-sync-browser.cjs`，改动编辑器时按需运行 `pnpm test:settings-scope-browser`、`pnpm test:target-edit-browser` 或 `pnpm test:machine-review-browser`。这些测试依赖 Playwright 和 Chromium，使用真实页面与模拟 IPC。服务端的并发和事务保证另查 [edit_guard.rs](../crates/metatorio-runtime/tests/edit_guard.rs) 与 [document_sync.rs](../crates/metatorio-runtime/tests/document_sync.rs)。
