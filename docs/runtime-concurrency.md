# Runtime 并发与锁纪律

桌面界面和同一进程的 MCP 共用 `AppState::runtime`。一次点击和一条外部工具调用可能交错执行。独立启动的进程有各自的文档、历史和任务队列，即使它们读取同一份游戏数据。

接入新编辑器时，先确定要保护的对象。显示草稿、刷新文档和发布求解结果，各有自己的有效性判断。

| 场景 | 读取时保留 | 返回时怎么判断 |
| --- | --- | --- |
| 用户开始编辑 | 实际显示的值、项目与目标 ID、当时的 `EditGuard` | 原样交给 `dispatch_checked`，由运行时核对这个动作依赖的对象 |
| 撤销与重做 | 桌面端使用已显示的会话与修订号 | 必须与当前工作区历史栈顶匹配，其他项目的操作也会推进历史 |
| 增量刷新文档 | 界面已应用的文档所属会话和 `revision` | 先核对会话、`base`、行身份和求解代际，再应用同一帧的值和元数据 |
| 展示已有生产线的数值解 | 工厂或宇宙的求解代际和游戏数据代际 | 两者都有效时可以跨过无关的界面改动复用 |
| 发布自动规划 | 原始作用域快照，包含有效设置、候选偏好和待替换的生产线 | 在运行时锁内用 `PreparedAutoPlan::publish` 复核，写入后再核对重解来源 |

## 一次编辑的边界

[Runtime::edit_guard 和 dispatch_checked](../crates/metatorio-runtime/src/solve/edit.rs) 负责项目草稿的版本检查。`EditGuard` 包含 `session`、`project`、`revision` 和 `context_generation`。它用于发现并发冲突，身份认证由宿主另行负责。

1. 在同一次读取中取得显示值和凭据。打开选择器、聚焦输入框或启动后台预览时保留它们，避免异步查询结束后用新凭据给旧输入续期。
2. 提交时在同一段可变借用内检查凭据并处理消息。若编辑被 `stale-edit` 拒绝，旧草稿没有提交，也没有追加历史或安排命令。保留草稿，重读目标，交由使用者核对后重新提交。
3. 一条成功的普通编辑连同必要的[一致性修正](../crates/metatorio-runtime/src/state/consistency.rs)一起发布。例如切换配方时重新选择兼容机器、按有效槽位调整插件、按实际需求提升品质上限。粘贴一整套插件用 `ModuleAction::ReplaceConfig`。不要用一串清空、添加、设置数量的消息模拟事务。
4. 释放运行时锁后再执行排定的命令和广播。桌面端 `DispatchResult.changed` 描述原消息是否改了文档。自动规划由后续命令写入，即使产生了新历史，原消息的 `changed` 也可能为 `false`。MCP 的 `dispatch` 还会比较命令执行前后的版本。求解或保存失败不会撤回已经提交的编辑。分别检查命令错误、诊断和数值状态，收到 `document-changed` 后重新同步。

[World 的代际记录](../crates/metatorio-runtime/src/state/world/guard.rs)区分行级编辑、作用域输入、数值求解和规划。逐行编辑会检查机制、目标、外供或表达式条目及其依赖。整批替换和相对位置操作会检查更大的范围。修改另一条独立目标后，旧机制编辑仍可能成功。同一机制被改过又撤销，即使字面值相同，旧草稿仍会被拒绝。

上下文装卸可以保持文档修订号不变。未固定数据的离线项目跟随默认选择的代次，绑定缺失数据的项目跟随指定 ID 的安装或移除代次。安装无关数据不会打断离线编辑。同一 ID 先上线再离线会让旧凭据失效。`DocumentSync.offline_generations` 仅供编辑校验，数值解需要实际加载的上下文。

### 字段继承也会改变输入

读取有效设置用 `Runtime::effective_settings`。后台任务固定只读 World 帧，`ReadSnapshot::resolved_inputs` 按项目和作用域解析继承关系，结果放在 `ProjectSnapshot.selected` 中。已覆盖字段按本地值计算，跟随项读取项目默认。切回跟随时还要检查草稿打开后该项默认值有没有变。即使数值相同，切换归属也会使依赖该设置的编辑失效。时间刻度变化影响输入单位，内部速率仍按秒计量，原数值解可以继续使用。见[作用域设置](settings-scopes.md)。

例如，旧档中的一台高品质机器可能抬高多个工厂共享的有效上限。删除该厂、撤销删除或恢复一份离线编辑的历史，都可能使旁边工厂的数值解失效。带游戏数据的运行时会比较前后的有效上限并更新受影响的代际。缺少游戏数据时可以保留原配置，不能据此证明配置在游戏中可用。读取旧档无需改写它来表示推导结果。

### 历史与文档同步

[历史](../crates/metatorio-runtime/src/state/history.rs)属于整个工作区，最多保留 128 个状态，含当前状态。每个位置保存一份分页共享的 World 帧。撤销或重做会发布新版本，恢复删除的实体时重新分配身份并重映射链接。撤销后提交有变化的分支会舍弃原重做路径。通过 `Runtime` 提交 `AppMessage::History`，让恢复的配置与当前游戏数据一起参与有效输入检查。

| 入口 | 执行历史动作的条件 |
| --- | --- |
| Tauri | `app::dispatch_desktop` 要求 `DocumentCursor`。在同一次加锁中，`check_history_cursor` 严格核对会话、修订号再提交。最后一个项目已关闭时仍可使用 |
| Rust 原生界面 | `app::dispatch_at` 传入原帧的 `InputVersion`，同时检查工作区身份、全局修订号和可达性失效代次。失效返回 `stale-document` |
| MCP | [dispatch](mcp-design.md#提交编辑) 的 `expected` 在项目编辑时接收 `edit_guard`，撤销或重做时可传项目索引的 `history_cursor`。游标和动作标签来自同一帧。省略游标会操作执行时的栈顶。`request_id` 只用于相同请求重试 |

原生帧在 `AppState::try_read` 内捕获 `RuntimeState::read_snapshot()`、匹配的凭据和原型库，锁外绘制。桌面同步先固定同一版本，再在锁外生成 [DocumentSync](../crates/metatorio-runtime/src/state/sync.rs)。只修改会话组件的多步历史可以合并成 `revision-only`，也可与同一机制行或同一标量的修改合成一次更新。结构变化、混合多个地址或找不到连续基线时返回全文。客户端检查和重取规则见 [IPC 合约](typed-ipc.md#应用同步结果)。

回归入口包括 [edit_guard](../crates/metatorio-runtime/tests/edit_guard.rs)、[atomic_edits](../crates/metatorio-runtime/tests/atomic_edits.rs)、[quality_ceiling](../crates/metatorio-runtime/tests/quality_ceiling.rs)、[document_sync](../crates/metatorio-runtime/tests/document_sync.rs) 和[浏览器同步回放](../metatorio-app/tests/document-sync-browser.cjs)。

## 在锁外执行长任务

[SnapshotTask](../crates/metatorio-runtime/src/solve/task.rs) 在 `AppState::runtime` 锁内固定只读 World、工作区版本、作用域和已安装的原型库与依赖图。工作线程调用 `resolve` 构造所需输入，随后释放任务对 World 的引用。同步与异步请求共用不可变的 `ProjectSnapshot`，版本随请求保留到结果发布。工作线程可以复制 `frame()` 返回的输入做试算，无法将试算行重新装回原快照。普通和宇宙工厂只算数值用 `factory_calculation` 和 `universe_calculation`，要编辑行表用 `factory_task` 和 `universe_task`。分析和设置读取分别用 `analysis_task` 和 `settings_task`。

- `ProjectSnapshot` 的克隆共享有效设置、目录、版本和一次性初始化的可达性结果。运行时按原型库实例和完整选项最多缓存八组结果。未命中时在锁外调用 `resolve_accessibility`，完成后只能把原快照传给 [cache_accessibility_if_current](../crates/metatorio-runtime/src/solve/access.rs)。它不触发冷计算，会核对工作区、修订号、可达性代次、上下文代次和原型库身份。工厂的本地科技进度不能借另一工厂的凭据填入缓存。
- [mechanic_preview_batch](../crates/metatorio-shell/src/app/flow.rs) 读取同一版本中的普通或宇宙工厂行，每批最多 `MECHANIC_FLOW_BATCH_LIMIT` 对位置与 ID。停用行也能预览。缺行或位置已变返回 `None`，配置错误保留在该行的 `error` 中，空流量也可代表成功。`preview_local_edit` 用原凭据试算单条本地生产行的字段修改，返回换机、删插件、清空字段或保留冲突的提示。页面收到迟到的结果与错误时要再确认工作区、所选工厂和原行。

### 求解、规划与清理

[SolveJobs](../crates/metatorio-shell/src/solve_jobs.rs) 有三组队列。普通和宇宙工厂分别有独立的现状求解队列，自动规划共用带类型的作用域键。项目和工厂编号相同的两种工厂不会互相占用同一个槽。组内同键的计算串行，不同键可并行。规划与现状求解可以重叠。写入由运行时锁内的[发布检查](../crates/metatorio-runtime/src/solve/publication.rs)保护。

| 任务 | 快照和重试 | 调用者需要知道的结果 |
| --- | --- | --- |
| 已有生产线求解 | `run_numeric` 排到后捕获 `SnapshotTask`，查缓存前和工作线程完成后都检查任务所属项目与作用域，重读时对比工作区、求解代次、上下文代次及目录身份。输入变化最多共算三轮 | 每组保留最近八个键的结果。命中时返回校验通过时的文档版本。`Err` 不缓存，`Ok` 仍可能表示不可行 |
| 依赖文档版本的宿主读取 | `run` 也接收 `SnapshotTask`，按完整版本复核。传入可变文档副本的旧接口已移除 | 同一组队列只用于同一种计算。即使工厂编号和修订号相同也不能用另一种计算的结果 |
| 自动规划 | 排队前取快照，发布时检查作用域、工作区、游戏数据和规划代际，必要时复核有效设置及原表 | 候选偏好变化可使方案失效，即使现状数值解仍有效。旧方案被拒绝后由用户决定是否重算 |
| 清理未用机制 | 捕获 `analysis_task`，在对应求解队列用 `run_once` 生成清理方案。`apply` 在锁内复核原输入再写入 | 清理结果不进入数值缓存。冲突后不会把删除动作重放到新生产线上 |

自动规划发布后再求解现状，两步之间可以发生其他编辑。`SolveOrigin::covers_plan` 要求同一工作区和游戏数据代次，且重解版本等于写入版本，或版本更晚但规划输入仍未变。任一工厂若收到 `stale-plan`，方案已应用，但最新数值解无法代表原方案。直接派发可以同时返回这份数值解，后台 `auto_plan` 会报告 `failed`。即使任务为 `done`，也要检查 `current`。轮询步骤见 [MCP 说明](mcp-design.md#规划和轮询)。

默认求解等待上限 120 秒、规划 1,800 秒。`METATORIO_SOLVE_TIMEOUT_MS` 可覆盖两者，桌面启动参数另有 `--solve-timeout-ms`。排队和每轮计算分别计时。超时或放弃等待会请求取消，底层计算退出前仍占用该键。这个上限只约束调度器里的等待。

### 独立任务与文件操作

- [最优插件搜索](../crates/metatorio-runtime/src/solve/modules.rs)在提交入口固定输入，锁外计算后重新验证并提交。[蓝图导出](../crates/metatorio-shell/src/app/blueprint.rs)在独立工作线程按快照求解并布局。两者都不经过上述求解队列。
- [分析入口](../crates/metatorio-shell/src/app/analysis.rs)按 `run_id` 管理工厂分析、联合试算与独立活动任务。标识长度为 1 至 128 个 UTF-8 字节，MCP 在宿主内加 `mcp-` 前缀。`cancel_analysis` 请求取消并释放对应预览或报价，自动规划另有状态。已完成的前沿预览和报价各最多保留四份。
- 前沿报告展示还要核对检查插件的有效设置。应用时先确认折点下标，取走预览，再在同一运行时锁内校验生产输入、调用方提供的原预算并提交。即使写入发生冲突，也要重新计算预览。
- [配方价格窗口](../crates/metatorio-shell/src/app/analysis/quotes.rs)保留同一次求解的对偶和物理配置顺序。`RecipeQuotes` 加 `candidates=false` 按现有解对新增配置试算。`RecipeLoss` 加 `candidates=true` 按全部候选和严格供给重新求解。翻页要使用原任务标识与模式，过期后重新分析。MCP 默认从非零偏移续读，回到首页时可显式传 `resume_quotes=true`。

[工程文件操作](../crates/metatorio-shell/src/app/project_io.rs) 在宿主内排队。排队前记录工作区和项目实体，到队首才固定内容。序列化、同步磁盘、哈希和并发编辑后的内容对照都在运行时锁外。核对磁盘版本后若需要等锁，就在锁释放后重新核对。在同一临界区复查实体代次和目标归属，完成最后的重命名和路径绑定。后续编辑保留为未保存状态，保存并关闭遇到冲突会保留项目。重命名本身可能阻塞。外部写入仍可能发生在最终检查和替换之间，多个实例应避免同时保存同一份[工程文件](project-files.md)。

桌面宿主会广播 `command-error`、`solve-error`、`universe-solve-error` 或 `context-error` 等事件。只订阅数值结果会漏掉文件失败。显示错误时也要对齐来源，避免另一座工厂或较早一次重算的错误盖住当前视图。

## 交互求解和列生成的性能验证

测量时把三种复用分开。

1. `run_numeric` 命中相同输入的结果时，直接返回缓存，跳过工厂投影与 LP 求解。
2. 普通和宇宙工厂只改目标量或表达式常数时，[FactoryCalculation 与 UniverseCalculation](../crates/metatorio-runtime/src/solve/calculation.rs) 各自可以复用最近一次成功准备的 LP。原型库实例、后端、运输成本、游戏状态及表结构须相容，且没有预算。[直接从 World 取值](../crates/metatorio-runtime/src/state/world/rows/numerical.rs)时先检查机制行的共享身份、供给、目标键和表达式结构，再提取右端值。[合并直接目标](../crates/metatorio-runtime/src/solve/inputs.rs)时，资源按首次出现的顺序排列，同一资源的各项需求按数值确定的顺序求和。移动行不改变合计值，合计为零时仍保留该目标。若需要完整诊断，则还原逐条需求再求解。
3. [HiGHS 交互会话](../crates/metatorio-solver/src/lp/edits.rs)可在矩阵兼容时复用后端模型。普通和宇宙工厂各保留一个模型槽。热启动失败或解未通过复核时走独立冷求解。命中 LP 模板不保证命中后端模型。

自动规划另有定价与列生成流程。两类工厂都能把硬预算与付费偏差加入主问题。支持机器、配方、机型和配方联合计量、采购、耗电、带符号污染及总成本上限。宇宙工厂按地点计算系数。总成本下限、无法从候选族可靠推导的净流指标或不适合增量计算的数值情形走完整模型。具体判定见 [column_gen/limits.rs](../crates/metatorio-runtime/src/column_gen/limits.rs)。基准应确认实际分支，仅选择 HiGHS 不能证明使用了列生成。

在仓库根目录用 nightly 和真实 Space Age 数据运行以下 PowerShell 命令。首项轮换测量冷求解、仅复用 HiGHS 模型和额外复用 LP 模板，排除快照、可达性计算和界面开销。第二项在各自的宿主中选择 `factorio/plan` 的 `optimize` 与 `physical` 实现，独立对照全量枚举。第三项输出规划中枚举、主问题与定价的分段耗时。

```powershell
cargo test --release -p metatorio-runtime --no-default-features --features highs --lib target_edit_timings -- --ignored --nocapture
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench benchmark_quality_tiers_real_dump -- --nocapture
$env:METATORIO_PLAN_PROFILE = "1"
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench pricing_timings -- --ignored --nocapture
Remove-Item Env:METATORIO_PLAN_PROFILE
```

### 六地量子处理器基准

[列生成基准](../crates/metatorio-runtime/tests/column_gen_bench.rs)分别规划普通、稀有和传说品质的量子处理器，每次都要求在 Nauvis 交付 0.5 件/秒。计时包含写回后重解，按地点、物品和品质检查实际供给。这一项本身不与全量枚举比较。设置 `METATORIO_CG_TRACE=1` 可查看各轮主问题和定价耗时。

```powershell
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench universe_column_generation_timings -- --exact --ignored --nocapture
```

### 使用外部工程测试宇宙自动规划

选一份包含单个项目、指定上下文和单个宇宙工厂的完整工程，配上对应的原型数据。检查工厂的有效后端和预算，避免本地覆盖改变预期的测量路径。计时包含回写和重解，排除加载游戏数据的时间。没有显式外供的虚拟科研目标按地点和科技包合并后核对实际产量。

```powershell
$env:METATORIO_STRESS_DOC = 'D:\bench\project.metatorio'
$env:METATORIO_STRESS_DUMP = 'D:\bench\data-raw-dump.json'
$env:METATORIO_CG_TRACE = '1'
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench stress_universe_file -- --ignored --nocapture
```

默认只打印结果。运行前指定 `METATORIO_STRESS_OUTPUT` 为新文件路径，可导出验证通过的工程。已有文件不会被覆盖。比较两次运行时应核对目标、约束和成本，同成本的机制组合与迭代轮数可能不同。
