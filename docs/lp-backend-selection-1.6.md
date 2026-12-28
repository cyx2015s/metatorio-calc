# 项目级 LP 后端选择

> 本文记录 1.6 版的行为与构建方式。现行版本通过 `scope: "settings"` 的 `set-value` 设置 `solver`。项目默认值显式传 `target: null`，普通工厂和宇宙工厂可单独覆盖。见[当前设置与继承规则](settings-scopes.md)。

## 行为

每个项目在 `ProjectSettings.solver` 中选择一个后端：

| 值 | 后端 | 类型 |
|---|---|---|
| `clarabel` | Clarabel | 纯 Rust 内点法 |
| `highs` | HiGHS | 原生单纯形 |
| `microlp` | microlp | 纯 Rust 单纯形 |
| `soplex` | SoPlex | 内置 patched `soplex-sys`，exact rational MPS 路径 |

默认构建包含四个后端。新项目、缺少 `solver` 的旧项目，以及使用 `rust-certified` 或 `rust-based` 的旧项目，按 HiGHS、Clarabel、microlp、SoPlex 的顺序选择当前构建支持的首个后端。再次保存时会写入新标识。旧版专属的证书和换基统计不再生成。其他未知标识仍会报错。

SoPlex 选项通过本地 `vendor/soplex-sys` patch 内置编译（C++17、MSVC `/EHsc`、
Windows `libsoplex.lib` 链接名修正），并带上 `vendor/boost` 的
Boost.Multiprecision 头文件。适配器写稀疏 MPS，把 read/solve/check/sync
模式设为 rational，feas/opt tolerance 设为 0，走精确有理数路径。

## 不再做的事

适配层不再：

- 用原始 LP 复核返回解；
- 拒绝证书未接受的解；
- 在失败后切换到其他后端；
- 在自动规划回写后重建子模型做自检；
- 把写回方案放宽到 LP 支持的并集。

HiGHS 的[交互式热启动](../crates/metatorio-solver/README.md)未成功时使用同一后端独立重算。
所选后端返回 `Ok` 就直接使用；`Infeasible`、`Unbounded`、数值错误和
超时按其原始错误返回。后端不可用（未编译对应 feature）返回明确错误。

## 构建

```powershell
# 四个后端
cargo build -p metatorio-headless

# 只编一个纯 Rust 后端
cargo build -p metatorio-headless --no-default-features --features microlp

```

## 代码入口

- `metatorio-solver/src/lp_solver.rs`：枚举、feature 可用性、默认值；
- `metatorio-solver/src/lp.rs`：四个后端的直接分发；
- `metatorio-solver/src/soplex_backend.rs`：SoPlex MPS 适配；
- `metatorio-runtime/src/document.rs`：项目设置；
- `metatorio-app/src/routes/+page.svelte`：项目设置中的后端下拉框。
