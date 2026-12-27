# Runtime 并发与锁纪律

桌面界面和同一进程的 MCP 共用 `AppState::runtime`。一次点击和一条外部工具调用可能交错执行。独立启动的进程有各自的文档、历史和任务队列，即使它们读取同一份游戏数据。

接入新编辑器时，先确定要保护的对象。显示草稿、刷新文档和发布求解结果，各有自己的有效性判断。

| 场景 | 读取时保留 | 返回时怎么判断 |
| --- | --- | --- |
| 用户开始编辑 | 实际显示的值、项目与目标 ID、当时的 `EditGuard` | 原样交给 `dispatch_checked`，由运行时核对这个动作依赖的对象 |
| 增量刷新文档 | 已成功安装的文档所属会话和 `revision` | 确认会话、`base` 和行身份，再替换对应数据 |
| 展示已有生产线的数值解 | 工厂或宇宙的求解代际和游戏数据代际 | 两者都有效时可以跨过无关的界面改动复用 |
| 发布自动规划 | 原始作用域快照，包含有效设置、候选偏好和待替换的生产线 | 在运行时锁内用 `publish_plan` 或 `publish_universe_plan` 复核，再决定是否写入 |

## 一次编辑的边界

读者需要区分「未固定上下文且没有默认数据」与「项目固定了某份当前缺失的数据」。前者跟随默认选择的代次，后者跟随指定 ID 的安装或移除代次。卸载时只为仍由打开工程引用的 ID 保留移除记录。这样安装无关 Mod 包不会打断离线编辑，同一个 ID 先上线再离线也不会复活旧草稿。Rust 的 `Runtime::edit_guard`、原生工作台和 Web 的 `DocumentSync.offline_generations` 使用相应项目的代次。安装及移除不要求文档修订号变化。客户端必须应用代次元数据，即使本次没有行补丁。

[Runtime::dispatch](../crates/metatorio-runtime/src/solve.rs) 处理带游戏数据的编辑。需要保护既有草稿时，用 [Runtime::edit_guard 和 dispatch_checked](../crates/metatorio-runtime/src/solve/edit.rs)。桌面外壳对应 [app::dispatch_edit](../crates/metatorio-shell/src/app.rs)，MCP 对应 [dispatch 的 expected](mcp-design.md#提交编辑)。新建项目和全局撤销、重做没有单个目标项目，不附项目凭据。

1. 在同一次读取中取得值和凭据。打开选择器、聚焦输入框或启动后台预览时保留这份凭据。异步查询结束后不得用新凭据给旧输入续期。
2. 提交时把凭据检查和消息处理放在同一段可变借用内。若返回 `stale-edit`，本次操作没有写文档、追加历史或安排命令。保留草稿，重读目标，交由使用者核对冲突后重新提交。
3. 一条成功的普通编辑连同必要的[一致性修正](../crates/metatorio-runtime/src/state/consistency.rs)一起发布。例如切换配方时重新选择兼容机器、按有效槽位调整插件、按实际需求提升品质上限。粘贴一整套插件用 `ModuleAction::ReplaceConfig`。不要用一串清空、添加、设置数量的消息模拟事务。
4. 释放运行时锁后再执行排定的命令和广播。桌面端 `DispatchResult.changed` 描述原消息是否改了文档。自动规划由后续命令写入，即使产生了新历史，原消息的 `changed` 也可能为 `false`。MCP 的 `dispatch` 还会比较命令执行前后的版本。求解或保存失败不会撤回已经提交的编辑。分别检查命令错误、诊断和数值状态，收到 `document-changed` 后重新同步。

`EditGuard` 的 `session`、`project`、`revision`、`context_generation` 用于检测并发冲突，不提供身份认证。[代际表](../crates/metatorio-runtime/src/state/generations.rs)记录上次改动发生的版本。逐行编辑会检查机制、目标、外供或表达式条目及其依赖。整批替换和依赖顺序的动作需要检查更大的范围。由此，修改另一条独立目标后，旧机制编辑仍可能成功。同一条机制被别人改过又撤销，即使字面值相同，旧草稿仍会被拒绝。重装同名原型库、切换跟随的游戏数据也可能让凭据失效，即使文档版本未变。

若一项操作确实依赖整份工作区，可在 Rust 宿主使用 `app::dispatch_at` 并传入读取时的 `Runtime::input_version()`。它检查全局版本和可达性失效代次，失败返回 `stale-document`。独立行的日常编辑用 `dispatch_edit`，避免因无关工厂的改动丢失编辑机会。

### 字段继承也会改变输入

读取某厂的设置用 `Runtime::effective_settings`，计算时选 `settings_snapshot(project, Some(scope))`、`solve_snapshot_inputs` 或 `universe_snapshot_inputs`。项目默认值和当前工厂的有效值可能不同。跟随项目的字段会响应默认值变化，已覆盖的字段按本地值计算。即使数值相同，切换字段归属也会使依赖该设置的编辑失效。时间刻度变化会影响输入框的单位，但内部速率保持每秒计量，已求得的数值解仍可复用。切回跟随时还要检查草稿打开后该项默认值有没有变。字段操作见[作用域设置](settings-scopes.md)。

例如，旧档中的一台高品质机器可能抬高多个工厂共享的有效上限。删除该厂、撤销删除或恢复一份离线编辑的历史，都可能使旁边工厂的数值解失效。带游戏数据的运行时会比较前后的有效上限并更新受影响的代际。缺少游戏数据时可以保留原配置，不能据此证明配置在游戏中可用。读取旧档无需改写它来表示推导结果。

### 历史与文档同步

[历史](../crates/metatorio-runtime/src/state/history.rs)属于整个工作区，最多保留 128 个状态，含当前状态。撤销或重做也会发布新版本，撤销后提交有变化的分支会舍弃原重做路径。每个位置保存一份分页共享的 World 帧。恢复删除的实体时重新分配身份并重映射链接，防止旧编辑命中新行。对已加载游戏的应用，历史操作也应通过 `Runtime::dispatch` 发送 `AppMessage::History`，以便同步更新有效输入。

原生界面可以在锁内取 `RuntimeState::read_snapshot()`，同时捕获编辑凭据与匹配的原型目录，再在锁外绘制。跨 IPC 的界面调用 `sync_document`，按 [DocumentSync](../crates/metatorio-runtime/src/state/sync.rs) 处理返回值。首次调用传 `None`，以后传本地**已经安装**的版本。事件通知或命令回执上的最新版本不能充当这个参数。

- `full` 覆盖本地文档并安装同帧的求解代次。缺少作用域代次时不得把当前文档当作后续差量基线。
- `current` 表示文档内容无需替换。仍应接收历史、上下文和求解代际等元数据。
- `revision-only` 用于只改变会话组件的历史版本。接收端应核对会话和基线，保留文件内容，更新历史与修订号。
- `factory-row` 和 `universe-row` 给出完整条目。先匹配会话和 `base`，然后检查项目、作用域、位置和行 ID。任一不符就放弃这次拼接，以 `None` 重取全文。不要把输入动作在前端重放一遍。
- 并行请求可能乱序。旧响应不得覆盖已经安装的新版本。重新连接到新会话时，即使两边版本号碰巧相同，也应重新取全文。

回归入口包括 [edit_guard](../crates/metatorio-runtime/tests/edit_guard.rs)、[atomic_edits](../crates/metatorio-runtime/tests/atomic_edits.rs)、[quality_ceiling](../crates/metatorio-runtime/tests/quality_ceiling.rs)、[document_sync](../crates/metatorio-runtime/tests/document_sync.rs) 和[浏览器同步回放](../metatorio-app/tests/document-sync-browser.cjs)。

## 在锁外执行长任务

读取同一版输入、校验或提交时才持有 `AppState::runtime`。不要拿着它等待异步锁、磁盘、前端事件或工作线程。`Arc<PrototypeStore>` 可以共享，但复制工厂行、首次构造依赖图、推导默认里程碑和校验大量输入仍有实际开销。新增读接口应只取必要的范围。

- 在求解快照上用 `resolve_accessibility` 取得可达性。若缓存未命中，在锁外计算，再用 [cache_accessibility_if_current](../crates/metatorio-runtime/src/solve/access.rs) 检查版本、失效代次和原型库身份。缓存最多保留八项，按原型库实例和完整可达性选项区分。同一个项目的不同工厂可能需要不同的科技进度。
- 普通工厂按行预览用 [mechanic_flow_batch](../crates/metatorio-shell/src/app/flow.rs)。每次传同一版文档的 `revision` 和最多 `MECHANIC_FLOW_BATCH_LIMIT` 个 `(index, MechanicId)`，当前上限为 512。只复制选中的行，和单行查询共用展开逻辑。按输入位置返回，缺行或 ID 不符为 `None`，空列表则代表展开成功但没有流。禁用行也能预览。异步返回时仍须检查当前作用域、文档版本和游戏数据，丢弃过期结果。

### 求解、规划与清理

[SolveJobs](../crates/metatorio-shell/src/solve_jobs.rs) 分别为普通和宇宙工厂的求解、规划维护四组队列。每组内同一项目和工厂键串行，不同键可并行。规划与普通求解可以同时运行，写入安全性来自发布前的校验。

| 任务 | 快照和重试 | 调用者需要知道的结果 |
| --- | --- | --- |
| 已有生产线求解 | 排到后读取最新输入。`run_numeric` 按求解代际、上下文代际和原型库实例校验。计算中输入变化时最多共算三轮 | 复用时返回的是结果通过校验时的文档版本。错误不缓存，但成功返回的对象仍可能表示不可行。持续变化时稍后重试 |
| 自动规划 | 入队前取快照，锁外求候选，发布时检查规划代际、上下文、有效设置和原工厂内容 | 若目标或依赖已变，放弃旧方案。重新规划需要新的用户意图。仅改候选偏好也足以让方案失效，即使当前生产线的数值解可复用 |
| 清理未用机制 | 在对应求解队列用 `run_once` 处理原快照，提交前再核对 | 不把清理动作当作求解缓存，也不对较新的生产线自动重复删除 |

自动规划写入和写入后的重解之间允许其他编辑。即使规划没有改动行，也会取当前数值解。外壳在附加规划报告前用 `SolveOrigin::covers_plan` 核对来源。普通工厂直接通过 MCP 规划时，`stale-plan` 表示方案已经写入，但随后取得的最新数值解无法代表原方案。不能把旧报告与它拼成一份当前规划。先同步文档，再决定是否重算或重新规划。异步状态的判读见 [MCP 的规划和轮询](mcp-design.md#规划和轮询)。

默认等待上限为求解 120 秒、规划 1,800 秒。`METATORIO_SOLVE_TIMEOUT_MS` 同时覆盖两者。排队和每轮工作分别计时，端到端耗时可以更长。超时或调用方放弃等待会请求取消，底层计算在检查取消标记时才会退出。在此之前，同键的下一次请求仍然排队。

### 分析与文件操作

[分析入口](../crates/metatorio-shell/src/app/analysis.rs) 按 `run_id` 管理取消和前沿预览。发布报告、查看折点和应用折点都会检查快照。宿主最多保留四份已完成的前沿预览，按完成顺序淘汰。确认有效下标后就会取走这份预览，再检查能否写入。即使最终因冲突被拒绝，也应重新计算。桌面端编辑预算时，还会用原预算列表检查打开草稿后是否有外部替换。

[工程文件操作](../crates/metatorio-shell/src/app/project_io.rs) 在宿主内排队。保存时先取得文档快照，在锁外准备文件，并在保存流程中分别检查磁盘版本、路径归属和当前文档。期间的新编辑仍保留为未保存状态。保存后关闭若发现并发编辑，会保留打开的项目。磁盘版本检查不能排除其他进程同时写同一路径的所有竞态，多个实例应避免同时保存同一份[工程文件](project-files.md)。

桌面宿主会广播 `command-error`、`solve-error`、`universe-solve-error` 或 `context-error` 等事件。只订阅数值结果会漏掉文件失败。显示错误时也要对齐来源，避免另一座工厂或较早一次重算的错误盖住当前视图。

## 交互求解和列生成的性能验证

相同输入的结果缓存、更新目标量时复用的普通工厂 LP 模板、HiGHS 的基复用有不同的有效条件。模板只在结构和参数兼容时更新目标量与表达式常数，预算等不适用的情形会重新建模。宇宙工厂仍会重新展开并组装矩阵。测量热启动时要区分这些路径。

自动规划另有独立的定价与列生成流程。普通工厂的部分硬预算可以作为独立约束进入列生成，包括机器数、外供量、外供成本及只依赖机器、配方、外供的线性指标。软预算、依赖实际流量的指标、宇宙工厂的预算或不适合增量计算的数值情形会走全量模型。具体判定见 [column_gen/limits.rs](../crates/metatorio-runtime/src/column_gen/limits.rs)。比较前先确认实际走到的分支，不能仅凭选择了 HiGHS 推断使用了列生成。

在仓库根目录用 nightly 和真实 Space Age 数据运行以下 PowerShell 命令。保持 `METATORIO_FULL_ENUM_AUTOPLAN` 未设置。首项轮换测量冷求解、仅复用 HiGHS 模型和额外复用 LP 模板，排除快照、可达性计算和界面开销。第二项对照全量枚举。第三项输出规划中枚举、主问题与定价的分段耗时。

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
