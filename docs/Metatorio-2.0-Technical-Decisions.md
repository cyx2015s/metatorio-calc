# Metatorio 2.0 技术决策报告

## 当前实施结论 · 2027-01-01

本次收尾的取舍与待办见[下一轮如何重构](Metatorio-2.0-TODO.md#下一轮如何重构)。先检查第三方增加一个工作模式后，哪些既有模块仍须同时修改。

- **领域数据与执行分离。** [模型](../crates/metatorio-factorio-model/src/frame.rs)和[求解引擎](../crates/metatorio-factorio-engine/src/planning.rs)可独立使用。设置继承、World 查询、文件迁移和编辑归入项目层。运行时协调安装与异步发布。没有额外的 schema crate。
- **公共循环只核对数学契约。** [搜索域](../crates/metatorio-factorio-engine/src/column_gen/auction.rs)在引擎内部描述计量、报价和覆盖，候选身份留给各域。前向提示只影响首批提案。没有完整支持图时不做相应的硬裁剪和缺失供给断言。空的部分搜索仍然不完整。该内部接口没有作为外部插件 ABI 发布。
- **工艺、地点与产率独立。** [同一台泵的多种运行模式](../example/extensions/intakes/README.md)通过相同的工艺声明和绑定路径接入。地格、工程连接和跟温端口可同时参与。原生泵保留设备功率与品质计算。行内选择器由[编辑描述](../crates/metatorio-factorio-project/src/editor.rs)驱动，[前端](../metatorio-app/src/lib/ui/MechanicEditor.svelte)不根据流量或设备名猜测角色。
- **验证改为观察业务结果。** [冻结订单](../crates/metatorio-factorio-engine/tests/frozen)保留独立的成本、热量、预算与高槽位混插反例。[项目交换](../crates/metatorio-factorio-project/tests/exchange)检查原子编辑和文件契约，[会话](../crates/metatorio-runtime/tests/session)检查发布与撤销。本轮迁移时，定价夹具漏装 `factorio/plan`，调用在进入预算检查前就失败。复用完整的测试装配后，原错误分类通过。当前仅做定向验证，以下历史性能数据未重测。

上一阶段的[从 ECS 身份到候选定价](Metatorio-2.0-Families.md) 记录了统一生产表、端口结算、驳运扩展、删列反例和性能边界。新增有限工作点优先声明实际安装条件、参数和物理端口。求解时只使用已冻结数据。上一阶段实机对照和失败实验见[沿用户操作复查架构](Metatorio-2.0-Audit.md)。前两阶段记录见[从游戏接入到物理交付](Metatorio-2.0-Components.md)与[游戏、文档和数学内核](Metatorio-2.0-Architecture.md)。本文下半保留 12 月 25 日讨论时的候选方案，方便比较哪些设想落地、哪些被推翻。

| 问题 | 现在的决定 | 可直接核对的证据 |
| --- | --- | --- |
| 一个独立游戏应依赖什么 | 游戏拥有原生数据与解释。应用选择游戏再选择工具。工具开关只作用于已装游戏 | [游戏接入和精简程序](Metatorio-2.0-Games.md)、[构建边界](../scripts/check-architecture.py)、[Factorio 游戏包](../crates/metatorio-factorio) |
| ECS 用到哪里 | 保留 CECS 的 World 和 App。工程 World 是编辑与历史的权威，安装目录共享只读组件，求解消费冻结的紧凑列 | [World 迁移](Metatorio-2.0-World.md)、[文件能力](project-files.md)、[作用域](settings-scopes.md) |
| 两套求解器如何收口 | 统一阶段控制、原始矩阵校验与分析。保留有限活动编译和动态交易平衡两种建模入口。DSP 复用生产交付 | [定价协议](Metatorio-2.0-Pricing.md)、[主问题](../crates/metatorio-solver/src/master/driver.rs)、[原版 DSP](Metatorio-2.0-DSP.md) |
| 增加一种机制 | 旧 `Mechanic` 仅解码旧形状。内置角色组合绑定物理运算，有限工作点由作者定义，界面从角色和作者筛选项生成。内生连续物理仍可能要加原生代码 | [独立电镀设备与报价](../example/extensions/plating/README.md)、[脚本分拣机](../example/extensions/sorter)、[地格限制](../example/extensions/shore)、[共享进料](../crates/metatorio-dsp-logistics/examples/feeder) |
| 能否靠分页或列生成免掉枚举 | 有限工作点安装时仍需完整声明。编辑、检索与选列共享身份，延迟构造入选列。报价插件可以先试偏好，宣告无改善前仍要覆盖其余候选 | [57,344 个设置的内存与列数对照](Metatorio-2.0-Audit.md)、[两种作用域的独立核算](../crates/metatorio-runtime/tests/process_pricing.rs) |
| 哪些分析能跨游戏 | 原型关系、解后网络和经济对偶分别采用适合的信息。保留原生名称、键、版本和单位，不能靠格式化名称反解 | [目录](../crates/metatorio-browser)、[网络](../crates/metatorio-network)、[边际](../crates/metatorio-insights)、[准入传播](../crates/metatorio-reachability) |
| 应校验哪些条件 | 游戏负责原型是否合法。计算器负责原型转换的保真、可组合性、选择及工程契约。只在启动图合并相同前提，物理选择仍逐项保留 | [实机边界与启动图对照](Metatorio-2.0-Audit.md)、[太阳能配平](solar-and-lightning.md) |
| 能交付哪些事实 | 解必须绑定到同一个 World。保留活动、毛流、分派和交易结算，移除旧 Factorio 蓝图生成器。Foundry 的独立布局不受影响 | [退役范围与复查入口](Metatorio-2.0-Blueprint.md)、[解的来源](../crates/metatorio-runtime/src/delivery.rs)、[Foundry 独立布局](../crates/metatorio-foundry-layout) |
| 第三方能否不写界面就获得编辑与反馈 | DSP 和 Foundry 通过独立工作表提供行、选项和求解预设。宿主先发布编辑再求解，近似须先同意。复杂面板、跨行草稿和完整存档体验仍未齐平 | [第三方接入](Metatorio-2.0-Games.md)、[桌面实测及宏观复审](Metatorio-2.0-Audit.md)、[DSP 快速上手](Metatorio-2.0-DSP.md) |
| 是否立即更换 GUI | 保留 Svelte 工作区和原生对照。共用文档、工作表和求解回执，下一步先统一重复的会话控制与草稿状态。真实输入体验尚需对照 | [实际 WebView2 操作](typed-ipc.md)、[原生编辑器](native-editor.md)、[MCP](mcp-design.md) |

**本次试用改变了后续优先级。** 铁块校准订单只有一个铁矿位置，直接改成铜块没有原料。原版新建订单在六矿、水、油和两项明确的余量许可下，175 种物品中 146 种可从默认来源规划。未把另外 29 种物品设为默认外购。新增功能的首要准入条件是普通用户能完成选择、看见缺口、明确修改假设和复核结果。构建隔离与求解测试不能替代这一步。

**明确的兼容性决策。** 读取已经发布的数字格式 1、2、缺版本的现代旧工程及更早的 egui 工程。数字 3 至 9 是未发布的实验形状，拒绝导入。新工程按实际使用的语义声明能力。存档能读不代表能无警告覆盖。正吞吐费、重复项与零系数的处理见[迁移规则](project-files.md)。

**复核时优先看真实工程的差额。** 28 目标样例的总成本升高约 0.28%。列生成与枚举一致仍不足以解释差额。在目录副本恢复假设的流体出口后，313 项设备负荷与旧枚举逐项吻合，剩余差额正好等于海泵占地修正。另一个双预算端点的旧功率上限已不足，原始数值失败原因仍需分离。完整步骤及适用范围见[实测与反例](Metatorio-2.0-Components.md)。未完成的工作以[待办](Metatorio-2.0-TODO.md)为准。

---

## 早期研究材料

**切向量化工具 · 架构评审草案 0.1 · 2026-12-25**

本文记录建议、取舍与验证方法。版本号用于表达依赖顺序，尚未排期。文中的接口名均为候选设计，现有源码另附链接。

## 01　决策摘要

**建议批准第一步实验，暂缓全面重写。** 用一个真实的第三方生产机制检验扩展边界，同时确保 Factorio 的品质、温度、跨星球运输、严格输入白名单和精确求解能力不退化。

| 决策 | 建议状态 | 何时重新评估 |
|---|---|---|
| D1　跨游戏支持 | 开放第三方适配，官方先维护 Factorio。共享数学求解和文档基础设施，各游戏拥有原生规则 | 第二个游戏能独立完成导入、编辑、求解与解释后 |
| D2　插件架构 | 先试用 CECS 的 `ecs-app`，从只读分析工具切入 | 插件无法独立测试，或需要反向依赖宿主时 |
| D3　数据组织 | 保留原型仓储与紧凑求解数组。仅在编辑层比较组件表和 CECS World | 同一温度编辑功能完成两版实现后 |
| D4　GUI | 继续交付 Tauri + Svelte，先简化命令和同步，再用 egui 做同任务对照 | 实测能区分通信、渲染和领域逻辑成本后 |
| D5　兼容性 | 先支持随应用编译的 Rust 插件。暂不承诺稳定二进制 ABI、动态脚本或任意第三方 UI | 明确分发者、信任边界及版本兼容责任后 |

**2.0 的验收问题**　第三方能否只新增自己的 crate、数据与组合入口，完成一个带专属资源、专属编辑器和独立导出格式的游戏适配？验收时检查它是否还需要改 Factorio 分支、求解器或宿主中的游戏名称判断。每一处必须修改的地方都要给出理由。

## 02　Minecraft Fork 给出的证据

审计基线为 [共同祖先 v1.7.0](https://github.com/2390616704/metatorio-calc/commit/ae1ad7c61d41920f38f060e39aecfcb765112d0e)、[Fork 终点](https://github.com/2390616704/metatorio-calc/commit/80d7e6287ee00008b8f030eb640324aa587bae11)、[Metatorio 主线](https://github.com/cyx2015s/metatorio-calc/commit/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2) 与 [CECS](https://github.com/cyx2015s/cecs/commit/6edf3242cf66b40067b42125ddaab82d1b3bcced)。[固定范围的 40 个提交](https://github.com/2390616704/metatorio-calc/compare/ae1ad7c61d41920f38f060e39aecfcb765112d0e...80d7e6287ee00008b8f030eb640324aa587bae11) 涉及 75 个文件，新增 17,947 行、删除 347 行，包含生成代码和测试夹具。

**证据范围**　沿用前次逐提交静态审计、关键路径对照和坐标复算。本报告未运行 Rust 测试、Minecraft 伴随 Mod 或 GUI 基准。下文将源码事实、可构造的失败场景与待实测结果分开。旧夹具只用于检验接口允许的数据，不能代表用户当前整合包。

### 2.1　这个 Fork 已经验证了什么

作者通过只读游戏目录和手动覆盖层合成 Factorio 原型，复用现有枚举、列生成与二维布局，最后导出 Minecraft 结构 NBT。分叉版本的 `column_gen.rs` 有 578 行增删，归一化比对后未发现新的定价逻辑。核心贡献集中在数据导入、交互、设备映射和导出。它给出了一个真实的第二种需求，也给出了检验抽象是否丢失信息的样本。

最值得保留的经验有三项。

1. [自动目录和手动覆盖](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/docs/custom-content.md)让用户能修正个别条目。主线宜把覆盖绑定到工程与数据版本，记录覆盖前的源值，刷新时报告冲突。
2. [传送带控制转换](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-minecraft/src/export.rs#L668-L784)把特定读带器、红线与闸门组合还原为控制意图。主线可以从一开始保存“限制在途量”的语义，再分别生成电路、模拟器输入或 NBT。
3. [初装工具求交](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-minecraft/src/export.rs#L1269-L1299)区分共享设备与逐次用料。它为切配方和冷启动问题提供了具体样本，尚不足以证明完整时序可行。

### 2.2　把问题转成回归用例

| 编号 | 证据和可观察后果 | 主线应加入的验收用例 |
|---|---|---|
| F1　持续成本丢失 | [模型](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/src/model.rs#L154-L212)记录燃料、FE、应力和磨损，[覆盖层](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/src/overlay.rs#L197-L243)将自定义机器设为零功耗，未把这些额外消耗自动编入列 | 未提供热源时，要求加热的路线应不可选，或明确报告模型不支持。不得默认为免费 |
| F2　替代机器越权 | [编辑验证](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/src/validate.rs#L249-L288)检查首选机器的热等级和端口数量，[候选选择](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-runtime/src/auto_plan.rs#L369-L384)只有较少条件。[导出白名单](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-minecraft/src/export.rs#L1226-L1247)对已知自定义配方放行 | 同类 A 可加热，B 快十倍但不能加热。手选、自动规划、重载、导出均应拒绝 B |
| F3　可达性依赖调用顺序 | [直接查询](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-runtime/src/solve.rs#L421-L440)和[快照](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-runtime/src/solve.rs#L707-L726)共享缓存，只有后者并入额外根。[根收集](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-shell/src/app.rs#L432-L467)还遍历禁用配方的输入输出 | 关闭全可达，交换“最佳插件”和规划的顺序，再禁用、刷新、切换工程。可达集合应与冷启动一致。可达与允许外供分别断言 |
| F4　目标面积漂移 | [成本](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-core/src/expand.rs#L144-L175)读取原始碰撞箱，[布局](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-blueprint/src/fluid_ports.rs#L180-L216)将石炉、钢炉和炼油厂改为 3×3。原面积分别为 4、4、25，目标占地均为 9 | 在同一设备配置下比较 LP 面积、预览、布局与导出格数。若采用估值成本，单独命名并展示差额 |
| F5　端口几何错误 | [端口生成](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/src/overlay.rs#L154-L195)两轴共用最大边长，且所有非首个输出使用同一坐标。[外管换算](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-blueprint/src/fluid_ports.rs#L904-L933)后可直接复算 | 5×3、3×2、三输出、四个朝向及镜像做参数化测试。外管必须邻接边界，不可共享的端口不得重叠 |
| F6　身份与规则混合 | [替换输入](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-shell/src/game_catalog.rs#L262-L322)允许修改单条配方内全部同名输入，未校验游戏 Tag。[导出](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-minecraft/src/export.rs#L1265-L1267)按 `@` 拆解配方身份 | 原生替代项与沙盒改规则分开标记。保存源配方、机器、变体和序列步骤，往返后逐项校验 |
| F7　导出成功仍可能断线 | [导出入口](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/metatorio-app/src/lib/ui/BlueprintModal.svelte#L204-L215)未强制目标占地预设。[方块检查](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-minecraft/src/export.rs#L1900-L1925)能发现重叠，无法单独证明端口连接 | 设备缩小时即使无碰撞，也要重验臂端、物流方向、管网和控制引用。发生目标配置变化时要求重新布局 |

**两个可手算的基准。** [黄铜夹具](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/tests/fixtures/custom-content.legacy.json#L2253)每次产出 2 锭，加热 300 tick。[作者的平均燃料测试](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/tests/custom_content.rs#L488-L507)用每煤 1,600 tick。按这套假设，100 锭/秒需要 50 × 300 / 1,600 = **9.375 煤/秒**。这验证导入规则是否贯穿求解，不代表实机燃烧器一定按此消耗。

取[旧 IE 炼油厂](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/tests/fixtures/custom-content.legacy.json#L2112-L2130)左上格为 (0,0)，朝北时两个输入应在 (0,−1)、(4,−1)，按现有公式却位于 (0,−2)、(4,−2)。输出从 (0,3) 移到 (0,4)。另造一个 3×3 三输出样本，后两个出口都落在 (2,3)。默认设备统一成正方形会掩盖前一类错误。

### 2.3　反向移植清单

- **优先独立交付**　[建议列表显示配方输入输出](https://github.com/2390616704/metatorio-calc/commit/1f3195c)、[大目录分页](https://github.com/2390616704/metatorio-calc/commit/acf1b48)、[最近配方](https://github.com/2390616704/metatorio-calc/commit/54005fb)。详情按可见行批量查询，缓存键包含目录版本。翻到第二页后按 Enter 必须选中当前页候选。最近记录沿用主线的上下文隔离。
- **保留思路，重新实现**　覆盖层、数据源指纹、控制意图、一次性工具和材料清单。它们需要和工程历史、求解版本、目标游戏能力一起设计。
- **不直接合并**　全局强制可达、伪造零能耗原型、名称硬编码的占地覆盖、字符串拆解身份。不要把格式化噪声带回主线。

## 03　跨游戏的边界应当落在哪里

若所有游戏都经过 Factorio 原型，MC 的热等级必须找到一个勉强对应的字段。若把所有游戏的规则放进同一个 Recipe，新增一种机制就可能迫使所有消费方处理更多可选字段。[FactorioLab 的 Recipe](https://github.com/factoriolab/factoriolab/blob/main/src/data/schema/recipe.ts)和 [Machine](https://github.com/factoriolab/factoriolab/blob/main/src/data/schema/machine.ts)展示了这种维护压力。仅凭字段结构无法判定它有具体计算错误。

**建议共享优化问题的表达，保留每个游戏自己的解释权。** 对稳态线性问题，共享求解器接收列成本、稀疏系数、行上下界与变量界。游戏负责定义资源身份、合法配置、适用假设及如何从解还原设备。需要时序或整数决策的部分另行声明。

| 层次 | 权威数据与职责 | 不应承担 |
|---|---|---|
| 游戏适配器 | 原生目录、带单位的资源、规则、合法操作、设备几何 | 推测另一游戏的领域语义 |
| 工程文档 | 稳定对象身份、输入白名单、用户选择、局部覆盖和规则版本 | 保存运行时指针、临时求解列号 |
| 编译与规划 | 对不可变快照做验证、展开、定价、剪枝，输出来源索引 | 从 UI 文案或拼接字符串还原身份 |
| 数学后端 | 解优化问题并报告数值状态、目标值和对偶信息 | 替游戏决定忽略哪些约束 |
| 结果与建造 | 回译原生配置、估算建设与启动库存、布局、导出和验证 | 将可求解直接解释成可建造 |

**示例合同。** 同一个黄铜活动保留锭的变体、热等级、机器、燃料策略和端口朝向。适配器先排除不能加热的机器，再生成铜、锌、黄铜和燃料系数。应力按所属网络建立容量约束。一个安装后可复用的工具计入初装清单。若工具数量限制可同时部署的设备，就要显式建模设备数量与活动的关联，或把“安装库存充足”列为假设。禁止把一件工具按每次生产扣除。

**精度分开报告。** 建议为每次计算分别记录模型覆盖、数值求解和建造验证三个状态。例如“按长期期望产量建模 / SoPlex 有理数求解 / 未做逐 tick 验证”。即使数值后端精确，输入近似、遗漏候选或未覆盖的游戏行为仍可能改变结论。严格模式遇到未接受的假设应阻止受影响的操作，并列出受影响对象、缺失规则和可能偏差。允许只计算、不导出。

## 04　CECS 能解决什么，Metatorio 能反过来验证什么

[原型仓储](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-data/src/lib.rs)已有按组件读取的接口。[Mechanic](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-core/src/mechanic.rs#L329) 和 [MechanicAction](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-runtime/src/message.rs#L552-L569) 则按机制种类分派。枚举仍适合表达互斥且需要穷尽检查的规则。温度、燃料、插件、位置等横跨多种机制的能力，才是优先拆分对象。

### 4.1　三个数据生命周期

| 数据 | 首选表示 | 判定依据 |
|---|---|---|
| 数万级原型和目录 | 保留只读 PrototypeStore，按数据版本共享 | 既有 schema 生成、索引和领域推导有直接价值 |
| 用户正在编辑的对象 | 对照两案。A 为原文档加能力访问器，B 为 CECS 组件投影 | 比较新增第五类温度机制的改动面、撤销正确性与复制成本 |
| 百万级候选和定价数据 | 编译为紧凑数组、分组及只读上下文 | 避免每次定价反复查询 World、动态借用和逐列调用插件 |

第一轮实验以文档为唯一写入源，World 可丢弃重建。若以后让 World 成为权威状态，应先证明增量保存、事务撤销、未知组件保留和跨工程复制可行。两者同时可写会制造新的同步问题。

### 4.2　双方可以共用的验证场景

| CECS 设计 | Metatorio 压力场景 | 必须验证的结果 |
|---|---|---|
| [ecs-app 的 Slot 与 try_finish](https://github.com/cyx2015s/cecs/blob/6edf3242cf66b40067b42125ddaab82d1b3bcced/crates/ecs-app/src/lib.rs#L38-L117) | 注册分析工具、编辑器和导出器，GUI 与 headless 使用不同组合 | 安装阶段发现重复独占项、缺依赖、环和未消费槽位。无 GUI 时不安装 UI 插件 |
| [World 的只读视图和实体归属](https://github.com/cyx2015s/cecs/blob/6edf3242cf66b40067b42125ddaab82d1b3bcced/crates/ecs/src/lib.rs) | 复制含引用的工厂、删除、撤销、重开 | 用稳定 MechanicId 关联对象。复制时先分配新 ID 再重映射内部引用，外部引用按策略保留或报错 |
| 组件注册与持久化 | 缺少 Create 插件时打开工程 | 持久化使用命名空间与 schema 版本，TypeId 只在进程内使用。未知数据可保留，依赖其语义的计算必须阻止 |
| [ecs-assets 的宿主发布点](https://github.com/cyx2015s/cecs/blob/6edf3242cf66b40067b42125ddaab82d1b3bcced/crates/ecs-assets/src/lib.rs) | 目录刷新、图标加载、求解与布局异步返回 | 工作线程只读快照，宿主核对输入版本后发布。旧结果不能覆盖新工程，取消不能取代版本校验 |
| 受控编辑和事务 | 批量换机器导致部分配方失效 | 预检整个操作，失败不留半次修改，成功只生成一个撤销步骤。World 的借用安全本身不提供事务 |

优先保留单线程编辑与后台计算的分工。对 CECS 的反馈应以最小复现、可独立运行的测试及基准为主，避免把配方、工程历史或 GUI 依赖放入 ECS 内核。

## 05　插件扩展点与约束

先使用编译期 Rust 插件。组合入口依赖具体插件，插件依赖窄接口。宿主消费槽位并决定何时调用、提供哪些只读数据、允许提交什么结果。实际 Cargo 依赖保持单向。以下是职责清单，首期仅实现有真实消费者的槽位。

| 扩展面 | 首次落地 | 后续按需增加 | 冲突与失败语义 |
|---|---|---|---|
| 数据与文档 | DataSource、Validator | ComponentRegistration、Migration、DependencyProvider | 源 ID 唯一。多项验证累积诊断，迁移失败保留旧档 |
| 活动与数学 | ActivityCompiler | ConstraintProvider、CostProvider、ResourceDefinition | 每种活动有一个主编译器。资源维度和单位必须一致，同一项成本不得重复计入 |
| 自动规划 | CandidateProvider、FeasibilityRule | PricingProvider、ResourceSupport、DominanceRule | 候选逐项满足硬约束。缺少安全剪枝依据时保守保留 |
| 蓝图与物流 | GeometryProvider、BlueprintExporter | PortProvider、LayoutStrategy、ControlCompiler、BlueprintVerifier | 同一目标配置只有一份解析后的几何。缺少导出能力时只禁用相应导出 |
| 编辑与展示 | ComponentEditor、PreviewProvider | InspectorSection、CatalogProvider、PanelProvider、CommandProvider | 默认控件可被指定实现替代，多个预览可合并。UI 通过领域命令写入 |
| 结果分析 | AnalysisProvider | 亏模、帕累托、敏感性、冷启动 | 只读输入。诊断附输入版本和假设，应用建议需另发可撤销的命令 |

### 5.1　组件如何组合成一个合法活动

采用“一个领域编译器负责顺序，组件贡献有类型的输入”的规则。以 Factorio 为例，先解析机器和配方，验证热源与端口，再汇总效果、计算速率、处理生产力与催化剂、展开品质和概率、附加持续消耗与成本。固定的数学顺序在编译器内表达。只有领域允许重排的子步骤才开放有序槽位。

每个编译结果保留来源索引，指向原始配置、目录版本、覆盖项和适用假设。即使两列物料完全相同，也应能解释最终安装哪台机器。只有在成本、约束、允许的下游用途都等价时，才可合并并保留备选来源。

### 5.2　列生成是最难的扩展边界

主线已有[快速配方定价](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-runtime/src/column_gen.rs#L1048)、[通用展开定价](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-runtime/src/column_gen.rs#L1200)和[资源依赖摘要](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/crates/metatorio-runtime/src/column_gen.rs#L1259)。仅让插件增加展开字段，会使快速定价和候选剪枝继续使用旧规则。

- **正确性基线**　小规模有限候选先完整枚举。给定相同对偶向量、阶段目标及惩罚，比较快速定价和完整展开的最小约化成本。允许并列配置不同。另比较主问题的可行性、目标值和守恒残差。
- **新增约束**　添加应力行后，定价必须计算该行的对偶贡献。若专用路径不理解它，整组回退通用展开。资源摘要必须覆盖一切可能的输入输出，缺信息时关闭相关剪枝。
- **性能上限**　回退枚举超预算时，报告搜索未完成及原因。启发式漏搜不构成“没有改善列”的证明。没有完整性依据时不能宣称全局最优。
- **分析边界**　多重最优对偶可能改变单条配方的约化成本。SE 亏模分析先标明所用对偶解，在小例上用强制启用后的目标变化复核。比较时固定投产量、单位和可用技术，避免把某个对偶解的排名解释为唯一排名。

### 5.3　蓝图应保留的独立性

共享物流需求、生产分组、控制意图与工程清单。二维双侧传送带、三维方块面以及其他几何空间由目标适配器分别处理。规划和导出绑定同一目标配置与几何版本。出口改变就使旧布局失效。

验证分四级记录，分别检查数据可编码、几何无冲突、物流与控制可连通、实际吞吐和冷启动成立。不能执行的检查标为未验证。第一项控制意图可选“限制某物品在途量”，用直接生成的电路、导出后的结构和逐 tick 模拟结果互相对照。

## 06　GUI 与 IPC 决策

### 6.1　沿一次编辑定位成本

以设置温度为例。[前端命令](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/metatorio-app/src/lib/runtime/mechanic-commands.ts#L204-L219)先区分流体加热、聚变发电机、普通发电机和锅炉。[宇宙工厂适配](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/metatorio-app/src/lib/runtime/store.svelte.ts#L1505-L1535)还需翻译普通工厂消息。[提交成功后](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/metatorio-app/src/lib/runtime/store.svelte.ts#L455-L474)触发刷新，[快照同步](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/metatorio-app/src/lib/runtime/store.svelte.ts#L382-L401)重新获取文档、复用对象并比较工厂签名。已有[类型生成](https://github.com/cyx2015s/metatorio-calc/blob/3c15e6eb2f2bc643faa4bbb4a3982de995de1dc2/docs/typed-ipc.md)减少了协议漂移，无法消除领域分派和数据传输成本。源码能说明路径复杂，尚不能证明哪一步最慢。

**先做两项跨 GUI 都有用的修改。**

1. 在 Rust 定义带作用域的编辑意图，例如“对指定机制设置目标温度”，后端校验能力、单位、上下限和空值含义。保留旧命令适配器，桌面与 MCP 复用验证和撤销。若同名字段的业务含义不同，应拆成不同命令。
2. 提交返回基础版本、新版本、受影响对象及必要的读模型差量。重复回执跳过，缺版本或乱序时重新取整份快照。先检测往返次数与传输量，再决定哪些路径值得改成增量。保留整份快照作为恢复路径和一致性对照。

### 6.2　三种 UI 扩展深度

| 层级 | 用例 | 插件提供 | 宿主保证 |
|---|---|---|---|
| 通用字段 | 温度、开关、机器选择 | 有类型的值、单位、边界、候选查询和动作 ID | 草稿支持空值与非法中间输入，提交再验证 |
| 专用控件 | 插件槽、品质矩阵、端口布局 | 结构化读模型与允许的命令 | 键盘、焦点、撤销、异步加载一致 |
| 独立面板 | SE 星际运输、Create 应力网络、电路调试 | 随宿主编译的 Svelte 或 Rust 视图 | 只读文档、受控命令与明确的依赖要求 |

声明模型只描述有限控件。遇到图形编辑、拖拽和复杂交互时转到独立面板，避免逐步发明带循环、回调和脚本的 JSON UI 语言。headless 只依赖领域插件，缺少某个面板不应使可计算工程失效。

### 6.3　选型与对照实验

| 方案 | 主要收益 | 要承担的代价 | 本轮处理 |
|---|---|---|---|
| Tauri + Svelte | 复用既有界面、浏览器测试和绑定生成 | 跨进程同步、两套语言、专用视图需前端实现 | 交付主线与优化基线 |
| egui + wgpu | Rust 插件可直接借用读模型并绘制专用控件 | 重做复杂交互、中文输入、焦点、长列表、图形视图和无障碍验证 | 并行开发一个小型实验宿主 |
| iced / GPUI | 可研究其他 Rust 状态组织与视图方式 | 需要再学习和迁移，当前缺少同任务数据 | egui 出现明确阻碍后，按阻碍选一个复测 |
| CECS 自研 GUI | 最大的实现控制权 | 需要长期维护文本输入、布局、控件和平台适配 | 暂不投入 |

**对照任务**　固定同一份原版小工程、大型模组目录和跨星球工程。依次打开、搜索配方、切到第二页、修改温度及插件、撤销重做、求解、显示流量。再加入 MCP 并发编辑和求解过程中切换工程。两端复用相同 Rust 接口。增加一种带热等级的新设备，记录两端需要修改哪些模块。

**测量方法**　同一台机器、发布构建、固定输入，分别记录冷启动和预热后重复操作的中位数与 P95。拆开命令处理、序列化、跨进程往返、前端合并、渲染和求解。另记传输字节、峰值内存、焦点丢失、错误覆盖次数及新增编辑器工时。先公布基线与可接受预算，再看实验结果。

**迁移条件**　功能与历史一致性必须通过，中文输入和长列表操作可用。若简化 IPC 后已达到预算，且新增 Mod 面板成本可接受，继续使用 Svelte。若原生宿主在关键瓶颈及新增扩展成本上有稳定收益，先迁移一个独立面板或独立实验应用，再决定是否替换桌面端。无论选择哪一端，保留撤销、外部编辑、后台发布和工程迁移能力。

## 07　分阶段重构与退出条件

| 建议阶段 | 最小可交付成果 | 通过条件 | 未通过时保留什么 |
|---|---|---|---|
| 1.7.x　建立基线 | 固定小工程、大目录、跨星球、MC 反例。记录目标、残差、候选数、耗时和内存 | 同一输入可重复跑，能解释浮点差异及多最优解 | 仅交付回归集，不改求解路径 |
| 1.8　编辑与内容 | 建议预览、目录交互、作用域命令、只在工程生效的覆盖层 | 两工程互不污染，撤销与重载一致，MCP 和 GUI 命令等价 | 关闭覆盖层或差量同步，继续使用旧命令和整份快照 |
| 1.9　插件组装 | 用 ecs-app 接入只读 SE 分析和第二个简单统计插件，支持无界面运行 | 新增分析只改注册入口和独立 crate，缺依赖可诊断 | 保留只读接口，退回显式构造 |
| 1.10　组合式编辑与规划 | 温度能力双实现、黄铜活动、应力约束、统一几何。旧工程只读导入后另存 | F1–F7 通过相关测试，慢速与快速定价对照一致，主线性能在预算内 | 保留原生 Mechanic 和能力访问器，按组关闭未验证优化 |
| 1.11　GUI 对照 | 优化后 Svelte 与 egui 完成同一编辑任务 | 有可重复的性能、正确性和维护成本报告 | 可停用实验宿主，保留 Rust 命令和读模型 |
| 2.0　兼容性评审 | 外部适配样例、版本化工程、插件开发说明、迁移与恢复测试 | 第三方适配独立完成，原生工程对照通过，破坏性变更列明迁移办法 | 不冻结协议，以实验特性继续迭代 |

版本之间允许并行。GUI 原型只依赖编辑接口，分析插件不依赖 World。若最终没有破坏性变化，可继续按 1.x 交付。正式采用 2.0 的依据是新的兼容性承诺与迁移成本。

## 08　未决问题登记表

**P0 在固化数据与求解接口前回答。P1 在第三方适配或桌面迁移前回答。P2 等出现具体使用者后处理。** 每项都允许以“保留旧方案”结案。

| 编号 | 尚未想清楚的问题 | 暂用方案 | 能改变决定的证据 |
|---|---|---|---|
| P0-1 | World 是否要接管文档？若两套状态冲突听谁的？ | 文档权威，World 仅投影 | 同时比较能力访问器及 World 的复制、撤销、内存和新增机制改动面 |
| P0-2 | 组件能自由组合到什么程度？去掉热源后谁保证配方仍合法？ | 领域验证器统一判断，非法草稿可保留但不能参与求解 | 对手选、自动规划、载入和导出跑同一组非法组合，比较诊断 |
| P0-3 | 一种资源的身份包含温度、NBT、网络、地点中的哪些维度？ | 游戏定义类型化身份，求解阶段映射为局部稠密索引 | 两个不同网络或变体若能互相补缺，说明错误合并。记录维度膨胀成本 |
| P0-4 | 插件是否允许新增全局行？如何保证快速定价不漏算？ | 编译快照时固定行集合，未知贡献禁用专用路径 | 新增一条会翻转最优机器的应力约束，对照全枚举与列生成 |
| P0-5 | 一套声明能否同时生成展开、定价和资源摘要？ | 先保留普通展开作为参照，实现独立差分测试 | 温度、催化剂、品质三例若反复出现漂移，再评估共享中间表示 |
| P0-6 | 覆盖层、可达性与求解缓存如何共同失效？ | 绑定目录指纹、覆盖版本、工程相关设置和规则版本。先宽失效 | 交错目录刷新、禁用、撤销与后台回执，逐步与冷启动比较 |
| P0-7 | 插件缺失时，允许编辑到哪一步？ | 未知组件原样保留，无法判断引用安全时只读 | 移除插件、打开另存、重新安装，逐一验证未知载荷和跨对象引用 |
| P1-1 | 设备初装、催化循环与切配方何时要求整数或时序模型？ | 分开报告稳态、初装估计和已验证的启动计划 | 构造稳态可行但零库存无法启动的循环，再构造两配方争用同一工具的情况 |
| P1-2 | LP 面积、估值成本、实际物流占地如何同时展示？ | 共享设备几何，三项结果分列 | 用钢炉、电炉、炼油厂重算排序，解释哪部分差异来自物流 |
| P1-3 | 多个插件都想修改同一阶段，冲突由谁仲裁？ | 独占项冲突报错，贡献项声明组合规则和单位 | 调换安装顺序，结果应一致或给出明确的顺序依赖诊断 |
| P1-4 | 第三方专属面板能否跨 GUI 共享？ | 共享命令与读模型，允许专用视图分别实现 | 同时做一个热等级字段和一个应力网络图，记录重复代码与交互缺口 |
| P1-5 | 亏模指标究竟衡量局部边际代价，还是强制采用后的真实机会成本？ | 两种指标分列，标明基准产量和假设 | 在对偶退化样本上切换求解器与目标扰动，比较排序与强制投产结果 |
| P2-1 | 需不需要运行时安装、卸载或热重载插件？ | 只开放编译期组合 | 第一个不能自行构建的扩展作者出现后，再评估进程隔离、Wasm、脚本与权限 |
| P2-2 | 蓝图算法能共享到哪一层？ | 共享需求与控制意图，各自负责空间实现 | 第二个真正需要三维布线的案例证明具体复用范围后再抽取 |

### 下一轮评审只需要三份结果

1. **温度编辑对照**　给第五类机制加入温度能力。比较旧枚举、能力访问器和 World 投影，记录改动面及撤销与跨工程复制行为。
2. **黄铜最小工程**　两台不同热能力的机器、一种燃料、一条应力容量约束和一个矩形端口设备。提供合法、禁煤、容量不足、目录刷新四组输入。分别检查候选、最优解、诊断和导出。
3. **只读分析插件**　在桌面和 headless 复用同一份 SE 分析结果。插件只接触版本化快照。验证缺少 GUI、重复安装和旧结果晚到的情况。

三项分别检验组件化、数学扩展和插件组装。即使其中一项失败，其余两项仍可独立交付。下一次修订应附实验数据、被否决的方案和重新评估条件，避免让版本规划替代技术决策。

