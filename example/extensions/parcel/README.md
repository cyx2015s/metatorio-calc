# 用 Lua 替换轨道运输

[工程](sample.metatorio)要求从 Nauvis 经共享空间向 Gleba 每秒交付一个箱子。目录和数据均为合成示例，无需启动游戏。先检查[清单](manifest.json)和[脚本](routes.lua)，仅加载你信任的本机脚本。

## 比较两种实现

在仓库根目录打开一个新的 PowerShell 会话，运行下列命令。四次规划都应得到 **17**。命令只查询方案，关闭这个会话即可清除本次设置。

```powershell
$sample = '.\example\extensions\parcel'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path "$sample\manifest.json").Path
foreach ($routes in 'orbital', 'parcel') {
    $env:METATORIO_PROVIDERS = "factorio/processes=$routes"
    foreach ($planner in 'physical', 'optimize') {
        cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan --provider $planner
    }
}
```

`orbital` 只启用内置运输，`parcel` 只启用 Lua 运输。完整枚举选 `physical`，列生成选 `optimize`。实际工程若还用海上泵，可选 `factorio/processes=offshore+parcel`。默认会同时启用所有已安装的提供者。采纳方案后保存的是所选提供者、版本、工作点、货物品质和两端地点。重开工程要启用相同的提供者，另一个提供者的同价路线不会替代原来的行。

## 为什么是 17

* [原型目录](dump.json)中单件重 1500 克。小火箭载重 500 克，无法接这件货。大火箭载重 2000 克，每枚需要 8 个部件。按连续吞吐量计算，每秒需 (1500 / 2000 × 8 = 6) 个部件。每个部件用一份单价 1 的板材，发射井占地费用也为 1，共 **12**。
* 发件按千克收费，1.5 千克乘以 2，共 **3**。投件按堆叠和变质时间收费，10 除以每栈 10 件，加上 100 除以有效保质时间 100 tick，共 **2**。
* 两段运输都没有机器。六台发射井恰好达到设备预算。去掉大火箭且不提供额外运力，就无法交付。这里检查单件能否装入，每秒平均载重仍按连续量结算，不保证整数装箱、逐次发射时刻或到达时的新鲜度。

## 编写声明

在 `factorio-processes` 清单原有的 `api.array` 中，每个 `route` 只写一次。宿主将同一件物品、同一品质绑定到两端。脚本只在原型目录导入时运行。两端的 `["end"]` 要分别为 `"host"` 和 `"peer"`，因为 Lua 将 `end` 保留作语法关键字。

* 省略 `fixed` 时，自动规划从工程的轨道链路取端点。`host` 始终是地面，`peer` 始终是平台。返程调换 `input` 和 `output`。手工选择可指定合法的轨道链路。
* 用 `fixed={host=地点一, peer=地点二}` 固定两端，可以使用[自定义站点和通道](../se-logistics/README.md)。每个端口可单独写 `dimensions=api.array{...}`。同地点转运时两端必须是不同库存。
* `route.rate` 是一台设备满负荷时每秒运输的件数，默认 1，必须是有限正数。无设备时以一单位活动量为准。`lift` 指明扣除整件载重的端口，省略时不消耗发射运力。例如每秒 3 件、每件 600 克，需要每秒 1800 克运力，每枚可装 1000 克的火箭能承运，500 克的不能。
* `charges` 的 `fixed` 是每件固定费用，`kilograms`、`stacks`、`spoilage` 分别乘工程中每千克、每栈和有效变质时间倒数的费率。未写的系数均为零。物品没有变质时间时，该项费用为零。
* 同一工作点可以同时声明 `route` 和 `ports`。货物数量、运力消耗、按件费用随 `route.rate` 缩放。`ports` 的每秒速率、`watts` 的工作功率、`base_cost` 的附加费用均按一台或一单位活动量计算。绑定地点和维度后才合并同库存的货物与固定端口。
* 有设备时填写 `machine` 和 `watts`，可选品质和地格。设备占地和供暖由目录决定。无设备时可填写 `watts`，省略为零。无设备且无路线的工艺要显式填写 `base_cost`，可为零。下面是一条独立的装箱声明，未加入上面的对照实验。

```lua
local api = ...
return api.array{{
    id="pack", title="装箱", base_cost=2,
    required_site={kind="planet", name="nauvis"},
    ports=api.array{
        {kind="item", name="plate", rate=-1},
        {kind="item", name="crate", rate=1}
    }
}}
```
