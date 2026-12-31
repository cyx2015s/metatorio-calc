# 在 Factorio 目录中注册一台脚本分拣机

这个例子模拟 Mod 用脚本驱动的一台容器。原型目录提供设备与物料，Lua 列出这台设备实际支持的工作点。Rust 在导入时校验并冻结这些工作点。手工选项、自动规划和工程回放共用冻结结果。

## 试用

在仓库根目录的新 PowerShell 7.3+ 会话中运行以下命令。只安装自己审核过的本地脚本。

```powershell
$sample = '.\example\extensions\sorter'
$env:METATORIO_LUA_PROCESSES = (Resolve-Path -LiteralPath "$sample\manifest.json").Path
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- games
```

在 `factorio` 的 `processes` 能力下应看到 `offshore`、`orbital` 和 `sorter`。这一步只检查安装。打开工程构建原型目录时才会执行脚本。原版目录没有这台设备，示例会明确返回空列表。若存在同名的非容器设备，脚本会报错。

清单缺失、解析失败或提供者重名会使整组生产方式不可用。`games` 仍能列出其它游戏和 `processes.unavailable` 中的原因。此时 Factorio 拒绝载入或复用目录，不会只用部分候选求解。修复清单后重启。若明确要移除所有生产方式，可使用下文的 `factorio/processes=-`，已保存的设备仍需匹配提供者。工程中含脚本设备时，`schema_version.requires` 须包含 `process-keys`。随附样例还没有设备，采纳规划或手工添加设备后正常保存会自动声明。

下面两条命令使用同一份[示例工程](sample.metatorio)和[合成原型](dump.json)，无需安装游戏。示例保留旧文件格式以演示导入。表 2 继承工厂默认的 `nauvis`，表 3 在订单和外供上明确指定 `nauvis`。用 `--selection` 指定文件中的表编号，只有一张表时可以省略这一参数。

```powershell
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan --selection '{"scope":2}'
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio "$sample\sample.metatorio" --data "$sample\dump.json" --capability plan --selection '{"scope":3}'
```

要直接编辑新版工程，可用 `game-copy` 把两张表一同导出。下列命令在临时目录下新建一份副本，路径保存在 `$file`。把 `game-copy` 换成 `game-edit` 并追加 `--capability plan --input '{}'` 可采纳方案，这时应读取结果中的 `saved.document` 和 `saved.selection`。

```powershell
$copy = cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game-copy factorio "$sample\sample.metatorio" --data "$sample\dump.json" --selection '{"scope":2}' | ConvertFrom-Json
$file = Join-Path ([IO.Path]::GetTempPath()) ("sorter-" + [guid]::NewGuid() + ".metatorio")
Set-Content -LiteralPath $file -Value $copy.document -Encoding utf8 -NoNewline
cargo run --locked -p metatorio-headless --no-default-features --features factorio-lua,highs -- game factorio $file --data "$sample\dump.json" --selection $copy.selection --capability plan
```

新版工程的表保存在 `projects[].scopes[]`，表本身有数字 `id`。方案预览的每行含 `location` 和 `mechanic`。保存时，工艺写在行的 `mechanic.activity` 下，可选的 `mechanic.location` 记录显式地点。依赖工厂默认地点的行可省略它。建议直接使用宿主返回的副本，避免用预览字段重建文件。

* 清单须用绝对路径。多份清单按系统路径列表分隔，Windows 用 `;`，Linux 和 macOS 用 `:`。
* 精简命令只需 `factorio-lua` 和求解后端。产品的 `product` 配置也安装这项能力，工作区、离线命令和 MCP 使用相同的安装入口。构建含 `factorio` 却未启用 `factorio-lua` 时，指定清单会报错。完全不包含 Factorio 的程序不读取这项配置。
* 默认启用所有已安装的生产方式。将 `METATORIO_PROVIDERS` 设为 `factorio/processes=sorter` 只保留分拣机，设为 `factorio/processes=offshore+orbital+sorter` 同时选择地格抽取、轨道运输和分拣机，设为 `factorio/processes=-` 禁用整项能力。
* 嵌入式宿主可以在装配 `Games` 前用 `metatorio_factorio_lua::install_processes(&mut app, [path])` 显式注册。先安装 Factorio 和它的 `processes` 契约。

下列测试另外检查了物理展开、非法声明、版本以及宿主选择。

```powershell
cargo test --locked -p metatorio-factorio-lua --test processes
cargo test --locked -p metatorio-headless --no-default-features --features factorio-lua,highs --test processes
cargo test --locked -p metatorio-bundle --features lua --test configured_processes
```

## 可以独立核对的结果

设备 `sorter` 是一个带有效碰撞箱的 `container`，基本物品为 `ore`、`plate` 和 `die`。三种方式都显示为“矿料分拣”，每秒消耗的矿料与产物数量相同。

| 工作点 ID | 驱动 | 筛网 | 产物 | 每秒产量 | 每秒模具投入和返还 | 工作功率 |
| --- | --- | --- | --- | ---: | ---: | ---: |
| `fast` | 高速 | 粗筛 | `plate` | 3 | 各 6 | 3 MW |
| `quiet` | 静音 | 粗筛 | `plate` | 1 | 各 2 | 0.5 MW |
| `quiet-fine` | 静音 | 细筛 | `fine-plate` | 0.75 | 各 1.5 | 0.5 MW |

只有目录中存在 `fine-plate` 时才有第三行。高速振动会损坏细筛，因此没有“高速 + 细筛”选项。模具净消耗为零，进出端口都要保留。设备的最低气压要求来自示例原型，因此两张表中可选的分拣机都位于 `nauvis`。

与 [Rust 生产方式对照测试](../../../crates/metatorio-runtime/tests/process_families.rs) 相同，两个工厂都需要每秒 6 个 `gear`，相应消耗 6 块 `plate`，功率上限为 4.5 MW，每台设备成本相同。高速和静音各开 `x`、`y` 台，满足 `3x + y = 6` 和 `3x + 0.5y ≤ 4.5`。代入可得 `x ≤ 1`，总台数最少的配置是 1 台高速和 3 台静音。算上下游 3 台装有速度插件的压力机和每单位矿料 0.5 的外供成本，目标值为 `4 + 3 + 6 × 0.5 = 10`。

## 编写自己的清单与脚本

复制本目录，先改 [manifest.json](manifest.json)。`api: 1` 指定脚本接口，`kind` 固定为 `factorio-processes`。用独立的提供者 `id` 和正整数 `revision` 标识工艺版本。`title` 与 `description` 用于显示，`script` 是同目录文件名。

工程用提供者、版本和工作点 ID 定位选择，并核对设备和品质。工作点 ID 是字符串，不能用标题或列表索引代替。对于同一份原型，改变已有工作点的物理语义时须自行递增 `revision`，宿主不会从源码推断兼容性。重放旧工程需要匹配的提供者和版本。工程不能指定脚本路径。

[sorter.lua](sorter.lua) 的入口是 `local api = ...`。用 `api.lookup(类别, 名称)` 查询当前目录，未命中的记录为 `api.null`，不支持的类别报错。返回值是副本。

| 类别 | 命中结果 |
| --- | --- |
| `entity` | `type` |
| `item` | `stack_size` |
| `fluid` | `default_temperature`、`max_temperature` |
| `quality` | `level`、`default_multiplier` |
| `tile` | `fluid`，地格可能没有流体 |
| `pollution`、`planet`、`space-location`、`technology` | `true`，仅表示目录中存在。科技是否解锁取决于工程设置 |

脚本恰好返回一个 `api.array{...}`。所有列表均使用 `api.array`，空列表可写 `api.array()`。列表中可同时放设备工作点、[无设备工艺和按件运输路线](../parcel/README.md#编写声明)，以及独立的 `{inventory=...}` 库存声明。没有对应设备时也可以只声明站点与通道，写法见[地面发货与轨道分发](../se-logistics/README.md#仓库可以单独存在)。设备工作点有以下字段。可选限制不适用时省略该字段，不能填入查询失败得到的 `api.null`。

| 字段 | 约定 |
| --- | --- |
| `id`、`title` | 同一提供者版本内唯一的工作点 ID 和可重复的标题 |
| `machine`、`quality` | 实体名称、可选的设备品质，品质默认 `normal` |
| `watts` | 每台工作功率，单位 W，非负，零功率也要显式声明 |
| `required_site` | 可选的设备固定地点。所有相对端口和工作用电都跟随设备 |
| `required_tile` | 可选的地格名称。地格限制不会自动生成流体端口 |
| `required_technology` | 可选的科技名称，限制可达性推导和自动发现。改变里程碑后仍可回放已选的设备 |
| `facets` | 可省略的选择维度列表。每项包含 `key`、`label`、`value`、`text`。维度名称和同一维度下的值名称须在该版本内一致 |
| `ports` | 单台每秒流量列表。每项均有 `kind` 和有限非零的 `rate`，负值消耗、正值产出。同一资源在同一声明地址的每个方向最多一次 |

物品 `item`、排放 `pollution` 和流体 `fluid` 用 `name` 指定原型。物品可指定 `quality`，默认 `normal`。流体须给出摄氏温区，例如入口 `temperature=api.array{15,79.25}` 或出口 `temperature=api.array{500,500}`，出口只能有一个确定温度。温区须落在流体原型范围内。扩展自有的资源用 `kind="resource", resource={namespace="mine",id="voucher",revision=1}`。

每个端口还可以指定 `location` 与 `dimensions`。例如同品搬运可把负流量留在本机，给正流量写上仓库地点和分区。[跨站示例](../se-logistics/README.md#给自己的设备写端口)给出了端口、订单和报价共用地址的写法。

## 支持边界

* 设备工作点适用于脚本独占驱动的 `container`、`storage-tank`、`simple-entity-with-owner` 和 `simple-entity-with-force`。占地、供暖和地点限制来自原型。不能以此省略原生机器的插件、燃料或电力负载，也不能填写优化成本。
* 请列全有限的合法工作点，并使用稳定的标识。Rust 校验每项，不会从维度组合推测新工艺。非法项会使目录导入失败，避免部分安装后给出错误最优解。时序控制、启动库存和具体蓝图接线不由这张稳态端口表描述。
* 注册时读取并检查清单和源码，每份最多 1 MiB。修改后需重新安装或重启宿主。每次构建目录使用新的 Lua 虚拟机，限制内存、指令数、查询和输出量。求解和定价不再回调 Lua。限制用于防止误操作，不能用来运行不可信代码。
