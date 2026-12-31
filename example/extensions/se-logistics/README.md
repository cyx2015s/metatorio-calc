# 从地面发货，经轨道分发到仓库

这个小例子借用 Space Exploration 的运输场景，所有流量和设备均为模拟值。它只描述连续稳态下的货物流向，不包含真实模组的火箭装载、燃料、损耗、轨道周期或脚本事件。

## 先跑通两种规划方式

在仓库根目录打开新的 PowerShell 7.3+ 会话，检查 [manifest.json](manifest.json) 和 [logistics.lua](logistics.lua)，只加载你信任的本机脚本。[原型](dump.json)和[工程](sample.metatorio)都在本目录，无需安装游戏。

```powershell
$sample = '.\example\extensions\se-logistics'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path -LiteralPath "$sample\manifest.json").Path
foreach ($planner in 'physical', 'optimize') {
    cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan --provider $planner
}
```

工程只有一张表，初始没有设备。先用 `plan` 选设备。普通求解只会使用表中已有的行，无法凭一份地面报价把货送到仓库。完整枚举 `physical` 和按需生成候选列的 `optimize` 都应给出目标值 **22**，选中 `launch` 和 `dispatch`。查询方案不会改写工程。

## 手算和反例

全程只有一种普通品质的 `se-cargo`，单位为件/秒。[脚本](logistics.lua) 声明三个工作点，安装地点由 `required_site` 固定。每台占地一格，工作功率为零。工程最多允许两台设备。

| 工作点 | 安装地点 | 每秒取货 | 每秒发货 |
| --- | --- | --- | --- |
| `launch` | 地面 `ground` | 设备所在地取 10 | 轨道 `orbit` 收到 10 |
| `dispatch-half` | 轨道 `orbit` | 轨道取 5 | 仓库 `depot` 的 `north` 收到 3、`south` 收到 2 |
| `dispatch` | 轨道 `orbit` | 轨道取 10 | 仓库 `depot` 的 `north` 收到 6、`south` 收到 4 |

两个订单要求北线 6、南线 4。使用半速档要两台分发设备，再加一台地面发货设备就超过了预算。选用一台全速分发设备和一台地面发货设备，地面每秒购入 10 件，轨道不积压。地面外供单价为 2，默认物品流量费为零，预期目标值为 `10 × 2 + 1 + 1 = 22`。

在工程副本上分别做两个改动，每次从原例开始。

* 保留严格供给和严格消耗，将两个订单改为各 5 件。总量不变，但两个分发档位的输出比例都固定为 6 比 4，因而无法同时满足这两个订单。
* 只把外供的 `flow.location.id.id` 从 `ground` 改成 `orbit`。此时在轨道采购 10 件，只需一台全速分发设备，按相同单价推算目标值为 21。

## 给自己的设备写端口

先在同一个 `api.array` 中列出所有合法工作点。[分拣机的 Lua 接口说明](../sorter/README.md#编写自己的清单与脚本)介绍清单、查询和设备限制。这里的 `station`、`contract` 和 `lane` 是示例自己定义的 Lua 函数。

```lua
local launch = {
    id="launch", title="地面发往轨道", machine="se-terminal", watts=0,
    required_site=station("ground"),
    ports=api.array{
        {kind="item", name="se-cargo", rate=-10},
        {kind="item", name="se-cargo", rate=10, location=station("orbit")}
    }
}
```

1. **先放设备。** `required_site` 固定安装地点。行本身未指定地点时，使用工厂可确定的默认地点。最终地点必须与要求相符，不能靠清空地点绕过。自定义站点只接纳明确锚定在该站的工作点。
2. **再给每个端口定址。** 省略 `location` 的端口跟随设备。显式指定地点的端口始终访问该地点的库存。工作用电和环境供暖留在设备所在地。示例货物的名称、品质完全相同，发货时地面每秒减少 10 件，轨道同步增加 10 件。只有完整地址一致的进出流才会抵消，抵消后仍保留毛投入和返还。
3. **按需区分库存。** 北线端口额外设置 `dimensions=api.array{lane("north")}`。一条端口可以同时具有多条轴，每条轴只选一个成员，顺序不影响身份。无维度、北线和南线是三份独立库存。跨线转运也要写出输入和输出。工作点的 `facets` 只供挑选参数，不分隔库存。

站点和轴各自通过 `namespace`、`id`、`revision` 共享身份。自定义地点写作 `{kind="custom", id=contract("ground")}`，不再附加 `site`。本例的 `orbit` 只是自定义名称，没有原生轨道的天然资源。原生地点可用 `{kind="planet", name="nauvis"}` 或 `{kind="space", orbit="nauvis"}`。改变库存的含义时更新对应契约的版本。工作点的物理含义变化时另行更新提供者清单版本。

手写工程时可直接参考[北线订单](sample.metatorio)。订单的 `flow` 包含地点 `location`、物料 `flow` 与通道 `dimensions`，外供也使用这一结构。示例在 `schema_version.requires` 中声明了 `ordered-scopes`、`unified-factories` 和 `inventory-sites`。采纳含工作点的方案并保存后，程序还会写入 `process-keys`。

## 仓库可以单独存在

设备及端口用到的站点和成员会自动登记。还可以在返回列表里单独放一条库存声明，和工作点并列。

```lua
local depot = {inventory={
    sites=api.array{contract("depot")},
    dimensions=api.array{lane("north"), lane("south")}
}}
```

这里的 `sites` 直接列出自定义站点的标识。成员表可列同一轴的多个值。声明只让订单、报价和设备可以引用这些地址，不会产生物料、运力、设备或科技。

可以用另一份副本验证。删除 `dump.json` 中的 `container` 组，保留 `se-cargo`。脚本此时只返回仓库声明。将工程的 `external_inputs` 换成两条报价，分别复制两条订单的完整 `flow`，设南线编号 5、单价 `penalty=3`，北线编号 6、单价 `penalty=2`。去掉命令中的 `--capability plan --provider $planner`，用副本路径直接求解，应无需运行设备，总成本为 `6 × 2 + 4 × 3 = 24`。停用这个扩展且没有别的提供者声明这些地址后，旧目录不能再为它们提供依据。

## 规划、科技与预算的边界

* 目录载入时执行 Lua，冻结有序工作点与各自的端口。规划和定价直接读这些数据，逐列计算时不再调用脚本。自动规划只选择已声明的组合。`discover_sites=true` 允许它寻找订单与外供没有直接列出的中转站。
* 关闭工程的 `all_accessible` 后，自动发现检查设备、品质、`required_technology` 和已指定的行星或轨道所依赖的天体。放宽地表条件不会解锁科技或星球。手工放置仍须遵守固定地点。科技推导只把跨地点和通道汇总后同品同质的净增视为可能制造，也保留新产出的品质。单纯搬运、已有库存和外购都不能证明发生过制造。此推导不还原脚本事件或累计次数。
* 机器预算按设备的运行台数累计，允许连续负荷。按通道计入库量时，`NetOutput` 应指定完整仓库地点和通道。[组合测试](../../../crates/metatorio-factorio-lua/tests/processes/logistics.rs)另加了北线每秒 5 件的软上限，超出部分每件罚 0.5。实际北线 6 件，南线 4 件，目标值只增加到 **22.5**。示例工程本身只有设备上限。

在仓库根目录运行 `cargo test --locked -p metatorio-factorio-lua --test processes` 可核对上述库存与预算案例、科技条件、采纳后的交付及保存重开。[命令行回归](../../../crates/metatorio-headless/tests/processes.rs)另用 `game-edit` 采纳方案，改为轨道报价后，把保存的工程和选择信息交给下一次 `game` 求解。

Rust 扩展可从 `compiled_provider` 返回 `Inventory`，或用 `Manifest` 同时提供库存地址和工作点。[Rust 消费方示例](../../../crates/metatorio-factorio-lua/tests/processes/logistics.rs)用 `Process<Resource>` 指定各端口，外层 `WithSite` 固定设备地点。它读取 Lua 分发器的北线货物，并在另一组维度上保留每秒取出、退回各 1 件的记录。仅在本机收发且不区分通道的设备可继续使用 `Process` 和原有 `DualVar` 端口。
