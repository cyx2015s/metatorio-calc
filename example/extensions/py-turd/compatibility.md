# Py TURD 的脚本兼容性

**先复制存档，在副本上安装和采集。** [采集器](metatorio-py-turd_0.1.0/control.lua)只查询信息，不替玩家研究、选择或重置。但新增 Mod 本身会触发配置变更。`pypostprocessing` 3.1.8 的 `control.lua:126–140` 会对所有势力重置配方、科技和科技效果，再要求 Py 重新应用 TURD。请等存档加载和迁移完成后再导出。普通读档的 `on_load` 阶段不适合查询游戏世界。[Factorio 生命周期](https://lua-api.factorio.com/latest/auxiliary/data-lifecycle.html)

## 此次核对范围

采集器依赖 `pyalienlife` 3.1.9。实机参考环境为 Factorio 2.1.28。静态检索还覆盖了 `pyalternativeenergy` 3.2.12、`pycoalprocessing` 3.1.9、`pyfusionenergy` 3.1.6、`pyhightech` 3.1.5、`pyindustry` 3.1.6、`pymodpack` 3.1.0、`pypetroleumhandling` 3.1.5、`pypostprocessing` 3.1.8、`pyrawores` 3.1.4。未覆盖 Py Stellar Expedition 或其他作者的联动脚本。安装包中的路径与行号以下均以本次版本为准，同版本的上游开发提交也可能有差异。

参考环境的运行时表有 60 组、182 个选项，包含 628 条配方替换、125 条解锁、25 条设备替换、50 条模块效果。它们是**采集范围**，不能据此推断每项都能完整模拟。不同 Mod 组合会改变定义和数量，例如 `prototypes/turd.lua` 按 Py HighTech 等依赖装载升级，`prototypes/upgrades/slaughterhouse.lua` 按附加 Mod 增减动物配方。

## 看不到的行为如何影响计算

| 选项或机制 | 对计算和导出的影响 | 安装包内的核对位置 |
| --- | --- | --- |
| `bhoddos-upgrade / extra-drones` | **精确规则应拒绝此选择。** 定义只有四项配方替换，另一个脚本每 423 tick 检查正在生产的培养机，随机触发爆炸。固定配方系数不能描述世界损伤或停机。 | `prototypes/upgrades/bhoddos.lua:101–110`、[势力判断](https://github.com/pyanodon/pyalienlife/blob/f8a059b9f64a3f9b41ab76538fa41be807bcfc06/scripts/turd/bhoddos-lib.lua#L9-L23)、[定时事件](https://github.com/pyanodon/pyalienlife/blob/f8a059b9f64a3f9b41ab76538fa41be807bcfc06/scripts/turd/bhoddos.lua#L7-L43) |
| `creature-chamber-upgrade / cc` | 八种生物的生产配方改产新物品，时间变为四倍。另有转换配方，部分转换会丢失物品元数据。单位移动速度、生命值、实际采矿和商队行程超出稳态生产核算。 | `prototypes/upgrades/creature.lua:76–116`、`prototypes/mod-data/digosaurus.lua:28–52`、`scripts/digosaurus/digosaurus.lua:245–260`、`scripts/caravan/caravan-prototypes.lua:390–399` |
| `auog-upgrade / glowing-mushrooms` | 替换目标是燃料发电机，原型为 111 MW、燃料效率 2。Py 应用升级时只批量扫描组装机、炉和相应虚体，后续新建事件另行处理。替换表不能证明存档中所有旧发电机已经切换。 | `prototypes/upgrades/auog.lua:56–65,104–114`、`scripts/turd/turd.lua:498–509,762–789` |
| `zipir-upgrade / hatchery` | 本次初始数据中 `zipir1-pyvoid` 和 `zipir1-pyvoid-hatchery` 都启用，产物分别含灰和处理后的灰。Factory Planner 已返回旧名到新名的映射，单靠该映射无法证明玩家选过孵化场。 | `prototypes/upgrades/zipir.lua:112–123`、`scripts/turd/turd.lua:946–975`，对照运行时的两条配方和势力选择 |

**设备与插件。** `scripts/turd/turd.lua:371–396,894–912` 用一座隐藏塔的一枚专属模块施加效果。应读最终模块原型，保留层级、能耗、污染和生产率。例如 `acidosis` 四级速度加成为 1、4、9、16。该塔无需手工布置，`pycoalprocessing/scripts/beacons.lua:70–76,114–145` 的 AM/FM 干扰计数也不包含它。农场脚本会对空模块栏报警，`scripts/farming/farming.lua:26–44` 设置的是状态提示。实际速度仍需按设备与模块算，特别是更换过的木材加工设备。`compost-upgrade / humus` 还改变了热源和生产率，见 `prototypes/upgrades/compost.lua:15–45`。

## 已复现的状态差异

Py 自带的重置会清理设备替换。另一个独立的测试模拟脚本或迁移将一项主科技的 `researched` 改为 false 后再研究。实测重新研究 `bioreactor-upgrade` 后，选择表显示未选，但 Py 的两个设备查询接口仍报告四种高级反应器。新放置的一级设备也确实被替换。遇到这种状态，编译器会提示并保留可核验的映射，拒绝凭空推测后续改选。建议先在游戏副本中用 Py 的正常操作恢复一致状态，再重新采集。这里的脚本只存在于隔离测试中，不随扩展分发。

相同选择集合也可能产生不同配方。比如 `nc` 与 `respiratory` 同时生效时，研究先后会决定 `numal` 实际采用哪条路线。直接采集按势力的真实启用位保留。改选后遇到没有证据可判定的竞争时，需在面板中明确先后。未来脚本若新增竞争形式，务必重新核验。

当前 AM/FM 干扰按 PyCoalProcessing 的静态设备豁免、启动设置和游戏实际接收能力建模。动态改变豁免名单的其他脚本、邻近脑缸的周期效果、移动路线与爆炸后的维修物流不在精确建模范围内。设备没有模块槽仍可能受到干扰。请勿按槽数推断。

### 区分重置升级时的保留标志与普通科技路径

Py 的取消逻辑对解锁和替换两类效果都检查 `also_unlocked_by_techs`。若为真，取消一条替换不会自动禁用新配方或重新启用旧配方。势力中已经启用的替代项也不能单凭当前选择归功于该项升级。若假设的优先顺序要求停用这种配方，试算会给出冲突。请保留实际状态或重新采集。

参考组合的 125 条解锁中有 6 条带此标记，628 条替换均未带。[离线回归](../../../tests/factorio/turd_scenarios.py)在实采副本上仅为一条替换改变标记，覆盖显式假、真、非法数字、兄弟配方、冲突与保存重开。带标记的替换属于合成用例，未在原版 Py 中观察到。

125 条解锁对应 123 种配方。其中 **8 种有普通科技授权**。除 6 种带标记的配方，另有 `desulfurizator-unit` 与 `biomass-kicalk-dry`。标记只说明 Py 在取消时如何处理现有授权。判定普通科技路径要按当前原型目录实际列出的科技效果查询。

- 「使用势力中的实际解锁状态」以采集的启用位为准。关闭的配方从副本中移除，工程开启全部可达也无法把它恢复。
- 「假设已研究」中，已明确授予的配方可以直接使用。尚未授予但有普通科技路径的配方仍按工程设置判断。兼容 Mod 若为未选中的替代配方单独提供科技，脚本会保留该名称和解锁条件。计划中的主配方与它可能同时出现。这一组合在测试数据上构造，原版 Py 未出现。
- 隐藏或停用科技、固定配方设备或初始状态使独立授权无法判断时，脚本会停止生成并列出名称。仅有初始启用、没有其他科技或固定设备来源的替代项仍沿用势力的实测状态，例如 `zipir1-pyvoid-hatchery`。

研究试算要求宿主支持 [`api.lookup`](../../../docs/factorio-profile-extensions.md#只读查询原始配方)。升级脚本不会改动以前保存的规则副本。旧副本可继续离线使用，重新编辑时请使用原编译器，或从原始采集文件用新脚本创建副本。

## 升级版本后怎样复查

1. 记录游戏版本、启动设置和全部活动 Mod，重新生成同一环境的原型 dump。在同一 tick 读取每个势力的选择、科技状态、配方启用、真实模块及[三项计算器接口](https://github.com/pyanodon/pyalienlife/blob/f8a059b9f64a3f9b41ab76538fa41be807bcfc06/scripts/turd/turd.lua#L805-L996)。先请求配方映射，让 Py 展开延迟生成的效果。未报告、已研究未选、已选但基础配方尚未解锁要分别验证。
2. 从运行时升级表提取主科技、选项、替换前后原型、解锁项和受影响设备的名称。在所有相关 Mod 的 `control.lua`、`scripts/`、`lib/`、`prototypes/mod-data/` 和迁移文件中交叉检索这些名称，以及 `turd_bonuses`、`pywiki_turd_page`、`-turd` 和隐藏塔标识。沿事件、动态拼名和注册表追踪到实际读写。仅核对四类效果标签会漏掉上表的爆炸。
3. 用独立势力对照未选、选中、后续研究、取消、改选和重载。取消需要可用重置次数或迁移宽限，取消后再选一次才会改选。重置还会清除隐藏塔并重新应用其余升级。保留由普通科技也能解锁的配方，核对 `also_unlocked_by_techs`。见 `scripts/turd/turd.lua:511–562,594–660,704–760` 和 `scripts/turd/turd-migration.lua:5–20`。
4. 分别验证新建和已有设备。用少量已知输入核对一个生产周期的时间、净物料和供能，再比较自动规划与手选。若新增脚本直接改变生产结果而现有表示无法表达，保留原始采集数据，在生成规则时指出具体选项并停止。静态检索不能证明任意脚本组合都没有额外影响。
