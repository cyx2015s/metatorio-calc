# 不改 Rust 代码，试用扩展

| 想做的事 | 打开什么文件 | 去哪里用 |
| --- | --- | --- |
| 给 Factorio 增加脚本设备、工作点、编辑和规划 | [Lua 分拣机](sorter/README.md) | 用合成目录验证默认地点和显式地点，不需要游戏安装 |
| 给原生泵增加多种筛分工艺并在选择时绑定地格 | [Lua 水泵筛分](intakes/README.md) | 同一设备与品质复用不同地格、供电、报价、双向推荐和自动规划 |
| 用 Lua 声明仓库、同品搬运和分区收货 | [地面发货与轨道分发](se-logistics/README.md) | 比较完整枚举和列生成，核对跨站报价、设备上限和分区订单 |
| 替换内置轨道运输并核对整件载重和费用 | [按件运输](parcel/README.md) | 让 Lua 声明两条路线，用同一订单比较内置和脚本实现 |
| 从已解方案核对本地和跨星球的外供集中度 | [Lua 检查器](se-exposure.lua)和[样例工程](purchases/) | 按[检查器指南](../../docs/lua-inspectors.md)用桌面、MCP 或离线命令运行 |
| 从游戏中采集某势力的最终选择 | [Factorio 2.1 伴随 Mod](factorio-bridge/) | 由明确列出的提供者在同一游戏刻导出，交给规则副本入口 |
| 组合单选、数值、单位和上下限 | [炼油调参实验](refinery-lab/) | 用原型样例比较方案，桌面、命令行和 MCP 共享校验与重放 |
| 让一个存档改变指定配方和设备基础效果 | [炼油规则](oil-profile.json) | 按[规则副本指南](../../docs/factorio-profiles.md)导入对应的原始数据 |
| 给已有 Factorio 工厂添加指标、预算或前沿坐标轴 | [熔炉占地](furnace-area.json) 或 [SE 脚本产物外供](se-script-inputs.json) | 工厂「帕累托前沿 → 预算与精度 → 导入线性指标」 |

只应安装已审查的可信脚本。示例命令从仓库根目录运行。扩展作者可继续读[开发指南](../../docs/extension-development.md)。

## 给 Factorio 工厂添加一个预算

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
