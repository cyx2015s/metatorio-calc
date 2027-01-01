# 不改 Rust 代码，试用扩展

| 想做的事 | 打开什么文件 | 去哪里用 |
| --- | --- | --- |
| 给 Factorio 增加脚本设备、工作点、编辑和规划 | [Lua 分拣机](sorter/README.md) | 用合成目录验证默认地点和显式地点，不需要游戏安装 |
| 给原生泵增加多种筛分工艺并在选择时绑定地格 | [Lua 水泵筛分](intakes/README.md) | 同一设备与品质复用不同地格、供电、报价、双向推荐和自动规划 |
| 用 Lua 声明仓库、同品搬运和分区收货 | [地面发货与轨道分发](se-logistics/README.md) | 比较完整枚举和列生成，核对跨站报价、设备上限和分区订单 |
| 替换内置轨道运输并核对整件载重和费用 | [按件运输](parcel/README.md) | 让 Lua 声明两条路线，用同一订单比较内置和脚本实现 |
| 给戴森球计划增加可保存的进料容量规则 | [独立进料约束](../../crates/metatorio-dsp-logistics/examples/feeder) | 分别由 Lua 与 Rust 编写，共用原生执行器 |
| 没装原作者的插件也能取回工程并复算 | [织带订单](weaving.mactivity) | 按[恢复说明](../../docs/activity-projects.md)取回 `ribbon 8`，冻结复算应为每小时 13 |
| 从已解方案核对本地和跨星球的外供集中度 | [Lua 检查器](se-exposure.lua)和[样例工程](purchases/) | 按[检查器指南](../../docs/lua-inspectors.md)用桌面、MCP 或离线命令运行 |
| 让脚本产线和原厂按成本与应力上限共同分担产量 | [轧机与铁板工厂](line-exchange/) | 按[联合试算指南](../../docs/factory-exchange.md)连接三个单向端口 |
| 从游戏中采集某势力的最终选择 | [Factorio 2.1 伴随 Mod](factorio-bridge/) | 由明确列出的提供者在同一游戏刻导出，交给规则副本入口 |
| 组合单选、数值、单位和上下限 | [炼油调参实验](refinery-lab/) | 用原型样例比较方案，Web、原生界面、命令行和 MCP 共享校验与重放 |
| 让一个存档改变指定配方和设备基础效果 | [炼油规则](oil-profile.json) | 按[规则副本指南](../../docs/factorio-profiles.md)导入对应的原始数据 |
| 安装带参数表和原生导出的游戏加载器 | [双电网矿磨清单](twin-mill/adapter.json)和[原生订单](twin-mill/order.json) | 按[Lua 适配器指南](../../docs/lua-adapters.md)显式配置，重启后选择「双电网矿磨」 |
| 描述另一种游戏的生产过程、设备和约束 | [洗矿目录](ore-washing/washing.json)、[原生黄铜模型](../../crates/metatorio-foundry/fixtures/brass.json) 或[已编译的黄铜目录](../../crates/metatorio-foundry/fixtures/brass.activities.json) | 桌面「项目 → 外部生产模型…」，也可用 `metatorio-headless activities` |
| 给已有 Factorio 工厂添加指标、预算或前沿坐标轴 | [熔炉占地](furnace-area.json) 或 [SE 脚本产物外供](se-script-inputs.json) | 工厂「帕累托前沿 → 预算与精度 → 导入线性指标」 |

洗矿目录和工厂指标只需读取 JSON，生成它们的 Lua 可在外部离线运行。双电网矿磨使用已明确安装的本地 Lua 脚本。只应安装已审查的可信脚本。示例命令从仓库根目录运行。扩展作者可继续读[开发指南](../../docs/extension-development.md)。

## 1. 直接试算独立生产模型

无需 Factorio、游戏数据或已打开的工程。加载洗矿目录后，先检查每个活动的单位、成本以及对各行的净贡献，再选择求解。默认要求每小时生产 6 吨精矿，共用 9 kW 的驱动设备。最优生产分配为湿法 2 t/h、干法 4 t/h，总成本 35 credits/h。

可在桌面选择加载器并直接载入其示例。也可用以下命令启动独立的 [Rust 原生试算台](../../docs/native-editor.md)。首屏提供可编辑的黄铜工程，点击「载入模型」可切换到洗矿示例。这条启动路径不读取 Factorio 数据。

```sh
cargo run --locked --release -p metatorio-native --features desktop -- --processes
```

```sh
cargo build --locked -p metatorio-headless --no-default-features --features catalog,foundry,microlp
./target/debug/metatorio-headless activities example/extensions/ore-washing/washing.json --preview
./target/debug/metatorio-headless activities example/extensions/ore-washing/washing.json --solver microlp
./target/debug/metatorio-headless activities crates/metatorio-foundry/fixtures/brass.activities.json --allow-approximate
```

黄铜目录把燃料按批次平均，假定初装工具足够，设备按连续负荷计。先读界面里的假设，明确同意近似后再求解，最小成本应为 625。只有文件名含 `.activities` 的那份黄铜示例是通用目录。文件名不参与格式识别。

### 修改原生模型的参数

桌面端先选择黄铜加载器 `foundry`，再打开 [brass.json](../../crates/metatorio-foundry/fixtures/brass.json)。把 `mill` 网络的容量从 1000 改成 750，点击「应用并预览」。检查更新后的约束，重新接受假设并求解。最小成本变为 750。若改为 749，在相同需求下无可行解。

参数修改在内存副本上进行，最近 20 次修改可撤销、重做。换文件或关闭窗口前，请保留需要的副本。网页界面可下载或复制工程与原生结果，Rust 原生试算台可复制和另存[产线工程包](../../docs/activity-projects.md)。此处的历史与 Factorio 工程独立。通用目录只保留编译后的活动和约束，无法从中还原原生字段。

命令行使用同样的加载器和字段。用 `--fields` 取得字段 ID、值、单位和选项。多个 `--set` 一起校验，成功时把新文件写到标准输出。最后一条命令演示把修改后的文件直接交给另一个进程。原文件保持不变。

```sh
./target/debug/metatorio-headless activities --list-loaders
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --fields
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --set capacity/mill=750 --set machine=mixer@1 | ./target/debug/metatorio-headless activities --loader foundry - --allow-approximate
```

指定 `--export` 只输出原生设备清单，指定 `--export=attached` 则把清单随通用报告一起返回。两者均使用同一次求解。位置是单台设备的局部端口，未做整厂布局。

```sh
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --allow-approximate --export
```

- [洗矿模型和格式](ore-washing/README.md) 给出所有字段、推导、改变功率和回收率的方法。启用 HiGHS 的构建还支持 `--column-generation`。
- [蚀刻液闭环](etching-lab/README.md) 以独立 Lua 插件演示动态供应商、共享排放限额、失效选项修复、授权和卸载后的复算。附手算过程和一键验证脚本。
- [原生黄铜适配器](../../crates/metatorio-foundry/README.md) 展示如何从游戏自己的类型和规则生成目录、保留设备身份、核对多网络的共享容量。它只实现了一条混料配方，不能打开 Minecraft 存档。
- 目录是一次编译后的有限线性模型。更改机器能力、脚本选项或拓扑后请重新生成。桌面预览不会创建工程、改写当前工厂或导出蓝图。

## 2. 给 Factorio 工厂添加一个预算

使用原版数据，在工厂默认地点添加普通铁板目标 10 件/秒，允许外供铁矿石和电力，只用普通电炉生产，不装插件。以配方耗时 3.2 秒、设备速度 2 计算，连续负荷为 16 台。

1. 进入「帕累托前沿」，展开「预算与精度」，导入 [furnace-area.json](furnace-area.json)。检查显示的 ID、单位、假设和三项权重。
2. 点击「用此指标添加预算」。在当前生产线上设置硬上限 144 格并分析。每台普通电炉计 9 格，刚好达到上限。改为 143 格时，严格供给下这条固定生产线无可行解。若改选自动规划候选，可能找到其他熔炉或插件配置。
3. 预览只影响当前分析。保存预算后，定义本身随工程保存。重新打开工程时不需要原脚本或指标文件。可以撤销、重做。单独用作临时坐标轴的指标不会自动成为工程预算。

[furnace-area.lua](furnace-area.lua) 展示了从表格生成指标的方法。传入 `nauvis` 可生成固定在该星球计量的版本。结果保存为 UTF-8。

```sh
lua example/extensions/furnace-area.lua
lua example/extensions/furnace-area.lua nauvis
```

### 编写指标

```json
{
  "version": 1,
  "id": "demo:electric-furnace-area",
  "label": "普通电炉占地",
  "unit": "格",
  "assumptions": ["按连续负荷估算，不含间距、插件塔和物流。"],
  "terms": [
    {"measure": {"machine": {"id": "electric-furnace", "quality": "normal"}}, "factor": 9}
  ]
}
```

指标值是各计量项乘以 `factor` 后的和。权重可以为负，必须是有限非零数。机器和配方按原型 ID **和品质** 精确匹配。一个查询或一组预算中同一指标 ID 只能对应一个定义。

每一项可独立指定地点，例如 `"location":{"kind":"planet","name":"nauvis"}`。省略 `location` 或填 `null` 时只计工厂默认地点。需要合计多个地点时逐项列出。`net-input`、`net-output` 和 `supply` 还可在计量项上指定 `dimensions`，取值见[仓库分区](se-logistics/README.md#给自己的设备写端口)。省略维度时仅匹配无维度的库存。相同地址的同一项只能写一次。

| `measure` 键 | 乘以权重前的数量 |
| --- | --- |
| `machine` | 主设备的连续运行台数，不含插件塔等附件 |
| `recipe` | 正在运行该配方的等效台数，和每秒制作次数不同 |
| `net-input` / `net-output` | 逐个生产活动对指定流的净消耗量或净产出量，均取正值后再加权。不能从净值还原催化剂周转量 |
| `supply` | 指定外部输入列的实际供给量。回收再用的物料不会计作外供 |

流使用工程中的资源键，例如 `{"Item":{"id":"iron-ore","quality":"normal"}}` 或 `"Electricity"`。能量以 MW 计，其他流按每秒计。单位标签不会进行量纲推导。导入时检查结构，绑定实际工厂时还要验证原型、地点和外供来源。尝试引用不存在的输入会得到诊断。

[SE 示例](se-script-inputs.json) 合并五种需要主动声明的外供。它适合评估对脚本投料的依赖，不能推断事件概率、星球、飞行时间或库存。新指标可以作为硬约束、软约束或前沿坐标轴。没有可靠快速定价的组合会走完整模型，可能更耗内存。若结果提示插件组合未穷举，求解结果仅覆盖实际生成的候选。

注意区分自定义指标 `se:script-deliveries` 与内置只读分析 `se:script-delivery-breakdown`。前者跟随所保存的公式。后者始终按随程序安装的五种普通品质物品，等权汇总各地点的实际外购。改动自定义权重不会改写这份原始数量。

MCP 的 `analyze_factory` 及相应预算编辑消息也可嵌入 `{"linear": ...}`，其中值就是上述定义。完整请求和撤销、重做对照见 [MCP 集成测试](../../crates/metatorio-factorio-host/src/mcp/auto_plan_assets_tests.rs)。外部生产目录也能通过 [MCP](../../docs/mcp-design.md)、独立 CLI 和两套界面读取与求解。
