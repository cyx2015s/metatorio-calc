# Py T.U.R.D. 势力扩展的实现与实测

[使用步骤](../example/extensions/py-turd/README.md) · [兼容范围与源码位置](../example/extensions/py-turd/compatibility.md) · [Lua 作者指南](factorio-profile-extensions.md) · [第一阶段报告](Metatorio-2.0-Implementation.md)

## 1. 这次检验了什么

在本地分支 `codex/metatorio-2-architecture` 上，`975894e0` 保存前一阶段的完整实现。之后把旧功能的正确性修改、可复用的宿主能力和外部扩展拆开提交。Py 实验的接入点为 `4d67a45d`。后续文档与原型存储的演进单独核验。原始讨论材料按原文保留于 `cb84997c`。

要让 Mod 作者自己维护一组升级，至少需要读出游戏中的真实状态、离线改选、解释为什么受阻、跑生产计算、从蓝图建出设备，以及在卸载脚本后重开旧工程。只把配方名翻译成另一份配方名，做不到其中好几项。现在 [Py 接入目录](../example/extensions/py-turd) 包含伴随 Mod、外部 Lua 编译器、清单、打包脚本和使用说明。Rust 里没有 Py 升级名分派，两个前端也没有 TURD 专属窗口。另一个独立的[齿轮许可扩展](../example/extensions/recipe-permit)用相同协议，通过一项选择验证小扩展的接入成本。

**适用范围是指定势力中新放置的设备、静态生产系数和显式试算。** 现有工程要切换规则副本时，请先保存一份工程副本。失效设备和禁用配方给出诊断，不会无提示改写。对照地图、真实玩家存档和计算器工程分开管理。没有改玩家存档、安装 Mod 到玩家目录或重置用户科技。将这两个 Mod 加入自己的游戏时，应先复制原存档。PyPostProcessing 本身可能在 Mod 组合变化时重建科技。

## 2. 第三方作者需要哪些能力

1. **保留游戏事实。** 游戏里的导出桥管理势力、存档标签、原型上下文、来源清单、翻译请求和输出。各伴随 Mod 返回自己的原生数据。Py 的选项并不对应 182 个可从原型表直接读出的科技。脚本先询问 [Py 公开的计算器接口](https://github.com/pyanodon/pyalienlife/blob/f8a059b9f64a3f9b41ab76538fa41be807bcfc06/scripts/turd/turd.lua#L805-L996) 以展开延迟生成的效果，再核对 Wiki 接口给出的升级、主科技、已选项、未选常量、机器映射、模块和真实配方启用位。直接复制某一个接口的返回值会丢信息。
2. **解释并改选。** 用户在本机显式安装受信任的清单。每轮预览由本地 Lua 从原始采集和当前值重新生成可搜索的选择、说明、阻止原因和最终效果。组合时检查来源、复合键、重复声明和互相矛盾的规则。来自文件的脚本不自动执行。编辑表单由 Rust、Svelte、原生客户端及 MCP 共用。复杂地图或任意脚本绘图仍需其他协议。
3. **冻结并复现。** 宿主重编并核对预览版本，发布独立的数据上下文。工程仍使用已有的上下文绑定、撤销和异步失效检查。编译器撤下后仍能读冻结结果。重新编辑要求原始数据和对应版本的脚本。重放时核对输入记录、脚本、选择与最终规则的指纹，拒绝重复键和不一致内容。指纹用于检测误配，不能鉴定来源。安装和撤下编译器不改变旧的计算结果。
4. **保持热路径为 Rust。** 在加载阶段解析规则，展开、可达性、候选筛选、快速报价和蓝图处理共享原生数据。隐藏塔走实际接收器与配方限制。Lua 不在变量枚举、定价或 LP 循环中。外部 Mod 不能通过这个接口改变 LP 目标或注入任意求解器回调。新增可以表达为这些规则的升级只需改两侧 Lua。真正新的物理语义仍应有可校验的 Rust 实现，或明确拒绝。

## 3. 实机找出的反例

实验使用本地 Factorio 2.1.28、PyAlienLife 和 PyCoalProcessing 3.1.9、PyPostProcessing 3.1.8。完整版本清单、隔离目录和启动设置见[试验程序](../tests/factorio/turd.py)。使用专用小地图和多个势力。没有开启 Space Age、品质或回收扩展。第二次额外用独立的测试设置 Mod 改变频道规则。两次原型 ID 分别为 `9e6f4d7302c88603` 和 `b9fead5a4a984305`。使用其他 Mod 或新版本请重新核验。

共 60 组、182 个选项、828 条效果，其中 628 条配方替换、125 条解锁、50 条隐藏模块效果和 25 条设备替换。共有 1,241 个相关配方名、240 个相关设备名。50 条模块效果展开为 188 条设备关联，涉及 131 种实际模块。数字是这次数据的结果，不是协议常量。

| 实机状态 | 已选组数 | 启用的相关配方 | 检验点 |
|---|---:|---:|---|
| 未研究 | 0 | 3 | 两个 zipir 废弃路线同时启用，单值映射会丢一条 |
| 已研究未选 | 0 | 496 | 离线改选的共同起点 |
| 第一、二、三、四组组合 | 60 / 59 / 60 / 2 | 535 / 543 / 528 / 497 | 隐藏塔覆盖 74 / 56 / 58 / 0，实机正向替换 5 / 12 / 8 / 0，计算副本还排除各组的未选机型 |
| 选中但只解锁一条基础配方 | 1 | 1 | 不得把整族替换配方一起放开 |
| Py 正常部分重置 | 0 | 496 | 清理改选状态和映射 |
| 三种研究次序 | 各两组 | 各 496 | 数量一样，具体配方不同 |
| extra-drones | 1 | 496 | 默认阻止。显式接受设备持续存活假设才可编译 |

逐名比较两个频道模式中 12 份采集的启用状态。受阻方案单独核对拒绝原因。另从未选势力出发，仅把选择传给编译器，核对四个组合和重置与独立势力产生的最终规则，保存、重放、恢复并重新比较。没有把各目标的结果表作为改选输入。这覆盖了运行时定义和若干相互作用，不能推断所有选择的笛卡尔积都已验证。

- **冲突与解锁来源。** `nc` 与 `respiratory` 可使同一选择集合走不同的 numal 配方。采集保留真实状态，无法由新选择确定先后时用户显式指定。zungror 也有这种竞争。实测 8 条同时存在普通科技解锁的路径，只有 6 条带 Py 的额外标记。只比较配方总数或只检查标记都会漏错。

现在 Lua 通过 `api.lookup("recipe", name)` 读基础目录中的普通科技和固定配方设备。把授权来源和当前势力的研究事实分开处理。其他 Mod 为 `manure-bacteria-fish` 新增独立研究的试验中，旧实现会误删基础配方。现在两条路径可以并存。真实采集还覆盖了 `zipir1-pyvoid` 的双路径。自动规划和可达性共用[原型授权索引](../crates/metatorio-data/src/store/unlocks.rs)。对照见[离线改选与冲突](../tests/factorio/turd_scenarios.py)。
- **三种“撤销”。** Py 自己的重置操作能正常清理映射。在另一份隔离势力中，测试脚本把主科技 `LuaTechnology.researched` 写成 false，再写回 true，模拟迁移或其他脚本。此时升级表显示未选，四个高级反应器映射仍生效。实际新放置的一级反应器确实被替换。编译器保留经过两个接口和放置行为核实的映射并提示，拒绝猜测后续改选。玩家不需要在游戏里手工“撤销科技”。计算器里的撤销只操作工程历史。
- **隐藏塔。** 不占玩家的模块槽、供电或布局位置，不能在蓝图里再放一次。实测二级蘑菇农场速度从 0.05 变到 0.25。零模块槽并不意味着不接收塔，零槽的 ground-borer 会因干扰停机。改用游戏解析后的接收能力，避免将不能接收的 39 个设备误判为停机。对频道相同、只重复 AM、只重复 FM、均不同、反向放置、移除和豁免设备分别验证。默认模式重复任一频道即干扰，另一模式只禁止完全相同的频道对。隐藏塔不占频道。
- **明确拒绝。** `extra-drones` 还有爆炸事件。静态线性模型无法按真实随机事故推导长期有效产量，默认拒绝。允许选择生存假设来核对完好设备的系数。脑缸周围的周期效果、脚本移动、维修物流以及其他 Mod 的动态豁免没有被当作精确可解。详见[边界表](../example/extensions/py-turd/compatibility.md)。

## 4. 从手算到游戏内生产

[物理列与自动规划](../crates/metatorio-runtime/tests/real_turd.rs)读取六个独立的冻结文件。核对互斥配方、被锁配方、真实温度上下界、产能、能耗和燃料。百分数不能再除一次 100。举例说，数据阵列的模块给出 20，表示增加 2000% 能耗。另一项升级的激光返回率是 0.999，30 秒净消耗只有 0.001，不能直接删除小系数。

| 独立数据 | 相同目标下手选、列生成、全枚举与回写复算的成本 |
|---|---:|
| 未选 | 155.002727273 |
| 第一组 | 173.345675676 |
| 第二组 | 278.003181818 |
| 第三组 | 153.840909091 |

各行的目标不同，不能据这些数给升级排名。每个测试使用指定里程碑缩小到 2 至 3 个配方和 3 至 4 种机器，只有普通品质。全枚举和列生成共用物理展开，能检查候选选择与定价，不能单独证明共同的物理系数正确。另有大槽位、通道和功率限制测试。没有对整个 Py 工厂的全组合求最优。

从[三座受控工厂](../crates/metatorio-blueprint/tests/real_turd.rs)生成蓝图，在计算器端验证布局和编解码。游戏实际导入蓝图，核对 23 个对象的幽灵、位置、朝向，复活后检查建造物、最终设备、配方、品质和隐藏塔。另一项发电机放置探针对同一份蓝图分别获得 `generator-1` 和 `generator-1-turd`。生产测试预热后直接向设备投料，停用机械臂，隔离运输瓶颈。芯片测试临时允许一项普通科技配方，用后恢复。

| 实际线路 | 稳定测量窗口 | 投入与产出 | 实测供能 |
|---|---:|---|---|
| 高级反应器，sea-sponge-sprouts | 7,200 tick | 16 → 32 | xeno-egg 每秒约 1/1200 |
| 屠宰场，aeroorgan-buffed | 7,200 tick | 3 → 9 | 309,999.990 W |
| 数据阵列，format-neuromorphic-chip | 6,000 tick | 10 → 11 | 25,239,999.375 W |

这是对生产单元及其实际建造表示的验证。没有证明机械臂、管路、传送带整厂吞吐，也没有遍历玩家存档中所有旧建筑的迁移结果。

## 5. 哪些问题必须改 Rust

- 规则版本 1 只能表达少量替换和最终基础属性。版本 2 补充许可与禁止、设备替换、脚本专用物品、按接收器计算的隐藏效果、频道及免疫等通用事实。蓝图检查也读取相同语义。旧版仍可导入。
- 原先缺少燃料发电机。沿用已有发电机机制和物品燃料流，补齐接收类别、输入功率、输出上限、品质与污染。另用隔离设备测到普通品质输出 120 kW、热值输入 60 kW，稀有品质 192 / 96 kW。封顶和污染另测。
- 在允许一般剩余的模型中，花费带残余物的燃料却不安排接收设备，就能直接取得残余物。一件残余物的反例成本会从正确的 814.4144 降为 800。对这类燃料供给行要求精确平衡，并在列生成中保留必要的消耗方向。普通物料的剩余策略维持原状。见 `eac3dc82`。
- Py 苔藓农场有 60 个槽。旧枚举只试到 24 时，产量上界从 1.28 降到了 0.512。只补单种插件的满槽端点仍会漏解。后续已移除 16、24 和 1024 的截断，支持混装流式枚举和等效代表。另一项[实测](../crates/metatorio-runtime/tests/column_gen_bench/moss.rs)中，kmauts 的 200 个槽与四种插件对应 `C(204,4) = 70,058,751` 种物理装填，含空槽。禁用 200 个 mk04 的行后仍须找到 199 个 mk04 和 1 个 mk03 的最优混装。验证使用列生成和报价分页，未一次构造七千万个 LP 列。机器候选上限、偏好、可用塔与品质选择仍影响候选集合。 新采集的报价簿测试中，普通工厂使用 61,760 列，宇宙工厂使用 72,473 列。另测带预算的两种规划、前沿和禁用最快装填后的窗口。
- 规则切换暴露出旧工程中已启用行引用不存在品质、品质加成后塔半径越界和负配方产能上限的问题。分别独立提交和验证，未借此变更用户的优化目标。

## 6. 宿主验证与失败实验

真实 MCP 子进程通过本机受限工具调用完成读取、改选、发布、旧预览拒绝、重启和移除脚本后的检查。真实 WebView2 使用单独的应用 ID、用户数据目录及临时工程，导入未选状态，选择 `incubator-upgrade=gs`，检查新副本、重启、恢复和工程不被隐式绑定。第一阶段三条路径得到相同文件，ID 为 `466256d619564c50`。原生客户端另有表单和导出测试，未以人工逐项点选 182 个选项。

2026-12-28 用本轮编译器复测，命令行、MCP 和 WebView2 的 `gs` 副本 ID 为 `ecf93e8d63c9d449`。这轮还重新采集 12 个势力并核对每个选择的来源。11 个可以直接派生的文件与上次采集对比，差异集中在 `__metatorio_profile` 的选择记录与编辑来源。第一组含 60 项选择和频道设置。早期编译器只记录频道，也能通过只检查生产语义的旧测试，导致复查某台机器为什么升级时找不到选择来源。现在[采集测试](../tests/factorio/turd.py)会拒绝这种结果。作者记录和脚本改变都会改变副本身份。

一次同时运行 Svelte 开发服务器和生产构建的试验造成白屏。实测嵌入 HTML 注册 `__sveltekit_4ofzva`，客户端却读取 `__sveltekit_57ad78`。单独构建后 HTML 与入口匹配，原用例及 Py 用例全部通过。浏览器脚本中的布局和宇宙工作区也各超时一次，单独原样重跑均通过。该阶段 173 个 Node 用例和 42 个浏览器脚本都有通过记录。第一轮工作区在开发期间提前启动，得到 1,740 通过、0 失败、49 忽略。它未覆盖启动后所有新增改动，不能当作最终提交的完整测试。

程序包只含本项目代码与可选 Windows 程序。测试环境的游戏资产、原始 dump、Mod 文件、存档和翻译不进入版本库。打包两次的纯扩展 ZIP 可逐字节比较。以 ZIP 中的伴随 Mod 在两种频道设置分别运行游戏测试，额外用包内程序复核命令行、两份离线改选和 MCP。浏览器选项文本的翻译回退已模拟，尚未验证真实玩家客户端收到全部异步翻译事件的时序。

## 7. 如何复核与继续维护

按[作者文档](factorio-profile-extensions.md)在不安装 Py 的机器上先跑最小示例。以下为有本地合法游戏和匹配 Mod 组合时的附加实验，均在仓库根目录。环境变量指向测试专用目录，勿使用真实玩家的写入目录。指定给 `--work`、`--derived` 和蓝图输出的目录要是新路径。测试关心的任何配方、版本或脚本逻辑变动都应触发重新核验。

```powershell
$env:CMAKE_GENERATOR = "Ninja"
cargo build --release --locked -p metatorio-headless
$cli = (Resolve-Path target/release/metatorio-headless.exe).Path
python -B example/extensions/py-turd/package.py target/kit --zip
python -B tests/factorio/turd.py --headless $cli --factorio $game --mods $mods --work target/py-run --derived target/py-forces --package target/kit
$out = (Resolve-Path target/py-run/write-data/script-output).Path
python -B tests/factorio/turd_scenarios.py --headless $cli --existing $out --package target/kit
python -B tests/factorio/turd_host.py --headless $cli --existing $out --package target/kit
$env:METATORIO_TURD_DUMPS = (Resolve-Path target/py-forces).Path
$env:METATORIO_TURD_BASE = Join-Path $out data-raw-dump.json
cargo test --release --locked -p metatorio-runtime --test real_turd -- --ignored --nocapture --test-threads=1
$env:METATORIO_FULL_ENUM_AUTOPLAN = "1"
cargo test --release --locked -p metatorio-runtime --test real_turd force_exports -- --ignored --nocapture
Remove-Item Env:METATORIO_FULL_ENUM_AUTOPLAN
cargo test --locked -p metatorio-runtime --test column_gen_bench moss:: -- --include-ignored
$env:METATORIO_TURD_BLUEPRINT_OUT = Join-Path $PWD target/py-prints
cargo test --locked -p metatorio-blueprint --test real_turd -- --ignored
python -B tests/factorio/turd.py --headless $cli --factorio $game --mods $mods --work target/py-build --package target/kit --blueprints target/py-prints --cycles
```

换另一组新目录并加 `--paired-frequencies` 复查频道组合。真实桌面附加测试在 Windows 配置 Playwright 后设置 `METATORIO_HEADLESS` 和 `METATORIO_TURD_OUTPUT` 为上述程序及 `$out`，单独执行 `pnpm --dir metatorio-app test:desktop`。请勿并行运行使用相同 SvelteKit 生成目录的开发服务器。对求解语义的测试刻意留在脚本宿主之外，运行时只需冻结副本。

后续优先用有授权的长期存档覆盖跨版本迁移、旧设备、混合授权和多人翻译。对周期性邻接或随机故障建模前，应先明确时间尺度、损坏后的补给与误差定义，再判断稳态线性近似是否适用。多游戏加载器可以复用宿主、诊断和优化基础设施，其他游戏可保留自己的生产语义。
