# Metatorio 扩展开发指南

下列接口处于试用阶段。开发 Rust 插件时请固定同一次仓库修订。文件里的版本号只标识相应格式。

| 需求 | 从哪里开始 | 能影响优化吗 |
| --- | --- | --- |
| 原生编辑与缺少插件时的恢复 | [生产模型工程包](activity-projects.md) | 保留原生输入和全部活动，校验后可按冻结矩阵独立求解 |
| 不编译应用，安装另一种游戏的加载器 | [双电网矿磨与 Lua API 1](lua-adapters.md) | 可以。脚本声明完整活动集合，Rust 验证、预览、定价与求解 |
| 不重编译宿主，在分析完成后运行 Lua | [脚本检查器与离线请求](lua-inspectors.md) | 只读。按需读取单个前沿点内的机制与外供 |
| 解释已有 Factorio 前沿解 | [设备统计](../crates/metatorio-factorio-insights/src/equipment.rs) 或 [SE 实际外供](../crates/metatorio-factorio-insights/src/supply.rs) | 只读，只访问本次前沿上已求解的点 |
| 限制现有工厂或比较多种目标 | [熔炉占地](../example/extensions/furnace-area.json) 或 [SE 脚本外供](../example/extensions/se-script-inputs.json) | 可以。指标由 Rust 投影为当前工厂的列系数 |
| 采集并改选游戏存档中的升级和设备 | [游戏伴随 Mod 与本地 Lua](factorio-profile-extensions.md) | 可读取原始配方解锁来源，声明可编辑字段并生成版本 2 规则。已知最终状态也可用[静态快照](factorio-profiles.md) |
| 已知 Mod 选择引发配方替换或改变制造机基础速度与能耗 | [规则副本](factorio-profiles.md) | 可以。项目显示绑定的独立上下文，可切回原始数据 |
| 脚本的投入和产出要与现有工厂同时优化 | [外接轧机](factory-exchange.md) | 只读联合试算。按单向端口、严格供给、完整活动表及既有机器约束求解 |
| 新游戏、专属资源或独立生产过程 | [洗矿](../example/extensions/ore-washing/) 或 [原生混料工程](../crates/metatorio-foundry/) | 可以。适配器构建自己的数学问题，不会改写已打开的 Factorio 工程 |

先看[可直接操作的示例](../example/extensions/README.md)。如果要求把一种新机制和现有 Factorio 生产线放进同一个优化问题，请先读本文的“接入边界”。独立活动文件不会自动合并进工厂。

## 选择对接边界

- [独立游戏](Metatorio-2.0-Games.md)可以拥有自己的工程、工作点、求解和命令。带版本的有限活动目录只是一种实现。`catalog` 与 `lua-adapters` 可以独立于 Factorio 构建。使用 `game catalog` 时用 `--selection '{"loader":"…"}'` 选择具体读取器。
- 在 Factorio 原型目录里增加有限工作点，参见 [Lua 分拣机](../example/extensions/sorter/README.md)。在 DSP 里增加带独立工艺与报价的能力，参见[物流扩展](Metatorio-2.0-DSP.md)。只想提供脚本编辑器，也可以只生成冻结约束。
- 在现有原生数据上做分析，按用途直接提供原型关系、求解后的边或原单位边际价格。三个接口与验收边界见[实施决策](Metatorio-2.0-Components.md)。

## 在本机试运行

在工作区根目录用 nightly Rust。下面使用 HiGHS 检查完整建模和列生成。没有 C++ 工具链时可用 `--features catalog,foundry,microlp`、`--solver microlp` 运行全量路径，跳过列生成。

```sh
cargo build --locked -p metatorio-headless --no-default-features --features catalog,foundry,highs
./target/debug/metatorio-headless activities --list-loaders
./target/debug/metatorio-headless activities example/extensions/ore-washing/washing.json --preview
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --fields
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --allow-approximate --solver highs --export=attached
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --allow-approximate --column-generation --export
```

最后两次的黄铜目标都是 100 锭/秒，默认容量 1000，最小成本 625，每秒耗干煤 9.375。仅使用 `--export` 会得到原生设备清单，`--export=attached` 同时保留通用解与假设。编辑时可以用 `--set capacity/mill=750 --set machine=mixer@1` 取代求解参数。命令将新文档写到标准输出，原文保留。字段列表、批量编辑、预览、求解属于不同请求。

## 在独立的 Rust 程序里接入一个游戏

从[织带订单](../crates/metatorio-activity-io/examples/weaving.rs)开始。它是一个完整的单文件程序，可以直接在这个工作区运行。

```powershell
cargo run --locked -p metatorio-activity-io --example weaving
```

输入是 `ribbon 7` 这样的原生文本。每米耗用某台织机一分钟。1 号每小时只开放 3 分钟，每米 1 枚币。2 号开放 8 分钟，每米 2 枚币。织机时间不能跨设备借用。7 米的最小成本为 11，12 米超出总容量，负订单在读入时就会被拒绝。这个小游戏复用同一张数字表单，修改后仍是 `ribbon 8` 这样的纯文本，成本为 13。示例先用 `Fields::pending_value` 读取待提交的原始文本，检查无符号整数。即使 `11.0000000000000001` 被浮点转换舍入成 11，也不会变成合法订单。最后一步把原文与完整目录打包，交给没有织带插件的第二个宿主，复核原文、版本和成本。

要从自己的仓库试验，在 Metatorio 目录旁建立一个独立的 Cargo 包，把这个文件复制为 `src/main.rs`。假设此仓库的目录名是 `metatorio`，可使用以下清单。工作区内的源码路径按实际相对位置调整。用原始工作区清单时保留完整检出，Cargo 需要定位其他成员。运行织带程序用不到 Factorio 数据或洗矿样例。

```toml
[package]
name = "independent-host"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
ecs-app = { path = "../metatorio/vendor/ecs-app" }
metatorio-activity-io = { path = "../metatorio/crates/metatorio-activity-io", default-features = false, features = ["microlp"] }
metatorio-solver = { path = "../metatorio/crates/metatorio-solver", default-features = false, features = ["microlp"] }
```

在独立包中运行 `cargo run`。`cargo tree --edges normal` 可核对实际依赖。这里能从原生文本直接编译求解，CLI、MCP 和图形编辑器还需要由它们各自的应用宿主装配这个加载器。若要把新游戏交给已经安装的应用而不重新编译，请看 [Lua 适配器](lua-adapters.md)。

[独立构建检查](../crates/metatorio-activity-io/check_standalone.py)会把上述清单与织带示例放进临时目录，只拷贝四个库的 Rust 源码与清单，按相对路径生成最小工作区，再实际编译运行。可在仓库根目录执行以下命令。依赖已经缓存时可加 `--offline`。

```sh
python -B crates/metatorio-activity-io/check_standalone.py
```

`loaders::install` 只装配可读取冻结目录的默认加载器。宿主要附带游戏示例时，可自行注册 `Node::new(loaders::DEFAULT_ID, Loader::catalog().with_example(label, text))`，二者择一。见[内置宿主的做法](../crates/metatorio-bundle/src/lib.rs)。第三方加载器提供示例后，初始选中哪个仍由宿主决定。

内置加载器和 Lua 适配器使用 JSON。自建 Rust 加载器可以读写其他 UTF-8 文本。命令行 `--set` 和 `--unpack source` 输出原文，不另加一行。`.mactivity` 的外层仍为 JSON。图形界面支持「选择模型…」或「载入模型」。Web 的文件扩展名只用来帮助用户保存与打开文件。以 `.mactivity` 结尾的文件总是先进入工程包核对流程。下载原生文本时用 JSON 语法建议 `.json` 或 `.txt`，不据此改写文件、选择加载器或授权执行。详见[恢复说明](activity-projects.md)。

运行 `cargo test --locked -p metatorio-factorio-host --no-default-features --features microlp --test extensions installed_weaving` 可在同一进程内验证两种宿主。[回归测试](../crates/metatorio-factorio-host/tests/extensions.rs) 将示例的 `install` 装到一个独立宿主，按已有工程包重编 `ribbon 8`，改成 `ribbon 2` 后，在只装通用加载器的宿主复算。

**跨宿主复核。** 默认应用没有 `weaving`。可以直接打开仓库里的[已保存订单](../example/extensions/weaving.mactivity)，取回 `ribbon 8` 并在冻结模式下复算。若要验证可编辑的一侧，请在另一个工作区副本中准备带织带插件的宿主。

1. 在新库中复用 [weaving.rs](../crates/metatorio-activity-io/examples/weaving.rs) 的类型和 `pub fn install`，省略独立演示入口 `main` 及其属性。用上方清单中的三个依赖，后端由宿主指定。将新库作为路径依赖加入该副本的 `metatorio-bundle`，再在 [bundled_catalog](../crates/metatorio-bundle/src/catalog.rs) 中调用一次 `ribbon::install(app)`。
2. 在副本中用 `cargo build -p metatorio-headless --no-default-features --features catalog,microlp` 构建，首次需要更新该副本的锁文件。运行 `metatorio-headless activities --list-loaders` 核对有 `weaving`。不要用它替换默认程序。
3. 将 `METATORIO_HEADLESS` 指向常规宿主，将 `METATORIO_WEAVING_HEADLESS` 指向新增插件的宿主。安装 Playwright 和 Chromium 后，在原工程的 `metatorio-app` 中运行 `node tests/activity-project-browser.cjs`。浏览器由测试入口将 IPC 请求交给相应的真实 CLI。附加场景读入 `order.ribbon`，修改需求、撤销、重做，比较重开的成本和工程包字节。常规用例不依赖第二个可执行文件。

## 写一个原生适配器

[metatorio-foundry](../crates/metatorio-foundry/src/lib.rs) 是可以直接运行的参考实现。它依赖 `metatorio-solver`、`metatorio-activity-io` 和 `ecs-app`，没有 Factorio 原型、Runtime 或 GUI 依赖。

1. **先定义工程。** 使用稳定的游戏 ID、原生单位和版本。把身份写成类型，例如物料包含品种，容量包含网络。配方名可以包含 `@`，不要拆显示名找回配方。工艺可达性、外供许可和目标是三件事。热源存在也不等于有燃料可买。
2. **集中判定合法性。** 解析原始输入，先检查版本、重复、丢失的精度和引用。手选、自动候选和重新加载使用同一谓词。把材料替代、设备等级、工作区域、端口及几何约束放在游戏层。非法手选要指出原因，不能悄悄改选另一台机器。导出要借用本次编译产物。
3. **生成有限连续模型。** [Builder](../crates/metatorio-solver/src/activities.rs) 先用 `row` 声明所有行及 `Equal`、`AtLeast` 或 `AtMost` 右端。再用 `activity` 声明非负变量、单位成本和这项活动在各行的贡献。消耗取负、产出取正，资源平衡和设备容量用不同的行。进口、废弃和转换有成本或限量时照常建列。只有显式允许的进口列能外供。每个系数的单位都应是“该行单位 / 该活动单位”。
4. **在 `finish()` 后借用程序。** [Program](../crates/metatorio-solver/src/activities.rs) 保留类型化行和活动键，合并一列内的同一行，用紧凑索引保存系数。遍历 `activities()` 与 `terms()` 看净贡献，使用 `quote` 将对偶向量变为报价，`solve` 做全量求解，`solve_generated` 使用 HiGHS 延迟加入列。缺少后端会报错。
5. **接入预览和导出。** 在游戏侧的编译结果上实现 [NativeProgram](../crates/metatorio-activity-io/src/presentation.rs)。`row` 和 `activity` 给出对外唯一 ID 及单位。原生键无须实现 JSON 序列化。`export` 接受同一程序的 `Plan`，可以返回清单或具体不可导出原因。导出失败不能伪装成求解失败。仅需要标准 JSON 的适配可使用 `Loader::new`，原生模型用 `Loader::native` 并在回调内交给 `evaluation.native(&compiled)`。单次请求只需编译一次。

   保持标签和单位稳定。预览与归档只读每个标签一次，并从同一份值计算版本。直接求解为节省内存可以重复询问标签。不要在两次调用间从会变化的库表读取 ID 或单位。用 `NativeExport::json` 前自行验证派生数值有限。普通 `serde_json` 编码可能将非有限值写成 `null`。
6. **标记加载器规则。** 构造加载器后调用 `with_revision(&["my-format/1", table_version])`，列出会影响解读、编辑、导出和约束的实现版本。未声明时工程包仍能取回数据，无法判定原生实现兼容。其他 Rust 分析可直接使用 `Loaders::compile` 获取已经校验的 `Compiled`。普通求解、预览与这条路径共享相同的授权、版本和检查逻辑。
7. **声明编辑字段。** 用相同 ID 注册 [Editor](../crates/metatorio-activity-io/src/editor.rs)。`Fields::number` 和 `Fields::choice` 同时定义显示和输入规则。`Editor::new` 将返回值序列化为 JSON。若原生输入是自定义文本或已经编码的字符串，使用 `Editor::with_writer` 并提供输出 UTF-8 原文的函数。只有提交新值时才调用写入函数。返回的文本还要由加载器重新编译，并通过字段读回校验。一次处理整批修改，在新副本上复核所有引用和约束。遇到未知字段、重复赋值、不合法的组合应整体失败。需要演示文件时附加 `Loader::with_example`。注册示例不执行脚本。应用只有在宿主显式通过 `Loaders::with_startup_example` 选定时才会自动打开扩展示例。当前原生发行版选择内置黄铜。其他脚本示例由用户主动载入。

可从[黄铜的注册函数](../crates/metatorio-foundry/src/lib.rs)复制这一小段结构，再把 `parse_project`、`compile` 与 `edit_project` 换成自己的代码。

```rust
use ecs_app::{App, order::Node};
use metatorio_activity_io::{
    Failure, editor::Editor, loaders::{Loader, Loaders},
};

pub fn install(app: &mut App) {
    let id = "my-game";
    app.provide::<Loaders>(Node::new(id, Loader::native(
        "我的工艺", "检查原生文档并计算稳态生产。",
        |input, evaluation| {
            let project = parse_project(input)?;
            let compiled = project.compile().map_err(Failure::invalid)?;
            evaluation.native(&compiled)
        },
    ).with_revision(&["my-game/1"])));
    app.provide::<Editor>(Node::new(id, Editor::new(edit_project)));
}
```

自建宿主把加载器注册到 `App`。接入随附程序时，让 [metatorio-bundle](../crates/metatorio-bundle/src/lib.rs) 依赖新库。有限目录加载器注册到 `bundled_catalog`，原生文档、编辑器和能力用 `bundled_games`。游戏自己发布的活动适配器会在 `Games::bind_adapters` 时一起绑定。`bundled_catalog` 已提供 `catalog`，再次注册 `loaders::install` 会因同名而失败。加载器 ID 以 ASCII 字母或数字开头，后面还可用点、短横线和下划线。每个加载器至多有一个同名编辑器。标题、说明及示例会随加载器列表一起返回。现有字段种类和通用导出足够时，无需调整求解器、Factorio 枚举、命令、生成绑定或任何前端游戏分支。

自建工作区宿主通过 `Extensions::assemble` 取得安装实例。使用 `FactorioEditor::with_extensions(extensions)` 创建状态，已有工作区可用 `.with_workspace(runtime)?` 挂载并核对目录来源。加载器、编辑器、原型处理和只读检查器各自排序，动态 `Adapter` 按提供顺序接在静态加载器之后。默认 `catalog` 必须来自 `loaders::install` 或 `Loader::catalog()`。它还用于不依赖扩展组的冻结复算。`Loader::native` 的回调拿到 `NativeRequest`，只能为当前调用交付一份程序，不能在回调中改变授权、版本或后端。重复 ID、缺失必需依赖、顺序环、没有对应加载器的编辑器或无人接收的槽都应在启动时给出诊断。依赖关系仅决定安装顺序，不会让两个求解器约束自动合并。注册后的只读服务在每个宿主内独立存在。原生 Rust 扩展与进程具有相同权限，只安装可信代码。

## 为现有原型或工程增加一列

- **由目录确定的属性**在 `dyn CatalogPass` 的安装步骤中推导。用 `CatalogBuilder::attach` 给记录加组件，`attach_resource` 保存整个目录共享的结果。后续步骤可按类型稀疏查询。示例见[多步骤注册和预加载检查](../crates/metatorio-factorio-host/tests/catalog_extensions.rs)。已经装载的目录不能默认视为经过了新插件的处理。若扩展能核对已有的标志，可用 `accepts_preloaded` 明确说明。
- **本次工程会话中的标注或链接**用 [`SessionComponent`](../crates/metatorio-runtime/tests/world_extensions.rs)。文档实体和原型实体各在不同的 World 中，需分别定位。跨工程另存时这些标注会丢失。需要永久保存时，请另选有文件编码的接口。
- **可保存的只读分析参数**在检查器中声明并向 `InspectionRegistry` 注册。可选择是否给出预设值。项目默认值、两种工厂分开继承、重新挂载以及缺失插件时保留 JSON 的行为见[设置作用域](settings-scopes.md)和[注册示例](../crates/metatorio-runtime/tests/inspection_settings.rs)。这些参数不参与优化约束。
- **配方的授权来源**可直接从 `PrototypeRecord::recipe_unlocks()` 获取。返回当前目录中仍存在的科技和固定配方设备，调用者可继续读取它们的组件。`Accessible::recipe_grants(record)` 把这些来源按同一顺序映射为带类型的节点，可达性与自动规划都使用它。Lua 可用[受限查询](factorio-profile-extensions.md#只读查询原始配方)获得相应的基础事实。

## 写一个只读分析工具

社区插件可以只安装[Lua 清单](lua-inspectors.md)，不需要重新生成 IPC 契约。自建宿主可以用 `Distribution::inspectors` 单独安装，或用 `app.provide::<NamedInspector>` 提供动态命名的检查器。生产加载器与检查器分别注册，独立报告配置错误。两组各自检查名字冲突。内置检查器先执行，运行期检查器随后按安装顺序执行。

实现 [Inspector](../crates/metatorio-runtime/src/analysis/inspection.rs)，在安装函数里调用 `app.provide::<dyn Inspector>(Node::new("my:analysis", Box::new(Analysis)))`。每个前沿点都会借出 `PointViewV1`，包含作用域、候选来源、文档修订、目标值、方案机制和实际外供。候选集中的行 ID 不能用于定位已保存工程的机制。普通工厂与宇宙工厂的地点不能混算。返回 `Ok(None)` 表示不适用，`Ok(Some(Findings { .. }))` 给出带单位的事实和说明，错误会显示给用户。大循环应周期性检查取消令牌。

设备统计会对每项正负荷独立向上取整，整机汇总是估算。SE 工具按实际购买量拆分脚本产物。给工厂添加预算后，预算使用量与工具自定义的观察量可以不同。需要更改最优解时应使用下面的线性指标。

## 给 Factorio 添加线性指标

[LinearIndicator](../crates/metatorio-runtime/src/analysis/linear.rs) v1 接受现有机器、配方、指定机器执行指定配方的联合计量（`Process`）、单列净输入、单列净输出与实际外供的加权和。普通工厂不带地点，宇宙工厂每项都要标注地点。品质、温度以及单位均需写对。净输入按**每列先合并再取负向**计算。它不能恢复被同列产出抵消的催化剂投料。外供也不能用缺口或产物速率反推。

把 JSON 导入前沿分析面板，或把同一指标作为预算或轴交给 Runtime。保存预算时工程会嵌入完整定义，重新打开无需脚本。原生工厂自动规划中，只有能证明新行在候选组内如何变化的情况才使用专用定价。其他情况采用完整建模，正常求解也会保留预算。详细覆盖范围见[候选与定价](Metatorio-2.0-Pricing.md)。

## 仅复用表单或编译规则

[metatorio-forms](../crates/metatorio-forms/src/lib.rs) 只依赖任务、JSON 和序列化库。字段值使用文本。提交同一批变更时，每个目标字段在原文、应用修改和重读后都要有相容的含义。更改产量单位的模式切换与产量编辑若互相影响，应分两次提交。用 `Fields::resolve` 解析不可变采集时，没有原文改写，返回校验后的独立值。修改私有草稿和文本的完整例子见[窑炉](../crates/metatorio-forms/tests/kiln.rs)。

Factorio 规则用 [Compilers::register](../crates/metatorio-extensions/src/profiles/capture.rs) 注册 Rust 编译器。输入为当前来源的采集片段。回调声明字段并调用一次 `resolve`，再用返回值产生规则，空表单传 `[]`。`lookup("choice", "来源/字段")` 只能在完成这一步之后读取 `reads` 声明的字段。修改程序语义或预设数据时必须更新原生版本标识，否则宿主无法可靠检测重放时的变化。

[原生与 Lua 联用](../crates/metatorio-extensions/tests/native_profiles.rs)替换了齿轮许可的上游实现，下游仍为 Lua。工作区的默认发行组合为 `metatorio-extensions` 开启 `lua`。只使用原生编译器的宿主可以省略这个特性。`METATORIO_LUA_PROFILES`、`METATORIO_LUA_ADAPTERS` 和 `METATORIO_LUA_INSPECTORS` 接受宿主指定的绝对路径，未编入脚本支持时显式配置路径会报错。

```sh
cargo test --locked -p metatorio-extensions --no-default-features --test native_profiles
cargo test --locked -p metatorio-extensions --features lua
```

## Lua、近似和接入边界

- 可选择离线生成 JSON 或[显式配置本地 Lua 适配器](lua-adapters.md)。不自动执行模组或工程里的代码。原生输入请保留为文本，提前转成浮点数或通用 JSON 树可能丢失重复键和下溢信息。动态适配器用 `app.provide::<Adapter>(Adapter::new(id, loader).with_editor(editor))` 注册，按提供顺序接在静态节点后，所有加载器共用 ID 校验。
- [蚀刻液闭环](../example/extensions/etching-lab/README.md) 提供一套纯 CLI 验收脚本。可以参考它核对全量与列生成、动态候选顺序、失效选项、冻结回放以及工程包中的适配器版本。参数表只列出可编辑字段，完整数学内容请按 `revision` 复核。
- `--freeze` 可把任意成功预览的独立模型保存为活动目录，保留未使用的候选和全部模型假设。离线复算不再需要该适配器。涉及原生编辑、几何或清单时仍需原始工程和相应加载器。
- 模型需要声明成本单位、`exact`、`approximate` 或 `unsupported` 及适用假设。声明为精确只说明作者对所建模型的承诺。近似允许预览，求解需要同意。修改内容后应重新确认。不支持的机制直接返回错误。额外能源、运输、磨损、时段、库存和整数性都不能自动假定免费或无限。
- 模型的每个变量是连续非负负荷。首批催化剂、专属初装、开关顺序、共享工具的排程及离散物流需要独立验证。零净消耗不能证明零库存可启动。黄铜示例为此单列初装估算并声明假设。
- [联合试算](factory-exchange.md)允许外部模型经明确关联的原生物品和电力参与一次工厂优化。脚本仍拥有自己的资源、容量、模型假设和成本项。跨工厂自动规划、蓝图写回和实时游戏事件不在该接口范围内。
- 新的 Factorio 物理机制、脚本事件、跨地点规划规则、真正的设备布线器或任意图形编辑器仍需相应 Rust 或 GUI 代码。当前共享的是参数表、净流图数据、命令与结果，不能随 JSON 安装可执行面板。活动目录也不会恢复省略掉的原生几何和约束来源。

## 提交前的最小反例

| 检查 | 建议构造 |
| --- | --- |
| 候选和导出 | 放入一台更快、但缺少必要热能力的机器，分别尝试手选、自动选择、刷新目录和导出 |
| 身份与约束 | 建两个同名不同变体的物料、两个不连通的网络，让错误合并刚好能使模型可行 |
| 定价 | 构造增加一行后提升方向变号的候选。对照完整 LP、两阶段约化成本和实际行残差 |
| 数值 | 近零系数、大数抵消、单位换算、非有限数及重复贡献。不同支撑集按可行性和目标值复核 |
| 宿主 | 重复安装、缺依赖、缺 GUI、未同意近似、撤销后重做、切换输入后旧结果晚到 |

可运行 [Foundry 独立对照](../crates/metatorio-foundry/README.md)、[求解器独立小模型检查](../crates/metatorio-solver/tests/activity_oracle.rs)、[装配测试](../crates/metatorio-factorio-host/tests/extensions.rs)、[原生试算台测试](../crates/metatorio-activity-native/src/process/tests.rs) 和 [Svelte 实际命令行回归](../metatorio-app/tests/activity-catalog-browser.cjs)。
