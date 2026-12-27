# metatorio-solver

Metatorio 的线性规划建模与多后端求解调度层，无 GUI 依赖。

## 支持的求解后端

项目通过 `ProjectSettings.solver`（[`LpSolver`](src/lp_solver.rs)）选择后端，默认编译启用全部 4 个选项：

- `highs`（**HiGHS**，默认）：内置 C++ 源码编译的工业单纯形求解器，包含针对数值退化循环的有界重试阶梯；
- `clarabel`（**Clarabel**）：纯 Rust 内点法（IPM）求解器；
- `microlp`（**microlp**）：纯 Rust 轻量单纯形求解器；
- `soplex`（**SoPlex**）：通过 `vendor/soplex-sys` 补丁和 `vendor/boost` 头文件编译，写入稀疏 MPS 后启用 SoPlex 精确有理数模式（feas/opt 容差为 0）。

## 调度原则

- `lp.rs` 直接分发至项目所选后端，不再在适配层做二次原模型拒绝或跨后端静默回退；
- 不可行、无界、数值失败和超时由所选后端按原始语义报告；
- 若某后端未编译进当前二进制（Cargo feature 未开启），返回明确错误提示。

## 通用活动目录的列生成

第三方游戏可以将原生输入编译成一组行和有限的活动列。索引、净项、成本、单位与物理结果由同一程序持有。完整 LP 直接提交全部列。[HiGHS 列生成](src/activities/generation.rs)一开始就声明所有行，每轮对全部尚未提交的列计价。可行性阶段按人工变量目标计价，成本阶段再使用原成本。这里节约的是交给后端的矩阵，源目录仍在内存中。Factorio 的机器和插件组合另有按需定价实现。

**长链反例。** 257 道工序各耗前一阶段的产物，每道成本 1。前 256 个余额要求相邻工序用量相同，最后交付 1。最优成本显然为 257。只看当轮负检验数，每次只发现上游一列。旧版在第 256 轮报告未完成。即使另有成本 300 的现成供给，找到可行解后仍可能在成本阶段遇到同样问题。

现在先保留按检验数选中的全部批内候选。若还有空位，对入选的跨行活动，沿原始净系数检查必须配对的方向。设该列使用量为正，给某行带来的贡献为负。若该行要求至少为零或更高，其他列必须给出正贡献。有且仅有一个这样的供给者时，可以提前提交它。处置方向对称。等式只沿必需的方向扩展，右端有余量时不强推。按进入批次时标记的列号防止循环，最后按声明顺序建模。

这一步只增加主问题里的列，后续仍对未入选的列完整计价。缺少对侧、对侧不唯一、预算不足都不能直接判定不可行或最优。默认每批最多 256 列，最多 256 次扫描，耗尽会明确返回 `pricing incomplete`。可改用完整 LP 或在 Rust 侧指定合适的 `GenerationLimits`。方向索引首次需要时扫描稀疏矩阵，按行保存两个位置。64 位构建每行 16 字节，批次另有一组列号。详见[链、闭环与反向消耗](tests/activity_chain.rs)以及[独立对照](tests/activity_oracle.rs)。

## 连续编辑时的 HiGHS 热启动

普通工厂和宇宙工厂的数值求解各有两层可复用状态。[Runtime 的计算模板](../metatorio-runtime/src/solve/calculation.rs)核对目录、有效游戏状态、设置、运输成本、行顺序及变量结构。若只需更换目标右端项，可以直接沿用展开结果和已准备的稀疏矩阵。模板每个运行时、每类工厂仅保留一份。未命中时仍按冻结输入重新建模。预算、需要额外燃料分派等情形走相应的完整路径。

HiGHS 会话只有在变量上下界、列顺序、约束类型和各行稀疏系数一致时才复用原生模型与已有基，更新变动的目标量、表达式常数和成本。存在多个等价最优解时，热启动选出的组合可能与重新求解不同。

原生模型由专用线程持有，最后一个会话引用释放后线程退出。并发请求遇到忙碌的会话或包含空约束行时直接独立求解。热启动未成功时丢弃旧模型，并用同一后端从头求解。自动规划的列生成有独立的主问题，不占用编辑会话。

在仓库根目录可对照真实工厂连续改量 100 次的三条路径。普通工厂的计时包括游戏状态准备、求解和解码，不含快照构造、可达性计算、IPC 和界面渲染。宇宙工厂用例另外比较从 World 读取及固定输入的代价。两个测试都核对求解结果。

```sh
cargo test --release -p metatorio-runtime --no-default-features --features highs --lib target_edit_timings -- --ignored --nocapture
cargo test --release -p metatorio-runtime --no-default-features --features highs --lib universe_rhs_timings -- --ignored --nocapture --test-threads=1
```

## 常用命令

```sh
# 仅跑纯 Rust 单纯形后端测试（无需 C++ / CMake）
cargo test -p metatorio-solver --no-default-features --features microlp

# 检查单个后端编译
cargo check -p metatorio-solver --no-default-features --features microlp
```
