# 原生黄铜混料示例

这个示例用自己的数据、合法性规则和设备清单求解一条配方在多台设备上的稳态分配。它可独立运行，也能将加载器与参数编辑器注册到宿主。它依赖求解器、活动目录读写库、`metatorio-games`、`ecs-app`、Serde、JSON 和 Schemars，不需要 Factorio 原型。尚未接入 Minecraft 游戏。

要在独立应用里安装第三方设备推荐、替换导出器或选择 HiGHS 按需定价实现，见[注册游戏与可替换的算法](../../docs/Metatorio-2.0-Games.md) 和 [workshop](examples/workshop/main.rs)。原有 `generated` 命令保留完整目录用于重放。

## 运行

在工作区根目录运行。默认使用纯 Rust 的 microlp。最后两条需要 HiGHS 的原生构建环境。

```sh
cargo run -p metatorio-foundry -- crates/metatorio-foundry/fixtures/brass.json preview
cargo run -p metatorio-foundry -- crates/metatorio-foundry/fixtures/brass.json
cargo test -p metatorio-foundry
cargo run -p metatorio-foundry --features highs -- crates/metatorio-foundry/fixtures/brass.json generated
cargo test -p metatorio-foundry --features highs
```

`preview` 列出实际进入模型的活动、被排除的机器和缺少的外供。用 `-` 代替文件路径可从标准输入读取 UTF-8 工程，例如 `metatorio-foundry - catalog`。求解成功后标准输出为 JSON，包含实际后端、成本、残差、等效台数、外供速率、各网络负荷和本地端口坐标。失败会写入标准错误并返回非零退出码。也可以显式指定已编译的 `microlp`、`highs`、`clarabel` 或 `soplex` 后端。

## 分别替换候选生成和定价

[独立宿主](examples/workshop/main.rs) 装入游戏和[第三方扩展](examples/workshop/community.rs)，与 `metatorio-headless` 共用 `games`、`game` 两条命令。用 `games` 查看本机安装的能力、实现和参数格式。原生工程位置可传文件名或 `-` 从标准输入读取。以下命令在仓库根目录的 Bash 中运行，前两次调用只检查候选，不调用 LP。

```sh
order=crates/metatorio-foundry/fixtures/brass-oriented.json
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability candidates --provider all
cargo run --locked -p metatorio-foundry --example workshop -- game foundry "$order" --capability candidates --provider frontier
METATORIO_PROVIDERS=foundry/candidates=frontier cargo run --locked -p metatorio-foundry --features highs --example workshop -- game foundry "$order" --capability pricing --provider best --input '{"allow_approximate":true}'
```

示例工程里三台热机均保留，冷机列入 `excluded`，最后一条命令得到 625。可复制第一台机器，另取 ID 并提高成本，原机与复制品放在同一应力网。`all` 保留两台，`frontier` 会在 `covered` 给出替代关系。按 ID 手选复制品后，原机不再参与替代。

- [候选契约](src/game/candidates.rs) 只把符合热模式、端口和手选要求的设备借给插件。插件可返回全部设备，或逐项指向保留的代表。游戏拒绝遗漏、越界、替代链和循环。每次替代必须同网同速、产耗一致，且单位成本和应力均不升高。当前模型允许等量替换，因为只有网络容量上限，单台型号没有独立数量上限。若加入库存限制、异型设备布线或整机约束，需重新证明或取消此裁剪。等价最优解使用的具体设备可能不同。
- [定价契约](src/game/pricing.rs) 仅查看保留下来的设备。`scan` 按声明顺序装满批次，`best` 每轮提交一项。游戏检查提交列和最终停止条件。候选与定价都能接触当前求解的原生数据，不能自行改写系数。原生按需路径无需为每台机器展开稀疏列。`frontier` 按网络、速度、成本和应力排序，需要与设备数成正比的额外索引。
- 原生调用可在打开工程前使用 `games.set_preference("foundry", "candidates", Preference::Provider("frontier".into()))`。会话内用 `session.read::<game::Document>().unwrap().project()` 借用原订单。更换偏好会作用于新会话和重新绑定的加载器。候选缺少默认实现或已禁用时，按需规划明确失败，基础 LP、导出和冻结仍可用。通用活动编辑器保留完整预览，按需求解时也要对照完整目录复核结果。候选偏好不写入存档。

[第三方选择器回归](tests/games/editor.rs)展示一个独立编辑器如何只列出当前候选中的指定机型。它注册时声明 `.requires::<Candidates>()`，读表单与提交时都用 `selected.required::<Candidates>()?` 获取本次会话的实现。定价同样遵守这一选择。自定义编辑器可复制 `document.project()` 对应的订单，改好后交给 `game::Document::try_from(project)` 验证版本、设备、热模式和数值。禁用候选服务只会使依赖它的功能不可用，普通手选仍允许指定任何物理上可用的型号。

## 让调度单与导出使用同一次分配

成本相同的设备可以有不同朝向。分别调用 `pricing` 和 `export` 会求解两个独立问题，后者使用完整目录，平局时可能选中不同设备。需要同一份最优解时，给启用 HiGHS 的宿主单独添加 `.add(metatorio_foundry::game::dispatch::install)`。[调度单插件](src/game/dispatch.rs)声明对定价器和导出器的依赖，通过 `Document::allocate` 一次授权和求解，将同一份原生稀疏解交给两个消费者。基础游戏安装仍然独立。

```sh
order=crates/metatorio-foundry/fixtures/brass-oriented.json
METATORIO_PROVIDERS=foundry/candidates=frontier,foundry/pricing=best \
  cargo run --locked -p metatorio-foundry --features highs --example workshop -- \
    game foundry "$order" --capability dispatch --input '{"allow_approximate":true}'
cargo run --locked -p metatorio-native --no-default-features --features desktop,workshop-highs --example workshop
cargo test --locked -p metatorio-foundry --features highs --test games -- dispatch::
```

原生示例中打开同一订单，选「混料调度单」并允许稳态近似。命令行响应的 `result.answer.loads` 按设备 ID 给出实际分配的等效负荷，样例中 `mixer@1` 为 500，`mixer@2` 为 125，成本 625。`result.answer.export` 复用活动目录的导出契约，`ready` 时的 `json` 是导出文本。若已选导出器无法处理此方案，`unavailable` 保留原因和原解。禁用候选、定价或导出服务时调度单不可用，普通求解仍可使用。原 `desktop,workshop` 构建只需 microlp。

## 用作者自己的 Lua 脚本审阅负荷

普通构建不需要 Lua。给独立宿主加上 `workshop-lua` 后，可在进程启动时指定可信的本地[审阅清单](examples/workshop/headroom.json)。在工作区根目录的 Bash 中运行以下命令。

```sh
WORKSHOP_REVIEWS="$PWD/crates/metatorio-foundry/examples/workshop/headroom.json" \
  cargo run --locked -p metatorio-foundry --features workshop-lua --example workshop -- \
  game foundry crates/metatorio-foundry/fixtures/brass-oriented.json \
  --capability review --provider headroom --input '{"allow_approximate":true}'
cargo test --locked -p metatorio-foundry --features workshop-lua --test games -- reviews::
```

结果中 `result.solution.answer.cost` 仍为 625。[检修策略](examples/workshop/headroom.lua)希望为每张网预留 10% 容量。`mill` 已用满 1000 SU，`result.review` 报告最小余量约为 −100 SU，并提示涉及两种混料机。手选 `mixer@1` 后只用 750 SU，余量约为 150 SU。审阅不改变最优解。要让检修储备约束实际生产，应直接降低工程中相应的容量。

[审阅扩展](examples/workshop/review.rs)与基础命令共用 `Document::evaluate`。一次请求只授权并求解一次，脚本在求解结束后收到以下只读视图。它不能追加候选或改动订单。脚本执行失败时该次审阅报错，不提交部分统计。

- 本宿主约定 `kind` 为 `foundry/loads/v1`。参数依次为本次负荷、输出接口和清单可选的同目录 `data` 文件内容。脚本用 `out.fact(标签, 数值, 单位)` 和 `out.note(说明)` 提交结果。
- `order.cost`、`order.target_per_second` 为本次成本和目标。`order.load(i)` 返回网络及已用应力，`order.mixer(i)` 返回有负荷的设备配置及等效台数。行号从 1 起，到各自的 `load_count`、`mixer_count` 为止。仅读取的行会转成 Lua 数据。
- `WORKSHOP_REVIEWS` 用系统路径列表分隔符分开多个绝对路径，Windows 使用 `;`。只安装自己审阅过的脚本。进程在注册时读取文件，工程和命令参数都不能传入脚本路径。用 `games` 查看已装的实现，或用 `METATORIO_PROVIDERS=foundry/review=headroom` 为此宿主选默认实现。新脚本只需加入清单列表。

其他游戏可通过 `metatorio-lua` 的 `default-features = false` 使用 `inspection::Script::load_for` 和 `form::Program`。游戏作者自行定义协议名、表、元数据和按需查询，不必先构造活动目录。此处的 `review` 能力只由独立示例注册。

## 把同一模型交给通用命令

在工作区根目录构建后，可以直接选择 `foundry` 加载器读取原生工程。未指定加载器时，宿主默认接收[版本 1 活动目录](../../example/extensions/ore-washing/README.md)。后两条命令先用 `catalog` 导出已编译的稀疏模型，再交给通用目录加载器，适合没有注册黄铜适配器的宿主。

```sh
cargo build --locked -p metatorio-foundry -p metatorio-headless --no-default-features --features microlp
./target/debug/metatorio-headless activities --list-loaders
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --preview
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --allow-approximate
./target/debug/metatorio-foundry crates/metatorio-foundry/fixtures/brass.json catalog | ./target/debug/metatorio-headless activities - --preview
./target/debug/metatorio-foundry crates/metatorio-foundry/fixtures/brass.json catalog | ./target/debug/metatorio-headless activities - --allow-approximate
```

燃料按次平均、工具初装充足、设备可分，目录因此标记为 `approximate`。预览可直接查看假设。省略授权参数求解会得到 `approximation-not-authorized`。本例授权后总成本为 625，`mill` 负荷 1000，`aux` 为 0。物料与外供按件/秒计量，设备按等效台数计量，应力单位为 SU，成本按每秒计量。

加载器由宿主在启动时安装。参考 [install](src/lib.rs) 与[加载器槽位](../metatorio-activity-io/src/loaders.rs)。本例用 `Loader::native` 把 `Project` 编译成原生类型键的稀疏程序，再用 [NativeProgram](../metatorio-activity-io/src/presentation.rs) 借给共享的预览、授权、求解和导出逻辑。一次请求只需一份编译结果。原生调用无需生成中间 JSON 目录，也不用根据显示名称还原设备。需要交换数据时才使用 `catalog`。加载器还可以通过 `with_example` 附带小型示例。宿主明确选择加载器，找不到时返回 `unknown-loader`。黄铜适配器编译进宿主，加载示例时不执行游戏脚本。

在通用求解命令后加 `--export` 即可单独取得同一次最优解的原生设备清单。使用 `--export=attached` 可同时取得通用报告和清单。若输入的是通用目录，原生清单不可用。两种宿主的入口见[扩展示例](../../example/extensions/README.md)。

行和活动的 ID 是紧凑 JSON 数组编码的字符串。例如解码后的 `["material","minecraft:coal","dry"]` 同时保留种类、物品 ID 和变体。键中可包含多个 `@`。目录只保留本次编译后允许的活动及边界。修改设备能力、端口、手选项或网络后，应从原工程重新导出。目录不含完整设备几何或被排除项，不能代替原工程。

两个命令的常规测试共享 [brass.activities.json](fixtures/brass.activities.json)。另有一项测试直接连接两个进程的标准输出与输入。先按上文构建，再运行以下命令。若宿主启用了 HiGHS，测试还会对照列生成。

```sh
cargo test --locked -p metatorio-headless --no-default-features --features microlp --test foundry_catalog -- --include-ignored
```

## 编辑原生参数

在桌面端的「外部生产模型」中选择「黄铜混料」，载入内置示例或打开 [brass.json](fixtures/brass.json)，点击「调整参数」。试算窗口单独保留最近 20 次修改，撤销和重做都会重新编译原生工程，不写入当前 Factorio 工程。请在更换文件或关闭窗口前下载或复制需要保留的 JSON。

用 `--fields` 查询当前工程的字段 ID、值、单位和可选设备。用多个 `--set` 一次提交改动。第二条命令将修改后的原生工程直接交给同一加载器求解，保留原文件。

```sh
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --fields
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass.json --set target=80 --set capacity/mill=1200 --set machine=mixer@2 | ./target/debug/metatorio-headless activities --loader foundry - --allow-approximate
```

目标 80 锭/秒时，手选二倍速混料机需要 300 台，恰好消耗 1200 SU，成本为每秒 300。用 `--set machine=` 恢复自动选择。机器列表按当前配方的热模式和端口需求筛选。每张网络都有独立容量字段。为保留命令行赋值符，字段 ID 中网络名和设备名的 `%`、`=` 分别编码为 `%25`、`%3D`。标签、原生工程和设备选项值保留原名。

[原生编辑器](src/lib.rs) 以加载器的 ID 单独注册到 [`Editor` 槽位](../metatorio-activity-io/src/editor.rs)。适配器读取自己的 `Project`，按显示顺序将数值与选项交给 `Fields`，返回修改后的工程。通用层按字符串接收改动，拒绝重复、未知字段和下溢为零的非零数字。随后由原加载器重读规范化 JSON，重新编译并预览。任一检查失败都不会输出部分改动。预览只检查模型，求解才判断容量是否充足并要求授权近似。没有注册编辑器的加载器仍然可以预览与求解。

## 查看非方形设备的端口

在 Web 界面「外部生产模型」里选择「黄铜混料」，打开 [brass-oriented.json](fixtures/brass-oriented.json) 并点击「调整参数」。在 Rust 原生界面的「扩展试算台」里点「载入 JSON」，选择「黄铜混料」，粘贴同一份原文并点击「校验并载入」。将「mixer@1 朝向」改为「镜像后朝东」，应用后授权近似并求解，查看设备清单。命令行可用相同的字段重放。

```sh
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass-oriented.json --fields
./target/debug/metatorio-headless activities --loader foundry crates/metatorio-foundry/fixtures/brass-oriented.json --set orientation/mixer@1=mirror-east | ./target/debug/metatorio-headless activities --loader foundry - --allow-approximate --export
```

版本 1 工程逐台在 `footprint.orientation` 中显式启用朝向。取值为 `north`、`east`、`south`、`west` 或加 `mirror-` 前缀。缺省时保留原有表单和清单格式，显式传入 `null` 或未知方向会拒绝。设备原点为未旋转矩形的左上格，向右为 x 正方向，向下为 y 正方向。先左右镜像，再按指定朝向顺时针旋转。旋转后的原点仍为当前矩形左上格。

清单里的 `machine.footprint` 保留原始尺寸，`layout` 给出当前宽高和各端口。每个端口的 `role` 区分进出，`tile` 是边界内格，`facing` 指向相邻的 `exterior` 外格。入口的物料沿指向反向流入。入口按声明次序分配给输入栈，多余入口的 `item` 为 `null`。各出口都服务同一种产品，不拆分或重复计算流量。

| 设备 | 原始尺寸 | 当前尺寸 | 铜、锌入口外格 | 黄铜出口外格 |
| --- | --- | --- | --- | --- |
| mixer@1 镜像后朝东 | 5 × 3 | 3 × 5 | (3,4)、(3,0) | (-1,4)、(-1,2)、(-1,0) |
| mixer@2 朝东 | 3 × 2 | 2 × 3 | (2,0)、(2,2) | (-1,0)、(-1,1)、(-1,2) |

这里仍需 500 和 125 台等效设备，成本 625。两份样例的活动目录和数学版本相同，朝向只影响原生编辑及清单。保存完整 `.mactivity` 可保留原文。加载器通过 `with_revision(&["foundry/1", "oriented-ports/1"])` 单独标识这套规则。旧包使用仅含 `foundry/1` 的规则指纹，读取时会提示适配器已变化，仍可取回原文或使用冻结目录复算。原始 [brass.json](fixtures/brass.json) 可直接继续编辑。

## 独立差分检查（可选）

下面的命令使用 Python 3 标准库。Linux 或 macOS 下去掉可执行文件的 `.exe` 后缀。只用纯 Rust 时，省去构建参数 `--features highs`，在 Python 命令末尾加 `--backends microlp`。

```sh
cargo build -p metatorio-foundry --features highs
python crates/metatorio-foundry/check_oracle.py target/debug/metatorio-foundry.exe
```

脚本用固定种子 37719 生成 64 个工程，分别调用 microlp、HiGHS 全量和 HiGHS 列生成。单配方的材料需求可由目标产量直接算出，消去外供变量后只剩一条产量等式和两张网络的上界。任一顶点至多有三个非零设备变量。脚本用 `Fraction` 枚举所有这类交点，核对可行性、最小成本、输出速率、外供、机器身份和各网负荷。可用 `--cases 128 --seed 42` 更换样本。失败时打印该次输入。

加 `--workshop` 会在每个工程中插入一台额外高价高负荷设备。参考算法仍枚举所有合法设备，再用同一份订单对照两种候选与两种定价的四个组合。[集成测试](tests/games/candidates.rs) 还直接观察定价器收到的候选数，确认 203 个备选经筛选缩至 3 个，同时冻结包与未筛选时逐字节相同。

```sh
cargo build --locked -p metatorio-foundry --features highs --bin metatorio-foundry --example workshop
python crates/metatorio-foundry/check_oracle.py target/debug/metatorio-foundry.exe --workshop target/debug/examples/workshop.exe
```

传入 `--headless` 后，脚本还会逐个导出工程的活动目录，经标准输入传给通用命令，核对相同后端、相同求解方式下的模型假设、行总量、活动用量与成本。再加 `--native-loader` 可让宿主直接接收原始工程，重复同一组检查。按前文构建纯 Rust 版本后可运行以下命令。

```sh
python crates/metatorio-foundry/check_oracle.py target/debug/metatorio-foundry.exe --backends microlp --headless target/debug/metatorio-headless.exe --native-loader
```

## 复核结果

[黄铜配方](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/tests/fixtures/custom-content.legacy.json#L2253-L2274)和[平均燃料规则](https://github.com/2390616704/metatorio-calc/blob/80d7e6287ee00008b8f030eb640324aa587bae11/crates/metatorio-content/tests/custom_content.rs#L488-L507)来自第三方 Fork。变体、设备、网络、工具与端口为测试数据。以每秒 20 tick 计算，1 次混料耗时 300 tick，铜和锌各 1 锭，产出 2 锭。按每次平均消耗 300/1600 个煤计，100 锭/秒需要铜和锌各 50 锭/秒、煤 9.375 个/秒。实际燃烧器的逐 tick 行为未经验证。

示例以每台成本 1、原料价格 0 最小化总成本。三种热机的等效台数为 a、b、c，满足 a + 2b + 3c = 750，且 a + 4b + 10c 不超过 `mill` 容量。速度 10 的冷机缺少加热能力，`aux` 的余量不能供给 `mill`。

| 修改 [brass.json](fixtures/brass.json) | 预期结果 |
| --- | --- |
| 保持默认容量 1000 | 500、125、0 台，成本 625 |
| 容量改成 749 | 不可行 |
| 容量改成 1500 | 0、375、0 台，成本 375 |
| 删除煤外供或把它的变体改成 `wet` | 缺少 `dry` 煤，不可行 |
| 将 `selected_machine` 改成 `"mixer@1"` | 只用第一种热机，750 台 |
| 再清空该机的 `heat_modes` | 重新读取时拒绝失效的选择 |
| 只将配方的 `heat` 改为 `superheated` | 拒绝供热等级不匹配的燃料，即使设备支持高温 |
| 将 `ticks_per_second`、`recipe.ticks`、`fuel.burn_ticks` 同时改为 60、900、4800 | 每秒速率、负荷和成本保持不变 |

## 模型边界

- 版本 1 仅接受声明的字段。配方指定所需热模式，工程选择一种燃料并声明其供热模式和每件燃烧时长。两种模式须相同，机器也须支持它。燃料属性来自输入，程序不核对游戏注册表。选定燃料不会自动获得外供许可。
- 工程与活动目录的具名记录只接受 JSON 对象，模式只接受字符串。可把示例中第二台机器替换为 `["mixer@2",1,2,["heated"],"mill",4,{"width":3,"height":2,"north_inputs":[0,2],"south_outputs":[1]}]` 再运行 `catalog`。旧解析器会把速度和成本对调后继续求解，现在读入时即报错。把 `"heated"` 改为 `{"heated":null}` 也会拒绝。
- CLI 从原始 JSON 数字检查范围。原生工程和导出目录都会拒绝会下溢为零的非零数，例如 `1e-400`。调用库时应将原文直接反序列化为 `Project`。如果先转成 `serde_json::Value`，已经舍入成零的数字无法恢复。
- 物料由原生 ID 和变体共同标识，只有显式外供能引入物料，不允许直接外供目标产品。输入栈、产物和燃料编译为每秒速率，应力按每台设备所属的网络计量。成本按每台每秒和外供每件计价。预览、外供诊断、完整 LP 和 HiGHS 列生成都读取同一组稀疏列。
- 输入须明确接受按次平均燃料和初装工具充足的假设。每台设备安装一把工具，工具不按生产次数扣减。设备数连续可分，清单不验证整数安装、冷启动、工具争用或时序。未知策略和额外约束会被拒绝。
- 设备在局部坐标中由北侧进料、南侧出料，燃料独立供应。每个端口占用一格，同一边不得重叠或越界。[端口几何](src/geometry.rs) 只描述单台设备的二维占地和邻接，未做整厂摆放、三维布线、吞吐验证或蓝图导出。
- 重放时保存完整 `Project` 和后端选择，读取后重新编译。手选绑定原生机器 ID，不依赖目录顺序。`Project::compile` 借用输入并校验全部机器，切换目录或选择后须重新编译。设备清单只用于解释求解结果，不能当作工程读入。浮点数按容差核对，JSON 重读不承诺逐位一致。
