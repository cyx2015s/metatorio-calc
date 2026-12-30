# Factorithm 的蓝图和实机对照

> 这份对照记录使用[退役前的生成器和输入](Metatorio-2.0-Blueprint.md)。实测结果仅适用于当时的版本。

本次研究使用 [Factorithm v0.2.0-beta.4](https://github.com/komonad/factorithm/tree/2d8d068ebdc5e810cb15082ebe178ff77bd5182d)。它在[联合规划器说明](https://github.com/komonad/factorithm/blob/2d8d068ebdc5e810cb15082ebe178ff77bd5182d/docs/network.md#L64)里引用了 Metatorio 的[多地生产模型](universe-factory.md)。那段引用讨论“地表和物料”共同确定一条守恒约束，运输同时改变两地的收支。下文另行考察它的实体布局和验证方法。

## 先复现公开成品

从[在线示例](https://factorithm.pages.dev/)取得含蓝图字符串和既有测量摘要的 JSON。使用上述提交编译的 CLI 在 Factorio 2.1.25、Space Age、Editor Extensions 2.6.1 和 flib 0.17.2 的隔离目录里运行 `validate --native`。逐份对照 CLI 实测和网站摘要里的 `blueprint_sha256`。三份哈希均一致，放置和插件安装均无错误。表中的尺寸取自示例的工厂边界，实体数包含测试设施。出口按每秒需求收货，原料充足。

| 原始示例 | 工厂尺寸 | 复活实体 | 安装插件 | 预热 / 观察（秒） | 实际收货 |
| --- | ---: | ---: | ---: | ---: | --- |
| [二级组装机绿板](https://factorithm.pages.dev/examples/green-circuits.json) | 38 × 12 | 189 | 40 | 360 / 180 | 1,800 件，每秒 10 件 |
| [雷神星废料制电磁科技包](https://factorithm.pages.dev/examples/fulgora-scrap.json) | 165 × 134 | 8,172 | 2,217 | 1,800 / 600 | 两个出口各 144,000 件，每秒合计 480 件 |
| [传说品质六瓶](https://factorithm.pages.dev/examples/science-legendary.json) | 255 × 59 | 5,785 | 1,722 | 1,800 / 600 | 六个出口合计 864,000 件，每种每秒 240 件 |

废料厂尤其值得看。它把 18 条废料带和 1 个重油入口放在边界，只有 2 条成品带出厂。计划废料流量 4,217.94/s，测量期实际消耗 2,550,252 份，平均 4,250.42/s。实机记录到 70 台固定配方回收机，另有 256 台混合回收机全部参与了加工。计划的 11 种待回收余料没有外置专用出口。记录期内回收库存从 5,932 增至 6,157，因此不能据此断言它能无限期无积压运行。

它与 S06 的剩余物处置合同不同。后者要求把计划以外的物品送到可观测的外部接口。两座工厂的增产研究、设备品质和吞吐量也不同。六瓶示例从外部接收熔融铁和熔融铜，H07 从矿石起步。以上成品只验证了各自声明的交付能力，未纳入同条件占地排名。

## 等配置的 32 组需求

从[原版布局矩阵](https://github.com/cyx2015s/metatorio-calc/blob/037f7fc96f998c8e1b9b466b14f345dabe5be878/docs/blueprint-vanilla-floorplan-matrix.json)导出每组已求解的目标、外部原料和配方。以 Factorithm 的 [green-circuits 配置](https://github.com/komonad/factorithm/blob/2d8d068ebdc5e810cb15082ebe178ff77bd5182d/examples/green-circuits.json)为起点，把每秒目标乘 60 填入 `per_min`，指定同一批原料和机器。两侧均为普通品质组装机 2、无插件、无信标、蓝带、快速和加长机械臂、中型电线杆。使用 `objective=area`、`minimum_input_belts=true`、`seed=49`、`attempts=11`。这轮对照取 `generate` 的首选成品，不用实测反馈反选。

从导出的实体核对配方集合、设备及供需。两边共 137 个物品带口，外加 3 个流体口。有 20 组各配方的机器台数不同，另列统计。对齐接口时按实体与接口表之间的整体坐标偏移匹配全部测试设备，并逐一核对输入过滤器。只替换 Editor Extensions 的源、汇和电源，逐实体断言保留的生产部分未变。面积按所有生产实体的最小外接矩形重算，包括分流、汇流、供电和控制电路。外部沙盒设施不计入。

### 同一验证器，所有成品持续排空

地图种子 42。使用 Metatorio 的验证模组，满带供料，预填上限 180 秒，预热 1,080 秒。观察两个连续 600 秒的窗口，每个目标分别要求至少 95% 实收，检查错误物品、供电和连接。面积只合计双方均通过的同一批需求。

| 分组 | Factorithm 通过 | Metatorio 通过 | 配对数 | Factorithm 格数 | Metatorio 格数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 逐配方台数相同 | 10/12 | 12/12 | 10 | 3,676 | 1,599 |
| 台数不同 | 20/20 | 20/20 | 20 | 11,934 | 4,334 |
| 合计 | 30/32 | 32/32 | 30 | 15,610 | 5,933 |

FP15 的抽水泵第二窗口约 0.502/s，目标 0.25/s，地下管道只有 0.300/s，目标 0.400/s。FP16 的常量运算器约 0.272/s，目标 0.100/s，算术运算器约 0.110/s，目标 0.200/s。两个例子都出现了其他成品超额取走共享原料的现象。

### 同一份 Factorithm 蓝图，出口按需取货

另行用原生 `measure --warmup 1080 --seconds 1200 --period auto` 运行上述 32 张原始成品，逐张核对哈希。全部 32 组通过交付检查，完整验收通过 29 组。FP08、FP23、FP24 分别有一个测点报告 `meter not straight express-transport-belt`。对这三组另跑带实机反馈的 `generate --verify`，仍然出现相同测点错误。FP15 和 FP16 在 20 秒、10 秒结算周期下通过完整验收。两轮都没有给原料设定额外限流。

两种取货方式对工厂的要求不同。若下游能按比例取货，成品堵转可以自动调节上游负载。若希望玩家同时用掉任意比例的成品，稀缺中间件的分配就需要由蓝图本身保证。上表只覆盖小规模普通组装机，无法推断带塔、混合回收或不同 Mod 中谁更紧凑。

## 影响内核设计的发现

- [物料分配](https://github.com/komonad/factorithm/blob/2d8d068ebdc5e810cb15082ebe178ff77bd5182d/docs/production.md#L114)按位置把相邻供料端交给连续的一组用料端。Metatorio 在自己的流量区间上实现动态规划，将其他原料的切点投影进来，同时尝试整台机器对应的边界。每个候选阶段都受物理带宽限制。
- [塔位和布线](https://github.com/komonad/factorithm/blob/2d8d068ebdc5e810cb15082ebe178ff77bd5182d/docs/architecture.md#L16)会争用同一片空地。对有非线性塔效的 Mod，仅凭平均塔数无法判定等效。优先保留接收者的信标原型、品质、插件和数量。变更这些条件时，至少需要重算每台的有效工序速率、单位产物收支和共用通道负荷。
- [库存与混合回收](https://github.com/komonad/factorithm/blob/2d8d068ebdc5e810cb15082ebe178ff77bd5182d/docs/production.md#L116)把缓存、入料保护和余料去向一起处理。对本项目，若规划里仍要求余料外送，布局器不能把它擅自销毁来减少端口。允许内部处置需要先把消耗、返料和所需机器列入物料平衡。
