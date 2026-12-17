# Runtime 并发与锁纪律

> 背景：`AppState` 只有一把 `Mutex<Runtime>`，而 `Runtime` 里混着四类性质完全
> 不同的东西——可变文档、大块只读原型仓库、派生缓存、以及需要数十秒的求解。
> 早期实现里 `dispatch` **一上来就上锁**，并在持锁状态下执行完所有副作用
> （`execute_command`），于是任何一次编辑触发的求解/落盘都会阻塞 MCP 工具
> 调用、GUI 的其它交互、甚至只读快照，也让不同工厂无法并行规划。

本文记录现在的锁纪律，改代码前请先读这一页。

## 三条规则

1. **R1 — 锁内只做「读快照 / 写增量」**，不做纯函数计算。
2. **R2 — 任何 >1ms 的工作（LP、BFS、JSON、fs、网络、子进程）一律移出锁**，
   用版本戳回写。
3. **R3 — 派生结果各自用自己的缓存锁**，缓存键必须包含输入版本。

## 结构

```
AppState {
    runtime: Mutex<Runtime>,          // 只保护「状态变更 + 短读」
    solve_jobs: SolveJobs<SolveResult>,          // 求解调度（单飞 + latest-wins）
    autoplan_jobs: SolveJobs<(SolveSnapshot, Vec<Mechanic>)>,
    context_loads: KeyLocks,          // 同一上下文只读盘解析一次
    contexts: Mutex<ContextRegistry>, // 上下文清单（磁盘元数据）
    project_paths / locales: Mutex<...>,
}

Runtime {
    state: RuntimeState,                        // 文档 + revision + dirty
    contexts: HashMap<String, Arc<PrototypeStore>>,  // Arc：取快照是 O(1)
    accessibilities: Mutex<HashMap<ProjectId, Accessibility>>,
    accessibility_epoch: AtomicU64,             // 每次失效 +1
    graph_cache: Mutex<HashMap<String, Arc<GraphData>>>,
}
```

`dispatch` 只把 **reducer** 放进短临界区，随后逐条执行命令，每条命令自己
决定锁的边界：

```rust
let outcome = { state.runtime.lock()?.dispatch(message)? };   // 微秒级
for command in &outcome.commands {
    execute_command(&app, &state, command).await;             // 各自短锁 / 锁外
}
```

## 快照—计算—发布

求解只依赖一份快照，因此可以脱离锁在任意线程上跑：

- `Runtime::solve_snapshot_inputs(project, factory) -> SolveSnapshot`
  （锁内，微秒级）：Arc 拷贝 store/依赖图、克隆项目/工厂文档、带上
  `revision` 与 `accessibility_epoch`。
- `solve_snapshot_with(&snapshot, &accessibility)` / `plan_auto_plan(...)`：
  纯函数，锁外执行。
- `SolveSnapshot::resolve_accessibility()`：冷缓存时现算可达性（py 上下文
  约 2.5s），同样在锁外。
- 回写一律带版本校验：
  - `cache_accessibility_if_current(project, revision, epoch, a)` —— 只有文档
    版本与失效代次都没变才写入，否则会留下过期可达性。
  - `document_matches(&snapshot)` —— 自动规划/清理回写前校验，避免覆盖用户
    在规划期间的编辑。

项目级只读重计算用 `ProjectSnapshot` + `productivity_view` / `ordered_milestones`。

## 求解调度（`solve_jobs.rs`）

- **同 `(project, factory)` 串行、不同工厂并行**（每键一把异步锁，计算跑在
  `spawn_blocking` 上）。
- **latest-wins 合并**：快照在拿到键锁**之后**才取，排队请求因此看到最新文档；
  若身份（文档版本 + 可达性代次 + store 实例）与上次一致，直接复用结果。
- **求解期间文档又变了 → 再算一轮**（最多 `MAX_ROUNDS` 轮）。
- 失败不缓存。

## 命令分类

| 类别 | 命令 / 路径 | 处理方式 |
| --- | --- | --- |
| 状态变更（微秒） | reducer、`EnsureQualityLimit`、`ClampModules`、`EnsureMachineCompat` | 短锁 |
| 派生计算（长，可丢弃） | `Recompute`、`AutoPlan`、`Cleanup` | 锁外算 → 版本校验 → 回写 |
| 只读重计算 | `accessibility` / `productivity` / `milestones_ordered` / `mechanic_flow` / `solar_balance` / `implicit_sources` / `catalog_index` / `suggest` / `allowed_modules` | 锁内取快照 → 锁外算 → 短锁回填缓存 |
| 需 store 的项目级批量写 | `SetDefaultMilestones`、`UseBestModules`（`planning.use-best-modules`） | 在 `Runtime::dispatch` 进入 reducer 前解析（reducer 无 store），再走 `finish`：revision/dirty/Persist/Recompute |
| 外部 IO（长） | `Persist`、`LoadProject`、`LoadGameContext`、`LoadCachedContext`、`CloseProject` | 锁内取/写增量，读盘/写盘/子进程在锁外 |

`Outcome` 的构造器命名即意图：`meta`（只落盘，不求解）/ `solve_factory` /
`solve_all`。改名、排序等纯元数据变更走 `meta`，不再白跑一次整厂求解。

**自动规划的严格供给契约**：`plan_auto_plan` 构建 LP 时**写死** `strict_source = true`
（与工厂设置无关），回写走 `RuntimeState::apply_auto_plan`——它同时把工厂的
`strict_source` 置为 true。理由：规划按严格供给给出 A，而普通重解按工厂设置可能
给出 B（非严格会「凭空借入」缺失原料），同一个工厂两套结果；实际使用中反复出现
「忘了开严格供给 → 看到错误结果」。因此调用方不需要预先开严格供给；`apply_auto_plan`
在「机制等价且已严格供给」时返回 `changed = false`（不落盘、不重解），只差标记时
只补标记（不重新分配机制 id，保住前端选择态）。

命令失败的送达路径：GUI 与 MCP 共用 `run_commands` 汇总回执。MCP 把失败放进
工具回执的 `errors`（非空即 `isError`）；GUI 的 `dispatch` 命令把失败广播成
`command-error` 事件，由前端写进「操作」错误条。求解/上下文类命令另有
`solve-error` / `context-error`。**任何一侧都不要丢弃回执**——落盘（自动保存）、
关闭项目等失败没有专属事件，丢弃就等于失败在界面上完全不可见。

`execute_command` 的 match **没有通配分支**：新增 `RuntimeCommand` 变体会在
编译期暴露，而不是静默不执行。

## 已知剩余项

- `icon` 仍是同步命令，在主线程上读 PNG 文件（前端已缓存图标，影响有限）。
- 「默认里程碑」（`ProjectAction::SetDefaultMilestones`）在锁内遍历全部实体推导
  科技瓶集合（一次性操作）；它已收敛进 `dispatch` 管线，改文档后由 `finish`
  统一递增 revision、落盘并重解全部工厂。
- LP 求解器本身不可中断：现在的策略是「不启动过期任务」，不做 mid-solve 取消。
- 两个客户端同时改同一工厂仍是「后写覆盖」；求解结果按 revision 丢弃过期值，
  但文档层面的冲突提示尚未实现（见 `docs/mcp-design.md` 决策 45）。

## 交互求解和列生成的性能验证

普通工厂在每个 Runtime 中保留最近一次成功构建的 LP 模板。快照共享这个槽位，取出不可变模板后立即释放锁。复用前逐项核对原型库实例、游戏状态、求解器、物流成本、工厂设置、供需模式、外部输入、机制和目标结构。目标量和表达式常数可独立变化。重复目标按首次出现的顺序合并，然后更新末尾的目标等式并重新求解。求解失败时，完整重建以提供诊断。模板不保存求解结果，跨版本复用也不会改变结果所属的快照版本。

HiGHS 在普通工厂和宇宙工厂各有一个独立的后台模型。矩阵结构兼容时可以复用基，并发占用时独立求解。宇宙工厂仍会重新展开机制并组装矩阵。

自动规划的列生成独立于交互缓存。对输入和输出没有同品质同物品重叠的电驱配方，可把物品流量惩罚直接加到输入单价、从输出单价扣除。有返还的配方按每个物品的净流量计算惩罚。采矿等需要展开的候选在一次规划中最多缓存 16,384 个组合的流和成本，所有星球共用这个额度。超过额度仍照常计算。每轮用当前对偶价格重新定价，第一阶段忽略真实成本。

在仓库根目录用 nightly 和真实 Space Age 数据运行以下 PowerShell 命令。第一项轮换测量冷求解、仅复用 HiGHS 模型和额外复用 LP 模板，排除快照、可达性计算和界面开销。第二项对照全量枚举。第三项输出稀有处理器规划中枚举、主问题和定价的分段耗时。

```powershell
cargo test --release -p metatorio-runtime --no-default-features --features highs --lib target_edit_timings -- --ignored --nocapture
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench benchmark_quality_tiers_real_dump -- --nocapture
$env:METATORIO_PLAN_PROFILE = "1"
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench pricing_timings -- --ignored --nocapture
Remove-Item Env:METATORIO_PLAN_PROFILE
```

### 六地量子处理器基准

用仓库内的太空时代数据，分别按普通、稀有和传说品质规划量子处理器。每次都要求在 Nauvis 交付 0.5 件/秒。计时从列生成自动规划开始，包含写回后重解。按地点、物品和品质检查实际供给，记录耗时、主问题列数、采用的候选数和成本。三档品质只走列生成，全量枚举成本对照仍由常规工厂和电磁科技包用例覆盖。

保持 `METATORIO_FULL_ENUM_AUTOPLAN` 未设置。下面的计时用例需显式运行，可设置 `METATORIO_CG_TRACE=1` 查看每轮的主问题和定价耗时。

```powershell
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench universe_column_generation_timings -- --exact --ignored --nocapture
```

### 使用外部工程测试宇宙自动规划

准备一份包含单个项目和单个宇宙工厂的完整工程，以及它对应的原型数据。测试在内存中选择 HiGHS，按工程设置运行自动规划，计时包含机制回写和重解，排除加载游戏数据的时间。对没有显式外部供给的虚拟科研目标，按地点和科技包合并目标量并逐项核对实际产量。

```powershell
$env:METATORIO_STRESS_DOC = 'D:\bench\project.metatorio'
$env:METATORIO_STRESS_DUMP = 'D:\bench\data-raw-dump.json'
$env:METATORIO_CG_TRACE = '1'
cargo test --release -p metatorio-runtime --no-default-features --features highs --test column_gen_bench stress_universe_file -- --ignored --nocapture
```

默认只打印结果。运行前设置 `METATORIO_STRESS_OUTPUT` 为新的文件路径，可以导出验证通过的工程。已有文件不会被覆盖。保持 `METATORIO_FULL_ENUM_AUTOPLAN` 未设置，避免切换到全量枚举。

严格产出时，列生成收敛后再单独验证所选机制。若缩小后的模型无法复现主问题成本，尝试补入检验数接近零的备选列，再筛选并复算。验证失败时返回诊断，避免提交无法重解的规划结果。HiGHS 可能因时间限制切换算法，因此相同输入的轮数和同成本方案可能不同。
