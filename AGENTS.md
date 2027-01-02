# Metatorio 2.0 仓库指引

Metatorio 是 Factorio 和模组的生产规划计算器。DSP、Foundry、独立活动试算台和 egui 实验已退役，旧实现可查 Git 的 e7e3d1b3。项目仍在重构，以当前源码、Cargo 依赖和实际装配为准。

## 从哪里开始

- [工作区成员](Cargo.toml)列出实际 crate。[技术决策](docs/Metatorio-2.0-Technical-Decisions.md)解释设计沿革，[TODO](docs/Metatorio-2.0-TODO.md)记录尚未完成的工作。旧报告中的路径、类型、测试命令可能已退役。
- [vendor/ecs](vendor/ecs) 管理实体、组件、资源和写时复制快照。[vendor/ecs-app](vendor/ecs-app) 负责插件注册与装配。两者均为仓库内的 MIT 源码。
- [metatorio-games](crates/metatorio-games/src/lib.rs) 定义游戏、能力、服务与提供者。[metatorio-bundle](crates/metatorio-bundle/src/lib.rs) 决定产品实际安装的组合。Cargo feature 决定能编译哪些实现，应用仍须显式注册。
- [metatorio-workspace](crates/metatorio-workspace/src/lib.rs) 管理标签页、会话、脏状态、保存冲突、事件与异步任务。`game-tauri`、`game-mcp` 接入同一工作区协议。不要给某个游戏再建一套顶层文档生命周期。
- [metatorio-app](metatorio-app) 是 Tauri + Svelte 桌面端。[metatorio-headless](crates/metatorio-headless) 提供无界面命令与 MCP。专属编辑、目录、导入和工具分别进入 `factorio-host`、`factorio-tauri`、`factorio-mcp`。
- [SE 物流](plugins/space-exploration/README.md)用项目输入编译地点和有限工作点。[工程提供者](crates/metatorio-factorio-catalog/src/processes/project.rs)与[面板](metatorio-app/src/lib/extensions/editors.ts)共享文档会话。涉及生产方式和地点的读取须使用项目有效目录，不能只看原型缓存。
- 模组扩展可对照 [Lua 生产方式](example/extensions/README.md)。资源名和物理规则留在提供者一侧。浏览、推荐、网络、分析、布局等按需安装。插件接口与其内置实现应能分别使用。

上面和下表中的简写均省略 `metatorio-` 前缀。依赖边由 [scripts/check-architecture.py](scripts/check-architecture.py) 按独立 feature 组合检查。只跑一次整个工作区的构建容易掩盖意外依赖。

## 计算层

| 入口 | 职责 |
| --- | --- |
| [solver](crates/metatorio-solver/src/lib.rs) | 稀疏矩阵、约束与变量区间、目标、后端和受限主问题。坐标只在当前矩阵内有效。 |
| [production](crates/metatorio-production/src/lib.rs) | `ActivityTable`、`BalanceModel`、价格、结算、交付与分析。各游戏定义活动和资源键。 |
| [activity-io](crates/metatorio-activity-io/src/lib.rs) | 有限连续活动的独立交换格式。导出时明确无法表示的语义。 |
| [factorio-model](crates/metatorio-factorio-model/src/frame.rs) | 工厂已解析的冻结输入、行身份、订单、预算和规划策略。 |
| [factorio-candidates](crates/metatorio-factorio-candidates/src/lib.rs) | 枚举可用设备、模板与参数，绑定工程连接、温度、地点，按策略筛选。 |
| [factorio-engine](crates/metatorio-factorio-engine/src/lib.rs) | 从冻结输入建模、求解、自动规划、分析、诊断和物理回放。可独立于编辑器使用。 |

`solver`、`production`、`core`、`runtime` 和游戏的建模、求解层保持无 GUI 依赖。热路径使用冻结的紧凑数据与稀疏索引。脚本在加载或编译边界运行。

自动规划优先用 HiGHS 验证。Factorio 的 `physical` 走全枚举，`optimize` 使用列生成。比较两者时保持设备偏好、预算、目标、地点与技术条件一致。检查可行性、目标值和回写后的实际供需。等价最优解可以选择不同的机器组合。

[列生成](crates/metatorio-factorio-engine/src/column_gen.rs)按[候选域](crates/metatorio-factorio-engine/src/column_gen/auction.rs)分批定价。初始列的顺序提示不能证明不可达。缺少可靠的带符号支持图时，保守停用相关硬剪枝与缺供断言。局部搜索返回空集合仍可能有改善列，只有完整覆盖才允许宣告收敛。用户主动截断的候选范围应在报告中可见。

## Factorio 的数据流

1. [data](crates/metatorio-data/src/store.rs) 加载原型，`data-codegen` 根据 schema 生成组件。[factorio-catalog](crates/metatorio-factorio-catalog/src/lib.rs) 在目录发布前执行扩展。查询优先使用原型 World 的类型化组件和索引。持久标识与本次安装中的实体句柄分开。
2. [core](crates/metatorio-core/src/lib.rs) 负责物理、可达性、地点、温度、品质和设备负载。`DualVar` 标识流，`Resource` 组合流、地点和结算维度。各端口可有不同地址。先绑定端口，再按完整资源键合并，防止跨地点运输互相抵消。物理流量按秒计算，流入为负，流出为正。
3. [factorio-project](crates/metatorio-factorio-project/src/lib.rs) 拥有工程 World。编辑走 [transaction](crates/metatorio-factorio-project/src/state/transaction.rs)，[history](crates/metatorio-factorio-project/src/state/history.rs) 持有 World 快照。读操作用 `state::read`。工厂可以混合相对地点和显式地点的活动。`discover_sites` 影响搜索范围。`AppDocument`、`ProjectDocument`、`FactoryDocument` 用在文件边界，避免业务逻辑导出后再重建 World。
4. [runtime](crates/metatorio-runtime/src/lib.rs) 是 Factorio 会话与已装载目录的协调层。对已装载会话使用 `Runtime` 的编辑、任务和发布入口。后台计算捕获输入快照，返回后核验文档、目录、作用域及任务代际。不要把相同字节、相同 ID 或撤销后的相同内容当作同一个编辑凭据。
5. [文件格式](crates/metatorio-factorio-project/src/document/format.rs) 读取正式版整数 1、2 和当前能力声明。实验整数 3 至 9 已退役。保留旧输入迁移、未知能力拒绝、冲突警告和防覆盖守卫。ECS 实体、代次与进程内索引不能当作存档 ID。

新增生产方式先看 [Process](crates/metatorio-core/src/process.rs)、[注册入口](crates/metatorio-factorio-catalog/src/processes.rs) 和 [Lua 示例](example/extensions/intakes)。模板键、设备、地格、伙伴地点、物品和入口温度是不同信息。`required_tile` 固定安装条件，`tile_output` 允许从绑定地格导出流体。设备的原生用电、排放和供暖仍由物理层计算。同一设备、地格、品质允许多个工作点。

[表单](crates/metatorio-factorio-project/src/editor.rs) 描述可能的选择器，[候选查询](crates/metatorio-factorio-project/src/validate/picker.rs) 计算有效选项。卡片依据当前行的组件显示对应槽位。联动编辑应一次提交，单槽编辑保留其余绑定。可对照 [MechanicEditor.svelte](metatorio-app/src/lib/ui/MechanicEditor.svelte)。

## 开发与验证

使用 Rust nightly，与 CI 一致。Windows 原生依赖需要 C++ 工具链、CMake 和 Ninja。生成器不匹配时先核对已有构建目录与 [Windows 构建说明](docs/windows-native-build.md)，可在当前 PowerShell 会话设置 `$env:CMAKE_GENERATOR = 'Ninja'`。

按本次变更选择命令。下例从仓库根目录运行。

```powershell
python scripts/check-architecture.py
cargo +nightly test -p metatorio-solver --no-default-features --features microlp
cargo +nightly test -p metatorio-factorio-project --lib
cargo +nightly test -p metatorio-factorio-engine --no-default-features --features highs
cargo +nightly test -p metatorio-runtime --no-default-features --features highs
cargo +nightly test -p metatorio-factorio --features highs,network,lua,recommend --test placements
```

回归用例放在拥有对应语义的 crate。尽量用一个真实场景连续验证输入、操作、提交和结果。共享原型夹具见 [tests/support](tests/support)。仅为测试而保留已退役 API 会让旧边界重新进入产品代码。真实游戏转储和显式标记忽略的实验需要各自的数据与运行条件。

前端包管理用 pnpm。**禁止在仓库根目录运行 npm install**。Rust IPC 的注册表和类型是生成源，禁止手改 `bindings.ts`、`game-bindings.ts`、`plugin-bindings.ts`、`space-exploration-bindings.ts` 或另写一份平行接口。修改命令、DTO、导出常量后运行以下命令，检查并一并提交生成差异。

```powershell
pnpm --dir metatorio-app bindings
pnpm --dir metatorio-app check
pnpm --dir metatorio-app bindings:check
```

修改地格或工作点交互时，可再运行 `pnpm --dir metatorio-app test:process-tiles-browser`。绑定生成入口见 [src-tauri/src/bindings.rs](metatorio-app/src-tauri/src/bindings.rs)，Factorio 命令见 [factorio-tauri](crates/metatorio-factorio-tauri/src/bindings.rs)。
