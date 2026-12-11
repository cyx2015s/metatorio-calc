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

## 连续编辑时的 HiGHS 热启动

普通工厂和宇宙工厂各保留最近一次交互求解的模型。每次编辑仍从当前快照展开机制、组装 LP。只有变量上下界、列顺序、约束类型和各行稀疏系数一致时，才复用 HiGHS 模型与已有基，更新变动的目标量、表达式常数和成本。模型存在多个等价最优解时，热启动选出的机器组合可能与重新求解不同。

原生模型由专用线程持有，最后一个会话引用释放后线程退出。并发请求遇到忙碌的会话或包含空约束行时直接独立求解。热启动未成功时丢弃旧模型，并用同一后端从头求解。自动规划的列生成有独立的主问题，不占用编辑会话。

在仓库根目录运行以下命令可复测真实工程连续改量 100 次的性能。计时从机制展开开始，到生成求解结果为止，不含快照构造、可达性计算、IPC 和界面渲染。

```sh
cargo test --release -p metatorio-runtime --no-default-features --features highs --lib target_edit_timings -- --ignored --nocapture
```

## 常用命令

```sh
# 仅跑纯 Rust 单纯形后端测试（无需 C++ / CMake）
cargo test -p metatorio-solver --no-default-features --features microlp

# 检查单个后端编译
cargo check -p metatorio-solver --no-default-features --features microlp
```
