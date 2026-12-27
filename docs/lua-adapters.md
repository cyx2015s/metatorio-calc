# 用本地 Lua 扩展生产模型

从[双电网矿磨](../example/extensions/twin-mill/)开始。一个适配器包含[注册清单](../example/extensions/twin-mill/adapter.json)、[脚本](../example/extensions/twin-mill/mill.lua)和可选的[原生示例](../example/extensions/twin-mill/order.json)。这里的机器、矿石和电网是自定义规则，用来检验工业游戏常见的 tick、设备选择、独立网络和循环利用。没有调用 Minecraft 或 Factorio。

**只安装自己审查过的脚本。** 进程所有者在启动前设置 `METATORIO_LUA_ADAPTERS`，值是一个或多个清单的绝对路径。Windows 用分号分隔，多数 Unix 系统用冒号。不设置就只用内置加载器。宿主不会扫描 Mod、下载目录或打开的工程。游戏文档、命令参数和 MCP 请求都不能安装代码。修改清单或脚本后重启进程。已开启的会话继续使用注册时读入的源文件。

如果只想对已有 Factorio 方案做统计，改用[只读检查器](lua-inspectors.md)。两类插件分别安装。生产加载器组安装失败时可直接用 `catalog` 复算活动目录，仍可检查工程包、取回原文和使用冻结目录。

## 试一次完整往返

在仓库根目录启动一个 PowerShell 会话。使用 nightly 和可用的本机 C 编译器，下面选择 HiGHS，因而还需要 C++ 工具链。使用自定义 `CARGO_TARGET_DIR` 时替换可执行文件路径。

```powershell
cargo build --locked -p metatorio-headless
$cli = ".\target\debug\metatorio-headless.exe"
$env:METATORIO_LUA_ADAPTERS = (Resolve-Path "example/extensions/twin-mill/adapter.json").Path
$order = "example/extensions/twin-mill/order.json"
& $cli activities --list-loaders
& $cli activities $order --loader twin-mill --fields
& $cli activities $order --loader twin-mill --preview
& $cli activities $order --loader twin-mill --column-generation --export

# 使用独立临时目录。保留原文件，不在 PowerShell 中重解析 JSON。
$dir = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
$blue = Join-Path $dir.FullName "blue.json"
$frozen = Join-Path $dir.FullName "catalog.json"
& $cli activities $order --loader twin-mill --set /mills/wet/grid=blue | Set-Content -Encoding utf8 -LiteralPath $blue
& $cli activities $blue --loader twin-mill --solver highs
& $cli activities $blue --loader twin-mill --freeze | Set-Content -Encoding utf8 -LiteralPath $frozen

# 仅清除此演示会话中的变量。通用加载器可独立计算已冻结的目录。
Remove-Item Env:METATORIO_LUA_ADAPTERS
& $cli activities $frozen --column-generation
```

准备试 GUI 时，先在新会话重新设置清单路径。启动现有桌面应用，进入「项目 → 外部生产模型…」，或运行 `cargo run --locked --release -p metatorio-native --features desktop -- --processes` 并点「载入模型」。选择「双电网矿磨」及其示例。更改接线后再试求解、撤销和重做。原生界面可复制活动目录，Web 界面可下载活动目录。工程副本仍然是游戏自己的格式。

### 如何核对

设干磨机和湿磨机的稳态等效台数为 x 和 y。订单要求 `x + 2y = 12`，取矿成本为 12，设备成本为 `2x + 2y`。湿磨每台每秒需要 10 mB 水。两张电网不能相互补缺。

| 操作 | 关键条件 | 干磨 / 湿磨 | 成本 |
| --- | --- | --- | --- |
| 原始订单 | 共用红网，`x + 4y ≤ 18` | 6 / 3 | 30 |
| 湿磨转蓝网 | 水量限制 `10y ≤ 50` | 2 / 5 | 26 |
| 蓝网加半数循环水 | 用户接受忽略过滤周期和罐容的近似 | 0 / 6 | 24 |
| 原接线，红网容量降至零 | 蓝网仍有余量，但不能接济红网 | 不可行 | 无 |
| 选择分批启动 | 当前模型无法验证库存和时序 | 拒绝 | 无 |

`--freeze` 只读预览中的全部行和全部候选，可交给其他机器上的 `catalog` 加载器复算。不会包含脚本、安装路径、父工程、解或授权。近似假设仍须显式接受。冻结后失去游戏的编辑和专属导出能力，原生文件应另外保存。若以后修改同 ID 的脚本，重新加载原生文件会应用新规则。复核旧结果时请留存脚本版本和冻结目录。

`--export` 只输出脚本从这份解生成的清单。`--export=attached` 保留标准报告及清单或导出失败的原因。未提供导出函数时，标准结果仍可用。等效台数不能直接当作已验证的整数布置。

## 编写加载器

清单是 API 1 的 UTF-8 JSON 对象。`id` 与 Rust 加载器共用命名空间，区分大小写。首字符是 ASCII 字母或数字，后面还可包含点、短横线和下划线。`label` 和 `description` 由宿主按普通文本显示。`script` 和可选 `example.file` 指向清单同目录下的单个文件名。安装时读取并检查清单、示例、Lua 文本语法和 ID 冲突，任一错误使本次扩展装配失败。脚本本体在选中加载器并请求编译时才执行。修正或移除错误路径后重启。

`parameters` 可省略。清单里的 `parameters[].path` 是字段的 JSON Pointer。`--fields` 返回同一串字符作为 `id`。`/mills/wet/grid` 指向对象字段，`/lines/0/output` 指向第一个元素，`~1` 和 `~0` 分别代表键中的斜杠和波浪号。字段路径不得含等号或控制字符。`number` 需要单位，`choice` 需要非空且值唯一的字符串选项。字段必须存在，不可同时声明某个标量和它的子路径。宿主读取表单不会执行 Lua。预览、求解与修改都检查声明过的类型、路径和选项。提交一次修改时重读新文档并编译验证，失败不返回半成品，也不会写入原文件。请在脚本中另外检查规则版本、物理合法性、未知字段、配方和设备的兼容性。

表单只承诺覆盖声明过的参数。例如 `{"kind":"choice","path":"/route","label":"工艺","options":[{"value":"dry","label":"干法"}]}`。动态供应商列表可以由脚本读取原文并生成任意数量的候选，两份文档的表单可能完全一样，最优解却不同。要比较数学含义请核对完整预览和 `revision`，需要可追溯的原文和解释器版本时另存工程包。

### 按原生名称生成字段

游戏的供应商、区域或应力网络名称往往只在读入文件后才知道。对数值或选项声明设置 `per_key`。下面一条声明可编辑 `"Fe/Cl"` 下的每份报价。

```json
{"path":"/Fe~1Cl/offers","per_key":true,"kind":"number","label":"补液报价","unit":"credit/mol"}
```

- `path` 必须指向存在的对象，可以是空对象。每个直接子值是相同规则下的标量。对子对象、数组、缺失的表和类型错误的条目报错。不同的键可以有同样的值。字段顺序按原始键排序，跟文件书写顺序无关。不会重排输入中的数组。
- 输入 [order-quotes.json](../example/extensions/etching-lab/order-quotes.json) 的 `a/b~c` 和 `a~1b~0c` 是两家供应商。它们的字段 ID 分别为 `/Fe~1Cl/offers/a~1b~0c` 和 `/Fe~1Cl/offers/a~01b~00c`。建议直接使用 `--fields` 返回的 ID。只可改已有键的值。新增、删除、重命名或编辑嵌套结构请用游戏自身的编辑方式。不要在同一个表下再声明单个键。
- 前端只显示已有的数值框和下拉框。所有动态表合计最多显示 4,096 项，按重复的标题、路径、单位及选项等估算的描述预算为 8 MiB。键含等号或控制字符时不能用作命令字段。超限或键无法显示时整体拒绝表单，原生输入仍可直接交给预览与求解，仍逐项检查类型和合法选项。表单没有参与报价热路径。
- 在[蚀刻液闭环验证](../example/extensions/etching-lab/README.md)中，去掉此项声明的静态清单面对不同报价都只返回六个字段。启用它后，同一份 129 家供应商的订单有 135 个可编辑字段。两种清单得到相同数学版本，适配器版本不同。

### 编译模型

最小脚本可以只有五行。清单中的 ID 成为模型 ID。

```lua
local order, api = ...
assert(type(order.rate) == "number" and order.rate > 0)
api.model("点/秒", "exact", "固定速率的连续模型")
api.row("iron", "件/秒", "=", order.rate)
api.activity("feed", "件/秒", 2, "iron", 1)
```

| 调用 | 语义 |
| --- | --- |
| `api.model(cost_unit, fidelity, ...)` | 必须声明一次。后续每项是一个假设。`approximate` 和 `unsupported` 必须有原因，前者求解前需授权，后者直接拒绝 |
| `api.row(id, unit, op, rhs)` | 对所有活动加权和建立 `=`、`>=` 或 `<=` 约束，单位由游戏定义 |
| `api.activity(id, unit, cost, row1, rate1, ...)` | 新增一个非负连续变量，目标系数是每单位活动的成本。重复的行贡献按声明顺序相加。输入通常为负，产出为正，容量消耗可以使用正值与上界 |
| `api.kind(value)` | 区分 `object`、`array`、`number`、`string`、`boolean`、`null` 等。字段缺失是 Lua 的 `nil` |
| `api.keys(object)` | 按 UTF-8 键排序的数组。用 `ipairs` 遍历数组，顺序与文档一致，从 1 开始 |
| `api.null`、`api.array()` | 表示 JSON null 或新建空数组。普通 Lua 表按字符串键对象导出。数组必须连续，不可夹带其他键 |
| `return function(plan) ... end` | 可选导出器。接收 `cost`、非零活动 `amounts`、所有行的 `totals`、求解后端 `solver` 和方法 `method`。读取未选活动用 `plan.amounts[id] or 0`。返回一个可编码为 JSON 的值 |

脚本不能返回部分解或指定后端。预览、净依赖、全量 LP、列生成两阶段以及解的回算都消费同一逻辑产生的有限稀疏列。每次独立请求会重新编译，不会把 Lua 调用放入主问题或定价循环。游戏必须列出所有允许的候选。Rust 能检查每列是否合法，不能证明脚本没有漏掉候选。若候选只取了子集，必须披露近似。只看净流还不能证明周转工具或启动库存充足。

当候选组成长链时，Rust 可以在一批中提前加入唯一必需的上游或下游活动。仍会定价所有未提交的列。若达到轮数限制，收到的是未完成诊断，可按同一输入改用完整模型核对。详见[通用活动列生成](../crates/metatorio-solver/README.md#通用活动目录的列生成)。

## 边界和资源

- 原生 JSON 拒绝重复键、非零速率下溢成零及超出有符号 64 位的整数字面量。数值表单和 LP 系数都要能转换为有限 `f64`，不能无损转入的整数请用字符串 ID。小数与科学计数法遵循 `f64` 精度。Lua 运算若已发生整数回绕或下溢，Rust 无法恢复原意。脚本要在乘除之前检查范围，之后再次断言本应为正的系数。
- 每个请求独立创建 Lua 5.4 状态，只提供少量基础函数及 `math`、`table`、`string`、`utf8`。未提供文件、网络、系统命令、包加载、动态代码执行、原始调试能力、随机函数或 `pairs`。只接受文本。脚本声明结束后，建立活动和约束的函数即失效。导出失败只标记导出不可用。
- 清单、脚本和示例各至多 1 MiB。虚拟机限额 64 MiB，每 4096 条 Lua 指令检查取消及预算，共约 6711 万条。声明和导出各有估算配额 128 MiB、16 MiB。解析树、矩阵、序列化和 C 函数开销另计。此处没有保证进程峰值内存、墙钟时间或恶意脚本隔离。对外提供 MCP 时还要信任允许调用已安装适配器的客户端。运行不可信扩展前需要隔离进程和独立资源策略。
- 现有 API 接收对象、数组及标量，不访问 Factorio 的实时 `game`、`storage` 或存档。需要游戏状态时先由游戏侧伴随 Mod 导出明确的选择或快照。大型目录优先考虑[原生编译器](extension-development.md)和紧凑索引。
- [集成测试](../crates/metatorio-lua/tests/adapters.rs)包含失效回调、独立 VM、超限、无效模型、近似授权和独立网络的反例。可用 `cargo test --locked -p metatorio-lua --features highs` 复查。

## 复核、修复与保存

- 可用 `--expect-revision` 绑定前次预览的完整数学模型。这个标识不覆盖脚本源文件、原生几何或未进入模型的导出信息。[生产模型工程包](activity-projects.md)另记原文和加载器版本。缺少适配器时仍可检查、取回原文并按冻结目录复算。
- 试把 `treatment` 改成 `batch`。预览和求解会被拒绝。若加载器还能读取字段，可用 `--fields` 或 GUI 的「尝试修复参数…」编辑独立副本，修改为 `once` 后重新校验。候选失败或取消保留旧文档，修复成功后从首个有效版本开始记录历史。损坏的 JSON 需要先修复语法。未通过预览的文档不能生成有效工程包。
- 清单删除某个选项后，如果原生输入仍含该字符串，`--fields` 会保留旧的 `value`，其值不在 `options` 中。两种界面都提示重选，不会代选首项。所有失效选项必须在一次操作中明确修复，如 `--set /route=dry`。未修复的输入不能预览、求解、导出或打包。丢失路径、错误类型、不合法的数字仍会拒绝读取。旧 `.mactivity` 包的版本检查不变，先用 `--unpack source` 取回原生输入，保留原包，再在新版本下修复。
- 多份适配器作为一组装配。任一清单缺失、格式错误或重复 ID 都会使该组不可用。应用中的普通工厂、内置只读分析、`catalog` 目录计算和基于目录的联合试算可继续使用。独立 CLI 的 `--unpack source`、`--unpack catalog` 和 `--from-project frozen` 无需启用这组加载器。
- 要让脚本产出与普通工厂里的机器竞争，请参考[工厂联合试算](factory-exchange.md)。脚本只声明自己的活动和约束，用户另行确认交换边界。
