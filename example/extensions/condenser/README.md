# 蒸汽管网与冷凝回收

[Lua 扩展](condenser.lua) 只登记保温输汽和冷凝回收两种工艺。[工程](sample.metatorio) 决定铺设哪几段单向管线、从哪一站采购蒸汽以及供汽温度。[原型目录](dump.json) 只需水和蒸汽的物性，无需列出 338 ℃ 这一档。

在仓库根目录打开一个新的 PowerShell 会话，执行以下命令。关闭会话即可恢复环境。

```powershell
$d = '.\example\extensions\condenser'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path "$d\manifest.json").Path
$env:METATORIO_PROVIDERS = 'factorio/processes=condenser'
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$d\sample.metatorio" --data "$d\dump.json" --capability plan --provider optimize
```

将 `--provider optimize` 换成 `--provider physical` 可对照全枚举。示例每秒花 2 在 A 站购入 1 单位 338 ℃ 蒸汽，经 B 站送到 C 站。两段管线各花 1，冷凝花 3，总成本为 **7**。C 站每秒产出 1 单位 15 ℃ 水和 **64,600 J** 回收品。该资源由扩展单独计量。内置冷却产生的流体热量不能交付这份订单。

## 改动同一份工程

- 把第一段连接 B → C 反向，路径中断。C 站另有更便宜的 500 ℃ 备用蒸汽，但它属于独立回路，不能给主管供汽。
- 恢复方向，把 A 的供汽温区从 `[338, 338]` 改为 `[337, 337]`。采购预算只够 1 单位，原回收目标无法完成。把目标改为 **64,400** 即可重新规划。
- 运行 `cargo test -p metatorio-factorio-lua --test processes condenser::` 可核对断开与撤销、两段实际流量、回收量及保存后重开。

## 声明规则

`inventory.relations` 声明允许连接的站点类别，工艺的 `connection` 引用这一关系。工程的 `settings.connections` 提供实际的有向边。Lua 用 `["end"]="peer"` 指向连接的终点，省略时指向本站。

`track_temperature=true` 把入口温区内的某个实温 T 绑定到该活动。保温管的出口也使用 T。冷凝器通过 `api.lookup("fluid", "steam")` 取得原型热容与默认温度。回收端口的速率是 `rate × (T − per_degree_from)`，本例为 `200 × (T − 15)`。这里只演示连续稳态下的显热与物料守恒，未模拟潜热、压降和输送延迟。
