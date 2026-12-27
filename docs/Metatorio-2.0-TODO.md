# Metatorio 2.0 待办清单

更新于 2026-12-28 上午。继续在 `codex/metatorio-2-architecture` 上工作。当前目标是让 World 编辑、冻结计算和外部加载器各自有清楚的责任边界，并能用真实工程和可复算的结果证明这件事。设计与实测见 [World 实施报告](Metatorio-2.0-World.md)。开始前先看 `git status --short --branch`，保留工作区内可能新增的用户修改。

## 一、下一次先补齐验证

- [ ] **在同一份源码上重跑完整工作区。** 北京时间 07:46 主动结束本轮，已看到 523 项通过、2 项忽略、0 项失败。停止时 `factorio_verify` 中 `dense_stacked_banks_meet_each_materials_minimum_from_ore_to_six_targets` 仍在运行。上一轮完整结果为 2,226 通过、0 失败、67 忽略，此后有业务修改。不能用旧数字替代。先检查完整日志中的失败，再分别复测依赖真实输入和 GPU 的忽略项。`factorio_verify` 中多个布局搜索耗时超过 60 秒，打印慢用例提示不等于失败。
- [ ] **复跑没有 HiGHS 的构建。** 检查纯 microlp 下是否意外收进自动规划测试。保留可移植的编辑、文件和手工模型测试，自动规划比较仍在 HiGHS 下执行。不要花时间追求 Clarabel 在困难样本上得到同样的行为。
- [ ] **用同一批 Windows 程序完成真实 Py 闭环。** 已有本地 Windows 试用包。纯扩展重打包结果逐字节一致，包内 CLI 与 MCP 已完成离线对照。若源码继续变化，先重新构建桌面、无头和原生端。按[接入报告的复现步骤](Metatorio-2.0-Py-TURD.md)使用全新测试路径，复用或重建与该版本配套的规则和蓝图。用同一批生成的三张蓝图分别跑默认频道和 `--paired-frequencies`，两轮都用 `--cycles`。比较实机放置、隐藏塔、稳定生产批次、功率和燃料。没有相应游戏资产时应注明未验证。不得复用玩家写入目录。
- [ ] **完成当前版本的全量浏览器回归。** 已完成真实 WebView2 的报价分页、Py 草稿放弃、重启和无编译器恢复。后续原生基准重建在收尾时停止。先按[原生编辑器的复现步骤](native-editor.md)重新生成 32 行和万行的 `document_replay` 输入。准备真实的无头服务、织带样例、网络图 PNG 桥和 Py 采集，串行跑 `mechanic-layout.cjs` 及各 `*-browser.cjs`。不要同时运行 Vite 开发和生产构建。将缺少外部输入而跳过的断言单列。
- [ ] **补测原生端与 Web 在相同编辑下的首帧。** 参见[原生编辑器](native-editor.md)。测 32 行、万行和一份有授权的真实 SE 工程副本。分开记录提交、首帧、带解帧、差量合并及全量恢复。空闲重测配方筛选，避免把编译期间的数据当成稳定基准。再跑真实 SE 工厂的目标和前沿回写，对无法复现的 HiGHS `Unknown` 保留原矩阵和边界输入。

首批命令可直接在仓库根目录运行。第一次完整安装依赖后再考虑使用 `--offline`。

```powershell
$env:CMAKE_GENERATOR = 'Ninja'
cargo check --locked --workspace --tests --examples
cargo test --locked -p metatorio-blueprint --bin factorio_verify dense_stacked_banks_meet_each_materials_minimum_from_ore_to_six_targets -- --nocapture
cargo test --locked --workspace --no-fail-fast -- --test-threads=3
cargo test --locked --no-default-features --features microlp,specta -p metatorio-runtime -p metatorio-blueprint -p metatorio-headless -p metatorio-native -p metatorio-shell -p metatorio-solver --tests --no-fail-fast -- --test-threads=3
pnpm --dir metatorio-app test:world-sync
pnpm --dir metatorio-app bindings:check
pnpm --dir metatorio-app check
```

## 二、架构下一步，按优先级推进

1. **让一个有实际用途的行级扩展跨文件重开。** 先试“设备复核标记及关联行”。它只参与显示和检查。验证跨普通工厂与宇宙工厂、复制子树、外链、Undo/Redo、旧文件、缺少插件后无损再保存、布局重排和规划回写。检查文件键与实体代次分离，禁止将运行时实体号当作长期文件 ID。保留纯会话组件的低成本路径。对改变数学可行性的扩展另立校验，不能因未安装插件就忽略约束。
2. **继续压缩双端编辑的重复逻辑。** 根据新功能实际改到的文件来选下一个迁移点。优先跟踪是否仍由 UI 推导合法设备、可填字段、编辑失效与发布。移动判断到 World 读帧或单一事务时，补同编号、异地点、目录重装和撤销复活的反例。保留货运、地点与独立约束的真实差别。
3. **用 Py 以外的作者检验脚本接口。** 以有明确来源的 SE 动态表面和局部设备限制为候选，先取一个最小实例。核对采集、预览、冻结、展开、候选、定价和蓝图是否从相同事实得出结果。不能等价定价时选择完整建模或明确拒绝。脚本不得进入逐列热路径。先用现有注册表和规则接口，记录确实缺少的能力。
4. **核对原生迁移的实际收益。** 在相同大工程上走通发现缺料、编辑、复算、蓝图和重新打开。补真实中文输入法、键盘与辅助功能、异常退出和安装升级。达到体验与正确性要求前保留现有桌面作为完整入口。

## 三、继续保留的反例

- 同一外供与每条表达式内的同一资源只允许出现一次。旧档保留第一项身份和最后生效值，显示警告并保护原件。直接目标仍可相加。分别覆盖编辑、导入、异步保存、模型输入和蓝图。
- 规划保留同构行按出现次序匹配。不要按浮点阈值删除零负荷温度档或燃料转换。仅在可复算和成本核对通过后缩减支撑。
- 保留 60 槽、200 槽混装与禁用最快装填的回归，不重新引入截断。全枚举、列生成和回写重解共同核对，另用游戏读数或独立算式检查共同代码可能遗漏的物理量。
- 保护文件绑定与最后一次磁盘核查之间的时序。当前仍存在跨进程外部写入与最终替换之间的短窗口。先做可重复的跨进程实验，再决定是否需要平台专用能力。
- 实际游戏数据、测试势力、Mod 归档、个人工程与临时构建输出保留在版本库外。分支是实验用的，未发布正式版本。
