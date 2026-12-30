# 原版戴森球计划接入与验证

这是一条能从本机安装目录一直走到保存、重开和重新求解的独立路径。它用来检验两个问题。一个游戏能否完全不链接 Factorio，另一个作者能否在不改这个游戏求解器的情况下增加生产方式、约束和编辑器。当前覆盖 Windows 原版的连续稳态。暂未提供游戏存档读取、物流布局或可粘贴的游戏蓝图。

## 自己运行

在仓库根目录的 PowerShell 中设置 `METATORIO_DSP_ROOT` 为含 `DSPGAME_Data` 的游戏目录。以下命令只读游戏文件。示例使用 Cargo 默认输出目录。

```powershell
cargo build -p metatorio-headless --no-default-features --features dsp-logistics,dsp-tools,highs,stdio
$exe = (Resolve-Path target/debug/metatorio-headless.exe).Path
$iron = 'crates/metatorio-dsp/examples/iron.json'
& $exe games
& $exe game dsp $iron --data $env:METATORIO_DSP_ROOT
& $exe game dsp $iron --data $env:METATORIO_DSP_ROOT --input '{"automatic":true,"method":"columns"}' --view
& $exe game dsp $iron --data $env:METATORIO_DSP_ROOT --capability catalog --input '{"kind":"recipe","exact_id":true,"query":"1"}' --view
& $exe game dsp $iron --data $env:METATORIO_DSP_ROOT --capability network --provider attribution --view
& $exe game dsp $iron --data $env:METATORIO_DSP_ROOT --capability marginals --input '{"automatic":true}' --view
python scripts/verify-dsp.py --headless $exe --stdio --all-devices
```

推荐 PowerShell 7.3 及以上，避免旧版 PowerShell 转发原生命令时剥掉 JSON 引号。也可使用独立桌面宿主。

```powershell
pnpm.cmd --dir metatorio-app games:build
cargo run -p metatorio-dsp-desktop --features custom-protocol
# 用原生渲染的工作台
cargo run -p metatorio-native --bin metatorio-workbench --no-default-features --features desktop,dsp-logistics,dsp-tools,highs
```

选择 `dsp`、安装目录和[铁锭订单](../crates/metatorio-dsp/examples/iron.json)。在原订单上直接求解，普通矿机六个矿脉，三台电弧熔炉，产铁锭 3/s，合计 4 台、工作功率 1500 kW。开启自动规划后默认允许高级设备，等效负荷为 1.5 台。预览中的“采纳”提交那次结果里的实际选择，走普通文档编辑、撤销和重做。它不发起第二次优化。保存的订单只含选择、需求和规则，重开时仍需配套数据。同样可试[分馏](../crates/metatorio-dsp-logistics/examples/deuterium.json)和[轨道采集器](../crates/metatorio-dsp-logistics/examples/collector.json)。

`game-data dsp <安装目录>` 的标准输出为精简目录。可在本机保存 UTF-8 结果，后续将 `--data` 指向该文件。远程请求与工程正文只能携带数据，不能指定宿主上的任意读取路径。请勿把本地导出的游戏数据提交到仓库。

## 依赖与扩展点

- [metatorio-dsp](../crates/metatorio-dsp/src/lib.rs) 拥有原版目录、文档、制造、采集、供需和目标。原型和订单分别使用不可变的目录 World 和支持写时复制的工程 World。求解只看已展开的活动、端口、成本与限额。原型类型、科技、增产点数不进入数学库。
- [Mechanism](../crates/metatorio-dsp/src/mechanism.rs) 由作者声明强类型的 `Choice` 和 `Settings`。`configure` 校验规则并声明共享容量，`generate` 枚举，`expand` 供手工和自动共用。文件保存 `kind` 与原生选择。选择不能夹带自定 LP 系数。提供者内可使用枚举，例如喷涂与消耗喷涂货物是同一作者定义的两类选择。增加提供者无需扩大游戏的机制枚举。
- [metatorio-dsp-logistics](../crates/metatorio-dsp-logistics/src/lib.rs) 在另一个 crate 提供分馏、充放电、喷涂、进料计量、喷涂设置与物流下界。`METATORIO_PROVIDERS=dsp/mechanisms=extract+make` 仅启用两种基础机制。依赖喷涂的编辑器随之消失，已有喷涂产线会明确报错。可用 `dsp/pricing=-` 移除内置定价器，自动方式退回完整模型，显式请求开列则失败。
- [独立作者测试](../crates/metatorio-dsp/tests/external.rs) 从外部注册机制和报价。报价在本轮仍未进基的候选范围内工作。数学库检查重复、越界和错误的终止声明，并按实际对偶价格复算。此接口能审计有限候选集，却无法证明作者列出了游戏内一切可行操作。
- [共享进料示例](../crates/metatorio-dsp-logistics/examples/feeder) 让两份有关联字段的 Lua 脚本与独立 Rust 作者产生同一份限额。预览与采纳沿用普通编辑器。每个限额按实例存入 World，文档锁定解释器和版本。删除创作脚本后仍能求解，缺少解释器或版本不符就拒绝。生产和报价不运行 Lua。常规宿主不依赖示例的 Lua 编译器。
- `parameters` 接收稀疏补丁，遗漏保留原值。显式清除只能用于可清除的字段。`trade` 改供需，`catalog` 查原型，`adopt` 应用选择。工具的运行时注册与编译依赖要分别检查，见[构建检查](../scripts/check-architecture.py)。

### 与其它游戏共用的部分

`dsp-logistics` 只安装分馏、喷涂、能量交换与物流操作。需要原版浏览器、编辑器、网络和边际分析时另加 `dsp-tools`。仅要其中一项分析，可以在 `dsp` 上单独加 `browser`、`network` 或 `marginals`，不会因此安装 Factorio。

- `catalog` 先按名称、类别与原始 ID 命中，再增加一层关联。`direct_only` 为真时省略关联。`network` 可换 `louvain`，按实际流转区分物品及点数。`marginals` 保留每条资源行的界、带符号净值、价格和每项决策的检验数。
- [交付](../crates/metatorio-production/src/delivery.rs)复用从要求到约束、从实际净流到交付与剩余的公式。[订单](../crates/metatorio-dsp/src/order.rs)保存生产工作线和约束，不保存求解器列下标。验收从这些选择重展并核对实际毛端口、负荷与容量，不能用另一组同价设备替代。工程能力声明区分 `line-replay` 和 `frozen-constraints`。
- `researched` 不提供时不限制科技，提供空表时没有显式授权。明确提供时，[准入程序](../crates/metatorio-reachability/src/lib.rs)传播工艺授权及设备建造来源。不会从高级科技推断研究过所有前置。没有可制造来源的设备在受限模式下不放行。排除某一项制造计划并不取消已有科技。授权组合和实机目录证据见[实测](Metatorio-2.0-Components.md)。

## 物理口径和反例

**单位。** 以一次操作为列的活动单位。制造按每秒执行次数，采矿按每秒产物，分馏按一组通过量，喷涂按每秒使用的剂数。每种机制给出单位活动占用的设备秒与带方向的毛端口。守恒合并同种同状态的端口，交付保留方向。优化目标为活动台数、工作功率乘用户电价、外购量乘单价之和，均按订单口径。默认要求副产物有去处，显式允许剩余才可放宽。供给或设备白名单不隐含解锁科技。

**矿点与电力。** 同一地点的位置约束在不同矿机间共享。矿脉覆盖按机型指定，原油用当前流量，海洋指定水或硫酸。设备工作功率与外部可供电上限分开。充放电只对外部电网余量记账，充电不能自己给自己供电。以每 200 秒 1 台轨道采集器为例，20 个满蓄电器恰需一台能量枢纽，充电余量 54000 kW 可行、53999 kW 不可行。没有时间维度，不能用它验证昼夜储能。

**分馏回路。** 必须声明传送带和允许期望近似。单次 1% 的情况下，为得到 1/s 重氢，需要 100/s 氢通过、99/s 回流、净补料 1/s。30 货位每秒、不堆叠时，活动量为 10/3 台，分别至少需要 4、4、1 条进料、回流和产物带。共享进料例中，两条 30/s 的带预留 15% 后只能通过 51/s。氢价格为 10，最优分馏与对撞机各供一半重氢，回流 49.5/s、外购 1.5/s，成本 203/12。若把约束放在净消耗上，会错误地完全采用分馏。

**稳态供需与空库存启动。** 同一产线两侧都有的物料列在 `recirculated`。现在另用[依赖传播](../crates/metatorio-reachability/src/startup.rs)检查所有正负荷产线。外购按实际正采购量作为初始来源。没有进料的活动可直接启动，否则须等全部毛输入可达，之后产出和返还都可供其它行使用。完整物料键包含增产点数。`startup_blocked` 按结果 `lines` 的零基序号列出各条线仍拿不到的直接进料。界面从 1 编号。清单包含被上游阻塞的下游，不宜逐行相加估算采购。只核对物料传递，不证明首批数量、能量调度、随机等待或实际运输足够。

[原版验证](../scripts/verify-dsp.py)的 58 号裂解每秒用 1 份精炼油和 2 份氢，产 3 份氢、1 份高能石墨。未喷涂时单机回流可见。加速喷涂后，氢要先变成四点货物，两个回路端点在不同设备，`recirculated` 为空。解每秒仍净交付 1 份氢，启动时喷涂机等普通氢、裂解设备等四点氢。仅配置外购不改变结果。将氢订单提高到 2 份并实际外购 1 份后，首批进料全部可达。以上四种订单同时对照全量和列生成。另用安装中 161 种定时工艺的 582 个适用机组组合逐个下单，从原始配方的毛消耗和净采购额独立算出首批等待项。另用[外部作者的相反两条生产线](../crates/metatorio-dsp/tests/external.rs)验证采纳、重开和手算采购量。

**喷涂。** 物料按物品与增产点数分别守恒。喷涂机必须消耗原料和增产剂，生产设备只接收对应点数的全部原料。不枚举各原料点数的笛卡尔积。当前只覆盖同点数、充分喷涂和普通输出，不支持混点、部分喷涂品跨界或二次补喷。自喷消耗同点数的增产剂，稳态循环需要初装。可用以下编辑输入启用喷涂搜索，另需供应增产剂或允许自制。

```json
{"mode":"both","agent":"1143","belt":"2003","self_spray":false}
```

| 点数 | 加速倍率 | 额外产出 | 工作功率倍率 | 每剂可用次数 | 自喷后总次数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 1.25 | 12.5% | 1.3 | 12 | 13 |
| 2 | 1.50 | 20% | 1.7 | 24 | 28 |
| 4 | 2.00 | 25% | 2.5 | 60 | 75 |

一剂自喷消耗其中一次。额外产出要同时通过工艺禁用位与全部原料资格检查。原版基础带的原料是铁锭和齿轮，四点时平均每次制造从 3 条变为 3.75 条。升级配方使用前级带作原料，不能选择额外产出，可以加速。三种带的运输速率仍然是 6、12、30 货位每秒。这里区分产物身份与设备运行属性。

另一组可复算的订单是铁锭 3/s，仅允许电弧熔炉和喷涂机，矿价 10、三级增产剂单价 6，传送带 30/s。额外产出用铁矿 2.4/s、增产剂 0.04/s，熔炉负荷 2.4 台，喷涂机负荷 0.08 台，成本 26.72，工作功率 2167.2 kW。功率限到 1623.6 kW 时，最优解让两种工艺各承担一半产量，成本为 29.86。限到 1080 kW 时退回普通熔炼，成本 33。完整模型、开列和采纳后手工回放都核对三个点。

**交付边界。** `transport` 分开报告带宽、每台设备的接口数和整数下界。连续解用一台矿机出 150/s，即便总干线够用，单出口的四层极速带最多运 120/s，实际设备数至少两台。高级矿机的物流站能力另有约束，不能仅凭这些端口宣称可落地。保留整数端口数还能避免将正好 42/s 的流量判成需要 8 条 6/s 带。相邻的更大浮点需求则确实需要第 8 条。

## 验证范围

2026-12-29 对照本机 Windows 原版安装，版本记录 `0.10.35.29659`。导入器只读取所需的 Unity 数据表和设备参数。获得 175 种物品、161 条定时工艺、1 种分馏、14 种矿脉、13 种制造设备、4 种采集设备、3 种带和 315 条科技。增产表参照安装目录内第 14 节教程，资格和剂数取整同时核对安装版本的运行逻辑。没有分发游戏资源，也没有在运行中的游戏内摆线计时。版本、数据布局、设备字段或效果变动后需重新交叉验证。

[校验脚本](../scripts/verify-dsp.py) 对 582 对工艺与设备按独立公式核对秒流与负荷，对同一目录上的多种目标比较完整模型和开列，覆盖科技、输送、能量、喷涂、采纳与独立 MCP。仓库内的[合成数据测试](../crates/metatorio-dsp-logistics/tests/spray.rs)不需要安装游戏。两者都不证明整个游戏已被建模。当前未覆盖研究哈希、前置科技自动补全、矿脉耗竭、跨星物流、排队、待机电耗和分拣器瞬态。实现只把科技列表当显式授权集，省略表示沙盒，空数组表示仅初始。没有根据科技推算采矿速度或库存。
