# 蓝图验证与性能对照

用 **静态校验** 定位几何冲突、管网断开和设备配置错误。用 **游戏实测** 判断建造、冷启动和目标出货。报告按每个产物及其品质分别计数，任意一项失败都会影响退出码。下列命令在仓库根目录的 PowerShell 中执行。

## 跑一次有意义的回归

```powershell
cargo test --locked --release -p metatorio-blueprint -p metatorio-shell
cargo build --locked --release -p metatorio-blueprint --bin factorio_verify
$verify = '.\target\release\factorio_verify.exe'
$env:FACTORIO_EXE = 'D:\异星工厂\Factorio_2.1\bin\x64\factorio.exe'
$root = Join-Path $PWD ('target\blueprints-' + (Get-Date -Format yyyyMMdd-HHmmss))

# 不启动游戏，先检查求解、生成和静态校验
& $verify --skip-factorio --out-dir "$root\static"

# 同一组纯固体工厂，分别强制总线和无总线紧排。后者不允许回退。
$cases = @('--filter', 'dense_,s01_red_science_folded,s15_,s17_', '--diagnose', '--map-gen-seed', '137')
& $verify @cases --bus-only --out-dir "$root\bus"
& $verify @cases --dense-only --out-dir "$root\dense" --compare "$root\bus\suite_report.json"

# 同一地图种子和观测时间，比较默认布局与允许聚类的布局
$run = @('--diagnose', '--map-gen-seed', '137', '--sustain-ticks', '136800')
& $verify @run --out-dir "$root\default"
& $verify @run --cluster-layout --out-dir "$root\cluster" --compare "$root\default\suite_report.json"

# 同一张蓝图持续补货，改为空带直接开机，以隔离启动条件的影响
& $verify @run --prefill-timeout-ticks 0 --out-dir "$root\empty"
```

- 默认游戏测试使用本仓库的原型数据和 Factorio 2.1 的太空时代内容。把路径换成本机程序，可用 `--factorio-exe PATH` 覆盖环境变量。验证器会在输出目录下创建隔离环境，生成测试模组、空白地图和基准存档。无需打开玩家存档。
- 每个待测版本使用单独的目录。复用目录会覆盖同名报告和蓝图。实机环境按 `factorio-env`、`factorio-env-1` 等另建。`--compare` 拒绝覆盖传入的基准报告，也拒绝需求倍率或限供条件不同的报告。总面积只比较两边都有有效尺寸的同名场景。记录游戏版本、原型数据、筛选范围和报告中的 `options`。
- 不加 `--filter` 运行全套。加 `--filter s06b_,s12_,s20_` 会按场景 ID 子串取并集，逗号两边不要加空格。未匹配的片段、没有活动场景、生成失败、静态校验失败、必测结果缺失或实测失败均返回非零。脚本可在每次调用后检查 `$LASTEXITCODE`。
- `--cluster-layout` 增加候选。是否采用看 `layout_comparison`。`--single-bus` 关闭按目标分区，保留可折返的总线。界面选项见[蓝图导出](blueprint-options-backlog.md)。

- 控制台的 `belts` 给出实际带数、理论下限和额外带数。报告里 `port_budget.items` 按物品、品质和进出方向列出需求、接驳量、最少带数和实际带数。应同时检查 `complete` 为真且 `extra_belts` 为零。流体和零流量泄压口只计入物理端口总数。详见[紧排实测](dense-blueprints.md)。
- `--free-output` 关闭随机回收或双目标竞争时的成品定速。需要查看不受定速电路限制的余量时，用相同场景、种子、需求和输入条件另跑一组。定速电路在正式蓝图内，启用状态和周期见 `*.layout.json` 的 `paced_output`。报告按实际送达数量判定。

## 回收、自循环和自动规划

`--recovery` 单独测试 11 组工厂。X01–X02 按废料回收分别测试单机和 12 台并排，X03–X06 测普通物品回收，X07–X10 测五足虫卵自循环和下游农业科技包，X11 测离心机的两种过滤出料。原套件 S06、S06b、S07、S21 保留整座工厂，用默认自适应模式对照。通过整厂测试时也要检查报告里的 `dense`，它说明最终采用了哪个内核。

```powershell
$long = @('--diagnose', '--warmup-ticks', '64800', '--window-ticks', '36000')
& $verify --recovery --dense-only @long --out-dir "$root\recovery"
& $verify --filter s06_,s06b_,s07_,s21_ --diagnose --out-dir "$root\original"
$mods = 'D:\异星工厂\Factorio_2.1\mods'
& $verify --matrix docs/blueprint-vanilla-auto-matrix.json @long --out-dir "$root\auto"
& $verify --matrix docs/blueprint-se-auto-matrix.json --mod-directory $mods @long --out-dir "$root\se-auto"
& $verify --matrix docs/blueprint-se-recovery-matrix.json --mod-directory $mods --dense-only @long --out-dir "$root\se-recovery"
```

- 查看 `factorio.drains` 中每种物品两轮的收货量和 `wrong_items`。主目标按两轮实收比例验收，副产物需要接驳且不能混料。稀有副产物在有限窗口内可能为零。对五足虫卵还要看 `seeds`、`peak_unexpected_units` 和 `perishables`，持续出货的同时也可能有旧卵滞留。
- [原版需求](blueprint-vanilla-auto-matrix.json) 和 [SE 需求](blueprint-se-auto-matrix.json) 从空工厂开始，自动规划器选择配方、设备和用量。电力、热量、`free_items` 以及给定温度范围的 `free_fluids` 罚分为零，实际输入仍要接入蓝图。需求以每秒计，同一条需求可指定多个成品。机器偏好不锁定生产链，前期物品也不限制科技进度。可在 `scenarios[].auto_plan` 查阅候选数、用量及选中的配方。采矿等无法布局的机制仍计入失败。
- [SE 粉碎机需求](blueprint-se-recovery-matrix.json) 覆盖 7×7 粉碎机的两到三种产出。前三组同时要求矿物和通用地核碎片，避免规划器只选采矿。其余组检查随机副产物能否独立排出。测试地格仅供实机验证物流。
- 两个成品共享自产中间品时，东向总线靠前的分支可能因机器数向上取整而持续抢料。两条链路的共享分流点都指向同一优先分支、该成品可用单侧带精确定速且有安装空间时，在成品带起点用电路控制通过量。该电路包含在正式蓝图中。可用 `--free-output` 关闭后复测。

### 双内核逐场对比

本节记录 `79db75f2` 的基线，最新结果见[二维交错与二次回收](#二维交错与二次回收)。

[原版跨工序需求](blueprint-vanilla-chain-matrix.json) 增加 18 组自动规划，免费原料包括废料、铁板、铜板、木材和水。部分早期成品附带电池需求，以使废料分类与下游合成同时出现。末三组是普通工厂对照。[SE 跨工序需求](blueprint-se-chain-matrix.json) 增加 14 组，覆盖地核碎片粉碎、冶炼、石材、线材和多链并行。两组都使用测试地格，规划器决定实际配方和用量。

沿用上文的 `$verify`、`$root` 和 `$mods`。对同一场景分别强制两个内核，保留所有结果，包括未通过的场景。限供组额外指定预填时间上限，避免同时改变启动条件。

```powershell
$duration = @('--diagnose', '--warmup-ticks', '64800', '--window-ticks', '36000', '--map-gen-seed', '42')
$scrap = @('--filter', 's06_fulgora_em_science_folded,s06b_fulgora_stacked4_folded,s21_fulgora_em_science_2ps')
foreach ($engine in 'bus', 'dense') {
    $mode = "--$engine-only"
    & $verify @duration $mode @scrap --out-dir "$root/scrap-$engine"
    & $verify @duration $mode --matrix docs/blueprint-vanilla-chain-matrix.json --out-dir "$root/vanilla-$engine"
    & $verify @duration $mode --matrix docs/blueprint-se-chain-matrix.json --mod-directory $mods --out-dir "$root/se-$engine"
    & $verify @duration $mode --recovery --out-dir "$root/recovery-$engine"
    & $verify @duration $mode @scrap --input-scale 1 --prefill-timeout-ticks 10800 --out-dir "$root/limited-$engine"
    & $verify $mode --diagnose --warmup-ticks 64800 --window-ticks 36000 --filter s21_fulgora_em_science_2ps `
        --input-scale 1 --prefill-timeout-ticks 10800 --map-gen-seed 137 --out-dir "$root/seed137-$engine"
}
python -X utf8 scripts/compare_blueprints.py -o "$root/compare.html" `
    --pair '废料整厂' "$root/scrap-bus" "$root/scrap-dense" `
    --pair '原版自动规划' "$root/vanilla-bus" "$root/vanilla-dense" `
    --pair 'SE 自动规划' "$root/se-bus" "$root/se-dense" `
    --pair '回收与自循环' "$root/recovery-bus" "$root/recovery-dense" `
    --pair '废料整厂 · 限供' "$root/limited-bus" "$root/limited-dense" `
    --pair 'S21 · 限供 · 种子 137' "$root/seed137-bus" "$root/seed137-dense"
```

[对比脚本](../scripts/compare_blueprints.py) 只依赖 Python 标准库。它检查场景顺序、需求、矩阵、测量参数和正式蓝图哈希，用 `*.clean.bp.txt`、`*.plan.json`、`*.layout.json` 与 `suite_report.json` 生成独立 HTML。可以同尺度缩放、复制正式蓝图、查看设备名称、展开输入净消耗和各出口实收。面积用正式蓝图包围盒，包含分类、分流、汇流、供电、控制和厂内管道，排除沙盒。图形按设备类型示意。

Factorio 2.1.25，SE 0.7.64 推荐包，种子 42。预填最多 3 分钟，启动后预热 18 分钟，两轮各 10 分钟。每轮每种目标实收至少达到计划的 95%。下表用满带供料，只有双方都通过的工厂计入面积。

| 组别 | 总线通过 | 紧排通过 | 总线面积 | 紧排面积 | 紧排节省 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 废料整厂 | 3/3 | 3/3 | 48,243 | 37,592 | 22.1% |
| 原版自动规划 | 18/18 | 18/18 | 15,789 | 14,189 | 10.1% |
| SE 自动规划 | 14/14 | 14/14 | 7,034 | 2,038 | 71.0% |
| 回收与自循环 | 9/11 | 11/11 | 2,689 | 564 | 79.0% |
| 合计 | 44/46 | 46/46 | 73,755 | 54,383 | 26.3% |

总线 X08 两轮五足虫卵实收为 0.667、0.727 枚/秒，目标为 0.8。X10 观察到卵孵化。两者仍保留在报告中。双方通过的 44 组中有 40 组紧排更小，VC09、VC10、VC11、VC18 更大，VC18 小灯从 333 格增至 434 格。样本偏向多产物和回收链，结果不能外推到全部工厂。

下表只统计有计划流量的物品带。三座整厂都另接一条重油管和四个零流量泄压口。限供复测使用与满带组相同哈希的蓝图，按求解量供给，保留启动前缓存。实收单位为电磁科技包/秒。

| 场景 | 总线 → 紧排尺寸 | 机器数 | 带数 | 目标 | 总线限供两轮 | 紧排限供两轮 |
| --- | --- | --- | --- | ---: | --- | --- |
| S06 | 239×57 → 190×56 | 68 → 69 | 15 → 14 | 1 | 0.973 / 0.998 | 0.995 / 1.075 |
| S06b 四层堆叠 | 242×57 → 190×54 | 68 → 69 | 13 → 13 | 1 | 1.000 / 1.000 | 1.007 / 0.992 |
| S21 | 267×78 → 214×78 | 126 → 124 | 18 → 15 | 2 | 1.932 / 2.000 | 1.938 / 2.002 |

满带时 S06 每秒实际净耗废料为总线 97.5、紧排 100，均高于计划的 84.62。限供复测两套内核三组全部通过。

另用种子 137 单独测试 S21 限供。在增加中间品库存控制前，紧排首轮只有 1.723 包/秒，钬板的累计生产量减消费量从 313 增加到 630。对钬板、超导体和超级电容的出料臂加入库存控制后，首轮该差值从 549 变为 537。紧排实收 1.907、1.943 包/秒，总线两轮均为 2.000 包/秒。紧排首轮只比 95% 门槛多收了 4 包。两个种子的结果不能保证长期满产。

### 二维交错与二次回收

[原版新增矩阵](blueprint-vanilla-cluster-matrix.json)和 [SE 新增矩阵](blueprint-se-cluster-matrix.json)各从空工厂自动规划 30 组需求。原版样例覆盖废料分拣、二次回收和机器人等多级产品。SE 组使用推荐包 0.7.64，包含六种地核碎片、马达、粉碎机多产物、联产同种物品的不同工序和多级合成。两套矩阵都使用测试地格，给定偏好和免费原料，实际机器数与流量由求解结果决定。

下面的三方对照沿用上节的种子、供料、窗口和验收标准。上版紧排取自 `79db75f2`，两版紧排均强制独立生成。每个场景只按正式蓝图哈希对应的实机报告统计一次。面积列只统计三者都通过的场景，便于横向比较。限供与换种子复测单列，不重复计入 106 个场景。

| 样例 | 总线通过 | 上版紧排通过 | 新版紧排通过 | 三者通过 | 总线格数 | 上版格数 | 新版格数 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 废料整厂 | 3/3 | 3/3 | 3/3 | 3 | 48,243 | 37,592 | 29,264 |
| 原版新增 | 18/30 | 24/30 | 26/30 | 17 | 24,172 | 22,072 | 19,200 |
| SE 新增 | 25/30 | 28/30 | 29/30 | 23 | 23,910 | 24,645 | 21,639 |
| 原版回归 | 18/18 | 18/18 | 18/18 | 18 | 15,789 | 14,189 | 13,565 |
| SE 回归 | 14/14 | 14/14 | 14/14 | 14 | 7,034 | 2,038 | 2,038 |
| 回收与自循环 | 9/11 | 11/11 | 11/11 | 9 | 2,689 | 564 | 564 |
| 合计 | 87/106 | 98/106 | 101/106 | 84 | 121,837 | 101,100 | 86,270 |

只比较两版紧排，共同通过的 96 个场景从 117,306 格降至 101,350 格，49 个缩小、47 个持平。只比较总线与新版紧排，86 个共同通过的场景从 123,255 格降至 88,024 格，其中 15 个场景总线更小。

| 废料整厂 | 总线 | 上版紧排 | 新版紧排 | 新版满带两轮 | 新版限供两轮 |
| --- | --- | --- | --- | --- | --- |
| S06 | 239×57 | 190×56 | 145×56 | 1.102 / 1.113 | 1.003 / 0.998 |
| S06b | 242×57 | 190×54 | 146×54 | 1.037 / 1.045 | 0.973 / 1.008 |
| S21 | 267×78 | 214×78 | 170×78 | 2.068 / 1.993 | 2.017 / 2.010 |

实收单位为电磁科技包/秒，三座厂仍分别为 69、69、124 台机器，计划带数仍为 14、13、15。额外以种子 137 单独限供 S21，两轮为 1.962 和 2.030。更短的试排把蓄电池移到超级电容之前，三座整厂合计只用 28,118 格，但有多个窗口低于 95%。因此在局部提前策略中保留了共享原料取料顺序的限制。

新增的 60 个样例中有 57 个多目标需求，原版 28 个使用废料、20 个带二次回收。下表列出新版全部 5 个未通过的场景。另取相同蓝图、相同种子，预热仍为 18 分钟，各测两轮 30 分钟。VK06、SK14 各自单测，机器人三例与 VK30 同组。分组变化会影响随机产物序列，长测只作诊断。表内百分数是该窗口实收量除以计划量。

| 场景与物品 | 标准两轮 | 长测两轮 |
| --- | --- | --- |
| VK06 电源开关 | 90.0% / 110.0% | 101.1% / 100.0% |
| VK10 机器人构架 | 47.6% / 52.4% | 66.7% / 107.9% |
| VK11 物流机器人 | 61.9% / 57.1% | 52.4% / 107.9% |
| VK12 建设机器人 | 81.0% / 104.8% | 104.8% / 106.3% |
| VK12 物流机器人 | 81.0% / 100.0% | 104.8% / 107.9% |
| SK14 通用地核碎片 | 91.8% / 120.2% | 139.2% / 119.5% |

VK06 与上版紧排的正式蓝图完全相同，整组实测却跨过了通过线。VK10 和 VK11 在长测首窗仍不足。曾尝试在共享原料分流后的第一格带上按库存停带，静态检查通过，但多条生产链在游戏里停产，已撤去该候选。

用上节的命令在两个版本保存同一批结果，使用独立目录和可执行文件。新增组可按下例复现，`$previous` 指向上版验证器，`$verify` 指向当前验证器。旧验证器同样读取本版提供的矩阵。原版使用验证器默认的太空时代模组集。SE 从 `$mods` 复制快照。

```powershell
foreach ($spec in 'vanilla', 'se') {
    $matrix = "docs/blueprint-$spec-cluster-matrix.json"
    $modArgs = @()
    if ($spec -eq 'se') { $modArgs = @('--mod-directory', $mods) }
    & $verify @duration --bus-only --matrix $matrix @modArgs --out-dir "$root/$spec-bus-new"
    & $previous @duration --dense-only --matrix $matrix @modArgs --out-dir "$root/$spec-before"
    & $verify @duration --dense-only --matrix $matrix @modArgs --out-dir "$root/$spec-after"
}
python -X utf8 scripts/compare_blueprints.py -o "$root/cluster.html" `
    --triple '原版新增' "$root/vanilla-bus-new" "$root/vanilla-before" "$root/vanilla-after" `
    --triple 'SE 新增' "$root/se-bus-new" "$root/se-before" "$root/se-after"
```

对比页默认展示两版紧排。可切换总线、上版紧排和新版紧排的任意组合。页面面积汇总随所选双方的共同通过集合变化。点击「放大二次回收」可在两张图上按配方高亮厂内供料的直落机器。炉类蓝图本身不带配方时，仅当实体坐标唯一匹配布局中的配方时标注。

### 跨工序拼接前的 Factorio 2.1.25 实测记录

同一场景按最后一次实测的布局哈希计一次。以下结果使用地图种子 42，按每个目标、每个窗口至少达到 95% 判定。SE 使用 0.7.64 推荐包。表中的紧排数不包括总线回退。

| 场景 | 实测通过 | 其中紧排 | 预热和每轮窗口（游戏分钟） |
| --- | ---: | ---: | --- |
| S06、S06b、S07、S21 整厂 | 6/6 | 0 | 18 + 2 × 2 |
| X01–X11 回收与自循环 | 11/11 | 11 | 18 + 2 × 10 |
| 原版自动规划 | 17/17 | 15 | 3 + 2 × 4，AP14、AP15 复测 18 + 2 × 10 |
| SE 自动规划 | 23/23 | 15 | 3 + 2 × 4，AP11、AP13–15、AP22 复测 18 + 2 × 10 |
| SE 粉碎机 | 7/7 | 7 | 3 + 2 × 10 |

X02 的 12 条分类带在两轮均有出货，未发现混料。X08 每台生物室只在启动时补一枚卵，四台合计两轮均为 0.8 枚/秒，整段未观察到孵化。SE 粉碎机的 19 个出口均有实收。X11 的稀有铀同位素在这次长测中没有出货，在另一次预热 3 分钟、每轮 10 分钟的实测中分别收到 1 件和 2 件。

AP15 同时要求雷达 0.25 台/秒和小型电线杆 0.5 根/秒。原版电线杆先拿到铜线，定速后雷达从 0.2 提至 0.3 台/秒。SE 中雷达上游先取铜线，雷达定速后电线杆从 0 恢复至约 1.5 根/秒。两种布局都只控制一个成品出口。其余 5 组短测失败的场景在相同蓝图上延长预热及窗口后通过。

## 在模组包上比较机器与负载

[SE 示例矩阵](blueprint-se-matrix.json)从原型中筛选名称以 `se-` 开头、所有候选机器都有对应制作类别的可见配方。当前范围限定为非空纯物品输入、固定数量的单一物品产出，排除自循环和概率产物。每个配方固定一种生产机器，以无插件时每台的产出乘以 `load` 作为 LP 目标。求解、紧排、接驳、独立校验和实收沿用普通场景的流程。

以下命令沿用上面的 PowerShell 变量。先做小批实机测试，再用同一份导出数据离线跑完整矩阵。每个实机样例会创建一个独立表面，完整矩阵建议先静态筛选。给筛选词加 `=` 可匹配完整 ID，避免同时选中带后缀的其他配方。

```powershell
$mods = 'D:\异星工厂\Factorio_2.1\mods'
$matrix = @('--matrix', 'docs/blueprint-se-matrix.json', '--dense-only')
$ids = '=small_se-big-turbine,=equal_se-thruster-suit-4,=full_se-iron-ingot-to-plate,=full_se-copper-ingot-to-plate'
& $verify @matrix --mod-directory $mods --filter $ids --diagnose --warmup-ticks 7200 --window-ticks 14400 --out-dir "$root\se"
$dump = "$root\se\factorio-env\write-data\script-output\data-raw-dump.json"
& $verify @matrix --dump $dump --skip-factorio --out-dir "$root\se-all"
```

- `--mod-directory` 读取源目录的 `mod-list.json`，复制启用的模组包、展开目录和 `mod-settings.dat`。只向独立环境写入测试模组和存档。游戏在副本里选择版本，先运行 `--dump-data`，再用相同配置建图和跑基准。复用输出目录时以控制台打印的最新导出路径为准。独立环境保留供排查，大型包每次运行都需要额外磁盘空间。
- `--dump` 只供 `--skip-factorio` 离线重放。报告的 `matrix` 保存矩阵配置和导出文件指纹。比较报告时要求两者一致。即使布局失败，`scenarios[].topology` 也给出机器尺寸、各物品需求、产出速率和最少带数。失败样例保留在分母，整批命令返回非零。
- 矩阵的 `belt`、`pole` 需要填写原型名。`underground`、`splitter` 和 `inserter` 可选，未填写时按原型目录匹配。示例用普通品质、单层太空带和快速机械臂，比较 3×3 满载、9×9 八分之一负载和 9×9 满载。SE 0.7.64 下前两组理论产出相同。实际供料不限流时，低负载样例可以超额完成目标。
- `platform_tile` 默认使用测试地格 `lab-dark-1`。SE 脚手架会拒绝沙盒装卸机。测试面用于量吞吐，不能据此判断真实轨道区域是否允许施工。开启 `enable_recipes` 时，仅在测试存档中启用完成全部研究后仍锁定的受测配方，记录在 `factorio.enabled_recipe`。默认关闭。
- 模组预填先建物流和供料设施，堵带稳定后才复活生产机器和生产臂，触发模组的复活事件。验证器保留模组对机器的脚本禁用状态。若模组当场替换机器，须核对类型、位置、阵营、品质、放置物品和配方。使用 `--diagnose` 时，`machine` 为实机原型，存在替换时 `blueprint_machine` 保留原名。
- 低速或成批出货的样例宜让观测窗覆盖整数个生产周期。每窗独立检查实收量，两个窗口不互相补偿。

## 六色各 14,400 瓶/分的压力测试

`--high-throughput` 切到独立的七个场景。H01 至 H06 依次单独生产红、绿、灰、蓝、紫、黄瓶，H07 在同一份工程内求解六个目标，再比较整厂布线和按终端分区的布局。每次都走正式的量化与蓝图生成路径。场景文件只设定求解条件，不提供机组坐标、手写物流路径或成品蓝图。

```powershell
# 各单色与完整工厂
& $verify --high-throughput --diagnose --map-gen-seed 137 --out-dir "$root\high"
# 只运行合图，18 分钟预热、两轮各 2 分钟验收、38 分钟延长观察
& $verify --high-throughput --filter h07_ @run --out-dir "$root\high-long"
# 换成每色 7200 瓶/分，仅检查量化与布局
& $verify --high-throughput --filter h07_ --rate-scale 0.5 --skip-factorio --out-dir "$root\half"
```

- 每色目标 240 件/秒，等于四层堆叠绿带两侧的总容量。实测按每个指定品质的成品出口计数。95% 的验收线相当于每色 13,680 瓶/分。判断严格满带需另查 `factorio.targets` 中的实收与延长观察的每个采样窗口。实测结果仅覆盖已观察的游戏时间。
- 以铁矿、铜矿、煤、石矿、方解石、原油和水为外部供给。物品和科研包为普通品质。生产设备、插件和插件效果分享塔采用传说品质，机械臂、运输和供电设施采用普通品质。开启物流研究，工程不另填无限产能研究等级。默认按满速条件供货。更换物料边界、科技、品质或模组后应重新求解并实测。
- `*.clean.bp.txt` 保留实际生产设施。`*.sandbox.bp.txt` 额外提供满载输入、供电和回收成品的测试设施。分区布局要接入**每条**物理入口，同名物料可能分散在不同生产区。`*.plan.json` 的 `bus_opt.lines` 对应 `*.layout.json` 中的 `line_bounds`，按顺序列出分区目标与各自的外部需求。
- 常规 S25 使用另一套生产设备和运输条件。将 S25 的 `--rate-scale` 设为 120 不会改用高吞吐设备。跨方案比较时同时报告实际吞吐、外部供给、占地、机器数、实体数和实机校验结果。

## 从摆放到开机

默认模拟施工期间积料的过程。测试模组在复活实体并装好插件的同一刻暂停装配机和炉类设备，包括回收机。传送带、机械臂、供电、流体与控制电路照常工作。原料通过实际入口进入生产区，测试脚本不向皮带或生产设备填充额外的原料。

对每个独立场景，检查所有分区的每条外部固体输入带。在**生产区第一格**的两侧都能读到指定物品和品质、尾部无法再插入、队尾位置连续 120 刻（2 秒）不动后，才在同一刻解除这个场景的所有设备暂停，并按已声明的循环配方投放一次启动物料。只解除本次测试施加的暂停，保留原有电路条件。没有固体入口的工厂直接启动。该判断证明入口已积压，无法保证每条支线或每台机器内部都满载。

- 常规场景最多等 10,800 刻（3 分钟），高吞吐场景最多等 32,400 刻（9 分钟）。一旦全部堵带便启动，等待上限不计入合格线。可用 `--prefill-timeout-ticks N` 调整，设为 0 复现空带直接启动。超时的场景标记失败并保持暂停，不填入虚构的零产量。其余场景照常独立测试。
- 查看 `factorio.prefill` 中的 `ticks`、`inlets`、`blocked` 和 `stable_ticks`。堆叠入口即使有多个供料箱也只计相应的物理带数。`entry_items` 只统计各入口第一格的实物件数。成功堵带后，`belt_items` 按物品和品质统计解除暂停前一刻生产区地面带、地下带和分流器上的所有实物，不含沙盒外接设备、机械臂持有物与机器库存。两个计数有重叠，不能相加。`machines` 应与 `resumed` 一致，`completed` 必须为零。未执行预填时省略 `prefill`。
- 等待期间每 600 刻以及解除暂停前检查易腐品和意外孵化，结果单列在 `prefill` 内。开机后诊断采样独立计时。观察到的峰值只代表已采到的样本。
- 空带对照和预填测试应使用相同的场景顺序、地图种子、`layout_hash` 和测量参数。`--compare` 在启动条件不同时给出提醒。旧报告没有 `prefill_timeout_ticks` 字段，按空带启动解释。

## 时间和合格线

**开机后**才开始计算预热和测量时间，等待堵带不会缩短任何测量窗口。按游戏每秒 60 刻换算。默认预热 64,800 刻（18 分钟），随后测量两个各 7,200 刻（2 分钟）的窗口。每个目标在两个窗口的**实物出口**都必须达到需求速率的 95%。预热期出货被清空，机器内部成品、其他品质、副产物和配方完成次数都不能抵扣目标。

`--sustain-ticks 136800` 再测 38 分钟，共一小时。持续段整段均值也是合格条件。`factorio.targets[].sustained_windows` 另列完整小窗口数、低于阈值次数、最长连续低产窗口数、最差比值和该窗口结束时刻（相对持续段起点）。不足一个窗口的尾段计入总均值。均值通过时仍需查看短窗口，排查断流。时长和阈值由 `--warmup-ticks`、`--window-ticks`、`--sustain-ticks`、`--min-ratio` 控制。

读长测报告时，把下列计时起点分开。

| 记录 | 时间起点 | 含义 |
| --- | --- | --- |
| `prefill.ticks` | 摆放 | 解除生产暂停前的等待时间 |
| `drains[].first_delivery_tick` | 开机 | 首次在这个出口读到对应物品的时刻，预热阶段每 30 刻清点一次。多出口时对同一目标及品质取最早值 |
| `diagnostics[].status_ticks` | 开机 | 以机器为单位，按状态记录 `[首次采到, 末次采到]`。预热结束后每 180 刻采样，另采两个独立窗口及整次测量的终点。区间内可以有多次中断，结合 `statuses` 的次数解读 |
| `intermediate_counts[].active_tick` | 开机 | 预热结束及各窗口末的全厂中间件计数，需启用 `--diagnose` |
| `sustained_windows.periods` | 开机 | 按开机后的小时分段，列出实收件数、平均每秒出货、达标比、完整窗口数和低产窗口数。首尾可能不足一小时 |
| `sustain_samples[].ticks`、`worst_end_tick`、`first_shortfall_end_tick`、`last_shortfall_end_tick` | 持续测量开始 | 分别是采样、最差窗口、首次及最后一次低产窗口的结束时刻。没有低产时省略后两项 |

每个实物计数只使用一次。若采样窗口跨过整点，整段记到第一个跨过该整点的实测端点。按 `periods` 中的起止刻数计算实际时长，不在两次采样间估计出货。按默认预热和窗口设置，三小时测试的持续段分为第 22–60、60–120 和 120–180 分钟。分段信息不改变合格条件。

判断短时低产时，先用 `sustain_samples` 还原分段出货，再看 `diagnostics`。若低产窗口与高产窗口周期性交替，机器持续工作，一整个周期的出货也满足需求，优先检查整批出货和产能加成的节拍。若同一批设备持续缺少同一种中间品，且跨多个周期仍达不到平均需求，沿物料流检查上游。可以把 `sustained_windows` 和两轮验收分开看，但验收阈值保持不变。

默认地图种子为 42。回收和其他随机配方应在相同场景集合下换种子复跑，再检查较长窗口。种子相同也要核对游戏版本和布局哈希。一次成功只证明对应工况下测得的出货。

## 区分启动缺料与长期吞吐不足

当中间品一条带的运量接近理论上限时，给耗量最大的支路设置输出优先可能长期挤占下游的份额。尤其要检查按计划计算的非整数设备数向上取整后，实际机器满速时可能多取多少物料。开机库存充足时，短测可能看不到消耗和生产之间的微小差额。

```powershell
# 六瓶总厂，预热 18 分钟、验收 4 分钟、持续测量 158 分钟
$long = @('--filter', 's25_', '--diagnose', '--map-gen-seed', '137', '--sustain-ticks', '568800')
& $verify @long --out-dir "$root\six-prefilled"
& $verify @long --prefill-timeout-ticks 0 --out-dir "$root\six-empty"
```

按开机后的第 22–60、60–120、120–180 分钟分别核算每分钟出货。持续段每两分钟记录一次累计交付量。在上述默认窗口下，三段的终点分别是第 19、49 和 79 次采样。比较各段均值和 `longest_shortfall_windows`。以黄瓶为例，如果产量持续下降，先看制造黄瓶的机器是否缺少飞行机器人框架，再查制造框架的机器是否缺绿电路，最后核对同一条带上蓝电路支路的优先级和满负荷用量。

`--diagnose` 下，`intermediate_counts[].counts` 按 `物品@品质` 保存一对累计值 `[生产, 消耗]`。相邻两次采样的生产增量减去消耗增量，就是这个窗口的结余变化。只跟踪厂内生产且厂内使用的非易腐固体，扣除有外部进出、循环启动投料的品种。统计覆盖同一场地的全部生产区。某一分区没有取到料时，别处仍可能有存量，不能把全厂结余当作某条支路能立即取用的库存。

连续多个窗口消耗大于生产时，先看共用输入的另一条支路是否在积累成品。有限的出口空间填满后，支路可能自动降低用量，让其他机器恢复工作。此时应继续观察分段出货、缺料设备和结余变化。启动期的少交数量和恢复后的实际产速分别记录。延长测试可能抬高总均值，不能据此抹掉先前的低产窗口。

```powershell
# 同样的 18 分钟预热及两轮 2 分钟测量，加上 698 分钟持续观察，共 12 个游戏小时
& $verify --filter s25_ --diagnose --map-gen-seed 137 --sustain-ticks 2512800 --out-dir "$root\six-12h"
```

## 扩大需求与诊断

```powershell
$cases = @('--filter', 's07_,s12_,s20_,s24_,s25_')
& $verify @run @cases --rate-scale 1.5 --out-dir "$root\larger"
& $verify --filter s20_ --trace-inserters --out-dir "$root\arms"
```

| 设置 | 改变了什么 | 适合查什么 |
| --- | --- | --- |
| 默认 | 入口积压后开机，沙盒持续补货，仍受实际装卸、传送带与管道能力约束 | 能否建成、启动、持续送到指定出口 |
| `--rate-scale 1.5` | 先把每项需求乘以 1.5，再求解和生成，门槛随需求调整 | 跨越分列、分带、折返与分区边界时的表现 |
| `--trace-inserters` | 在两个测量窗口逐刻记录机械臂流量，自动开启诊断。直插臂取货时记入上游出料，放货时记入下游进料，可跨窗口 | 区分原料抢占、取料能力与卸货堵塞。建议单场景运行 |

默认包含循环启动案例。只有同时消耗并生产同一种物品的配方能把被测目标作为启动物料。该物品不能是外部供料或启动燃料。每台机器在启动时只向原料槽投放一批用量，预热结束时必须已完成第一批生产，清空收货箱后再计数。`--skip-cold-start` 只用于有意缩小范围的对照。

<details>
<summary>复现旧的限供报告</summary>

仅显式传入 `--input-scale` 才会限制供料。该模式自动开启诊断，缺省沿用空带启动。若同时指定非零的 `--prefill-timeout-ticks`，只在解除暂停后开始计量供给，启动前的缓存不在预算内。`--input-scale 1` 表示按求解结果限供，每 12 刻按累计量的差值释放一批，固体只发整件，堵塞未收下的额度作废。

同一蓝图的限供对照要核对 `layout_hash`、地图种子、观测时间与目标速率。对每个入口，用 `sources[].supplied` 与 `sources[].rate_limit` 乘以测试时长的结果比较，检查有多少额度因堵塞没有进入工厂。某个入口的余量不能补给另一个入口。限供早期偏低、持续段恢复时，先查第一批原料到达时间和初始库存。长期偏低还需检查各分支实际分到的流量。

</details>

## 从失败报告定位到实体

1. 打开 `suite_report.json`，先看顶层 `errors`，再查对应场景的 `build_error`、`static_verify_errors` 和 `factorio.failure_reasons`。如果游戏未启动，先检查可执行文件和隔离目录内的日志。
2. 看 `factorio.targets` 的 `ratio_w1`、`ratio_w2` 和 `ratio_sustain`。用 `drains` 定位实际出口。`sustain_samples` 保存持续段累计件数，连续两次的差就是该段送达量。
3. 使用 `--diagnose` 重跑。按 `diagnostics[].branch_index` 对应 `*.plan.json` 中的配方和 `*.layout.json` 中的坐标。查看机器首次完成配方的采样时刻、缺料与堵塞采样，结合 `inputs`、限供时的 `sources` 以及可选的 `arm_flow` 判断供料去向。缺料是症状，仍须沿带向上游确认原因。
4. `*.clean.bp.txt` 是诊断时保存的生产蓝图。`*.sandbox.bp.txt` 额外带有测试设施。比较 `layout_hash`、`clean_area`、`total_machines`、`production_lines` 和 `build_time_ms` 时，先确认目标和原料边界一致。布局哈希覆盖未添加沙盒设施的蓝图字符串，仅用于快速比对。
5. 实机在空白场地和已研究科技下运行。实际建设前核对解锁、供电、入口速率、启动投料与副产物清理。易腐配方检查 `peak_unexpected_units` 和首次孵化时间。长期库存增长、模组配方和其他需求倍率需要单独验证。

生成器尝试折返时会比较每条管网的实际跨度。即使连接关系没有变化，折返也可能把同一管网的机器移到相距过远的两端。超过原型限制的折点会被跳过，继续尝试其他折点或直线。最终蓝图仍单独校验管网跨度和泵送能力。

## 复核修改过的蓝图

`factorio_verify` 分别验证生产蓝图和接入沙盒后的副本。沙盒的检查包含普通装卸机的位置、方向、品质过滤、供液温度与出口设置。堆叠入口从无限箱经机械臂和皮带追踪到总线。接入时出现的问题在 `static_verify_errors` 里带有 `sandbox:` 前缀。两次检查都通过才算静态合格。

在 Rust 中，修改实体或连线后用 [`verify_generated`](../crates/metatorio-blueprint/src/verify.rs) 重新检查。传入修改后的蓝图、对应布局选项、生成时的 `BusPlan` 和 `LayoutReport`、相同的原型库与流体接口注册表。保留报告引用的实体编号。只传蓝图的校验接口可检查几何和部分连接，无法得知计划要求的配方数量、出口、分区流量和限流信号。

实现见[场景和报告](../crates/metatorio-blueprint/src/bin/factorio_verify.rs)、[命令行参数](../crates/metatorio-blueprint/src/bin/factorio_verify/cli.rs)及[游戏内测量脚本](../crates/metatorio-blueprint/src/bin/factorio_verify/control.lua)。
