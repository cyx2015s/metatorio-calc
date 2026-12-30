# FCC 的布局与副产物实测

> 这份对照记录使用[退役前的生成器和输入](Metatorio-2.0-Blueprint.md)。实测结果仅适用于当时的版本。

本次对照固定在 [FCC 3bdd546](https://github.com/EZ4Chen/FCC/tree/3bdd54674c3fff0c044285ee2a8521e22d2fe89c)。希望分开回答两个问题。给定同一批机器，紧排能省多少地？如果多种成品可以各自自由出厂，余料外排和内部消耗还能否同时达标？

## 从求解结果到游戏

1. 用 [普通组装机矩阵](https://github.com/cyx2015s/metatorio-calc/blob/037f7fc96f998c8e1b9b466b14f345dabe5be878/docs/blueprint-vanilla-floorplan-matrix.json) 和 [SE 物料网络矩阵](https://github.com/cyx2015s/metatorio-calc/blob/037f7fc96f998c8e1b9b466b14f345dabe5be878/docs/blueprint-se-network-matrix.json) 独立求解工厂。保留每种机器、配方、台数、每秒加工次数、输入和输出毛流量、外供、目标及溢流。转入 FCC 的 `production.v1`，逐项核对收支。随机产物保留概率和数量变化。只比较常规品质、无插件、无流体且两边都能使用的机器。SE 另从相同模组集采集设备参数。
2. 从 C++ 调用 `Compiler::prepare` 和 `Compiler::compile`，用 `verify` 回放设计。设备固定，采用蓝带、中型电线杆、快速和加长机械臂，交付选传送带。用原始蓝图上所有实体的实际碰撞占格取外接矩形。包含接口、分流、汇流、电线杆和电路，排除后加的实机测试设施。
3. 在 Factorio 2.1.25 中只向原蓝图的外部端口接测试设施。外供充足，先关闭生产设备，等待外供带阻塞或预填超时，再启用全部设备。预热 1,080 秒，连续观察两段 600 秒。每种目标每段实际收货达到计划的 95% 才通过。设备复活、供电、地下带配对和出口污染也要通过检查。出口各自取货，不给任何成品设消费上限。测试不会根据产量改写原蓝图。

## 先校准普通配方

FP 系列中有 29 组符合上述条件。两边逐组核对了机器和配方多重集。表中的格数、实体和物品接口均为这 29 组的总和。

| 布局 | 实机通过 | 占地 | 实体 | 物品接口 |
| --- | ---: | ---: | ---: | ---: |
| FCC 默认预算，开启配额 | 29/29 | 8,881 | 4,287 | 125 |
| FCC 加大预算，开启配额 | 29/29 | 8,386 | 4,083 | 125 |
| Metatorio 紧排 | 29/29 | 5,478 | 2,454 | 125 |

FCC 的 `islands / rounds / samples / passes` 分别设为 `2 / 1 / 2 / 32` 和 `6 / 6 / 6 / 96`，均用 2 个工作线程、种子 0，开启反馈和自动形状。紧排在每一组都比两份 FCC 成品小。默认预算下关闭配额另跑一次，只有 15/29 通过。这一步对照直接影响了后面的测试设计。

## 方形限制与多产物

FCC 的[输入契约](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/model/contract.cpp#L32-L34)要求边长为 2 到 7 的正方形。14 组含 4×2 回收机的本体输入都在编译前被拒绝。[快照规划入口](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/planner/planner.cpp#L249-L251)也单独排除了回收机。保持原机器形状和直落机制，这 14 组没有可以拿来测产量的 FCC 蓝图。

改选 SE 0.7.64 的 7×7 粉碎机等设备，取 SN01–11、SN14、SN15、SN17、SN18、SN20–22。机器可以通过形状检查，产物仍然需要去往多种下游或出口。分母包含编译失败。

| 布局 | 生成 | 实机通过 | 其中有额外余料出口的 15 组通过 |
| --- | ---: | ---: | ---: |
| FCC 自由生产 | 17/18 | 7/18 | 5/15 |
| FCC 开启配额 | 16/18 | 3/18 | 3/15 |
| Metatorio 紧排 | 18/18 | 15/18 | 12/15 |

SN03 在两种设置下都由 FCC 的[实体网络检查](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/routing/flow.hpp#L134)报告 `material imbalance`。从输入的加工次数和端口流量单独重算，物料守恒的最大残差小于 10⁻¹⁵/s。这两次没有可导入的蓝图。SN09 只在配额打开时编译失败，触发了[电炉限产限制](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/routing/controls.hpp#L68)。

另对余料子集单独尝试 FCC 的 `surplus_output = top-right`，关闭配额，生成 15 份，通过 3 份。以 SN01 的马达为例，需求 0.10/s。自由生产时两段实收均为零，配额打开后两段都为 0.09/s。紧排交付 0.112 和 0.113/s。短窗口中紧排未过的是 SN08、SN11 和 SN20，后续长窗口的成绩不回填到这张表。

这些数据仅适用于所列配方、设备、出口取货方式和测试时长。同一个系统要同时处理内部需求、额外出口和随机产物，单纯打开或关闭限产都不足以保证每个出口的实收。对高价值、小批量中间件，少量滞留就可能改变整个观察窗口的结果。

## 对内核有用的经验

- [布线失败反馈](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/search/fit.hpp)能追溯到占用线路的端点。位置、机器朝向和运输路径需要联合调整。紧排保留独立的逐台摆放搜索和按吞吐量组合机组的搜索，两者使用同一套边界检查。
- [双排共享收集带](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/placement/paired_rows.hpp)适合重复工序。给每台机器都保留一圈空地会浪费本可用的接触面。通过一侧或两侧卸料、机器间直插和穿越局部障碍的地下带，也能把接触面留给供电及管口。
- [逐机加工计数](https://github.com/EZ4Chen/FCC/blob/3bdd54674c3fff0c044285ee2a8521e22d2fe89c/src/compiler/routing/controls.hpp)与实际转移件数有不同的语义。Metatorio 对竞争支路可以直接数经过带格或机械臂的物品，尤其适合单次产量不固定的配方。配额、接收端缓冲和实际收货要分开记录。
