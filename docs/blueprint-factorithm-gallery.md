# 从 Factorithm 展示库复现自动规划与实机验收

[对照脚本](../scripts/factorithm_gallery.py)把 [Factorithm 展示库](https://github.com/komonad/factorithm/blob/b1373202bb9f9e6f9f06d5da1db0ab148ffb83ff/web/gallery.json)里的订单变成空工厂的自动规划请求。固定版本 `b1373202bb9f9e6f9f06d5da1db0ab148ffb83ff`，逐例核对[公开测量记录](https://github.com/komonad/factorithm/blob/b1373202bb9f9e6f9f06d5da1db0ab148ffb83ff/web/measurements.json)里的蓝图 SHA-256、研究等级和产品目标。展示蓝图只用于测量和画图。两边的生产图、机器数、路由和信标位置各自独立。

## 怎样读这个比较

- 按每分钟成品数换算每秒速率。原料白名单来自订单，未指定时取公开蓝图实际使用的原料种类。电力和热量免费。使用同一表面、机器和插件品质、插件等级、研究加成和边界带档位，订单里的设备作为偏好。自动规划可选择不同配方和机器。信标以单列紧排作为起点，实物出入比例保持不变时可调整覆盖。
- 成品均为普通品质。只有输入和输出都允许堆叠时才把全局带层数设为四。展示库里的单端堆叠、接口宽度、障碍、建设网络、供暖和机械臂品质等限制未完全对齐。19 个展示样例合并为 14 个不同请求。比较面积时保留每个原始参照物，成功率只统计独立请求。
- 面积按实体旋转后的地格外接矩形计算，含厂内物流、电路、分流、汇流和供电，排除测试供料器和卸料器。最少传送带数只约束正流量。按 `layout.json` 中的 `item_ports` 数所有实物接口，包括计划流量为零的泄压口。
- 废料订单特别不对称。Factorithm 在厂内继续回收副产物。切向量化选择允许外排的解，测试时持续清空所有出口。即使成品需求相同，这两份蓝图也不能直接互换。另见[一万粉瓶及多品质工程回放](blueprint-controlled-recovery.md)。
- 实机用 Factorio 2.1.25 的独立空白测试地图，按订单写入生产率研究，预填供料，保持输入充足和出口畅通。以成品**运到边界**的数量为准。前后两个窗口和整个持续期，每种成品都要达到计划的 95%，另列持续期内最差子窗口。实体复活、供电、地下带配对、串料等也参加验收。Factorithm 的数字取自其按需取货记录，无法据此比较满载极限。

## 阶段快照

基线取自 `9ed2b19e` 的蓝图生成能力，新增矩阵参数使两版能用相同自动计划，8/14 生成成功。双侧布局 `cad40ac6` 在相同搜索预算下 14/14 通过静态检查和实机。原型摘要为 `fnv1a64-4862c8fbdbab70e6`。表中最小实收取多成品里最低的持续期达成率，超过 100% 表示出口收到了更多货。

| 请求 | Factorithm 面积 | 基线面积 | 切向量化面积 | 最小实收 |
| --- | ---: | ---: | ---: | ---: |
| 六色科技包 · 59 格接口 · `science-legendary` | 15,045 | — | 134,739 | 99.54% |
| 电路联产 · 普通设备 · `circuits-normal` | 3,264 | 18,239 | 9,594 | 96.89% |
| 废料制电磁科技包 · `fulgora-scrap` | 22,110 | — | 196,334 | 100.00% |
| 铜线直插 · 每分钟 600 绿板 · `green-circuits` | 456 | 330 | 330 | 112.00% |
| 石炉炼铁 · 一条黄带 · `stone-smelting` | 616 | 561 | 561 | 100.00% |
| 红绿科技包联产 · `science-pair` | 2,760 | 22,270 | 8,313 | 100.15% |
| 绿板、红板、蓝板联产 · `circuit-bus` | 2,125 | 9,180 | 7,392 | 100.20% |
| 钨矿制冶金科技包 · `metallurgy` | 798 | 957 | 945 | 100.67% |
| 六色科技包 · 75 格接口 · 对照科技 · `science-75` | 16,200 | — | 151,298 | 97.82% |
| 钢炉炼铁 · 单层进矿 · `iron-smelting` | 832 | 1,089 | 1,089 | 100.00% |
| 六色科技包 · 普通设备 · `science-normal` | 28,184 | — | 83,636 | 99.28% |
| 冶金科技包 · 双满带 · `planet-vulcanus` | 3,564 | 15,369 | 15,369 | 99.53% |
| 低温科技包 · 供热与回流 · `cryogenic` | 9,581 | — | 15,240 | 98.97% |
| 火箭零件三种原料联产 · `rocket-supplies` | 8,201 | — | 49,224 | 96.24% |

普通六色瓶、75 格接口和火箭物资预热 1,920 秒，两个 180 秒窗口后持续 900 秒。其余组预热 1,080 秒，两个 120 秒窗口后持续 600 秒。接口名称沿用展示库。75 格接口的结果不代表满足了宽度限制。

## 本地复现

依赖 Python 3.10+、Git、curl 和 nightly Rust。以下命令在工作区根目录的 PowerShell 中执行。下载目录和输出目录均可另选。首次使用需要联网，后续可以复用缓存。

```powershell
git clone https://github.com/komonad/factorithm.git playground/factorithm-ref
git -C playground/factorithm-ref checkout --detach b1373202bb9f9e6f9f06d5da1db0ab148ffb83ff
cargo +nightly build --release -p metatorio-blueprint --bin factorio_verify
$source = @('--source', 'playground/factorithm-ref', '--gallery', 'target/gallery-source')
$verify = @('--verifier', 'target/release/factorio_verify.exe')
python scripts/factorithm_gallery.py @source @verify --fetch --out target/gallery-layout --html
```

打开输出目录的 `gallery.html`。可切换同尺度视图、缩放、平移、查看实体或导出切向量化的生产蓝图。每组都有规划矩阵、`suite_report.json`、生产蓝图、测试蓝图和布局数据。`comparison.json` 保存对照指标、基线和实收。`--report-only` 只重建对照，重新生成已有报告需加 `--force`。可以重复传入 `--case` 选择样例。

将 `FACTORIO_EXE` 设为本机游戏可执行文件的绝对路径。下例按快照窗口运行。每个请求独用一个测试目录。这里的第二步会覆盖指定三组的短测报告。

```powershell
$test = @('--out', 'target/gallery-test', '--factorio-exe', $env:FACTORIO_EXE)
python scripts/factorithm_gallery.py @source @verify @test --warmup-ticks 64800
python scripts/factorithm_gallery.py @source @verify @test --force --warmup-ticks 115200 `
    --window-ticks 10800 --sustain-ticks 54000 `
    --case science-normal --case science-75 --case rocket-supplies
python scripts/factorithm_gallery.py @source --report-only --out target/gallery-test --html
```

加 `--baseline <旧输出目录>` 可做回归对照。脚本要求原型摘要、搜索选项和自动规划结果一致，并将每份生产蓝图与报告里的原串摘要、实体数和边界尺寸比对。求解成功但未生成蓝图时保留失败原因。静态结果不会被标为实机通过。
