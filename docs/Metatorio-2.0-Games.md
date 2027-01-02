# 注册游戏与可替换的算法

> 历史研究记录。文中的独立游戏、通用试算台及原生编辑器实验已退役，路径与命令对应 Git 的 `e7e3d1b3` 或更早版本。

[metatorio-games](../crates/metatorio-games/src/lib.rs) 负责注册、发现和选择。游戏可以只注册 Rust 能力，也可以提供原生文档、求解、编辑与保存。文档格式、业务校验和求解器由游戏选择。下面的命令都从仓库根目录运行，默认没有设置插件环境变量。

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

`games` 列出本次安装。`game` 的位置参数是游戏 ID 和 UTF-8 文档路径，`-` 表示从标准输入读取原文。`--selection` 选工程范围或加载器，`--input` 给出本次操作的参数，两者都传 JSON 文本。省略 `--capability` 调用基础求解。执行错误以 JSON 写入标准错误，进程返回失败。求解是否可行仍要检查游戏的报告。

默认回复包含 `game`、`capability`、`provider`、`result` 及可能的 `warnings`。加 `--view` 后，`raw` 是这份完整回复的 JSON 字符串，`view` 是游戏可选的展示摘要。下表按默认回复读取。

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

对照[组合测试](../crates/metatorio-bundle/tests/selection.rs)检查以下区别。

| 构建 | 应看到 | 不随它安装 |
| --- | --- | --- |
| DSP 加网络 | `mechanisms`、`constraints`、`pricing`、`network` | Factorio、目录浏览、物流扩展、边际分析 |
| DSP 物流 | 分馏、能量、喷涂等机制，`spray-settings` 与 `transport` | 通用网络、浏览器与边际分析 |
| Factorio 加浏览和边际 | `browse`、`catalog` 与 `marginals`，并保留该游戏的基础规划 | 其它游戏、网络与布局 |
| DSP、Foundry 与活动目录 | 三个游戏均有 `marginals`，DSP 另有 `catalog` 检索 | Factorio 和网络 |

[metatorio-bundle](../crates/metatorio-bundle/src/lib.rs) 决定产品安装哪些游戏和工具。`browser`、`network`、`marginals` 只转发给已选择且支持该功能的游戏。`recommend` 和 `insights` 只为已选择的 Factorio 安装工具。`dsp-tools` 包含编辑、浏览、网络和边际分析，`dsp-logistics` 与 `foundry-layout` 各自带上所属游戏。`catalog` 构建选项安装独立的活动目录游戏。查询能力 `dsp/catalog` 和 `factorio/catalog` 来自 `browser`。

[Factorio SDK](../crates/metatorio-factorio/src/lib.rs) 用 `install_core` 注册文档、参数、工作点、候选和规划。启用特性后还可添加 `install_browser`、`install_network`、`install_recommend`、`install_marginals` 和 `install_insights`。是否注册由[产品安装器](../crates/metatorio-bundle/src/factorio.rs)决定。`metatorio_bundle::configured_games()` 先装入本地清单，再应用宿主偏好。工作区检查器由 [BUNDLED](../crates/metatorio-bundle/src/workspace.rs) 另行加载，独立文档不会启动检查器。

### 实际使用可选分析

在 PowerShell 7.3 及以上运行，假定使用 Cargo 默认输出目录。先查原型，再对已配置的车间检查启动条件和边际。Foundry 还要求显式允许连续稳态近似。

```powershell
cargo build --locked -p metatorio-headless --no-default-features --features factorio,foundry,browser,insights,marginals,highs
$hostExe = (Resolve-Path target/debug/metatorio-headless.exe).Path
$sample = 'example/extensions/line-exchange'
& $hostExe game factorio "$sample/review.metatorio" --data "$sample/dump.json" --selection '{"project":1,"scope":{"factory":2}}' --capability catalog --input '{"kind":"item","query":"iron-plate","exact_id":true}' --view
& $hostExe game factorio "$sample/review.metatorio" --data "$sample/dump.json" --selection '{"project":1,"scope":{"universe":7}}' --capability startup --view
& $hostExe game factorio "$sample/review.metatorio" --data "$sample/dump.json" --selection '{"project":1,"scope":{"universe":7}}' --capability marginals --view
& $hostExe game foundry crates/metatorio-foundry/fixtures/brass-oriented.json --capability marginals --input '{"allow_approximate":true}' --view
```

- `insights` 安装 `review` 和 [`startup`](../crates/metatorio-factorio-insights/src/startup.rs)。后者求解当前普通或宇宙工厂，用负载大于零的工序毛输入、实际外购、开放输入、反向目标和转移检查空库存启动。只有报价或空闲运输线无法解除等待。`missing` 给出各行速率，无法据此推算首批件数、预热时间或装箱方案。见[同一模具在地面和轨道的对照](../crates/metatorio-headless/tests/processes/startup.rs)。
- `marginals` 的 `dual` 实现按原始单位报告价格。Factorio 的 `{"candidates":true}` 会完整枚举规划候选，DSP 的 `{"automatic":true}` 尝试自动候选，活动目录的 `revision` 可锁定预览版本。新游戏可按需采用[目录关系](../crates/metatorio-browser/src/lib.rs)、[有向流图](../crates/metatorio-network/src/lib.rs)和[价格报告](../crates/metatorio-insights/src/lib.rs)。

## 按当前选择获取示例

查看 `games` 中的 `document.selection_schema` 和 `document.has_example`。后者只表明某个选择有示例，发现时不会运行加载器或返回原文。用 `games.example(game, selection)?` 或 `game-example` 取原文，打开时沿用同一份 `selection`，需要的配套数据仍要另给。`game-example` 保留原始字节和行尾。

下面用 Bash 把[双磨机订单](../example/extensions/twin-mill/order.json)交给同一个脚本加载器。两次预览的 `result.revision` 和 `revision` 应相同，见[跨入口回归](../crates/metatorio-headless/tests/games.rs)。 本文的 `METATORIO_LUA_ADAPTERS` 和 `METATORIO_LUA_PROCESSES` 都要求清单的绝对路径。多份清单按系统的 `PATH` 分隔规则列出。

```bash
cargo build --locked -p metatorio-headless --no-default-features --features lua-adapters,microlp
(
  export METATORIO_LUA_ADAPTERS="$PWD/example/extensions/twin-mill/adapter.json"
  exe=target/debug/metatorio-headless
  selection='{"loader":"twin-mill"}'
  "$exe" game-example catalog --selection "$selection" |
    "$exe" game catalog - --selection "$selection" --capability preview
  "$exe" activities example/extensions/twin-mill/order.json --loader twin-mill --preview
)
```

静态示例用 `Document::EXAMPLE` 或 `Game::with_example` 注册。提供者有独立示例时，注册时调用 `Provider::offers_example()`。在 `Document::selection_schema(game)` 中用 `game.choices::<C>()` 列出可选实现。让 `Document::example` 和 `open` 共用同一段选择逻辑，通过 `games.select::<C>(...)` 取得实现。

[活动目录](../crates/metatorio-activity-io/src/game.rs)用 `app.provide::<Provider>(metatorio_activity_io::game::reader(adapter)?)` 贡献 `catalog/readers` 加载器。默认加载器 `catalog` 使用产品注册的洗选示例，`selection` 可省略。指定加载器缺少示例、被禁用或 `adapter_revision` 不符都会报错。加载器声明版本后，保存的选择会保留该版本。求解参数 `revision` 则核对本次模型。原生 Foundry 工程用 `game-example foundry`，也能经 `activities --loader foundry` 读取。其原生入口独立于 `catalog/readers`。

## 先打开可操作的工程

宿主的发现结果只回答安装了哪些能力。每次打开、编辑和撤销后，宿主还从新文档版本取得 `unavailable`，每项有能力、提供者和原因。`Operation::supports` 与 `Editor::supports` 只查这份快照的事实，不能先求解、执行读取脚本或拼整页表单。比如同一个 `catalog` 安装下，普通活动文件能下载但没有作者编辑器，`twin-mill` 的原始订单则可改。默认实现不可用时，不自动改用另一个算法。显式调用、提案和表单读取受到相同限制。无解是当前订单的结果，仍允许用户编辑。

[工作表协议](../crates/metatorio-games/src/worksheet.rs)用于一边改订单一边求解。第三方的接入步骤如下。

1. 在现有可写游戏上定义自己的 `Capability`，为 `Editor` 选择 `RowEdit`，实现 `WorksheetEditor::worksheet`。通过 `Service::worksheet` 注册，按常规选择提供者。读取工作表只依赖原生文档，缺料时同样能返回可编辑字段。
2. 每组声明字段、行、可否新增和初始展开状态。选项值与显示名分离，多个组可共享同一列表。值按文本传递，空串对选项可以是合法的“自动”值，数值字段由作者定义单位和空值含义。行键只对本次票据有效，提交时只带这一行。宿主核对选项、字段、删除权限和行身份，游戏再核对整份新订单。跨行约束仍在原生文档中验证。
3. 每个预设带完整原生求解参数。界面默认选择第一个，预设的 `consent` 非空时先征得用户同意。选择或数值提交后，先发布编辑，再对同一票据请求基础求解。失败保留工作表和撤销历史。采用结果时传宿主保存的动作 ID，采用后另行刷新当前结果。窗口不会把预览数值反填成工程。
4. 对照两个实现。[Foundry](../crates/metatorio-foundry/src/game/worksheet.rs)按机器、应力和采购报价计算，需要接受连续估算。[戴森球计划](../crates/metatorio-dsp/src/tools/worksheet.rs)从工程 World 读订单，按目标、供应、地点和规则提交修改。[能量枢纽](../crates/metatorio-dsp-logistics/src/energy.rs)通过机制自己的 `SettingsEditor` 追加控制项，设置仅作用于本机制，宿主和通用表单不认识充放电。

使用 `game dsp ... --capability worksheet` 可在命令行读取同一工作表。下例将新建订单唯一的铁块目标替换成每秒 5 个电磁矩阵。实际调用先读取当前行键，不把物品编号当成所有游戏的行键。

```json
{"kind":"set","group":"targets","row":"1101","values":{"item":"6001","rate":"5"}}
```

提交给 `game-edit` 后保存返回的 `saved.document`，再用 `game` 和工作表预设的 `input` 求解。命令行调用彼此独立。切换桌面、CLI 或 MCP 时不要复用另一个会话的动作 ID。工作表只覆盖选项和数值行。跨行图形编辑、原型浏览器联动与复杂脚本面板仍需要专门入口。

## 编辑、规划与保存

只读游戏用 `Game::document::<D>`。需要保存时实现 [`Writable`](../crates/metatorio-games/src/document/editing.rs)，改用 `Game::writable::<D>` 注册。`document.writable` 表示能编码完整原生副本。关闭所有编辑器后仍可使用 `game-copy`，无需授权求解。导入警告由 `Document::warnings` 提供。

| `games` 中的 `write` | `game` 指定能力 | `game-edit` 指定能力和输入 |
| --- | --- | --- |
| 省略 | 运行只读操作 | 拒绝 |
| `editor` | 传 `{}` 或省略输入，返回当前文档的修改表单 | 按表单提交一次修改 |
| `worksheet` | 传 `{}`，读取当前行、选项、单位和求解预设 | 用 `set` 提交一行的完整值或用 `remove` 删除指定行 |
| `proposal` | 按 `input_schema` 只读计算 | 用同一输入格式，在一次调用中生成 `result` 和对应副本 |

例如，在 Bash 中打开黄铜样例并改变朝向。每条命令独立打开输入，只向标准输出返回结果。

```bash
order=crates/metatorio-foundry/fixtures/brass-oriented.json
cargo run --locked -p metatorio-headless -- game foundry "$order" --capability parameters
cargo run --locked -p metatorio-headless -- game-edit foundry "$order" --capability parameters --input '{"orientation/mixer@1":"mirror-east"}'
cargo run --locked -p metatorio-headless -- game-copy foundry "$order"
```

`game-edit` 的 `changed` 只记录原生编辑是否产生新版本。即使未改变，也会返回 `saved`，因为打开时可能迁移旧档。分别核对 `source_warnings` 和 `saved.warnings`。`game-copy` 直接返回 `document`、`selection` 和 `warnings`。重开副本时传回 `saved.document` 和 `saved.selection` 两段原文及原配套数据，避免经 JavaScript 数值转换丢失大编号。

### 把规划结果用于下一步

下面用 Bash 和 jq 规划[分选机工程](../example/extensions/sorter/sample.metatorio)，把返回的原生副本直接交给启动检查。`jq -j` 只解开文档字符串，保留原文行尾。

```bash
cargo build --locked -p metatorio-headless --no-default-features --features factorio-lua,insights,highs
(
  set -eo pipefail
  exe=target/debug/metatorio-headless
  dir=example/extensions/sorter
  export METATORIO_LUA_PROCESSES="$PWD/$dir/manifest.json"
  copy=$("$exe" game-edit factorio "$dir/sample.metatorio" --data "$dir/dump.json" \
    --selection '{"scope":{"factory":2}}' --capability plan --provider physical --input '{}')
  printf '%s' "$copy" | jq '{changed,source_warnings,warnings:.saved.warnings,plan:.result.result.report.plan}'
  selection=$(printf '%s' "$copy" | jq -r .saved.selection)
  printf '%s' "$copy" | jq -j .saved.document |
    "$exe" game factorio - --data "$dir/dump.json" --selection "$selection" --capability startup
)
```

[两类工厂的验证](../crates/metatorio-headless/tests/processes.rs)覆盖 `physical` 和 `optimize`，该订单的目标成本为 10。`plan` 只改选定范围，按工程偏好处理保留行，并启用严格来源。`game` 只读运行 `plan` 后再执行 `game-edit` 会重新规划。要采用刚审阅的原生版本，使用下面的交互宿主。

### 实现一次可撤销的变更

1. 游戏实现 `Editable: Writable`。草稿是泛型关联类型 `type Draft<'a>`，可持有借用。`propose` 在私有草稿上执行回调，验证后返回新文档。语义不变时返回 `Ok(None)`。设备朝向变化即使不影响 LP，也应产生新版本。
2. 表单用 `Service::editor::<C>`。`Editor::schema` 和 `edit` 都接收选定实现。`edit` 接收只读文档、`&mut <Self::Document as Editable>::Draft<'_>` 和 `Self::Change`，自行校验后返回 `Result<(), String>`。例如[班次编辑器](../crates/metatorio-runtime/tests/game_parameters.rs)用 `ScopeDraft::dispatch` 修改选定范围，`read` 读取更新。跨厂写入或任一步失败都阻止整组发布。
3. 方案用 `Service::proposal::<C>`。`Proposal` 继承 `Operation`，只读路径走 `invoke`。另声明 `const LABEL: &'static str` 并实现 `prepare`，草稿参数与 `edit` 相同。只用选中的实现计算并修改传入草稿，回复描述同一次计算。参见[窑炉补齐托盘](../crates/metatorio-game-mcp/tests/support/kiln.rs)和 [Factorio 规划](../crates/metatorio-runtime/src/factorio/plan.rs)。
4. 交互界面用 [`DocumentHost`](../crates/metatorio-workspace/src/lib.rs)。`query_game_document` 调用 `Session::preview`，把可采用项放在 `actions`，调用 `edit_game_document` 时传 `GameDocumentEdit::Adopt { id }`。宿主持有待发布的原生版本或编辑器参数。新查询一开始，旧操作立即失效，保存不替换预览。直接提交表单用 `Apply`。成功修改、撤销和重做都会换票据，每份打开的文档最多保留 128 个版本。`save_game_document` 返回完整副本，写盘由宿主处理。

下面分别是 `Editable` 和 `Proposal` 的方法签名。注意文档与所选实现共用生命周期，草稿借用独立。

```rust
fn propose(
    &self,
    apply: impl FnOnce(&mut Self::Draft<'_>) -> Result<(), String>,
) -> Result<Option<Self>, String>;

fn prepare<'a>(
    document: &'a Self::Document,
    draft: &mut <Self::Document as Editable>::Draft<'_>,
    selected: Selected<'a, Self>,
    input: Self::Input,
) -> Result<impl Response + 'a, String>;
```

普通报告也能用 `ReportView::propose` 附带多条独立的编辑建议。`Session::query` 和 CLI 的 `--view` 返回可独立回放的 `view.edits`。选一条，把它的 `capability`、`provider`、`input` 交给同一份输入的 `game-edit`。交互宿主会把参数留在本机，仅发送操作 ID 和说明。见 [DSP 大配置采纳、保存与重开](../crates/metatorio-dsp/tests/external/actions.rs)。

### 本地配套数据和图标

`Document::DATA` 给必需的配套数据命名。宿主用 `games.companion(game)?` 查提示，`Source` 传原生文本和可选字节。缺必需数据或向单文件格式多传数据都会报错。支持本地目录时，另在 `Document` 中声明 `const DIRECTORY: Option<DirectoryImport> = Some(DirectoryImport::new("游戏根目录", read));`。宿主用 `games.directory_import(game)?` 查询。`fn read(root: &DataRoot) -> Result<Vec<u8>, String>` 通过 `root.open` 读取预定的静态相对文件名，不从订单反推路径。`DataRoot` 检查规范化路径仍在目录内，Rust 插件本身仍需可信。见[目录导入测试](../crates/metatorio-games/tests/directory.rs)。

- CLI 的 `game-data dsp <目录>` 将提取的配套字节原样写到标准输出。`game dsp <订单> --data <目录>` 也先导入字节，再走普通打开流程。已有数据文件可以直接传给 `--data`。
- 本地窗口可用 `games.open_directory(game, document, path, selection)?`。游戏重写 `Document::open_directory` 后可为当前会话保留本地资源。例如 [DSP](Metatorio-2.0-DSP.md) 能从用户选择的 Windows 原版安装目录读取图标，单传导出数据无法还原贴图。
- 用 [`present`](../crates/metatorio-games/src/report.rs) 按需生成 `ReportView`。`table_with_icons` 的图标回调逐行返回 `Result<Option<ReportIcon>, String>`。用 `ReportIcon::rgba` 传入未预乘的 RGBA8，宽高各 1 至 256 像素。JSON 中的像素用 Base64。每份摘要最多保留 1,048,576 个像素，每表最多 20 行。文字和建议标题各有 128 KiB 预算，单条建议标题最多 512 字节。完整原始结果和建议输入不占这两项预算。

### 使用原生面板

完整桌面的文档页与项目编辑器各自维护历史。桌面版和原生版可用 `--games` 打开游戏窗口。嵌入 `metatorio-native` 时可关闭默认特性，传入 `Games`、Tokio 工作线程和本地文件选择函数。需要现成窗口时开启 `desktop` 并调用 `desktop::run_games`。[独立示例](../crates/metatorio-native/examples/workshop.rs)只注册 Foundry。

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

每个插件在组合根用 `.add(install)` 注册。原生游戏实现 [`Document`](../crates/metatorio-games/src/document.rs)，定义 `Selection`、`Solve`、`open` 和 `solve`。可选只读命令实现 `Operation`，注册 `Service::command::<C>`。只有带 `input_schema` 的能力可经 `--capability` 调用。查看 `unavailable` 判断当前能否调用，`default_provider` 为空时可能需要显式选择。

`selection` 和只读 `input` 缺省均为 `{}`，`game-edit` 要显式给 `--input`。具名结构要求对象，不能用 `[true,null]` 代替混料授权。向量、元组等仍可用数组。自行解释任意 JSON 或多个 `untagged` 分支的插件需排除歧义。[参数检查](../crates/metatorio-json/src/records.rs)只作用于调用参数，原文加载和迁移由游戏负责。

原生参数支持 `i64` 与 `u64`。Factorio 选择原文件中的项目和工厂 ID。项目唯一时可省略 `project`，只有一座普通工厂时可省略 `scope`。遇到 `remapped-scope` 提示，重读原文件仍传原 ID，重开保存的副本用返回的 `selection`。

已有 Clap 应用可以像 [headless](../crates/metatorio-headless/src/main.rs) 那样用 `#[command(flatten)]` 嵌入 `metatorio_games::cli::Command`，再将 `Result<Games, String>` 交给 `command.execute(...)`。`cli::run` 读取 `METATORIO_PROVIDERS`。headless 用 `metatorio_bundle::configured_games()` 先装配游戏和本地清单，再应用偏好。自建宿主可调用 `metatorio_games::select_providers(games, text)`。注册表自身不隐式读环境。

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

### 用 MCP 操作副本

启用 `stdio` 的 headless 提供 `game-stdio`。独立服务与完整宿主共用 [`GameTools`](../crates/metatorio-game-mcp/src/lib.rs) 的原生文档工具。用 `game_capabilities` 查看安装。`game_example` 的参数是 `game` 和可选的 `selection` 字符串，回复为 `{"document":"…"}`。取示例不会打开文档。

`evaluate_game`、`copy_game_document`、`edit_game_copy` 分别对应 `game`、`game-copy`、`game-edit`。三者共用 `run_id`、`request`、`document` 和可选的 `data`。`run_id` 非空白、最多 124 字节，运行期间不能重复，可交给 `cancel_analysis`。`document` 是原文，`request.selection` 和 `request.input` 都是 JSON 字符串。`copy_game_document` 的 `request` 只接受 `game` 和可选的 `selection`。`data` 是 UTF-8 文本或含 `base64` 字段的对象，使用带填充的标准编码。请求不能指定本机路径，也不改变桌面正在编辑的文档。

用 `cargo run --locked -p metatorio-game-mcp --example kiln -- game-stdio` 启动[独立窑炉](../crates/metatorio-game-mcp/tests/support/kiln.rs)。下面是 `edit_game_copy` 的工具参数。

```json
{
  "run_id": "batch",
  "request": {"game": "kiln", "capability": "fill", "input": "{}"},
  "document": "0009",
  "data": {"base64": "/wQ="}
}
```

托盘数据 `ff 04` 表示每炉 4 件，9 件补齐到 12 件。`result` 为 `12`，`saved.document` 为 `"12"`，`source_warnings` 提醒原文已规范化。[交互测试](../metatorio-app/tests/kiln-browser.cjs)改用 `resize` 编辑器并传入 `"9007199254740993"`，经撤销、重做、下载，再把副本分别交给 CLI 和 MCP 重开，三个入口都得到 `2251799813685249` 炉。见[工具调用测试](../crates/metatorio-game-mcp/tests/workshop.rs)。

在装有浏览器测试依赖的机器上运行 `pnpm --dir metatorio-app test:kiln-browser`。[示例进程](../crates/metatorio-game-mcp/examples/kiln.rs)处理真实文档、修订和编辑，浏览器用测试管道替代 Tauri 传输，CLI 和 MCP 走实际命令与 stdio。`pnpm --dir metatorio-app test:games-browser` 还会把[文档界面](../metatorio-app/src/lib/documents)与必要的共享资源复制到独立临时项目，构建后验证窗口。

### 组装不同的 Factorio 产品

若要保留内置规划并加推荐器，在 `metatorio-factorio` 启用 `recommend` 和所需 LP 后端，例如 `microlp`。宿主只注册需要的工具。

```rust
use ecs_app::App;
use metatorio_games::Games;

fn install() -> Result<Games, String> {
    App::new()
        .add(metatorio_factorio::install_core)
        .add(metatorio_factorio::install_recommend)
        .try_finish(Games::assemble)
}
```

在通用游戏入口中，Factorio 的 `recommend` 接受含 `flow` 的 JSON 对象。可选 `search` 为关键字，`offset` 为跳过的匹配数。结果中 `total` 是该提供者的推荐总数，`matched` 是符合查询的数量。`entries` 每页最多 40 条，每项保留 `ordinal` 和可执行的 `suggestion`。`processes` 只附带本页用到的工作点。下一页按本页实际条数推进，不能用原始序号替代匹配偏移。通用入口没有桌面本地化包。参见[同一扩展的两路对照](../crates/metatorio-factorio-host/tests/process_pages.rs)。

替换推荐器时，把最后一个 `add` 换成 `.add(metatorio_runtime::suggestion::install_service).add(my_recommender)`，参照[第三方推荐回归](../crates/metatorio-runtime/tests/recommendations.rs)注册 `Provider::new::<Recommendations>`。其他扩展可从以下边界接入。

- `factorio/browse` 的原型详情契约由 `metatorio_runtime::factorio::browse::install_service` 注册。`factorio/catalog` 是关联检索，使用 `metatorio_browser::Browser::<C>::service` 或 `install`。`install_browser` 同时安装这两项。
- `factorio/network` 求解当前普通工厂并进行分区。宿主用 `metatorio_runtime::factorio::network::install_service` 注册契约，`metatorio_factorio_network::install_providers::<Network>` 添加内置实现。算法作者只需依赖 [`Partition`](../crates/metatorio-factorio-output/src/network.rs) 和 [`Solution`](../crates/metatorio-factorio-output/src/lib.rs)。两类工厂的物理分析可参考 `startup`，在取得求解结果的快照上调用 `delivery`，序列化过的回复不能作为发布凭据。
- 完整工作区用 [`metatorio_bundle::BUNDLED`](../crates/metatorio-bundle/src/workspace.rs)。`BUNDLED.install()?` 使用编译时清单，`FactorioEditor::configured(BUNDLED)` 读取宿主配置。独立游戏文档用 `configured_games()` 即可。自建工作区可将 `metatorio_extensions::Extensions::assemble(app)?` 传给 `FactorioEditor::with_extensions`。同名插件的不同安装不一定能共用原型数据，见[安装身份回归](../crates/metatorio-runtime/tests/game_installation.rs)。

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

要保留内置的设备清单，用 `game::install` 代替 `game::contracts`，移除 `cost` 的 `.preferred()`。将 `games` 声明为可变，在绑定加载器前用 `games.set_preference("foundry", "export", metatorio_games::Preference::Provider("cost".into()))?` 切换默认导出器。每个能力最多一个 `.preferred()`，即使只装一个实现也不会自动设为默认。

新增能力时，发布一个标记类型，实现 `Capability`，声明 `GAME`、`ID` 和 `type Provider`。接口可用线程安全的 `dyn Trait` 或 `dyn Fn`。例如 `dyn for<'a> Fn(&'a Project) -> Option<&'a Machine> + Send + Sync` 让 Rust 检查推荐设备的借用期。实现者必须引用同一个标记，复制同名常量和相同签名会在装配或选择时失败。

### 默认实现和组合贡献

`providers` 列出已注册实现。单选能力用 `default_provider`，例如 `METATORIO_PROVIDERS=foundry/recommend=fast,foundry/export=-` 让 workshop 默选最快设备，同时禁用导出。显式 `--provider` 可以覆盖单选偏好，不能越过禁用。`Preference::Default` 恢复安装策略。

`Capability::COMPOSE = true` 表示多家实现可以共同贡献。用 `games.contributors::<C>()?` 按注册顺序消费当前启用项。`METATORIO_PROVIDERS=dsp/mechanisms=extract+make` 只选这两项，配置顺序不改变执行顺序。界面按 `contributors` 显示可用子集，空集时核对 `unavailable`。对已排除的实现显式点名也会失败。依赖默认实现用 `Service::requires` 与 `Selected::required`，依赖特定实现用 `requires_provider` 与 `required_provider`。

## 宿主和文件边界

- 用 `Service::prepare` 或 `Provider::prepare` 在导入时贡献数据。每个游戏有自己的私有槽，按声明的依赖准备。`Document::open` 需消费支持的贡献，未消费的槽会阻止发布。Factorio 的 [`ProjectLoader`](../crates/metatorio-runtime/src/factorio/loader.rs) 一次确定目录、上下文身份和显示字段，逐列定价时不重跑导入。
- `Game::with_adapters` 把原生适配器注册到宿主槽。先选实现，再调用 `games.bind_adapters(slots)?`。产品在同一加载器命名空间检查原生适配器和活动脚本。若启用的脚本与原生加载器重名，整组脚本不可用，其他游戏和内置目录仍可打开。可用 `METATORIO_PROVIDERS=catalog/readers=twin-mill` 只启用所需加载器，见[两条读取路径的冲突测试](../crates/metatorio-bundle/tests/configured_readers.rs)。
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
