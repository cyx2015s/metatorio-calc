# 一个有七档电流的电镀槽

这是用于验证第三方扩展的假想 Mod。所需设备与物品见 [dump.json](dump.json)。标准游戏没有这台设备。例子只使用公开注册接口，不用游戏内脚本，不占用配方、品质和机器名称的含义。

## 安装与试验

把 [provider.rs](provider.rs) 作为宿主的 `plating` 模块。它和 [pricing.rs](pricing.rs) 互相独立。前者给出全部可用的设备设置和物理行为，后者选出优先试的列。只装前者时，标准自动规划仍能定价。只需要手工生产时可以仅安装工作点契约与提供者。

```rust
let mut app = ecs_app::App::new()
    .add(metatorio_runtime::factorio::install)
    .add(metatorio_recommend::install);
app.provide::<metatorio_games::Provider>(plating::provider(1..=7, [512, 0]));
app.provide::<metatorio_games::Provider>(pricing::provider()?);
let mut games = metatorio_games::finish(app, metatorio_games::Games::assemble)?;
games.set_preference(
    "factorio", "pricing",
    metatorio_games::Preference::Provider(pricing::POLICY.into()),
)?;
```

可执行宿主见[定价与工程回放](../../../crates/metatorio-runtime/tests/process_pricing.rs)和[桌面编辑会话](../../../crates/metatorio-factorio-host/tests/support/edit_session.rs)。前者分别用默认地点和显式地点下同一张订单，后者可以在工作区按作者字段挑选完整设置。文件里记录 `plating`、修订 `1` 和由作者的 `Setting` 生成的选择键。手工选择、规划采用、指定档位的[设备额度](limit.json)与重开都认这个键。不能从显示文字、声明顺序或某一页的序号恢复键。更新会改变旧选择含义时，请更换修订。

从工作区根目录用 nightly 运行以下命令。最后两项是大目录的单独测量。

```sh
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test process_pricing
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --test process_pages
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test process_pricing plating_scale -- --ignored --nocapture --test-threads=1
cargo test --locked -p metatorio-factorio-host --no-default-features --features highs --test process_pages plating_ipc_bytes -- --ignored --nocapture --test-threads=1
```

## 独立核算

每个电流档 `c` 满负荷处理 `r = c / 4` 块每秒，功率为 `1 + (r − 1)²` MW。每块空白件需要 `2 + rack / 256` 个挂具，全部原样返还。挂具在平衡行里抵消，进出两边都要计搬运量。这里的连续量描述稳态，实际开工仍需挂具。

订单每秒交付一件成品，不允许多产，电镀槽负荷至少一台，用电至多 1 MW。各档每台耗电至少 1 MW，因此总负荷等于一台，且每个在用档位只能是第四档。禁用它，订单无解。若改为 17/16 MW，第三档和第五档各半台就能满足交付。

按每台占地 1、每块空白件外购价 0.5、每件每方向搬运费 0.25 计算，第四档的每秒成本为 `1 + 0.5 + 0.25 × (2 + 2 × (2 + rack / 256))`。当挂架 0 的额度为 0.25 台、次优挂架为 512 时，成本为 `3 × 0.25 + 4 × 0.75 = 3.75`。额度放宽至 0.5，成本降为 3.5。边际为 −1。两种挂架对净物料和功率的贡献完全相同，按净流合并它们会算错。

## 作者与宿主各自负责什么

- 作者在安装时声明设备、各个合法设置、筛选字段、前置条件与毛端口。当前必须能给出有限全集。工具不会替作者证明所有可能设置都已列出。
- 宿主在每个作用域处理地点、科技、可用品质、禁用行和用户限制。候选按已安装的选择键确定。设备额度、功率和吞吐成本都按本次工作点的实际列复核。
- 定价插件可优先尝试偏好的设置。没有改善时，例子交还标准报价器核对其余列。插件不能直接提交系数、伪造价格或把局部探测当作终止证明。
- 推荐只提供可编辑的候选。可以按 `hanger` 找到依赖挂具的工作点，推荐结果本身不保证满足当前订单或存在启动库存。

实际测量和边界见[审查记录](../../../docs/Metatorio-2.0-Audit.md)与[定价接口](../../../docs/Metatorio-2.0-Pricing.md)。
