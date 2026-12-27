# MCP 服务端设计

桌面端与独立无头程序都通过 [metatorio-shell 的 MCP 服务](../crates/metatorio-shell/src/mcp.rs)提供 Streamable HTTP，默认地址为 `http://127.0.0.1:8765/mcp`。若要在打开的工程里协作，请连接那个桌面进程。它的 MCP 与 GUI 共用文档、历史和工程文件绑定。另起 `metatorio-headless` 会得到独立的工作区。

## 启动参数与安全边界

从仓库根目录启动独立服务，只开放查询、自动规划和消息分发工具。

```sh
cargo run --locked -p metatorio-headless -- --mcp-port 8765 --mcp-tools list_contexts,list_prototypes,get_planning_state,auto_plan,dispatch
```

客户端连接后用 `tools/list` 核实工具和参数，再用 `list_contexts` 检查游戏数据是否就绪。启动时恢复缓存可能需要时间。若桌面服务已占用默认端口，应连接原服务或为新实例选择其他端口。

| 命令行 | 环境变量 | 行为 |
| --- | --- | --- |
| `--mcp-bind`、`--mcp-port` | `METATORIO_MCP_BIND`、`METATORIO_MCP_PORT` | 默认 `127.0.0.1` 和 `8765`。绑定值接受 IP 或 `localhost` |
| `--mcp-token` | `METATORIO_MCP_TOKEN` | 配置后请求需携带 `Authorization: Bearer <token>`，服务也接受直接传 token |
| `--mcp-allow-host` | `METATORIO_MCP_ALLOW_HOSTS` | 逗号分隔的额外 Host 名。默认允许回环和指定的监听 IP。绑定 `0.0.0.0` 或 `::` 会关闭 Host 检查 |
| `--mcp-tools` | `METATORIO_MCP_TOOLS` | 逗号分隔的工具名。未指定、空列表或单独的 `all` 启用全部。未知名称会导致服务启动失败 |
| `--solve-timeout-ms`（仅桌面） | `METATORIO_SOLVE_TIMEOUT_MS`（两端） | 以毫秒覆盖求解和规划的等待上限。默认分别为 120 秒和 1,800 秒，排队与执行分开计时 |

**建议保留回环监听。**

[桌面入口](../metatorio-app/src-tauri/src/launch.rs)会拒绝未配置 token 的非回环绑定。它还支持互斥的 `--headless` 和 `--no-mcp`。[独立程序](../crates/metatorio-headless/src/main.rs)没有同样的启动拦截，非回环监听缺少 token 时，服务会告警但仍可能接受请求。不能仅凭进程还在运行推断端口已监听或已开启鉴权。

需要跨设备使用时，应指定受控的监听地址、非空随机 token 和必要工具，并使用可信的传输通道。Host 检查无法代替鉴权，普通 HTTP 也不会加密请求。只读接入应省略 `dispatch`、`auto_plan` 和 `apply_frontier` 等写入口，尤其要注意 `dispatch` 还可执行工程文件操作。

## 读取工程

除特别注明的消息片段外，示例使用工具的 `arguments`。请用上一步查询到的项目、工厂和行 ID。目标、产量和消耗速率一律用**每秒**，界面时间刻度不改变接口单位。

| 调用 | 读取内容 |
| --- | --- |
| `list_contexts` | 已缓存的游戏数据、版本、Mod 和激活状态 |
| `list_prototypes` | 按 `context_id`、`kind` 和 `name_contains` 查询原型。写入时尽量使用确定的原型 ID |
| `localized_names` | 用 `queries` 查询本地化名称或 ID，每次 1 到 50 个。`limit_per_query` 默认 8，最大 50。遇到同名物品、配方或设备，用 `kind` 消除歧义 |
| `get_planning_state` 传 `{}` | 工作区项目索引 |
| 仅传 `project` | 项目默认设置和偏好、工厂与宇宙索引、导入提示 `import_notices` |
| 传 `project` 和 `factory` 或 `universe` | 普通工厂的 `factory_document` 或宇宙工厂的 `universe`。另见 `effective` 里的生效值和文档里 `overrides` 的本地字段 |
| 再加 `mechanic` | 指定行的配置和展开明细，供核对品质、温度、地点和单位流量 |
| 指定工厂或宇宙并加 `recompute: true` | 同步重算当前生产线。若返回 `stale-read`，丢弃混合版本的读取，重新发起查询 |

对有 `page` 的集合，用 `offset` 和 `limit` 翻页。默认取 50 条，范围为 1 到 1,000。一次请求可能同时切分多个列表。逐项对照 `page.totals`，用 `offset + 本页条数` 判断是否到末尾。`page.truncated` 表示本页没有覆盖整个集合，最后一页也可能包含该标记。只有列入分页元数据的集合才遵循这个规则。

读多页时核对 `revision` 和随项目返回的 `edit_guard`。期间发生切换或编辑就从头读取。不要把一页机制、里程碑或价格误当成完整列表写回。

## 提交编辑

`dispatch` 的 `message` 是 [AppMessage](../crates/metatorio-runtime/src/message.rs)。最外层 `scope` 选择分支，其余字段放在 `action` 内。已有对象的编辑应把原始 `edit_guard` 放进与 `message` 同级的 `expected`。下面是客户端示意，`call` 返回工具的结构化载荷，`requestId` 是调用方为这一次写入生成的唯一字符串。

```js
const scope = { project: 1, factory: 2 }
const original = await call("get_planning_state", scope)
const price = { flow: { Item: { id: "iron-plate", quality: "normal" } }, penalty: 2 }
const receipt = await call("dispatch", {
  request_id: requestId,
  expected: original.edit_guard,
  message: {
    scope: "factory",
    action: {
      ...scope,
      action: { "external-input": { "set-prices": { prices: [price] } } }
    }
  }
})
```

- `expected` 保护读取时的会话、项目、游戏数据和该操作依赖的内容。若 `error.data.code` 为 `stale-edit`，保留原意，重新读取并核对冲突。不要只替换凭据再强行重试。省略它的普通编辑缺少这层并发保护。
- 编辑项目默认值用 `scope: "project"`。指定某个工厂或宇宙单独跟随、复制或修改字段用 `scope: "settings"`，具体消息见[项目默认值与工厂覆盖](settings-scopes.md)。修改预算的 `set-budgets.expected` 可再校验草稿开始时的整份预算列表，和外层凭据作用不同。
- 返回的 `created`、`existing_external_input`、`scheduled_commands`、`solve`、`universe_solve` 与 `diagnostics` 分别说明创建结果和后续处理。检查工具层 `isError` 与 `errors`，并单独检查求解状态。求解失败时编辑可能已经提交。`changed` 也可能计入命令执行期间的版本变化，不能用来判断某一行是否真的新增。
- `{"message":{"scope":"history","action":"undo"}}` 作用于共享工作区的最新历史，无需项目凭据。不要在写入失败时自动调用它来补偿，最新记录可能属于别人。

### 外供价格

外供的 `penalty` 是优化目标中每单位外供的成本系数。显式报价优先于同一资源的天然免费来源。资源按完整身份匹配，包括物品品质、流体温度区间和宇宙中的地点。两个温度区间即使相交也可以有不同价格。旧的无等级 `Heat` 和 `HeatSupply` 视为同一外供，分级热量仍分开计算。

- 普通添加遇到重复资源会保留原价，返回 `existing_external_input.id` 与 `penalty`。如果目的是调价，应使用上面的 `set-prices`。它更新已有行或追加新行，未提到的资源不动，已有行的 ID、位置和原始流写法保留。
- 整批价格必须有限且非负。重复的相同报价可以合并，冲突报价使整批失败。把已有行移到另一条已报价的资源上也会被拒绝。
- [旧工程导入](../crates/metatorio-runtime/src/supply.rs)单独处理历史重复行。保留第一行的位置和 ID，采用原工程实际生效的最后一个价格。打开工程的 `diagnostics` 会给出 `merged-external-price`，随后读取项目时 `import_notices` 提供文字说明。请核对后另存。相关对照见 [external_prices](../crates/metatorio-runtime/tests/external_prices.rs)。

普通与宇宙工厂共用 `target`、`target-expression` 和 `external-input`。宇宙工厂选 `scope: "universe"`，每一处 `flow` 都需要同时给出地点和资源。下例展示与 `project`、`universe` 同级的 `action` 值。

```json
{
  "external-input": {
    "set-prices": {
      "prices": [
        { "flow": { "location": { "kind": "space" }, "flow": "Electricity" }, "penalty": 0.02 }
      ]
    }
  }
}
```

单行移动可用 `reorder`。整表排序请一次提交 `{"external-input":{"set-order":{"inputs":[14,13,12,11]}}}`，给出该作用域全部外供 ID 的唯一排列。校验失败时整批不生效。展示顺序不影响报价。

### 先检查再禁用冲突设备

向 `get_planning_state` 传 `{"project":1,"factory":2,"check_machines":true}`。宇宙工厂用 `universe` 代替 `factory`。此检查不能与 `recompute` 或 `mechanic` 同用。查看 `issues` 中已启用的本地设备、位置和 `diagnostic`，明确选择要禁用的机制。

以检查返回的 `edit_guard` 作为 `dispatch.expected`，原样使用检查的 `target`。以下只展示 `message`，假设已确认禁用第 7 号机制。

```json
{
  "scope": "disable-incompatible",
  "action": { "project": 1, "target": { "factory": 2 }, "mechanics": [7] }
}
```

这项操作必须带凭据。运行时会复查所选行，整批禁用可以一次撤销，也会随工程保存。禁用不兼容设备并不能保证供需可行，需要继续检查重算结果。

## 规划和轮询

创建独立的新项目和普通工厂可用 `auto_plan`。它在指定的 `context_id` 或当时激活的游戏数据下解析目标和原型名，先在私有草稿中配置，发布后启动后台任务。请同时开放 `get_planning_state`。以下示例要求每秒一块铁板，允许外购铁矿。

```json
{
  "request_id": "client-a-iron-001",
  "targets": [{ "item": "iron-plate", "amount": 1 }],
  "external_inputs": [
    { "flow": { "Item": { "id": "iron-ore", "quality": "normal" } }, "penalty": 1 }
  ]
}
```

流体目标也用 `item` 标明名称，另用 `temperature` 指定上下限，例如 `[500,500]`。只对物品传 `quality`。自动规划要求严格供给，成功写入时会启用 `strict_source`。缺少原料时应声明外供。

首次回执只表示已经受理。取回其中的 `project` 和 `factory`，用这两个值轮询 `get_planning_state`，查看 `auto_plan`。

| 状态 | 调用者的下一步 |
| --- | --- |
| `running` | 等待后查询同一个工厂。无需再调用 `auto_plan` |
| `done` 且 `current: true` | 读取 `revision` 和 `result`，再检查数值状态、分页信息及诊断 |
| `done` 且 `current: false` | 这是旧方案。规划偏好或游戏数据等已经变化。按需重算现状或重新规划 |
| `failed` | 检查 `error` 和结构化 `diagnostic`。新建的项目仍可能存在，先读取文档再决定下一步 |

已有普通或宇宙工厂通过 `dispatch` 在相应工厂的内层 `action` 传 `{"solve":"auto-plan"}`，等待本次命令结果。只想重算既有机制时传 `{"solve":"recompute"}`。重算不会更新以前的后台规划状态。读取中同时出现 `solve` 和 `auto_plan.result` 时，二者可能对应不同版本。

普通工厂若在方案写入后、重解完成前被再次修改，直接 `dispatch` 的 `diagnostics` 可能给出 `stale-plan`，同时保留当前数值解。后台 `auto_plan` 在这种情况下返回 `failed` 和同一诊断。它表示方案已应用但已被后续输入取代，不能把这次重解当成原方案的报告。参见[规划发布回归](../crates/metatorio-shell/src/mcp/auto_plan_assets_tests/plan_publication.rs)。

## 请求重放与异常恢复

`dispatch` 和 `auto_plan` 共用宿主内的 `request_id` 缓存。每个独立意图用全新的键，跨工具和客户端也要唯一。服务按键查找，不比较载荷。只有重发**同一次请求**时才使用相同键，调整参数或换工具要换键。若想翻页查看先前写入的结果，改用 `get_planning_state` 查询，避免再次执行写操作。

- 键正在使用时，同键调用会等待，约 120 秒仍未完成则提示稍后重试。已完成的成功回执会原样重放，并带 `idempotent_replay: true`。`auto_plan` 缓存的是受理回执，任务结束后重放仍可能显示 `running`。
- 缓存按请求进入的顺序淘汰已完成记录，通常上限为 256 项。处理中的请求不会被淘汰，进程重启则会失去全部记录。带命令错误的 `dispatch` 不缓存失败回执。调用中断或超时后，若无法确认提交状态，先查当前文档和新建对象，再判断能否重发。重复提交非幂等的添加动作可能创建第二条记录。

[并发与重放测试](../crates/metatorio-shell/src/mcp/auto_plan_assets_tests.rs)覆盖同键请求和任务完成后的回放。[代际测试](../crates/metatorio-shell/src/mcp/auto_plan_assets_tests/edit_generation.rs)覆盖共享编辑中的冲突判断。

## 分析与前沿确认

用 `analyze_factory` 查看影子价格、检验数或试算帕累托前沿。分析中的边际价格取决于本次解，不能直接当作工程保存的外供报价。请求格式见[工厂分析示例](factory-analysis.md#mcp)。

1. 每次分析指定新的 `run_id`。建议使用不超过 124 个 UTF-8 字节的非空名称，服务在内部加上 `mcp-` 前缀。运行中或尚有保留预览的名称不能重复使用。
2. `inspect_frontier` 按 `run_id` 和从零开始的 `index` 分页查看该点的机制、外供、紧约束、预算和只读检查结果 `inspections`。未展开的折点可能只有摘要，不能把其空明细当成零产量。
3. 用户确认后调用 `apply_frontier`。它使用服务保留的方案，复核快照后写入并重算，可一次撤销。MCP 选择折点会主动替换预算，不会额外核对某个桌面编辑器尚未提交的草稿。预览有容量限制，确认有效下标后会被取走。遇到过期或冲突需重新分析。
4. 不再使用时调用 `cancel_analysis` 请求取消或释放预览。`run_id` 不提供请求重放，也不能用于取消 `auto_plan`。

长任务的锁与发布条件见 [Runtime 并发与锁纪律](runtime-concurrency.md)。

## 独立活动模型

这些工具与[活动模型命令行](extension-development.md)使用同一批已安装的加载器。它们不需要 Factorio 游戏上下文，不创建或修改工程。服务启动时由宿主选择受信任的适配器，MCP 不接受脚本、安装清单或文件路径。若使用工具白名单，可开放 `activity_loaders,configure_activity,evaluate_activity_catalog,cancel_analysis`。

1. 调用 `activity_loaders`，传 `{}` 查看 ID、说明、可编辑性和可用的样例标题。再传 `{"loader":"catalog"}` 从 `loaders[0].example.document` 读取样例原文。若所选加载器没有样例，需自行提供文档。请求必须使用确切的加载器 ID，缺失时返回 `unknown-loader`。
2. 将 **UTF-8 原文** 作为字符串传给 `evaluate_activity_catalog` 的 `json` 字段。内置与 Lua 加载器使用 JSON 文本，自建宿主也能接收已安装的 Rust 加载器定义的其他文本格式。避免先将文档反序列化再编码，以免提前覆盖重复键或损失数字字面量。每次请求提供 `loader` 和唯一的 `run_id`，先传 `"request":"preview"` 查看 `report.model` 的假设、`report.available_solvers`、约束和活动。各行有自己的单位，例如电网容量可以按每刻计。
3. 全量求解传 `"request":{"full":{"allow_approximate":false}}`。可在 `full` 内指定 `solver`。HiGHS 列生成传 `"request":{"column-generation":{"allow_approximate":false}}`。只在接受当前模型假设后传 `true`，标为不支持的模型仍会被拒绝。读取 `report.cost` 时一并查看 `report.model.cost_unit` 和 `report.max_violation`。若有原生导出，检查 `report.export.status`，成功时 `report.export.json` 是完整字符串。
4. 对可编辑加载器，调用 `configure_activity` 并传相同的 `loader`、原文 `json` 和新 `run_id`，省略 `changes` 可读 `configuration.fields`。批量修改成功后使用 `configuration.document` 和 `configuration.preview`，再提交新文档求解。修改不会自动替换上一次输入。

例如，宿主通过 `METATORIO_LUA_ADAPTERS` 配置了[双磨坊适配器](../example/extensions/twin-mill/adapter.json)的绝对路径后，从 `activity_loaders` 指定 `twin-mill` 获取样例。把下面的 `json` 占位值换成这份原文，调用 `configure_activity`。原订单的成本为 30 点，湿磨机改接蓝网后为 26 点。

```json
{
  "loader": "twin-mill",
  "run_id": "order-edit-3",
  "json": "<样例原文>",
  "changes": [{ "id": "/mills/wet/grid", "value": "blue" }]
}
```

三个工具都接受从零起的 `offset` 和 `limit`（默认 50，最多 1000）。`page.totals` 与 `page.omitted` 分别列出各集合的总数和本页未展示条数。`rows` 与 `activities` 独立分页，单条活动的系数始终完整，引用的行可能在别页。假设、汇总、修改后的文档和原生导出不会随页截断。翻页会重新执行请求，求解可能选出另一组等价解，不能直接拼接多次求解得到的活动清单。编辑和求解与工厂分析共享任务标识，通过 `cancel_analysis` 传原 `run_id` 即可请求取消。

### 预览与工程包

`evaluate_activity_catalog` 的 `report.revision` 是分页前完整模型的标识。将它放进后续请求的 `expected_revision`，活动、成本、单位、假设或约束变化时将收到 `stale-preview`。它不标识原生文件和导出器。需要同时保存三者时使用[生产模型工程包](activity-projects.md)。

1. `pack_activity_project` 需要 `run_id`、`loader`、原生全文 `document` 和 `expected_revision`。用 `project` 字符串保存或传递整个包。即使先前预览只取了一页，包中仍保留全部候选。
2. `inspect_activity_project` 需要 `run_id` 和工程包全文 `json`。只执行内置的格式检查，返回 `recovery`。其中 `source` 是原文，`catalog` 是离线目录文本，`revision` 是完整模型指纹，`state` 说明当前加载器是否匹配。返回文档不分页。
3. 仅当 `state` 为 `matching` 且调用者选择恢复原生规则时，才用 `recovery.loader`、`recovery.source` 和 `expected_revision=recovery.revision` 再次预览。也可改用 `catalog` 加载器和 `recovery.catalog` 单独复算。近似需要重新确认。两个工具都不读写路径，也不能安装脚本。

## 普通工厂和外部产线

`analyze_exchange` 需要额外开放。它读取已打开的普通工厂和该项目实际绑定的上下文，沿用求解器、目标、严格消耗开关、预算和外供。需要启用严格供给。按[外接轧机的步骤](factory-exchange.md)打开工程与游戏数据，先通过 `evaluate_activity_catalog` 预览 `line-exchange`，再提交类似下列参数。示例使用随仓库提供的输入和版本，请按当前工程实际 ID 和预览结果替换。

```json
{
  "run_id": "line-1",
  "project": 1,
  "factory": 2,
  "input": {
    "loader": "line-exchange",
    "json": "{\"version\":1,\"mode\":\"exact\",\"capacity\":12,\"unit_cost\":1}",
    "expected_revision": "0ce77a5baacb97a22f97ea0c8f608796",
    "allow_approximate": false,
    "ports": [
      {"row":"ore","flow":{"Item":{"id":"iron-ore","quality":"normal"}},"direction":"from-factory"},
      {"row":"power","flow":"Electricity","direction":"from-factory"},
      {"row":"plate","flow":{"Item":{"id":"iron-plate","quality":"normal"}},"direction":"to-factory"}
    ]
  }
}
```

若有先前读取的工厂编辑版本，另在顶层传 `expected`。`input.expected_revision` 只约束外部模型。求解过程中变更工厂、项目或原型会导致结果被丢弃。可用 `cancel_analysis` 和同一个 `run_id` 请求取消。`exchange.report.cost` 是联合成本，`exchange.report.revision` 是工厂文档版本。`exchange.revision` 对应外部矩阵。`offset` 和 `limit` 分别作用于设备、外供、预算、端口、活动和外部约束，单位向量与对应列表同步切页。这里不会生成可应用的预览或改写工程。
