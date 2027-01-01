# MCP 服务端设计

桌面端与独立无头程序都通过 [metatorio-game-mcp 的共享 MCP 传输](../crates/metatorio-game-mcp/src/lib.rs)与 [metatorio-factorio-host 的 Factorio MCP 工具](../crates/metatorio-factorio-host/src/mcp.rs)提供 Streamable HTTP，默认地址为 `http://127.0.0.1:8765/mcp`。若要在打开的工程里协作，请连接那个桌面进程。它的 MCP 与 GUI 共用文档、历史和工程文件绑定。另起 `metatorio-headless` 会得到独立的工作区。

## 启动参数与安全边界

从仓库根目录启动独立服务，只开放查询、自动规划和消息分发工具。

```sh
cargo run --locked -p metatorio-headless -- --mcp-port 8765 --mcp-tools list_contexts,list_prototypes,get_planning_state,preview_local_edit,auto_plan,dispatch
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

需要跨设备使用时，应指定受控的监听地址、非空随机 token 和必要工具，并使用可信的传输通道。Host 检查无法代替鉴权，普通 HTTP 也不会加密请求。只读接入建议明确列出允许的查询工具。`dispatch` 还可以执行工程文件操作，`auto_plan` 会创建项目，`apply_frontier` 会修改工厂，`publish_profile` 会在宿主登记新的游戏数据副本。

## 读取工程

下文的 JSON 是调用 `tools/call` 时传给指定工具的 `arguments`，客户端应读取结构化结果 `structuredContent`。示例中的项目、工厂和行 ID 请用实际返回值替换。目标、产量和消耗速率按**每秒**填写，界面时间刻度不改变接口单位。

| 调用 | 读取内容 |
| --- | --- |
| `list_contexts` | 已缓存的游戏数据、版本、Mod 和激活状态 |
| `list_prototypes` | 按 `context_id`、`kind` 和 `name_contains` 查询原型。写入时尽量使用确定的原型 ID |
| `localized_names` | 用 `queries` 查询本地化名称或 ID，每次 1 到 50 个。`limit_per_query` 默认 8，最大 50。遇到同名物品、配方或设备，用 `kind` 消除歧义 |
| `get_planning_state` 传 `{}` | 工作区项目索引、最新动作标签 `history` 及对应的 `history_cursor` |
| 仅传 `project` | 项目默认设置和偏好、工厂与宇宙索引、导入提示 `import_notices` |
| 传 `project` 和 `target` | 从索引沿用 `target`，如 `{"factory":2}` 或 `{"universe":3}`。`level` 为 `scope`，两种工厂的表都在 `scope`。另见 `effective` 里的生效值和文档里 `overrides` 的本地字段 |
| 再加 `mechanic` | `target` 指明作用域。`mechanic` 与该行在列表中的组件形状相同。`controls` 提供设备联动条件，`expansion` 是每秒展开，草稿为 `null`，失败返回 `error`，完成后查看 `inputs` 和 `outputs`，流量均为正数，跨地点流各自附带 `location`。两表同时为空也可能是合法的零净流 |
| 同时传 `mechanic` 和 `picker` | 只查该行字段的可选项，不必先配齐其他字段或运行求解 |
| 指定工厂或宇宙并加 `recompute: true` | 同步重算当前生产线，读取 `solve`。若返回 `stale-read`，丢弃混合版本的读取，重新发起查询 |

工厂详情会尝试读取绑定的游戏数据。若返回 `context_error`，可继续核对保存的行和本地覆盖。此时 `effective` 只计算工程内的继承，无法判断游戏原型带来的隐式品质提升。先补齐对应的游戏数据，再重新读取工厂和 `edit_guard`。展开、选项和重算需要有效的游戏数据，缺失时会报错。

对有 `page` 的集合，用 `offset` 和 `limit` 翻页。默认取 50 条，范围为 1 到 1,000。一次请求可能同时切分多个列表。逐项对照 `page.totals`，用 `offset + 本页条数` 判断是否到末尾。`page.truncated` 表示本页没有覆盖整个集合，最后一页也可能包含该标记。只有列入分页元数据的集合才遵循这个规则。

读多页时核对 `revision` 和随项目返回的 `edit_guard`。期间发生切换或编辑就从头读取。不要把一页机制、里程碑或价格误当成完整列表写回。两种工厂都检查 `page.totals["scope.mechanics"]`、`page.totals["scope.budgets"]` 等完整路径，预算随 `scope.budgets` 分页。空预算可能省略。

例如 `{"project":1,"target":{"universe":6},"mechanic":7,"picker":{"prototype":"machine"},"offset":0,"limit":20}`。普通工厂改用 `"target":{"factory":2}`。`prototype` 与 `select` 使用相同的组件角色，可查询 `machine`、`resource`、`item`、`tile`、`fluid` 等。`picker` 也支持 `module`、`{"beacon-module":{"beacon":0}}`、`fuel` 和 `launch-silo`。不得同时传 `recompute` 或 `check_machines` 为真。`options` 为 `null` 时没有附加筛选。`options.names` 按 `page.totals["options.names"]` 翻页，空列表和未筛选含义不同。择定后带这次的 `edit_guard` 提交。见[选项分页和过期提交](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests/edit_generation.rs)。

在种植机制上，查 `{"project":1,"target":{"factory":2},"mechanic":7,"picker":{"prototype":"item"}}` 可取得种子名，用 `select` 的 `item` 角色提交名称和品质。`item` 也适用于变质、物品燃料、发射产物、虚拟科研。运输和地格销毁行允许任意物品。`{"prototype":"fluid"}` 用于锅炉、流体发电机、流体燃料和提热行。若 `options.inherited_name` 存在，可用 `{"inherit":"fluid"}` 跟随设备，显式选择该名称则会固定它。提热行保留了入口温度时，候选也要能在该温度提热。要选机器供能口的具体燃料，请查 `fuel`，结果用 `options.inlet` 说明是物品还是流体。这些查询可以在停用或未填完的行上执行，只核对字段自身的条件。科技、温度、发射井和整厂供需仍须分别检查。

查询塔本体时，用 `{"beacon":{"beacon":null}}` 查看可新增的塔组，用 `{"beacon":{"beacon":0}}` 查看替换第一组的选择。`options.choices` 是完整的 `id` 和 `quality` 配对列表。替换沿用该组数量和塔内插件，两种品质可用的槽位数可能不同。塔组按位置寻址，同型号同品质能分组装不同插件、设不同共享比例。当前规则的频道限制仍跨组检查。通过选择器只表示这次局部修改合法，不能证明其它组和整台设备都能运行。

### 先试配模板

用 `{"forms":true}` 单独分页查询模板。按 `components` 看配置槽，按 `selectors` 的次序生成选择器。有 `required_selection` 的模板，提交时必须给出这一项。给 `get_planning_state` 传下列参数可以在插入前预览一行。

```json
{"project":1,"target":{"factory":2},"mechanic":{"template":{"kind":"plant","fields":[]}},"picker":{"prototype":"item"}}
```

省略 `picker` 可查看试配得到的配置、控制信息及展开。宇宙行需要在模板地址中提供地点。选项和预览不会创建实体或求解整个工厂。若返回工作点的 `returns`，三个值分别是流键、负输入和正输出，单看净流会漏掉返还的催化剂。

### 查询扩展提供的生产方式

新建行前用 `list_prototypes` 的 `{"kind":"process"}` 取当前目录，可加 `context_id`，也可以用 `name_contains` 查找设备、材料、标题和工作参数。默认的原型列表仍按原型计数，不按每台设备有多少种选择展开。已有行用 `get_planning_state` 的 `{"project":1,"target":{"factory":2},"mechanic":7,"picker":{"prototype":"process"}}`。宇宙工厂改用 `"target":{"universe":3}`。它从项目绑定的安装返回 `options.choices`、分页和本次 `edit_guard`。两种查询都不依赖推荐器。

每个选项是一组不可拆分的已安装参数。展示 `machine`、`title` 和 `facets`，提交时把该项的整个 `process` 放入 `{"select":{"role":"process","value":…}}`。不要把其中的 `id` 再当 JSON 解析或当数字转换。不要按标题或设备名去重。设备和品质随选择一起写入，地点和供需可行性仍需单独核对。

### 使用游戏规则副本

`list_contexts` 可查原始游戏数据、已安装的 `profile_compilers` 和已有副本。`preview_profile` 的 `input` 需要原始 `base_context`，并且只选 `capture`（UTF-8 采集原文）或 `source_context`（可重放的副本 ID）之一。每次请求都从指定的输入开始，`changes` 需包含这一轮希望保留的所有修改。查看 `blocked` 和 `notes`。预览返回 `rules_revision` 后，可调用 `publish_profile`，传入相同的 `input`，把 `expected_revision` 设为该值。搜索和分页仅影响预览显示。

发布不会切换项目或全局上下文。确认采用后，以项目的 `edit_guard` 发送 `scope: "project"` 的 `set-context` 消息，`context` 填新副本 ID。示例见[原型规则扩展](factorio-profile-extensions.md)。

## 提交编辑

`dispatch.message` 采用 [AppMessage](../crates/metatorio-runtime/src/message.rs) 的相邻标签格式。按动作类型选择 `scope`，把操作对象和具体动作放在 `action` 内。

| 要做的事 | `scope` | `action` 中的地址和动作 |
| --- | --- | --- |
| 两类工厂共有的改名、严格供给或消耗、预算、机制新增、替换、编辑和排序、设置继承、清理、求解 | `edit` | `project`、`target`、`action`。`target` 只能是 `{"factory":2}` 或 `{"universe":3}` 之一 |
| 普通工厂的环境、流表 | `factory` | `project`、`factory`、`action`。动作是 `context` 或 `table` |
| 宇宙工厂的机制地点、流表 | `universe` | `project`、`universe`、`action`。动作是 `set-mechanic-location` 或 `table` |
| 项目改名、绑定游戏数据、创建、克隆、排序或移除工厂 | `project` | `project`、`action` |
| 修改内置设置的项目默认值或工厂覆盖 | `settings` | `project`、`target`、`action`。`target` 必填，项目传 `null`，工厂传 `{"factory":2}` 或 `{"universe":3}`。最内层直接传设置动作 |
| 只读分析的显示参数、禁用检查发现的冲突设备 | `inspection`、`disable-incompatible` | 按各自的输入结构传 `project` 和 `target`。`inspection` 修改项目默认值时显式传 `target: null` |

**编辑已有对象时，把读取时的 `edit_guard` 原样放在与 `message` 同级的 `expected`。** 下文独立 JSON 示例省略了可选的 `expected` 和 `request_id`，实际编辑时建议按以下代码补齐。假定 `call` 返回工具的结构化结果，`requestId` 是本次写入的唯一字符串。

```js
const scope = { project: 1, factory: 2 }
const original = await call("get_planning_state", { project: scope.project, target: { factory: scope.factory } })
const price = { flow: { Item: { id: "iron-plate", quality: "normal" } }, penalty: 2 }
const receipt = await call("dispatch", {
  request_id: requestId,
  expected: original.edit_guard,
  message: {
    scope: "factory",
    action: {
      ...scope,
      action: { table: { "external-input": { "set-prices": { prices: [price] } } } }
    }
  }
})
```

- [编辑凭据](../crates/metatorio-runtime/src/solve/edit.rs)包含 `session`、`project`、`revision` 和 `context_generation`。请保留开始编辑时的凭据。运行时按操作检查依赖，其他行的改动不一定阻止提交。整表重排依赖完整作用域。切换工作区或重装游戏数据后，即使 ID 一样也应重新读取。`error.data.code` 为 `stale-edit` 时重新核对冲突，避免用最新凭据强行覆盖。
- 检查工具层 `isError` 和 `errors`，再检查 `diagnostics`、`scheduled_commands` 及 `solve` 的数值状态。求解失败时编辑可能已经提交。用 `created` 取新 ID，`changed` 还可能计入命令执行期间的版本变化。
- `dispatch` 的参数只接受 `message`、`expected`、`request_id`、`limit` 和 `offset`。写成 `edit_guard` 或 `requestId` 会在执行前报错。
- 撤销或重做前调用 `get_planning_state({})`，核对 `history` 中的 `can_undo`、`undo_label` 或 `can_redo`、`redo_label`。用同一次读取的 `history_cursor` 作为 `dispatch.expected`，即使当前没有项目也可重做。其他人提交过编辑或工作区已更换时会报 `stale-edit`，需重新确认。省略游标会操作执行时的共享栈顶，可能影响别人刚提交的操作。写入失败时不要自动撤销。

```js
const index = await call("get_planning_state", {})
// 用户已核对 index.history.undo_label 并确认本次撤销。重做用 "redo"。
await call("dispatch", {
  message: {scope: "history", action: "undo"},
  expected: index.history_cursor,
  request_id: requestId
})
```

两类工厂的共用动作都在 `edit` 下。新增、替换、调整组件分别使用 `add-mechanic`、`replace-mechanic` 和 `mechanic`。目标、表达式和外供编辑放在 `table` 内。

### 机制与顺序

换机、换配方或更改其他本地字段前，可使用只读工具 `preview_local_edit`。例如把四个槽装满的组装机 3 换成组装机 2。返回的 `machine` 表示有变化的机器或品质，`removed_modules` 为本例将移除的两个机内插件，`cleared_fields` 列出清空的字段，`issues` 提示保留配置的首个冲突。草稿可以保留冲突，空列表也不保证整座工厂可行。试算不改历史，不调用求解器。

```js
const target = { factory: 2 } // 宇宙工厂则用 { universe: 3 }
const mechanic = 7
const action = { select: { role: "machine", value: { id: "assembling-machine-2", quality: "normal" } } }
const { edit_guard: expected } = await call("get_planning_state", { project: 1, target })
const review = await call("preview_local_edit", { target, mechanic, action, expected })
// 先向使用者展示 review，确认后再用原来的 expected 提交相同动作。
await call("dispatch", {
  message: {
    scope: "edit",
    action: { project: expected.project, target, action: { mechanic: { mechanic, action } } }
  },
  expected,
  request_id: requestId
})
```

若任一步返回 `stale-edit`，重新读取并试算。不同作用域内的相同编号可能指向不同的行。参见[试算和提交对照](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests/edit_generation.rs)。

下面的 `dispatch` 示例为宇宙工厂在 Nauvis 新建一个空配方行。普通工厂改用 `"target":{"factory":2}` 并省略 `location`。推荐返回的 `preset` 可原样作为 `add-mechanic.mechanic`，其中的设备和温度等设置会一起提交或一起回滚。

```json
{
  "message": {
    "scope": "edit",
    "action": {
      "project": 1,
      "target": { "universe": 3 },
      "action": {
        "add-mechanic": {
          "location": { "kind": "planet", "name": "nauvis" },
          "mechanic": { "kind": "recipe", "fields": [] }
        }
      }
    }
  }
}
```

用 `created.mechanics` 中的 ID 读取新行，再提交 `edit`。下例假设行 ID 为 7。

```json
{
  "message": {
    "scope": "edit",
    "action": {
      "project": 1,
      "target": { "universe": 3 },
      "action": { "mechanic": { "mechanic": 7, "action": {
        "select": { "role": "recipe", "value": { "id": "iron-gear-wheel", "quality": "normal" } }
      } } }
    }
  }
}
```

- 要替换第 7 行，在同一地址发送 `{"replace-mechanic":{"mechanic":7,"with":{"kind":"recipe","fields":[]}}}`。`with` 接受与新增相同的模板。行 ID、顺序、地点、启用状态和扩展组件保留。原生产配置会重置。宇宙工厂的星球行还可用 `rocket-export` 或 `orbital-drop`，必须给一项 `select`，角色为 `item` 且包括品质。草稿不能代替货物或脚本工作点。
- 改名用 `{"set-name":{"name":"轨道加工"}}`，启停机制用 `{"mechanic-list":{"set-enabled":{"mechanic":7,"enabled":false}}}`，都放入 `edit` 的内层 `action`。
- 合并拖动若干行时，用 `{"mechanic-list":{"set-order":{"mechanics":[9,7,8]}}}` 一次提交包含所有机制（含停用行）的唯一 ID 排列。遗漏、重复、外来或歧义 ID 都会使整次编辑失败。纯重排不触发求解，顺序有变化时可一次撤销。单行移动仍可用 `reorder`。
- 批量复制设置或恢复继承用 `edit`，最内层动作是 `localize-settings` 或 `inherit-settings`，只接受具体工厂。修改设置值用 `settings`，例如 `{"set-value":{"field":"time_scale","value":"minutes"}}`。见[项目默认值与工厂覆盖](settings-scopes.md)。

### 目标和表达式

`table` 包住一次流表编辑。下例在普通工厂添加每秒 1 块铁板的目标。`table.target` 操作目标表，`edit` 的 `target` 则定位工厂。

```json
{
  "message": {
    "scope": "factory",
    "action": {
      "project": 1,
      "factory": 2,
      "action": { "table": { "target": { "add": {
        "flow": { "Item": { "id": "iron-plate", "quality": "normal" } },
        "amount": 1.0
      } } } }
    }
  }
}
```

`table.target-expression.add` 需要 `constant` 和 `terms`。每一项都用含 `flow`、`coefficient` 的对象。`add-term` 还要提供 `expression`。一般省略新增行和项的 `id`，从 `created` 取得分配结果。显式指定时必须使用合法、无冲突的 ID。不要把工程存档里的整行对象或位置数组当成[编辑动作](../crates/metatorio-runtime/src/message/tables.rs)。

对相同的流，直接目标和表达式有不同的[求解规则](../crates/metatorio-runtime/src/solve/inputs.rs)。

- 多条直接目标的 `amount` 按顺序累加。重试一次 `add` 可能增加总需求，改量请用 `set-amount`。
- 同一表达式内的流必须唯一，系数为零也算一项。添加重复项或把一项改成另一项的流会收到 `duplicate-expression-flow`。改系数请用 `set-term-coefficient`。不同表达式可以各自引用同一流。

### 外供价格

外供的 `penalty` 是优化目标中每单位外供的成本系数。显式报价优先于同一资源的天然免费来源。资源按完整身份匹配，包括物品品质、流体温度区间和宇宙中的地点。两个温度区间即使相交也可以有不同价格。旧的无等级 `Heat` 和 `HeatSupply` 视为同一外供，分级热量仍分开计算。

- `external-input.add` 传 `flow`、`penalty`。已有同一资源时保留原价，返回 `existing_external_input.id` 和 `existing_external_input.penalty`，不会新建行。按已知 ID 调价可用 `set-penalty`。按流批量调价用 `table.external-input.set-prices`，它只更新列出的资源或追加新行，已有 ID、顺序和流写法保留。
- 整批价格必须有限且非负。重复的相同报价可以合并，冲突报价使整批失败。把已有行移到另一条已报价的资源上也会被拒绝。

[旧工程导入](../crates/metatorio-runtime/src/state/import.rs)会合并重复外供以及同一表达式里的重复流。每组保留第一行的位置和 ID，采用旧工程实际生效的最后一个价格或系数。打开工程的 `diagnostics` 会分别给出 `merged-external-price` 或 `merged-expression-flow`，再次读取项目时可查看 `import_notices`。请核对后另存。

宇宙工厂的 `table` 中每个 `flow` 都带地点，包括表达式项。以下 `dispatch` 给太空的电力设价。费用按工厂流的原单位计算，电力外供列用 W，预算指标中的功率用 MW。

```json
{
  "message": {
    "scope": "universe",
    "action": {
      "project": 1,
      "universe": 3,
      "action": { "table": { "external-input": { "set-prices": {
        "prices": [
          { "flow": { "location": { "kind": "space" }, "flow": "Electricity" }, "penalty": 0.02 }
        ]
      } } } }
    }
  }
}
```

外供单行移动可用 `reorder`。整表排序的内层动作是 `{"table":{"external-input":{"set-order":{"inputs":[14,13,12,11]}}}}`，给出该作用域全部外供 ID 的唯一排列。校验失败时整批不生效，展示顺序不影响报价。

### 替换预算

`set-budgets` 每次替换完整预算列表，传 `budgets: []` 会清空。要保留部分限制，先读取同一版本的全部预算，再把要保留的对象也放入新列表。以下 `dispatch` 只允许在原列表为空时设置机器上限。

```json
{
  "message": {
    "scope": "edit",
    "action": {
      "project": 1,
      "target": { "factory": 2 },
      "action": { "set-budgets": {
        "expected": [],
        "budgets": [{ "metric": "machines", "max": 12 }]
      } }
    }
  }
}
```

- `message.action.action["set-budgets"].expected` 比较草稿开始时的完整有序预算列表，不一致时返回 `stale-budgets`。省略或传 `null` 会跳过这项比较。外层 `dispatch.expected` 仍应传编辑凭据，先发生版本冲突时可能收到 `stale-edit`。
- 每条预算用对象指明 `metric` 和 `min` 或 `max`，边界有限且下限不大于上限。省略 `penalty` 或传 `null` 表示硬约束，正的有限罚值按越界量计入总成本。总成本 `cost` 只支持硬预算，存在软预算时总成本只能设上限。
- `machines` 统计连续满载主设备当量。`power` 按 MW 统计用电负荷。`supply` 限制实际外供量，宇宙工厂应指定地点。指标定义和单位见[工厂分析](factory-analysis.md)。

### 先检查再禁用冲突设备

向 `get_planning_state` 传 `{"project":1,"target":{"factory":2},"check_machines":true}`。宇宙工厂用 `universe` 代替 `factory`。此检查不能与 `recompute` 或 `mechanic` 同用。查看 `issues` 中已启用的本地设备、位置和 `diagnostic`，明确选择要禁用的机制。

把检查返回的 `edit_guard` 作为 `dispatch.expected`，原样使用检查的 `target`。这一步必须携带凭据，例如在已确认禁用第 7 号机制后执行以下客户端调用。

```js
const checked = await call("get_planning_state", { project: 1, target: { factory: 2 }, check_machines: true })
// 核对 checked.issues 并确认禁用第 7 号机制后再提交
await call("dispatch", {
  expected: checked.edit_guard,
  message: {
    scope: "disable-incompatible",
    action: { project: checked.project, target: checked.target, mechanics: [7] }
  }
})
```

运行时会复查所选行，整批禁用可一次撤销，也会随工程保存。禁用不兼容设备后仍需检查重算结果。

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

`targets[].item` 优先按原始 ID 查找物品或流体。只有原始 ID 不存在时，才匹配本地化名称或忽略大小写、分隔符后的名称。多条匹配时请用原始 ID。同一 ID 既是物品又是流体时，传 `quality` 选物品，传 `temperature` 选流体，例如 `[500,500]`。无法唯一确定时，请求会在创建项目前被拒绝。

只有目标的 `item` 字段接受名称。排除的插件、插件塔、塔内插件和外供流都应填写原始 ID。`localized_names` 的 `exact` 返回所有匹配，填写前请核对 `name` 和 `kind`。自动规划要求严格供给，成功写入时会启用 `strict_source`。缺少原料时应声明外供。

首次回执只表示已经受理。按 `poll.tool` 和 `poll.arguments` 轮询 `get_planning_state`，例如 `{"project":1,"target":{"factory":2}}`。查看 `auto_plan`。单独返回的 `factory` 是创建回执里的 ID。

| 状态 | 调用者的下一步 |
| --- | --- |
| `running` | 等待后查询同一个工厂。无需再调用 `auto_plan` |
| `done` 且 `current: true` | 读取 `revision` 和 `result`，再检查数值状态、分页信息及诊断 |
| `done` 且 `current: false` | 这是旧方案。规划偏好或游戏数据等已经变化。按需重算现状或重新规划 |
| `failed` | 检查 `error` 和结构化 `diagnostic`。新建的项目仍可能存在，先读取文档再决定下一步 |

对已有普通或宇宙工厂，用 `dispatch` 的 `edit` 分支，等待本次命令结果。下例通过自动规划写回已有宇宙工厂。只想重算现有机制时，改传 `{"solve":"recompute"}`。重算不会更新过去的后台规划状态。读取中同时出现 `solve` 和 `auto_plan.result` 时，二者可能对应不同版本。

```json
{
  "message": {
    "scope": "edit",
    "action": { "project": 1, "target": { "universe": 3 }, "action": { "solve": "auto-plan" } }
  }
}
```

普通或宇宙工厂若在方案写入后、重解完成前被再次修改，直接 `dispatch` 的 `diagnostics` 可能给出 `stale-plan`，同时保留当前数值解。后台 `auto_plan` 在这种情况下返回 `failed` 和同一诊断。它表示方案已应用但已被后续输入取代，不能把这次重解当成原方案的报告。参见[规划发布回归](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests/plan_publication.rs)。

## 请求重放与异常恢复

`dispatch` 和 `auto_plan` 共用宿主内的 `request_id` 缓存。每个独立意图用全新的键，跨工具和客户端也要唯一。已占用的键用于其他工具或另一工作区会报 `request-id-conflict`。同一工具、同一工作区内不比较载荷。只有重发**同一次请求**时才使用相同键。翻页用 `get_planning_state`，避免再次执行写操作。

- 同键调用会等待正在处理的那次请求，约 120 秒仍未完成则提示稍后重试。重放带 `idempotent_replay: true`，保留原回执的工具错误标志。`auto_plan` 缓存的是受理回执，任务结束后重放仍可能显示 `running`。
- 成功回执和已经变更状态的失败回执都可以重放。例如编辑提交后保存失败，重试会重放这份错误，不会再添加一行。未改变状态的失败释放占位，下一次请求可重试。
- [缓存](../crates/metatorio-factorio-host/src/app/requests.rs)按完成顺序保留最近 256 份回执，处理中的请求另计。进程重启会失去全部记录。中断、超时或过期后，若无法确认提交状态，先查当前文档和新建对象，再判断能否重发。

[并发与重放测试](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests.rs)覆盖同键请求和任务完成后的回放。[代际测试](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests/edit_generation.rs)覆盖共享编辑中的冲突判断。

## 分析与前沿确认

如使用工具白名单，开放 `analyze_factory`、`inspect_frontier` 和 `cancel_analysis`，允许写入时再加 `apply_frontier`。每次新分析使用独立的 `run_id`。建议使用不超过 124 个 UTF-8 字节的非空名称，服务内部加上 `mcp-` 前缀。此标识供查询和取消使用，不提供 `request_id` 的重放能力。报表中的边际价格取决于本次最优解，与保存的外供报价含义不同。

### 配方定价与续读

| `request.query` | `candidates` | 运行方式 |
| --- | --- | --- |
| `"recipe-loss"` | `false` | 求解当前工厂，查看已配置配方的影子价格和检验数。每次调用重新计算，不传 `resume_quotes` |
| `"recipe-quotes"` | `false` | 固定当前工厂的解，试算额外可达配置。缺少必要流价格时检查 `missing-price` 和各项 `missing` |
| `"recipe-loss"` | `true` | 依照规划偏好与严格供给重算候选最优解，按物理配置读取用量和检验数。不会写回工程 |

后两种组合支持从同一次运行续读。`"recipe-quotes"` 不接受 `candidates: true`。例如用 `analyze_factory` 查询普通工厂中原型 ID 含 `gear` 的新增候选。

```json
{
  "run_id": "gear-prices-1",
  "request": { "project": 1, "scope": { "factory": 2 }, "candidates": false, "query": "recipe-quotes" },
  "recipe": "gear",
  "limit": 25,
  "offset": 0
}
```

1. 读取 `report.result["recipe-loss"]`。`quotes` 仅在新增试算时为真。`quote_window.total` 和 `page.totals.recipes` 是筛选后的物理配方数，`report.variables` 是实际求解模型的变量数。等效配置可能共用一个变量，用量只计入选中配置。窗口里的 `id` 只在本次报价中有效，不能当作工程机制 ID。
2. 对同一 `run_id` 保持项目、作用域、定价方式不变，传 `resume_quotes: true` 和下一页的 `offset`。切换 `recipe` 筛选时回到 `offset: 0` 也可续读。`prices`、`budgets`、`target_prices` 分别按相同偏移分页，可能先于配方列表读完。
3. 省略 `resume_quotes` 时，偏移大于零默认要求续读。首次直接跳页用新 `run_id` 和 `resume_quotes: false`。已有同名报价时 `false` 也不会强制刷新。若工厂输入、游戏数据已变，或原报价已释放，请用新的标识从头读取，不要拼接不同批次的价格。
4. 完成后向 `cancel_analysis` 发送 `{"run_id":"gear-prices-1"}`。宿主最多保留 4 份报价和另外 4 份前沿预览，新建时可能淘汰最早的一份。取消也可请求停止正在执行的分析，不能停止 `auto_plan`。

### 查看和应用前沿

以下 `analyze_factory` 示例在当前机制上比较总成本与设备量。`frontier.budgets` 在本次试算中替换已保存的预算，`[]` 表示试算时不带这些限制。`budget` 控制求解次数。两轴须不同，存在软预算时其中一轴必须是 `cost`。

```json
{
  "run_id": "cost-machines-1",
  "request": {
    "project": 1,
    "scope": { "factory": 2 },
    "candidates": false,
    "query": { "frontier": {
      "x": "cost", "y": "machines", "budgets": [], "budget": 12, "tolerance": 0.000001
    } }
  },
  "point": 0
}
```

1. 保存响应顶层的 `run_id` 和 `frontier_ticket`，查看 `report.result.frontier.points`。`point` 指定本页要展开的折点，其余点只给摘要。未展开的空列表不能解释成零用量。`pending` 非零时仍有待细分区间。
2. 再次查看时调用 `inspect_frontier`，例如 `{"run_id":"cost-machines-1","frontier_ticket":"<原样填入返回的票据>","index":0,"offset":0,"limit":50}`。索引从零开始，可分页读取机制、外供、紧约束、预算和只读检查结果 `inspections`。
3. 确认写入时用同一份预览的 `{"run_id":"cost-machines-1","frontier_ticket":"<原样填入返回的票据>","index":0}` 调用 `apply_frontier`。宿主从[保留的分析运行](../crates/metatorio-runtime/src/analysis/publication.rs)取回原始查询和所选折点，在同一次提交中复核输入。客户端修改过的报告、分页结果和检查器注解不能指定写入内容。
4. 应用会用试算的预算替换工程预算，并为非总成本轴增加或收紧硬上限。`candidates: false` 保留现有机制，`true` 同时应用该点的规划方案。MCP 不会校验桌面编辑器尚未提交的预算草稿。票据和下标都有效时，宿主在尝试应用前取走预览，失败需重新分析。成功后检查 `changed`、`revision` 和 `history`，可用 `get_planning_state` 加 `recompute: true` 核实当前解。若放弃应用，用 `cancel_analysis` 传原 `run_id` 释放预览。

桌面和 MCP 的每份保留预览都会获得新票据。旧客户端仅传 `run_id` 和 `index` 会被拒绝。票据失效后，即使另一个客户端用相同的任务名重新分析，旧请求也无法查看、应用或取走新的预览。取消仍按任务名执行，请为每次计算分配独立的 `run_id`。配方报价不提供前沿票据，旧工程文件无需转换。

长任务的锁与发布条件见 [Runtime 并发与锁纪律](runtime-concurrency.md)。

## 独立活动模型

这些工具与[活动模型命令行](extension-development.md)使用同一批已安装的加载器。它们不需要 Factorio 游戏上下文，不创建或修改工程。服务启动时由宿主选择受信任的适配器，MCP 不接受脚本、安装清单或文件路径。若使用工具白名单，可开放 `activity_loaders,configure_activity,evaluate_activity_catalog,cancel_analysis`。

1. 调用 `activity_loaders`，传 `{}` 查看 ID、说明、可编辑性和可用的样例标题。再传 `{"loader":"catalog"}` 从 `loaders[0].example.document` 读取样例原文。若所选加载器没有样例，需自行提供文档。请求必须使用确切的加载器 ID，缺失时返回 `unknown-loader`。
2. 将 **UTF-8 原文** 作为字符串传给 `evaluate_activity_catalog` 的 `json` 字段。内置与 Lua 加载器使用 JSON 文本，自建宿主也能接收已安装的 Rust 加载器定义的其他文本格式。避免先将文档反序列化再编码，以免提前覆盖重复键或损失数字字面量。每次请求提供 `loader` 和唯一的 `run_id`，先传 `"request":"preview"` 查看 `report.model` 的假设、`report.available_solvers`、约束和活动。各行有自己的单位，例如电网容量可以按每刻计。
3. 全量求解传 `"request":{"full":{"allow_approximate":false}}`。可在 `full` 内指定 `solver`。HiGHS 列生成传 `"request":{"column-generation":{"allow_approximate":false}}`。只在接受当前模型假设后传 `true`，标为不支持的模型仍会被拒绝。读取 `report.cost` 时一并查看 `report.model.cost_unit` 和 `report.max_violation`。若有原生导出，检查 `report.export.status`，成功时 `report.export.json` 是完整字符串。
4. 对可编辑加载器，调用 `configure_activity` 并传相同的 `loader`、原文 `json` 和新 `run_id`，省略 `changes` 可读 `configuration.fields`。批量修改成功后使用 `configuration.document` 和 `configuration.preview`，再提交新文档求解。修改不会自动替换上一次输入。

例如，宿主可通过 `METATORIO_LUA_ADAPTERS` 配置[双磨坊适配器](../example/extensions/twin-mill/adapter.json)的绝对路径。以下 `configure_activity` 请求内嵌了[示例订单](../example/extensions/twin-mill/order.json)。原订单的成本为 30 点，湿磨机改接蓝网后为 26 点。

```json
{
  "loader": "twin-mill",
  "run_id": "order-edit-3",
  "json": "{\"schema\":1,\"ticks_per_second\":20,\"ore\":\"ore@iron\",\"target\":{\"item\":\"dust@iron\",\"per_second\":12},\"water_mB_s\":50,\"treatment\":\"once\",\"grids\":{\"red\":18,\"blue\":40},\"mills\":{\"dry\":{\"grid\":\"red\",\"ticks\":20,\"FE_t\":1,\"mB\":0,\"cost\":2},\"wet\":{\"grid\":\"red\",\"ticks\":10,\"FE_t\":4,\"mB\":5,\"cost\":2}},\"notes\":{\"region\":\"north\",\"batches\":[],\"owner\":null}}",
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

若有先前读取的工厂编辑版本，另在顶层传 `expected`。`input.expected_revision` 只约束外部模型。工厂输入、项目生效设置或原型已过期时需要重新试算。可用 `cancel_analysis` 和同一个 `run_id` 请求取消。`exchange.report.cost` 是联合成本，`exchange.report.revision` 是工厂文档版本。`exchange.revision` 对应外部矩阵。`offset` 和 `limit` 分别作用于设备、外供、预算、端口、活动和外部约束，单位向量与对应列表同步切页。这里不会生成可应用的预览或改写工程。

## 维护者验证

在仓库根目录用 HiGHS 运行以下回归。这些测试覆盖工具说明里的 `dispatch` 示例、旧格式拒绝、编辑守卫、两种候选报价的续读与过期、前沿确认和跨端撤销。最后一条检查直接目标、表达式、外供去重和机制重排。

```sh
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --lib dispatch_
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --lib mcp::auto_plan_assets_tests::edit_generation::
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --lib mcp::auto_plan_assets_tests::quote_windows::
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --lib scripted_area_crosses_real_mcp_preview_commit_and_desktop_undo
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test flow_tables --test expression_import --test external_prices --test mechanic_order
```
