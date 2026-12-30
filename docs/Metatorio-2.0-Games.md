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

## 只给所选游戏安装工具

从根目录运行以下命令。每行都可单独构建。先用 `games` 核对当前程序实际提供的操作、输入和默认实现。

```sh
cargo run --locked -p metatorio-headless --no-default-features --features dsp,network,highs -- games
cargo run --locked -p metatorio-headless --no-default-features --features dsp-logistics,highs -- games
cargo run --locked -p metatorio-headless --no-default-features --features factorio,browser,marginals,highs -- games
cargo run --locked -p metatorio-headless --no-default-features --features dsp,foundry,catalog,browser,marginals,highs -- games
```

这四行分别验证过以下组合。

| 构建 | 应看到 | 不随它安装 |
| --- | --- | --- |
| DSP 加网络 | `mechanisms`、`constraints`、`pricing`、`network` | Factorio、目录浏览、物流扩展、边际分析 |
| DSP 物流 | 分馏、能量、喷涂等机制，`spray-settings` 与 `transport` | 通用网络、浏览器与边际分析 |
| Factorio 加浏览和边际 | `browse`、`catalog` 与 `marginals`，并保留该游戏的基础规划 | 其它游戏、网络与布局 |
| DSP、Foundry 与模型目录 | 三个加载器均有 `marginals`，其中 DSP 有 `catalog` 检索 | Factorio 和网络 |

[产品装配](../crates/metatorio-bundle/Cargo.toml)中的 `browser`、`network` 和 `marginals` 仅转发给已启用且提供此功能的游戏。`recommend` 与 `insights` 目前只在选了 Factorio 时生效。只打开工具开关不安装游戏。`dsp-tools` 是为 DSP 选择编辑器、浏览、网络和价格的组合。`dsp-logistics` 独立安装物流扩展及其自身的操作。`foundry-layout` 为 Foundry 提供独立的布局服务。`catalog` 作为构建选项是一个独立活动目录加载器，和两个游戏同名的目录查询能力分属不同命名空间。

[Factorio 游戏包](../crates/metatorio-factorio/src/lib.rs)与 [DSP 游戏包](../crates/metatorio-dsp/src/lib.rs)都提供 `install(&mut App)`。前者把运行时、可选工具、本地生产清单与项目检查器的装配留在游戏侧。自建程序可以仅依赖该游戏包和 `metatorio-games`，不需要桌面、工作区、脚本或其它游戏。宿主如果希望自己决定每个提供者，也可以直接使用单独的契约与实现。Rust 编译时选择、安装时选择、运行时偏好缺一不可。禁用已安装的实现不会减少二进制依赖。

### 实际使用可选分析

在 PowerShell 7.3 及以上运行。第一个例子从同一套声明读到一个原型及相关活动。第二个在现有工厂上求目标与预算边际。第三个允许黄铜示例的显式近似。

```powershell
cargo build --locked -p metatorio-headless --no-default-features --features factorio,foundry,browser,marginals,highs
$hostExe = (Resolve-Path target/debug/metatorio-headless.exe).Path
$sample = 'example/extensions/line-exchange'
& $hostExe game factorio "$sample/review.metatorio" --data "$sample/dump.json" --selection '{"project":1,"scope":{"factory":2}}' --capability catalog --input '{"kind":"item","query":"iron-plate","exact_id":true}' --view
& $hostExe game factorio "$sample/review.metatorio" --data "$sample/dump.json" --selection '{"project":1,"scope":{"universe":7}}' --capability marginals --input '{}' --view
& $hostExe game foundry crates/metatorio-foundry/fixtures/brass-oriented.json --capability marginals --input '{"allow_approximate":true}' --view
```

`marginals` 的 `dual` 实现按原始单位提供价格。输入选项由游戏定义。Factorio 的 `candidates` 要求完整枚举规划候选，DSP 的 `automatic` 使用自动候选，目录模型的 `revision` 可锁定上次预览。网络分区不能用这些影子价格反推。接入新游戏时可分别实现[目录关系](../crates/metatorio-browser/src/lib.rs)、[有向流图](../crates/metatorio-network/src/lib.rs)和[价格报告](../crates/metatorio-insights/src/lib.rs)。

## 写一个能撤销的编辑器

保存工程和导出设备清单是两个独立操作。只读游戏实现 `Document` 并通过 `Game::document` 注册。能保存原生文件的游戏再实现 [`Writable`](../crates/metatorio-games/src/document/editing.rs)，改用 `Game::writable` 注册。`games` 中的 `document.writable` 表示宿主能否拿到完整原生副本，关掉所有编辑器也不应改变这个值。导入警告来自 `Document::warnings`，在打开时即可查看，不必先求解或序列化。

以下是从 Bash 对上述样例做一次编辑。`game` 读取表单，`game-edit` 独立打开输入，应用选中的编辑器，只把结果发到标准输出。两个命令都不会改动源文件。

```sh
order=crates/metatorio-foundry/fixtures/brass-oriented.json
cargo run --locked -p metatorio-headless -- game foundry "$order" --capability parameters
cargo run --locked -p metatorio-headless -- game-edit foundry "$order" --capability parameters --input '{"orientation/mixer@1":"mirror-east"}'
```

结果中的 `changed` 描述是否接受了一次原生编辑。`saved.document` 是新文件文本，`saved.selection` 是重开时使用的 JSON 文本。两者都应原样传回，防止大整数经过前端浮点转换。原型等伴随数据仍由宿主提供。即使 `changed` 为假，导入时也可能发生迁移，先检查 `saved.warnings`。

仅需升级工程或核对写入结果时，使用 `game-copy`。它只要求游戏注册文档写入器，即使当前禁用编辑器和求解服务也可以使用。以下命令将副本和重开信息返回到标准输出，保留输入文件。

```bash
cargo run --locked -p metatorio-headless -- game-copy foundry "$order"
```

直接读取返回的 `document`、`selection` 和 `warnings`。MCP 提供 `game_capabilities`、`evaluate_game`、`copy_game_document`、`edit_game_copy` 与 `cancel_analysis`。传入原文来操作副本，无需授予工具本机写路径。

1. 游戏决定一次编辑能做什么。[Editable::propose](../crates/metatorio-games/src/document/editing.rs) 创建与当前版本绑定的草稿，调用编辑器，最后由游戏验证并冻结提议。游戏可以返回 `Ok(None)` 表示没有修改。即使 LP 完全相同，改变设备朝向也需要一个新版本。
2. 编辑器实现 `Capability` 和 `Editor`，注册 `Service::editor` 与一个或多个 `Provider`。`schema` 和 `edit` 都拿到本次选定的实现。`edit` 还拿到当前文档的只读借用与游戏借出的草稿，返回 `Result<(), String>`。它必须检查真实输入和权限，不能假定调用方读过表单。用 [Selected::required](../crates/metatorio-games/src/lib.rs) 获取能力声明的依赖，传递时保留同一次安装和同一个实现选择。
3. [Factorio 班次编辑器](../crates/metatorio-runtime/tests/game_parameters.rs)只装入 `factorio::install_game` 和自己的实现。它先用 `ScopeDraft::dispatch` 写入，再用 `read` 查看更新后的 World。切换工程、文件操作、后台任务、跨厂写入或任一步失败，都会阻止整组发布。已有游戏规则仍可产生联动，例如抬高继承的品质上限。只需改变参数可见性时可以直接替换 [Parameters](../crates/metatorio-runtime/src/factorio/parameters.rs) 的提供方。
4. [DocumentHost](../crates/metatorio-games/src/host.rs) 在锁外打开、计算和编写提议，应用时重新检查取消状态与会话票据。桌面窗口最多保留 128 个原生版本，每次撤销重做也会换票据。第三方要保持已发布实例不可变，跨版本共享内部可变对象会破坏历史。下载副本不证明已经成功写盘。

### 使用原生面板

完整桌面的文档页可与项目编辑器同时使用。桌面应用和原生应用也可用 `--games` 直接打开游戏工具。工具内的历史独立于主工程。只嵌入游戏面板的应用可关闭 `metatorio-native` 默认特性，传入 `Games`、Tokio 工作线程和本地文件选择函数。普通面板不依赖默认游戏或数学后端。需要现成窗口时开启 `desktop` 并调用 `desktop::run_games`。[独立示例](../crates/metatorio-native/examples/workshop.rs)只注册 Foundry。

```sh
cargo run --locked -p metatorio-native --no-default-features --features desktop,workshop --example workshop
cargo tree --locked -p metatorio-native --no-default-features --features desktop,workshop -e normal
```

用上面的黄铜工程打开，选择参数编辑，把混料设备的朝向改为镜像向东。应用后再运行基础求解，勾选允许稳态近似。成本仍是 625。另存到新路径，检查设备朝向。拒绝覆盖源文件属于宿主职责。

原生与 Svelte 入口按字段定义生成表单。字符串枚举可以使用 `enum` 或有 `const` 和 `title` 的 `oneOf`。需要保留精确文本的十进制默认值和标识符请声明为字符串。省略字段、提交空文本、提交布尔假各有含义。嵌套结构可以输入 JSON，复杂根结构保留整份原文。视图只负责辅助输入，插件拥有校验责任。专属图形交互仍需相应的视图代码。

### 例子 · 复核一行设备并关联另一座工厂

[设备复核](../crates/metatorio-factorio-insights/src/review.rs) 是独立的编辑器。嵌入时给 `App` 添加 `metatorio_runtime::factorio::install_game` 和 `metatorio_factorio_insights::review::install` 即可。全功能宿主已装入。可替换行筛选提供方，范围偏好是可继承的检查字段，标记及关联是显示组件。两者都不改变目标或求解。

```sh
doc=example/extensions/line-exchange/review.metatorio
dump=example/extensions/line-exchange/dump.json
cargo run --locked -p metatorio-headless -- game factorio "$doc" --data "$dump" --capability review --selection '{"project":1,"scope":{"factory":2}}'
cargo run --locked -p metatorio-headless -- game-edit factorio "$doc" --data "$dump" --capability review --selection '{"project":1,"scope":{"factory":2}}' --input '{"row":"project/1/factory/2/row/3","status":"reviewed","related":"project/1/universe/7/row/8","note":"核对电耗"}'
```

这个[对照工程](../example/extensions/line-exchange/review.metatorio)的两条线每秒各需 10 单位矿和 40 W，启用或禁用复核插件，地面及平台的成本应分别保持 70 和 80。

从返回的 `result.properties` 读取当前允许的选项。向 `game-edit` 发送 `{"row":"…","status":"reviewed","note":"核对卸货点","related":"…"}`，两个地址分别照抄 `row` 与 `related` 的 `const`。行地址包含项目、工厂类型、工厂号和行号。读者可以修复旧档歧义和超界编号，不能从原文件猜地址。省略 `related` 保留原关联，传空串解除关联。`status` 也可选 `pending` 或 `clear`。清除标记只传地址和操作。用单独一次 `{"include-disabled":"exclude"}` 隐藏停用行，`include` 包含，`inherit` 恢复项目值。提交后重新读取表单。见[双向跨厂、无插件重开和筛选回归](../crates/metatorio-factorio-insights/tests/review.rs)。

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

`Selection`、`Solve` 和 `Operation::Input` 按游戏声明的 Rust 类型解码，缺省输入均为 `{}`。具名结构要求对象，不能用 `[true,null]` 代替混料授权。向量、元组等仍可用数组。对于自行解释任意 JSON 或先收集数据再尝试多个 `untagged` 分支的类型，插件作者需要自行排除歧义。[参数检查](../crates/metatorio-json/src/records.rs)只作用于调用参数，原生文件的加载和旧档迁移由游戏负责。

原生参数中的整数字面量支持 `i64` 与 `u64`。跨 JavaScript 传递大编号时请保留原始 JSON 文本。Factorio 按文件中的完整 ID 选取工程和工厂，导入后可能将其重编为会话内地址。出现 `remapped-scope` 提示时，请按原始文件 ID 重发下次命令。这个映射不影响其他游戏，Lua 输入仍限有符号 64 位整数。

已有 Clap 应用可以像 [headless](../crates/metatorio-headless/src/main.rs) 那样用 `#[command(flatten)]` 嵌入 `metatorio_games::cli::Command`，再把本次装配结果交给 `command.execute(...)`。独立命令 `cli::run` 和 headless 启动时显式使用 `Games::with_provider_env()`。例如 `METATORIO_PROVIDERS=foundry/recommend=fast,foundry/export=-` 让 workshop 默选最快设备，同时禁用导出。`--provider` 能覆盖偏好，无法绕过禁用。拼写错误、同一能力指定两次或选择未安装的实现都会报错。嵌入式客户可直接传 `metatorio_games::select_providers(games, text)`。注册、打开文档和运行命令本身不读取环境。

### 不启动完整工作区的接入方式

如果只需要命令、简单编辑和工具调用，安装 [ecs-app](../vendor/ecs-app) 与 [metatorio-games](../crates/metatorio-games/src/lib.rs) 即可，具体功能按需增加。

| 需求 | 宿主的做法 | 可运行的验证 |
| --- | --- | --- |
| 文档与选择 | 在 `App` 注册游戏，只对需要的能力注册 `Service` 和 `Provider` | `cargo test -p metatorio-games --all-features` |
| 简单参数 | 用 `metatorio_forms::Fields::schema` 生成可提交字符串的对象表单，`edit_draft` 处理私有草稿 | [独立窑炉](../crates/metatorio-forms/tests/kiln.rs) |
| 自有 UTF-8 编码 | `TextEditor::with_writer` 读原文、重写、验证并核对重开后的字段。未编辑时只声明字段 | `cargo test -p metatorio-forms` |
| MCP | 将 `metatorio_game_mcp::GameServer::new(games)` 交给 rmcp 传输。已有服务实现 `GameTools` 合并路由，统一取消编号 | [二进制附件与编辑测试](../crates/metatorio-game-mcp/tests/workshop.rs) |
| 自建 GUI | `games` 开启 `host`，复用 `DocumentHost`。原生面板的 `workshop` 构建不需要 `workspace` | [独立窗口](../crates/metatorio-native/examples/workshop.rs) |

`python scripts/check-architecture.py --standalone` 仅复制这组库和测试，校验脱离产品源码仍能运行。需要 Python 3.11 或以上版本。游戏使用自有算法时无须引入 LP。要复用稀疏线性代数或延迟定价，可单独引入 `metatorio-solver`，再按游戏含义选择是否采用 `metatorio-production` 的进出口政策。

### 从独立文档窗口重开同一份文件

[第三方窑炉](../crates/metatorio-game-mcp/tests/support/kiln.rs)同一份注册用于命令行、MCP stdio、交互文档和进程内测试。它只知道订单件数与托盘容量。原文 `0009` 搭配两个字节 `ff 04`，每炉装四个，求解为三炉。规范化保存前须知晓前导零会消失。将数量改为 `9007199254740993`，经过撤销、重做、下载，再把下载的文本分别交给 CLI 与 MCP 重开，三个入口都得到 `2251799813685249` 炉。若经 JavaScript Number 回写，会少一件并少算一炉。

在装有浏览器测试依赖的机器上运行 `pnpm --dir metatorio-app test:kiln-browser`。[示例进程](../crates/metatorio-game-mcp/examples/kiln.rs)处理真实文档、修订和编辑。浏览器用测试管道替代 Tauri 传输，模拟窗口和文件选择。未启动原生 WebView。其它两个入口使用实际命令和 stdio。`pnpm --dir metatorio-app test:games-browser` 还会把[文档界面](../metatorio-app/src/lib/documents)与必要的共享资源单独复制到临时项目，对照两个构建的产物，再验证独立窗口。独立项目没有 SvelteKit 的 tsconfig，构建配置显式指定了类字段初始化语义。

### 组装不同的 Factorio 产品

例如基础 LP 加一个推荐器，无须安装网络分区或布局算法。Factorio 的候选生成属于游戏自身的规划能力。选定 LP 后端的 Cargo 特性由宿主开启。

```rust
use ecs_app::App;
use metatorio_games::Games;
use metatorio_runtime::{factorio, suggestion::Recommendations};

fn install() -> Result<Games, String> {
    let games = App::new()
        .add(factorio::install_game)
        .add(metatorio_recommend::install)
        .try_finish(Games::assemble)?;
    assert_eq!(games.select::<Recommendations>(None)?.id(), "catalog");
    Ok(games)
}
```

在通用游戏入口中，Factorio 的 `recommend` 接受含 `flow` 的 JSON 对象。可选 `search` 为关键字，`offset` 为跳过的匹配数。结果中 `total` 是该提供者的推荐总数，`matched` 是符合查询的数量。`entries` 每页最多 40 条，每项保留 `ordinal` 和可执行的 `suggestion`。`processes` 只附带本页用到的工作点。下一页按本页实际条数推进，不能用原始序号替代匹配偏移。通用入口没有桌面本地化包。参见[同一扩展的两路对照](../crates/metatorio-shell/tests/process_pages.rs)。

要用自己的实现，把最后一个 `add` 换成 `.add(metatorio_runtime::suggestion::install_service).add(my_recommender)`。参照[第三方推荐回归](../crates/metatorio-runtime/tests/recommendations.rs)注册 `Provider::new::<Recommendations>`，该用例只使用契约和真实工程。网络分析由 `metatorio_runtime::factorio::network::install_service` 安装操作，`metatorio_factorio_network::install_providers::<Network>` 提供两种可选实现。第三方只需读取 [Factorio 求解结果](../crates/metatorio-factorio-output/src/lib.rs)，无需链接整个 Runtime 来实现算法。浏览契约由 `metatorio_browser::install_service` 安装，内置实现另外开启 `details`。旧版 Factorio 蓝图服务已经[退役](Metatorio-2.0-Blueprint.md)。

需要完整桌面组合时使用 [metatorio_bundle::BUNDLED](../crates/metatorio-bundle/src/lib.rs)。`BUNDLED.install()?` 用编译时的清单，`AppState::configured(BUNDLED)` 读取用户的宿主配置。宿主完全自建时用 `metatorio_extensions::Extensions::assemble(app)?`，`AppState::with_extensions(extensions)` 直接接收结果。读取含规则副本的 dump 要使用该安装的目录步骤，不能把另一个安装缓存的私有列当成本次插件的产物。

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

- 游戏原型扩展如果要在普通宿主和独立命令里一致运行，用 `Service::prepare` 绑定到安装的能力。文档加载只使用所属游戏的私有导入槽，活动适配器另有宿主槽。Factorio 由 [ProjectLoader](../crates/metatorio-runtime/src/factorio/loader.rs) 一次确定目录、上下文身份和显示字段。调用顺序遵守 `requires`，与发现列表的顺序无关。只给检查器注册的宿主私有处理步骤不会自动跟随游戏能力。装载阶段负责建立目录或附加组件，逐列定价时不再运行这些回调。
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
