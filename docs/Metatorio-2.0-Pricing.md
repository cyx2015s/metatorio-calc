# 第三方候选生成与列定价

列生成把“先构造哪些变量”“给定对偶价，还缺哪些变量”留给游戏和扩展。数学层处理带上下界的稀疏线性规划。这里的定价指线性规划的检验数，和为现有配方计算市场报价是两件事。

## 选择接入点

| 已有输入 | 接口 | 需要自行处理的语义 |
| --- | --- | --- |
| 完整稀疏矩阵 | [matrix](../crates/metatorio-solver/src/matrix.rs) | 行、列、上下界、成本与变量解释 |
| 已知的有限活动目录 | [activities](../crates/metatorio-solver/src/activities.rs) 的 `Program` | 资源身份、每个活动及其净系数、支持程度 |
| 能按需生成的列 | [master](../crates/metatorio-solver/src/master.rs) 的 `Restricted` 与 `Generation` | 哪些变量必须预置，如何证明漏列不会改善，如何从接受的列还原游戏状态 |
| Factorio 候选与定价 | [Candidates](../crates/metatorio-runtime/src/auto_plan/candidates.rs) 与 [Pricing](../crates/metatorio-runtime/src/column_gen/pricing/providers.rs) 两个能力 | 在合法机型中选择新候选族，或实现局部配方、采矿和作者工作点的搜索与报价策略 |

增量求解需要 `highs` 特性。`Restricted` 只持有数值模型，不认识游戏、物流、星球、品质、污染、外供或缺料政策。[生产适配器](../crates/metatorio-production/src/column_gen.rs) 把守恒、目标表达式、独立预算等投影到这个模型。非严格供给下“没有任何生产者才允许免费缺料”依赖完整目录，不能由一个开放种子集推出。生产列生成不接受该策略。Factorio 自动规划原本就按严格供给建模，手工求解仍按工厂设置执行。

[阶段驱动](../crates/metatorio-solver/src/master/driver.rs)由有限目录和动态生产模型共用。报价只读本轮投影，不能替换模型、改常数、调容差或改变已解变量的含义。新行要允许历史方案在新增方向取零，没有进展时仍有未检查的方向会明确失败。固定矩阵的预算、指标、前沿及原单位对偶见 [Study](../crates/metatorio-solver/src/study.rs)。只有在候选已确定时才能将 `Program` 直接交给 `into_study`。

## 独立游戏

先加入全部约束行和有强制取值、可取负值的变量。`Generation::register` 接收一个可以借用原生模型的 `Pricing` 实例，每轮按候选族调用一次。各族可以使用相同的局部整数键。`Generated::columns(family)` 只返回这一族获准加入的列，列被接受并不意味着解中用量大于零。`RowId`、`ColumnId` 和 `FamilyId` 带模型身份，不能把另一次建模时的编号拿来取价或回写。

下面的连续下料模型每卷成本 2，宽 9，一段宽 2，每卷最多 4 段。只有同一种产品，允许多产且无其它约束，因此每卷少切几段不会更优。这个证明只适用于该模型。完整可执行版本见 [Generation 的文档测试](../crates/metatorio-solver/src/master/pricing.rs)。

```rust
use metatorio_solver::{Error, matrix::{Bounds, RowId}};
use metatorio_solver::master::{Coverage, Generation, Offers, Prices, Pricing, Restricted};

struct Cuts { demand: RowId }

impl Pricing for Cuts {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
        let n = 9 / 2;
        let terms = [(self.demand, n as f64)];
        if !offers.contains(n) && prices.reduced_cost(2., terms)? < 0. {
            offers.add(n, Bounds::NONNEGATIVE, 2., terms)?;
            return Ok(Coverage::Exhausted);
        }
        Ok(Coverage::NoImprovement)
    }
}

fn run() -> Result<(), Error> {
    let mut lp = Restricted::new();
    let demand = lp.add_row(Bounds::at_least(12.))?;
    let mut engine = Generation::new(lp);
    let cuts = engine.register(Cuts { demand });
    let solved = engine.solve()?;
    let (key, id) = solved.columns(cuts)?.next().unwrap();
    assert_eq!((key, solved.point.value(id)?, solved.point.cost), (4, 3., 6.));
    Ok(())
}
```

- 只延迟下界为 0、允许取 0 的变量。`Offers::add` 使用真实成本，定价时让 `Prices::reduced_cost` 处理阶段。在可行性阶段，已有真实列和待选列的成本都视为 0，独立约束的价格照计。成本阶段按 `c − Aᵀπ` 计算。给同一行提供多个系数时先归并，再取价和入模。
- `Pending` 表示搜索尚未完成。没有任何一族能补列又缺少证书，或用完了轮次预算，返回未完成。`NoImprovement` 只证明当前价格下没有可改善方向。`Exhausted` 永久停止调用该族，仅当所有变量都已经提交时才能使用。限额中的一轮会访问所有尚未耗尽的族，批量上限对每族单独生效。
- **中立驱动不能独立推断自定义生成器隐藏的列。** 假报遍历完成会使解失去保证。建议在小规模上显式构造完整矩阵作独立对照。开放目录缺少将来列的尺度信息，超出原生表示范围的列应显式换单位或返回错误。直接使用 `Restricted::add_column_with_rows` 追加新行时，该行在此前所有列上的系数必须确为 0。
- [Foundry 的原生实现](../crates/metatorio-foundry/src/game/pricing.rs) 只把购买列预置到主问题。它自行解释原料、燃料和网络容量，允许注册不同的混料搜索策略，在游戏层确认报价和空批次的完整性。游戏可以有自己的 `pricing` 契约，无需引入 Factorio 类型。

## 为 Factorio 注册替换策略

宿主可分别安装 `factorio::install_game`、`factorio::install_services` 与 `factorio::install_providers`。只安装前两项时可以直接注册自己的实现。以下形式假定两种插件类型已实现相应 trait。黑盒用例 [pricing_extensions.rs](../crates/metatorio-runtime/tests/pricing_extensions.rs) 提供完整实现。

```rust
use ecs_app::App;
use metatorio_games::{Games, Provider};
use metatorio_runtime::{Runtime, factorio, auto_plan::candidates::Candidates, column_gen::Pricing};
use std::sync::Arc;

let mut app = App::new();
factorio::install_game(&mut app);
factorio::install_services(&mut app);
metatorio_runtime::solve::planning::install_providers(&mut app);
app.provide::<Provider>(Provider::new::<Candidates>(
    "mini", "紧凑机型", "偏好小占地", Arc::new(Compact)
).preferred());
app.provide::<Provider>(Provider::new::<Pricing>(
    "first", "首个改善", "按声明顺序", Arc::new(First::default())
).preferred());
let games = app.try_finish(Games::assemble).unwrap();
let runtime = Runtime::with_games(games);
```

也可以先调用 `factorio::install` 装好标准实现，再注册无 `preferred()` 的替代项，通过 `games.set_preference("factorio", "pricing", Preference::Provider(id))` 指定实现并用 `runtime.install_games(games)` 更新宿主。选择对该安装实例生效。已发出的任务继续读取旧快照，切换后再切回也不能把旧结果写入。独立使用无宿主的底层枚举与列生成函数时采用其内建算法。

### 候选与定价的保证范围

- `factorio.plan` 的默认实现 `optimize` 会按可用算法选用列生成或完整建模。`physical` 显式保留每个物理配置，适合小模型的独立对照。大型插件族的多个配置可能在数学上完全等价，按物理身份枚举的费用仍随全部组合数增长。自定义规划器可以在同一快照内比较这两种求解，也可以用 [Job::select](../crates/metatorio-runtime/src/solve/planning.rs) 按位置挑选一批物理候选。此时最优性只对所选集合成立。宿主仍负责校验、恢复要求保留的行和核准写回。
- `factorio.candidates` 的默认实现为 `ranked`。`Generator::generate` 在当前地点可用的配方制造机、矿机或泵中重排合法候选，前 `remaining` 名进入后续展开。已固定的合法偏好不参与替换，同一机型不同品质仍各自保留。候选策略必须对相同输入给出确定结果，热级闭包和最终遍历可能分别调用。它不接管科技与地点许可、燃料计量、模块组合、手工行验证。禁用候选服务会阻止自动规划、候选重算和追加报价，已有机制仍能求解。
- 普通厂、宇宙各地点、全量建模、延迟列和候选报价共用此选择。新工程默认不限制机型数。显式限制（包括旧文件里保存的 3）在排除不可用的选择后生效并显示截断提示。即使对已选集合证明最优，也不表示所有被排除机型都不可能更优。
- `factorio.pricing` 的 `fast` 使用已编译价格与必要的物理复核。`expanded` 对每个尚未加入的代表配置做完整展开。两者共用同一物理候选与约束，差别在取价和优先次序。等效果组合可以只定价代表列，物理报价仍保留不同配置。固定列、辅助转换、星际运输和主问题调度仍由游戏实现负责。
- 第三方可以从 `Round::probe` 取得紧凑的效果、机型、活动与有符号的 `budget_adjustment`，用自己的估算先筛选。正式提案仍按该列在当前阶段的真实物理流复核。只有由本轮产生的 `Offer` 可被接收。只要本轮确实补列，可以提前结束搜索。若要报告 `NoImprovement`，每个还有候选的族必须至少有一次完整检查，可用 `Round::scan` 补齐。多次局部检查不会自动合成完整证明。没有扫描、跳过未知列、发现改善后仍报告无改善、提交重复列都会失败。
- 检查的是 Factorio 既有的检验数标准。可行性阶段和免费列接收任何负值，正成本列的相对阈值由原始成本下界决定，不会因对偶量大而放宽。这不证明后端无舍入误差。没有可用的默认定价服务时，在可走列生成的场景中给出提示并使用完整模型。机器、配方与二者的指定组合、外购、设备耗电和带符号污染可参加专用定价，允许上下界各自付费偏离。成本上下限纳入同一目标的采购、处置和付费偏差。不能按该机制族可靠计算的逐列净流约束等走完整模型。指定了不存在的提供者、服务已禁用时的显式请求以及定价器自身报错，都不能伪装成成功的空批次。

[成本行](../crates/metatorio-production/src/column_gen.rs)的影响贯穿两个阶段。实际报价提交原始成本。若需要自行估算，取 `Round::cost_factor` 乘以实际列价，可行性阶段也不能一概忽略列价。成本行在上下界两侧都可能有价格。设目标阶段指示为 `I`，成本行有效价格和为 `πc`，则乘数为 `I − πc`。可行性阶段 `I = 0`，乘数仍可能为负。若至少花费 3、最多一台机器，空机成本 2 而装模块后为 3，物料对偶即便为零仍必须找到装模块的列。[组合反例](../crates/metatorio-runtime/tests/energy_pricing/combinations.rs)验证这条路径。再扣除真实物料的对偶贡献，并按 `Round::probe` 中的约定计入独立约束。快速排序不能替代正式检查。示例见[总成本](../crates/metatorio-production/tests/cost_rows.rs)和[排放与用电](../crates/metatorio-runtime/tests/energy_pricing.rs)。

### 由作者声明的有限设备

[电镀槽的定价器](../example/extensions/plating/pricing.rs)用 `proposal.process()` 取得完整 `ProcessKey`，按作者的类型构造偏好键。它选择查哪些候选，不能自己填写报价、净流或预算。即使两列的资源余额相同，毛搬运量、单档额度或禁用状态也可能不同。单独的 `mode` 测量可计量特定选择的设备负荷。全量物理对照、限制重排与反例见[电镀试验](../example/extensions/plating/README.md)。

这里延迟的是决定是否把选择物化为主问题列。当前宿主先取得作者声明的完整有限集合。手工选择、生成限制、科技和地点评估在报价之前完成。只有通过筛选的点才参与当前问题的覆盖检查。用于判定物理可行的候选不可按单个字段的命中数或菜单页截断。

### 品质效果的组合与候选去重

在 Space Age 的低温工厂中，三个品质插件 3 各贡献 +0.025，三个速度插件 3 各贡献 −0.025。逐个用浮点数相加会留下约 6.94 × 10⁻¹⁸ 的正数，凭空增加多个品质的产出，甚至让同列最小产出和数兆瓦耗电之比超出后端范围。两枚传奇品质插件的 +0.0625 与五个 −0.025 也应恰好抵消。

[ModuleEffects](../crates/metatorio-core/src/mechanic/effects.rs) 对能够按本地原型规范 `EffectValue` 的四位小数单位严格往返的品质值，使用整数累加。其余值用带补偿的浮点和保留，包含塔分发、脚本与微小修正。接收器限制仍按原顺序应用。该处理没有改变速度、产能、耗能和污染的累加次序，也没有在数学内核设置忽略小数的阈值。

编写新的组合搜索时，在仍可加装插件或接收塔效果的阶段，使用 `ModuleEffects::key()` 判定后续计算能否共享。还要核对可选后缀、原型、禁用项和其它影响成本或约束的条件。对 +0.025 加 10⁻¹⁸ 后，取 `total()` 仍可得到 +0.025，但继续加入 −0.025 时，应当保留 10⁻¹⁸ 的实际贡献。详见[物理反例](../crates/metatorio-core/tests/quality_sum.rs)及[前缀共享和两阶段定价对照](../crates/metatorio-runtime/src/column_gen/pricing/tests/replay.rs)。

## HiGHS 输入单位与拒绝条件

检查可行解不足以发现漏掉的廉价方向。以 `min 10⁻¹² x + y` 为例，要求 `10⁻¹⁰ x + y ≥ 1`、`0 ≤ x ≤ 10¹⁰`、`y ≥ 0`。移去第一个系数后，`y = 1` 的代价是 1，仍符合原始约束。原问题可取 `x = 10¹⁰`，代价仅 0.01。[回归测试](../crates/metatorio-solver/tests/highs_representation.rs) 同时检查原始用量、原始行价和变化后的上下界。

[原生输入检查](../crates/metatorio-solver/src/lp/native.rs) 覆盖冷启动、热更新与受限主问题。提交的非零矩阵系数必须满足 `10⁻⁹ < |a| < 10¹⁵`，有限端点和成本的绝对值必须小于 `10²⁰`。调用者显式声明的无穷端点仍代表无界。这里的边界指当前版本在装载时使用的单位。

- 已知完整矩阵时，若遇到太小的系数，尝试对该列取二的幂作为单位 `u`，令 `x = u z`。全列与成本乘以 `u`，两端界除以 `u`。返回原始用量并按原约束校验，行价不变。该次变换的模型不会作为原坐标的热更新模板。有限活动目录已经有自身的行列单位选择，完整和延迟求解共享同一份变换。
- 开放主问题不知道将来各列的范围。插件可在注册时明确选用行单位，或在自己的列生成器里对变量、成本、上下界和回写应用同一换算。若装载时仍有系数或端点会被忽略、误读为无穷或丢失边界，返回 `UnsupportedModel`，不把错误当作不可行、无界或无改善的证明。该实现没有尝试所有行列缩放组合，也不保证浮点求解完全没有舍入误差。

依据为本地 Cargo 缓存中 [Cargo.lock](../Cargo.lock) 锁定的 crates.io 源码。原有 `good_lp 1.15.3` 的 `src/solvers/highs.rs::try_into_inner` 和现在直接提交的稀疏模型都经 `highs 2.4.0` 的 `src/lib.rs::Model::try_new` 调用 `Highs_passLp`，此后再设置 `small_matrix_value` 无法恢复装载时已丢弃的项。默认值与比较方向见 `highs-sys 1.15.0` 内的 `HiGHS/highs/lp_data/HighsOptions.h`、`lp_data/HighsLpUtils.cpp` 与 `util/HighsMatrixUtils.cpp`。升级后端时应复核这组边界测试。

## 复核

在仓库根目录运行下列命令。真实样本来自仓库内的 `assets/data-raw-dump.json`，无需外部 Mod。

```sh
cargo test --locked -p metatorio-solver --no-default-features --features highs --doc
cargo test --locked -p metatorio-solver --no-default-features --features highs --lib master::
cargo test --locked -p metatorio-solver --no-default-features --features highs,microlp --test highs_representation
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test pricing_extensions
cargo test --locked -p metatorio-core --test quality_sum
cargo test --locked -p metatorio-runtime --no-default-features --features highs --lib rounded_prefix_aliases
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test column_gen_bench space_age_budget:: -- --nocapture
```

黑盒案例中，12 件每秒的订单在紧凑机型下用 4 台，按占地计成本 4。标准机型占地为 2，满速只需 1 台，成本 2。漏掉两个加速插件导致最优值错误停在 12 的反例由空证书测试覆盖。

[Space Age 双预算](../crates/metatorio-runtime/tests/column_gen_bench/space_age_budget.rs) 把电磁科技包从雷神星送回新地星，机器上限 2、轨道采购上限 0.25/s。已验证的全量矩阵 15,683 列，默认列生成从 3,542 加到 3,559 列。两者与 `expanded` 及[故意把所有候选都报为有利的插件](../crates/metatorio-runtime/tests/column_gen_bench/space_age_budget/pricing.rs) 最终均为 60.35，预算都取等号。该插件分多轮提出 43,138 次检查，仅 53 次得到实际改善提案。列数和检查次数是本次运行的观察值，会随求解器基和搜索顺序变化。
