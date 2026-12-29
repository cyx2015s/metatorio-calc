# 用 Lua 声明工作点需要的地格

这是一个合成的 Factorio Mod 示例。脚本操纵沿岸容器 `shore-basket`，每台容器占一格，使用一种网具。[原型目录](dump.json)中没有生产配方、海上泵或免费物品来源。两种水域的流体都是 `water`。

| 网具 | 所需地格 | 每秒投入 | 每秒产出 |
| --- | --- | --- | --- |
| 采藻耙 | `water` | 无 | 2 海藻 |
| 鱼笼 | `water` | 1 海藻 | 3 条鱼 |
| 采珠网 | `deepwater` | 无 | 1 珍珠 |

在仓库根目录运行以下 PowerShell 命令。只安装已审阅的本地脚本。

```powershell
$sample = '.\example\extensions\shore'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path -LiteralPath "$sample\manifest.json").Path
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan
```

[项目](sample.metatorio)只解锁收集器。地图只生成浅水，每秒 6 条鱼需要 2 个鱼笼和 1 个采藻耙，合计成本 3。把地图的 `autoplace_settings.tile.settings` 改为 `{"deepwater":{}}` 后，自动规划只能选采珠网，捕鱼目标失去供应。

在[脚本](shore.lua)中，`api.lookup("tile", name)` 读取原型。缺少该地格时返回 `api.null`，存在但没有流体时其 `fluid` 为 `api.null`。某地格存在于目录，不代表工厂所在地点能使用它。用 `required_tile` 指明工作点所需的地格，仍要在 `ports` 中明确写出每种投入和产出。无地格要求时省略 `required_tile`，显式传空值或未知地格会拒绝整份声明。

自动规划和可达性会检查地格。显式放宽表面条件时仍需解锁设备。手工配置按现有规则允许试算其他地点的工作方式。可运行 `cargo test --locked -p metatorio-factorio-lua --test processes shore` 核对两种规划实现与工程回放。
