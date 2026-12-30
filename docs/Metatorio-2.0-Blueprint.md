# Factorio 蓝图生成器已退役

2026-12-30 起，2.0 实验分支不再提供普通工厂的蓝图导出。原有的工厂、机制、模块、目标和规则副本继续按工程格式加载。移除的内容包括 `metatorio-blueprint`、`metatorio-blueprint-plugin`、对应构建特性、命令、桌面界面、布局专用原型表和验算程序。没有更改玩家的游戏、蓝图库或工程文件。

旧版实现和验证资料留在 [037f7fc9](https://github.com/cyx2015s/metatorio-calc/blob/037f7fc96f998c8e1b9b466b14f345dabe5be878/docs/Metatorio-2.0-Blueprint.md)。要复查当时的算法，可以用 `git show 037f7fc9:docs/blueprint-verification.md` 查阅说明，或者在独立目录检出该提交。不要在当前工作区执行旧版的构建指令。

## 为什么停在这里

一份连续解只确定活动负荷与资源交换。下面三件事需要不同的证据。

- 催化剂在同一设备上进出相等时，净运输量可以为零。机器还需要初始库存，设备端口也可能始终有吞吐。把净流量直接当成进料器需求，会丢失这两个事实。
- 发电、采矿、库存变质、脚本活动未必具有配方、加工周期或可放置的建筑。即使两种活动都加工物品，连续用量的单位也可能分别是台数和库存件数。
- 买入、开放输入、处置、剩余和交付各有含义。温度转换经过净额为零的中间温级，也需要追踪实际转移。先把这些记录合并，再从配方名、显示字符串或某种固定布局反推，信息已经不足。

因此不保留等待新实现的空服务、开关或模拟成功的按钮。后续可从具体建造任务出发，先提出可实测的物理要求，再选择设备、布局算法和编码方式。多种布局可以满足同一需求。没有实际试验时，不声明运输能力、热稳态、启动条件或整数设备可行。

## 目前可复用的证据

| 工作 | 入口 | 能验证的范围 |
|---|---|---|
| 生产端口 | [活动展开](../crates/metatorio-core/src/expand.rs) | 每单位负荷的进出毛流及能源侧端口，与净列有共同的展开来源 |
| 工厂边界 | [结算](../crates/metatorio-runtime/src/boundary.rs)与[交付](../crates/metatorio-runtime/src/delivery.rs) | 同一个 World 的活动身份、订单、交易和温度转换 |
| 物流估算 | [物料网络](../crates/metatorio-factorio-network/src/materials.rs) | 不同活动之间需要传递的净物流。分区的权重是估算策略 |
| 实际生产 | [Py 三条线](Metatorio-2.0-Py-TURD.md) | 在隔离地图直接建造、供能和投料，观测消耗和成品，不依赖布局器 |
| 独立布局服务 | [Foundry 示例](../crates/metatorio-foundry-layout/README.md) | 独立游戏能选择和替换自己的规划器，不提供 Factorio 导出 |

[Factorithm](blueprint-factorithm-study.md) 和 [FCC](blueprint-fcc-study.md) 的实测保留为历史参照。它们的数据不能证明新模型的正确性。
