# 用 Lua 检查 Factorio 方案

如果想知道哪些商品占大头、哪个地点依赖集中、某类装置在一个方案中开了多少，先从只读检查器入手。它在计算结束后运行，不改变约束、报价或候选。要参与选优，请用[线性指标](extension-development.md)或[生产扩展](../example/extensions/README.md)。

## 用两份请求验算

下面只用仓库内的[小工程与原型](../example/extensions/purchases/)。它构造了 SE 同名物品的采购问题，仅用于核对数量、地点、品质和价格。应用不会启动服务，不查找用户的游戏目录，也不回写工程。先检查本地脚本，只安装可信来源。在 PowerShell 的工作区根目录运行。

```powershell
cargo build --release --locked -p metatorio-headless
$cli = '.\target\release\metatorio-headless.exe'
$dir = 'example/extensions/purchases'
$env:METATORIO_LUA_INSPECTORS = (Resolve-Path example/extensions/se-exposure.json).Path
& $cli analyze "$dir/sample.metatorio" --dump "$dir/dump.json" --request "$dir/factory.json"
& $cli analyze "$dir/sample.metatorio" --dump "$dir/dump.json" --request "$dir/universe.json"
```

查看 `report.result.frontier.points[0]`。`inspections` 是该点所有检查器的结果，按 `id` 取 `se:supply-exposure`，不要依赖数组序号。每一项含 `title`、`facts` 和 `notes`。统计量的标签供展示使用。成本按该工厂成本模型记账，没有真实货币含义。

| 请求 | 工厂总成本 | 普通品质球采购 | 普通品质球成本 | 物品与库存地址组合数 | 最大单项按数量占比 |
| --- | ---: | ---: | ---: | ---: | ---: |
| [本地](../example/extensions/purchases/factory.json) | 14 | 2/s | 14 | 1 | 100% |
| [跨地点](../example/extensions/purchases/universe.json) | 117 | 8/s | 17 | 2 | 75% |

第二张表在太空以 7 的单价采购 2 件，在 Nauvis 以 0.5 采购 6 件。另有一件稀有品质商品，价格 100。优化时需要全部 117，检查器按[指标定义](../example/extensions/se-script-inputs.json)只关注普通品质。列上的实际购买成本与软预算罚金分开。

## 放进已有宿主

- `METATORIO_LUA_INSPECTORS` 是绝对路径列表。Windows 用分号，其他系统用冒号。可同时设置 `METATORIO_LUA_ADAPTERS`。组与组之间不传递命令或分析结果。
- 从同一个环境启动桌面版，在游戏数据面板导入 `purchases/dump.json`，打开 `sample.metatorio`，核对绑定，进入「帕累托前沿」。本例只有外供需求，选择「当前启用」，将横轴设为总成本、纵轴设为外部输入成本，点击「开始分析」。本例的两个坐标都来自采购支出，只有一个折点。如应用已运行，请先正常退出，单实例转发不会重新读取环境。
- 桌面和 MCP 调用同一份分析。MCP 的 `analyze_factory` 请求指定 `point` 时能看到该点的详细结果。只取概要时不重复携带统计，随后可将响应中的 `run_id` 和 `frontier_ticket` 一起传给 [`inspect_frontier`](mcp-design.md#查看和应用前沿) 分页查看。应用替换了工程或计算条件后，旧结果不可提交。
- 离线命令的 `--request` 是 `analyze_factory` 的 `request` 对象。省去 `run_id` 与分页参数，使用 `-` 可从 UTF-8 标准输入读取。结果包含上下文 ID、请求、`replaces_budgets`、报告和存在时的 `import_notices`。传入与已绑定上下文 ID 不同的原型会失败。
- `project` 与 `scope` 使用文件中的数字编号。例如第二张表的选择为 `{"project":1,"scope":5}`。项目及其下的工厂都必须能唯一定位。若旧文件中两张表同号，请先在工作区导入并另存副本。返回的 `request` 保留请求编号。若导入后选中对象改号，`remapped-scope` 提示会列出新编号。检查器的 `point.id` 和报告里的机制行号来自本次导入。老式工程没有文档编号时，使用迁移后的编号。
- 前沿的 `budgets` 是**本次预览完整采用的约束**。每一项都须用对象写明 `metric` 以及 `min` 或 `max`。位置数组不能用于新请求。传空数组会在预览里清空已存预算，`replaces_budgets` 表示两者是否不同，不会写回。`budget` 是求解次数上限，检查 `pending` 确定是否仍有未细分的区间。`recipe-loss` 与 `recipe-quotes` 不执行折点检查器。

## 写自己的检查器

[清单示例](../example/extensions/se-exposure.json)指向[脚本](../example/extensions/se-exposure.lua)。每份清单定义 `api`、`id`、`title`、`script` 和可选的 `data`。当前 `api` 为整数 1。脚本和数据都使用同一目录内的文件名。清单、脚本、数据分别最多 1 MiB，均须为 UTF-8。宿主启动时检查语法并保存源码及可选数据的快照。脚本改动需重启宿主。不同宿主实例可以装不同的检查器。

一个最小例子可以检查实际给外部输入付了多少钱。将 `{"api":1,"id":"my:paid","title":"外供支出","script":"paid.lua"}` 和下列 `paid.lua` 放在一起，把清单加入绝对路径列表即可。

```lua
local point, api = ...
local total = 0
for i = 1, point.supply_count do
    total = total + point.supply(i).cost
end
if point.supply_count > 0 then
    api.fact("已购外供", total, "成本单位")
    api.note("只包含实际外供列，不含机器成本或预算罚金。")
end
```

每个前沿点在新 VM 中调用一次 `local point, api, data = ...`。第三项为明确指定的 JSON 数据，无文件则为 `nil`。`api.kind`、`api.keys`、`api.null` 等 JSON 约定沿用[Lua 桥接层](../crates/metatorio-lua/src/bridge.rs)。

| 字段 | 含义 |
| --- | --- |
| `point.scope` 和 `point.id` | `factory` 和当前工厂的十进制字符串 ID |
| `point.revision` | 本次分析使用的文档修订号，十进制字符串。不能跨进程做身份判断 |
| `point.candidates` | `true` 表示本次采用自动枚举的候选，行 ID 仅对本次候选集有意义 |
| `point.cost` | 该点总成本，可能包含预算罚金 |
| `point.mechanic_count`、`point.mechanic(i)` | 该点返回的机制行。含 `id` 字符串、`amount` 与 `column`。从 `column.mechanic` 读取设备或运输方式，`column.location` 可省略。轨道货运的地面端在 `column.location`，平台端在 `column.mechanic.platform`。温度支持行的负荷可能为零 |
| `point.supply_count`、`point.supply(i)` | 真正购买的外部输入。含 `resource`、`amount` 和 `cost`。`cost` 已乘数量，不再乘一次。库存地址由 `resource.flow`、`resource.location` 和可选的 `resource.dimensions` 组成 |
| `api.fact(label, value, unit)` | 提交一个带单位的有限数值。避免以浮点保存大整数 ID |
| `api.note(text)` | 提交一段说明。脚本没有观察结论时直接结束，不返回对象 |

采购地点可能为 `api.null`、星球 `{kind="planet",name=...}`、太空 `{kind="space"}` 或[自定义站点](../example/extensions/se-logistics/README.md#给自己的设备写端口) `{kind="custom",id=...}`。星球和太空还可带 `site` 名称，太空可指定 `orbit`。同品同质的采购也可能分属不同通道。示例按实际采购行统计，显示最大一项时列出地点和各轴成员。不要从显示名反推库存身份。

索引从 1 开始，必须是整数。每读一行都会产生独立副本，写入副本不会改变原解。只读少数行时无需把所有机制都复制给 Lua。机制明细与资源身份对应当前 [PlanUsage 与 SupplyUsage](../crates/metatorio-runtime/src/analysis.rs) 的 JSON 形状。新增机制可能带来新的类型，未识别的类型要么与统计明确定义无关，要么应报告无法判断。这里没有提供原型查询、工程编辑、任意文件访问、网络或求解器调用。

## 故障与开销

- 可选脚本的检查器组整体安装。ID 与内置或其他检查器冲突、路径失效、版本不符、语法或数据损坏时，本组全部停用。`lua:configuration` 会在已生成的前沿点上说明错误。内置检查和生产加载器仍能工作。相反，生产加载器组故障不妨碍这些只读检查。
- 示例 `se-exposure.lua` 的 `data` 采用[线性指标](../example/extensions/se-script-inputs.json)的采购项子集。`location` 与 `measure` 平级，本例要求省略或值为 `null`，由脚本按实际地点分项展示。未知键、嵌错位置、遗漏品质会被拒绝，避免把地点筛选扩大到所有地点。这是示例脚本的校验，其他脚本应为自己的数据提供等价检查。
- 某个点运行时的脚本错误只产生对应插件的错误说明。不采纳它在本点已经发出的统计项，也不改变原解或后面的插件。取消和过期检查仍由宿主统一执行。
- 每点每脚本至多 256 个数值、32 条说明，总文本和输出记账上限为 64 KiB。沿用生产脚本的 64 MiB Lua 内存和每 4096 条指令检查一次、总计约 6,700 万条的预算。原生函数和 Rust 侧转换不受等价的总时长或进程内存限制。**仍然只安装可信脚本**。
- 这条路径在得出实际解之后执行。它的成本会随前沿点数、插件数和脚本读取行数增加。每点的新 Lua VM、编译、元数据和请求的行转换都计入分析时间。没有将这些开销计入矩阵报价基准。大规模重复统计先测实际瓶颈，再考虑 Rust 实现。

[进程回归](../crates/metatorio-headless/tests/analysis.rs)覆盖上面的两个输入、预算替换和错误输入。[服务层对照](../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests/inspection_tests.rs)比较桌面与 MCP、缺失与冲突安装、脚本失败以及真实 SE 数据。[Lua 边界](../crates/metatorio-lua/tests/inspection.rs)检查惰性读取、跨点隔离、指令限制和错误结果整体丢弃。
