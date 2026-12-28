# 注册游戏与可替换的算法

一个游戏可以只提供原型查询，也可以让多个团队为同一类问题提供不同算法。[metatorio-games](../crates/metatorio-games/src/lib.rs) 负责装配、发现与选择。游戏定义每个能力的 Rust 接口，保管文档、求解输入、应用变更所需的凭据。注册表不依赖特定游戏、求解器或图形界面。

## 先运行一个独立应用

[workshop](../crates/metatorio-foundry/examples/workshop/main.rs) 只装入 Foundry 和[社区插件](../crates/metatorio-foundry/examples/workshop/community.rs)。它与 `metatorio-headless` 共用 [CLI](../crates/metatorio-games/src/cli.rs)，无需链接 Factorio 的 runtime、原型、桌面端或 Lua。默认构建使用纯 Rust 的 microlp。以下命令在仓库根目录的 Bash 中运行，读取[黄铜混料工程](../crates/metatorio-foundry/fixtures/brass-oriented.json)。

```sh
order=crates/metatorio-foundry/fixtures/brass-oriented.json
cargo run --locked -p metatorio-foundry --example workshop -- games
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --input '{"allow_approximate":true}'
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability recommend --provider compact
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability recommend --provider fast
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability export --provider equipment --input '{"allow_approximate":true}'
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability export --provider reserve --input '{"allow_approximate":true}'
```

`games` 列出游戏、原生文档参数、能力、实现、有效偏好和不可用原因。`game` 的两个位置参数是游戏 ID 和文件路径。输入文件用 `-` 时从标准输入读取 UTF-8 原文。`--selection` 选择工程内的目标，`--input` 给出本次操作的参数，两者都传 JSON 文本。省略 `--capability` 调用基础求解。结果包含 `game`、`capability`、`provider` 和游戏返回的 `result`。参数解析之后的执行错误以 JSON 写入标准错误，进程返回失败。求解状态、是否可行与保证范围由游戏解释。

| 请求 | 应看到的结果 |
|---|---|
| 基础求解 | `result.answer.cost` 为 625，`provider` 为 `null` |
| 推荐 `compact` | 单台占地最小的 `mixer@2`，3 × 2 格 |
| 推荐 `fast` | 兼容的最快设备 `mixer@3`。速度更高的 `cold` 不支持所需热模式 |
| 导出 `equipment` | 成本 625，含设备、朝向、真实端口和应力负荷的清单 |
| 导出 `reserve` | `mill` 剩余约 0 SU，`aux` 剩余 5000 SU |

社区插件给已有导出能力新增 `reserve`，同时独立定义 `recommend` 及两种实现。推荐借用原文中的设备，不要求已求解。推荐的单台设备符合热模式和端口要求，仍可能无法独立完成订单。基础求解与两类导出都使用连续设备、平均燃料和初装工具充足的稳态假设，省略授权会拒绝求解。这个样本没有模拟 Minecraft 存档、离散时序和三维布线。主程序默认未安装这个社区插件，可通过 `games` 核对各自的实际清单。

## 让自己的应用提供同样的命令

在宿主中为 `metatorio-games` 开启 `cli` 功能，声明 `ecs-app` 与自己的游戏包依赖。一个只提供原生命令的应用只需组装插件。以下是[只安装 Factorio 的宿主](../crates/metatorio-runtime/examples/factorio_lp.rs)。

```rust
fn main() -> std::process::ExitCode {
    metatorio_games::cli::run(ecs_app::App::new().add(metatorio_runtime::factorio::install_game))
}
```

这个宿主未安装推荐、浏览、规划、定价等可选能力。`games` 仅列出 `factorio`，其 `capabilities` 为空。用同一份[采购工程](../example/extensions/purchases/sample.metatorio)的原型和设备做基础 LP，普通工厂与宇宙工厂的成本分别为 14 和 117。

```sh
dir=example/extensions/purchases
cargo run --locked -p metatorio-runtime --no-default-features --features microlp --example factorio_lp -- games
cargo run --locked -p metatorio-runtime --no-default-features --features microlp --example factorio_lp -- game factorio "$dir/sample.metatorio" --data "$dir/dump.json" --selection '{"project":1,"scope":{"factory":2}}'
cargo run --locked -p metatorio-runtime --no-default-features --features microlp --example factorio_lp -- game factorio "$dir/sample.metatorio" --data "$dir/dump.json" --selection '{"scope":{"universe":5}}'
```

每新增一个游戏或算法插件，组合根可再接一个 `.add(install)`。游戏使用 `Game::document::<D>` 注册实现 `Document` 的原生读入和基础求解。让能力接受外部命令时，再为它实现 `Operation`，用 `Service::command::<C>` 注册。只有描述中带 `input_schema` 的能力才能经 `--capability` 调用。内部强类型接口仍可只在 Rust 中使用。需要附加文件的游戏用 `Document::DATA` 给它命名，命令行从 `--data` 读取原始字节，交互宿主可在 `games.open` 前用 `games.companion(game)?` 查询文件选择提示。返回 `None` 表示单份文档即可，缺少游戏或原生文档入口则报错。

`Selection`、`Solve` 和 `Operation::Input` 按游戏声明的 Rust 类型解码，缺省输入均为 `{}`。具名结构要求对象，不能用 `[true,null]` 代替混料授权。向量、元组等仍可用数组。对于自行解释任意 JSON 或先收集数据再尝试多个 `untagged` 分支的类型，插件作者需要自行排除歧义。[参数检查](../crates/metatorio-games/src/document/arguments.rs)只作用于调用参数，原生文件的加载和旧档迁移由游戏负责。

原生参数中的整数字面量支持 `i64` 与 `u64`。跨 JavaScript 传递大编号时请保留原始 JSON 文本。Factorio 按文件中的完整 ID 选取工程和工厂，导入后可能将其重编为会话内地址。出现 `remapped-scope` 提示时，请按原始文件 ID 重发下次命令。这个映射不影响其他游戏，Lua 输入仍限有符号 64 位整数。

已有 Clap 应用可以像 [headless](../crates/metatorio-headless/src/main.rs) 那样用 `#[command(flatten)]` 嵌入 `metatorio_games::cli::Command`，再把本次装配结果交给 `command.execute(...)`。独立命令 `cli::run` 和 headless 启动时显式使用 `Games::with_provider_env()`。例如 `METATORIO_PROVIDERS=foundry/recommend=fast,foundry/export=-` 让 workshop 默选最快设备，同时禁用导出。`--provider` 能覆盖偏好，无法绕过禁用。拼写错误、同一能力指定两次或选择未安装的实现都会报错。嵌入式客户可直接传 `metatorio_games::select_providers(games, text)`。注册、打开文档和运行命令本身不读取环境。

## 编写和组合插件

游戏、能力、实现有三种独立的 [ecs-app 槽位](../vendor/ecs-app/src/lib.rs)。

| 槽位 | 由谁声明 | 唯一性 |
|---|---|---|
| `Game` | 游戏包 | 游戏 ID |
| `Service` | 游戏包或独立扩展 | 同一游戏内的能力 ID |
| `Provider` | 提供算法的插件 | 同一能力内的实现 ID |

ID 区分大小写，首字符为 ASCII 字母或数字，其余字符还可用 `.`、`-`、`_`。注册顺序决定同级的展示顺序。无论先安装哪个包，`Games::assemble` 都会检查重名、缺少所有者、标记类型不符和多个默认实现。游戏可以只声明能力，暂不安装任何实现。

新增一种算法时，导入游戏已经发布的能力标记。下面的宿主保留混料规则，只安装自定义的成本导出。

```rust
use ecs_app::App;
use metatorio_activity_io::{NativeExport, loaders::{self, Loaders}};
use metatorio_foundry::game::{self, Export};
use metatorio_games::{Games, Provider};
use std::sync::Arc;

fn install_cost(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Export>(
            "cost", "成本", "导出本次求解的每秒成本",
            Arc::new(|solution| {
                NativeExport::json("成本", Vec::new(), &solution.plan().cost)
            }),
        ).preferred(),
    );
}

fn main() -> Result<(), String> {
    let games = App::new()
        .add(game::contracts)
        .add(install_cost)
        .try_finish(Games::assemble)?;
    assert_eq!(games.select::<Export>(None)?.id(), "cost");
    let readers = App::new().add(loaders::install).try_finish(|slots| {
        games.bind_adapters(slots)?;
        Loaders::assemble(slots)
    })?;
    assert!(readers.descriptors().iter().any(|d| d.id == "foundry"));
    Ok(())
}
```

想同时保留内置的设备清单，可以用 `game::install` 代替 `game::contracts`，并移除 `cost` 的 `.preferred()`。宿主可在绑定加载器前调用 `games.set_preference("foundry", "export", Preference::Provider("cost".into()))`。每个能力最多一个 `.preferred()`。没有默认实现时，即使只装了一个实现，也要显式选择。`Preference::Disabled` 拒绝包括点名实现的所有新请求，`Preference::Default` 恢复安装时的规则。

新增能力时，发布一个标记类型，实现 `Capability`，声明 `GAME`、`ID` 和 `type Provider`。接口可用 `dyn Trait` 或 `dyn Fn`，实现须可安全跨线程共享。以推荐为例，`dyn for<'a> Fn(&'a Project) -> Option<&'a Machine> + Send + Sync` 让 Rust 检查返回值不能比输入文档活得更久。实现者必须引用同一个标记，复制同名常量和相同签名会在装配或选择时失败。

## 宿主和文件边界

- 用 `games.descriptors()` 做发现。`games.resolve(game, capability, provider)` 检查外部地址并返回实际实现 ID。`games.select::<C>(provider)` 用调用方已知的能力类型取得借用的实现，`.shared()` 可以把选中的实现交给工作线程。只在任务开始时选择一次。
- 只有本来就可省略的算法才用 `games.optional::<C>()` 探测默认实现。未注册、没有默认实现或已禁用时得到 `None`。标记与已注册的接口类型不匹配会报错。用户明确指定的实现需要用 `select`，不要因查找失败换成其他算法。
- `games.clone()` 共享当前装配。用 `app.try_finish(|slots| games.extend(slots))` 为新宿主增加能力。失败不会修改旧实例。改变偏好也只影响当前副本。已发出的任务仍持有旧实现。发布结果时可以用 `same_instance` 核对安装身份，并继续核对游戏文档、数据版本与任务身份。插件内部自行维护的可变状态需要游戏自己的版本控制。
- 装配好的 [Foundry 加载器](../crates/metatorio-foundry/src/lib.rs) 持有所选导出器。更改偏好后要重新绑定。预览、冻结、未请求导出、授权不足、版本不符或求解失败都不会调用它。缺失或禁用导出器时仍能完成求解，显式请求导出会得到不可用原因。
- [原生解](../crates/metatorio-foundry/src/game.rs) 绑定到本次输入。有限目录中，`Compiled::export_with` 会验证 `Program::owns_plan`。同一方案可交给多个实现。只改端口朝向也可能保持 LP 指纹不变，不能把旧解交给重编译后的设备表。
- [活动工程](../crates/metatorio-activity-io/src/project.rs) 仍保留原文与完整冻结目录。加载器版本标识原生解析、编辑和几何规则。宿主额外安装的输出算法和当前偏好不随文件保存。缺少适配器时可取回原文，或独立求解冻结目录。冻结目录没有设备几何、被排除项和原生回调。

这套注册机制供同一编译内的 Rust 插件使用。它不加载动态库，也不让任意网络请求调用本机函数。添加已有接口的新实现可复用原来的调用方。新的输入类型、专属编辑器或写入动作仍需宿主决定如何展示、授权和提交。脚本声明、字段表单和冻结重放可按需复用[现有活动接口](extension-development.md)。

## 检验真实按需定价

启用 HiGHS 后，独立应用还提供 `foundry/pricing`。以下命令需要原生编译环境。

```sh
order=crates/metatorio-foundry/fixtures/brass-oriented.json
cargo run --locked -p metatorio-foundry --features highs --example workshop -- game foundry "$order" --capability pricing --provider scan --input '{"allow_approximate":true}'
METATORIO_PROVIDERS=foundry/candidates=frontier cargo run --locked -p metatorio-foundry --features highs --example workshop -- game foundry "$order" --capability pricing --provider best --input '{"allow_approximate":true}'
cargo test --locked -p metatorio-games --features cli
cargo test --locked -p metatorio-foundry --features highs --test games
```

[原生按需规划器](../crates/metatorio-foundry/src/game/pricing.rs) 与完整目录共用物料、热模式、手选、端口、燃料和负荷规则。初始主问题只有显式购买列。每轮给插件一份借用的设备候选与原单位行价。插件可以调用 `Round::reduced_cost`，使用与提交完全相同的物理展开。可行性阶段对真实列使用零成本，成本阶段使用实际成本。`scan` 按输入顺序提交一批改进列，`best` 每次只提交一个约化成本最低的候选。

插件提交的是本次求解内的设备序号。游戏校验资格、价格、批量上限，主问题拒绝重复列。若插件返回空批，游戏检查所有尚未提交的设备。发现仍有改进项就报错。达到轮数上限也会失败。该样本仍需遍历并验证原文中的设备，只省去预先构建所有稀疏列的工作。一般的无限候选空间需由对应算法提供自己的完备性论证。

每秒 100 锭的订单要求三类设备的等效台数满足 `x + 2y + 3z = 750`，应力限制为 `x + 4y + 10z ≤ 1000`。相减可得 `2y + 7z ≤ 250`，因此总成本 `750 - y - 2z ≥ 625`。取 `x=500, y=125, z=0` 达到这个下界。[对照测试](../crates/metatorio-foundry/tests/games/pricing.rs) 加入 200 台昂贵备选后仍要求相同结果，并检查 `best` 向主问题提交的列不超过 6 个，含 3 个外供。

完整目录的列生成继续用于可移植重放。按需入口直接使用 [master](../crates/metatorio-solver/src/master.rs) 的原生数值范围，极端系数或无法验证的解可能收到明确的数值诊断。它不会退回其他算法，也不会用本次提交过的少量列冒充完整目录。
