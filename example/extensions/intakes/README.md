# 在同一台泵上声明两种模式

[脚本](intakes.lua)定义两种合成的筛分工艺。它们和内置抽水都可以选择同一设备、同一地格、同一品质。示例数据不代表游戏内置配方。

| 模式 | 约束与参数 | 每秒物料 | 工作功耗 |
| --- | --- | --- | --- |
| 原生抽取 | 把地格绑定到原生泵的设备与品质模板 | 60 单位当地流体 | 12 kW |
| 细筛 | `tile_output={pumping=0.5}` | 30 单位当地流体、1 份砂 | 12 kW |
| 采砾 | `required_tile="deepwater"`，另有显式流体端口 | 20 单位 15 ℃ 水、1 份砾石 | 12 kW |

## 运行

在仓库根目录用 PowerShell 运行以下命令。环境变量只在本次命令中启用这个扩展。

```powershell
$sample = '.\example\extensions\intakes'
$previous = $env:METATORIO_LUA_PROCESSES
try {
    $env:METATORIO_LUA_PROCESSES = (Resolve-Path -LiteralPath "$sample\manifest.json").Path
    cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan
} finally {
    $env:METATORIO_LUA_PROCESSES = $previous
}
```

[订单](sample.metatorio)每秒需要 50 单位水、1 份砂和 1 份砾石。两个筛分工作点各运行一台，使用 24 kW 电力。每台占地成本 1，电价为 0.0001/W，总成本为 `2 + 24000 × 0.0001 = 4.4`。`lake` 和 `deepwater` 都提供 15 ℃ 的水，`marsh` 提供 25 ℃ 的盐水。没有限制地格时，细筛选两个淡水点中的任一个都能交付。

在桌面工作区启用同一清单并选择 [dump.json](dump.json) 后，添加生产方式，搜索 `intakes`，选择细筛并切换抽取地格。预览应随选择改变。应用之后才会修改工程。右键水目标打开供需建议，能看到两个淡水点，盐水地格不供水。

## 作者需要声明什么

- 每个可重复选择的模式有独立的 `id`。只在设备、品质或工艺定义变化时提供另一个模板。动态地格由编辑、推荐或规划绑定，作者无需遍历地格。
- `required_tile` 只约束放置。若同时声明当地地格流体在默认温度的正净输出，普通固定工艺也会进入取水设备候选。仅消耗水的岸边加工机仍可接收水泵供水。
- `tile_output={rate=12}` 指绝对流量。`tile_output={pumping=0.5}` 指相对于设备实际泵速的产率，原生泵速已考虑品质和电力输入限制。两种写法都使用所选地格流体的默认温度。再给出 `required_tile` 时端口固定在该地格。两种写法不能同时出现。
- `watts` 是附加功耗。原生泵自身的工作负载、显式待机损耗和排放仍由 Rust 计算。无设备的泉眼可以只声明 `rate` 与 `base_cost`，不能声明设备品质或使用 `pumping`。脚本有权定义转换产率，宿主不替作者证明物料守恒。
- 开放地格端口可搭配固定的本地、远端或有结算维度的端口。目前不支持在同一模板内再要求玩家选择物品路线、动态连接或跟温入口。安装时会报告不支持的组合。脚本只在原型安装时执行。

如果只想计量湖泊细筛，可在项目的线性指标中使用下面的计量项。`tile` 与模式键共同指定工作点。固定地格模式只需要键。

```json
{"measure":{"mode":{"provider":"intakes","revision":1,"id":"screen","tile":"lake"}},"factor":1}
```

[完整接入用例](../../../crates/metatorio-factorio-lua/tests/processes/intakes.rs)将这个计量项限制为 0.4 台，检查深水细筛补足 0.6 台以及保存、重开与交付。另一个用例把 338 ℃ 蒸汽交给异地干燥机，验证下游可以从实际端口绑定入口温度。
