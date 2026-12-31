# 液货驳运

[barge.lua](barge.lua) 从当前原型目录读航线和液货，编译为普通生产方式。每个天体有独立的码头库存。发现对应星球或轨道后才可自动选用码头，码头本身不提供矿物、能源或免费液体。

## 运行示例

在仓库根目录打开一个新的 PowerShell 会话。以下命令只加载这个生产方式扩展，关闭会话即可恢复环境。

```powershell
$d = '.\example\extensions\barge'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path "$d\manifest.json").Path
$env:METATORIO_PROVIDERS = 'factorio/processes=barge'
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$d\sample.metatorio" --data "$d\dump.json" --capability plan --provider optimize
```

改用 `--provider physical` 可对照完整枚举。[小型目录](dump.json) 中，[订单](sample.metatorio) 要求每秒送到 Aquilo 码头 12 单位 15 ℃ 的水。完整方案成本为 **59**。

| 环节 | 每秒交付 | 成本 |
| --- | ---: | ---: |
| Nauvis 码头采购水 | 12 | 24 |
| Nauvis → Gleba 加压快船 | 12 | 11，包括一座 3×3 储液罐、1 份加压气及班费 |
| Gleba → Aquilo 普通驳船 | 12 | 24，两份负荷各 12 |

把供水和收水温度同时改为 100 ℃，两段都要用普通班次，成本为 **60**。只改目标温度就没有可行解。保存规划后的工程再打开时需要同一扩展及对应的游戏数据。可运行 `cargo test -p metatorio-factorio-lua --test processes barge::` 检查交付与重开。

## 如何按目录生成班次

- `api.lookup("catalog", "space-connections")` 按原型名返回连接，含 `id`、`from`、`to`、`length`（千米）。本例仅经营原型记录方向上不超过 100000 千米的班次。端点只读实际字段，连接名称不参与推断。
- `api.lookup("catalog", "fluids")` 按原型名返回流体。脚本选用可自动桶装的可见非参数流体，在温度表 `temperatures` 中选取原型允许且在 0 到 100 ℃ 之间的温点。同一温度绑定到出发和到达端口。
- 码头的 `id` 标识独立库存，`class` 标识码头类别，`requires` 给出访问所需的天体。班次的 `id` 是由连接、两端、货物、温度和服务档组成的记录。显示名和筛选标签可以独立调整。
- 普通班次每单位负荷每秒运 6，班费按每 15000 千米 6 计算。航程不超过 15000 千米、温度不高于 25 ℃ 且装有储液罐原型时，另可选择快船。每台每秒运 12，消耗发货码头的一份加压气，班费按每 15000 千米 1 计算，设备占地另计。

以上班次、收费和温度限制是示例规则。模型按连续稳态流量结算，不模拟逐船航程、装箱或实际到货时刻。换成完整游戏目录后，路线和温点会随原型变化。
