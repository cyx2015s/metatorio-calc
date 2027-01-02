# 工程文件的打开、保存与迁移

**要保留原件，请在编辑前复制文件，或打开后立即「另存为…」到新路径。** 桌面版对已有保存路径的项目会自动保存。没有导入警告的单项目旧档也可能直接写回原路径并换成当前格式。程序不会自动创建 `.bak` 备份。

## 打开工程

工程默认使用 `.metatorio` 扩展名，内容是 UTF-8 JSON，可带 BOM。桌面版项目菜单的「导入项目…」也接受 `.json` 和旧版 `.fpp`。程序按内容判断格式。安装包只声明 `.metatorio` 关联，便携 EXE 不会自行注册关联。

Windows 可以把一个或多个文件拖到 EXE、快捷方式或已打开的窗口。也可以在桌面版可执行文件所在目录运行以下命令。

```powershell
.\metatorio-app.exe "D:\工程\我的工厂.metatorio"
.\metatorio-app.exe "a.metatorio" "b.json"
.\metatorio-app.exe --no-mcp "a.metatorio"
```

已有桌面窗口时，后启动的 GUI 进程按自己的工作目录解析相对路径，再将请求转交并聚焦已有窗口。界面准备好后依次打开文件，一个文件解析失败不影响同批其他文件。路径须能表示为 Unicode，含无效字符时请先重命名再重新提交这一批文件。

- **重复打开**同一文件会切回已经打开的项目，保留内存修改。要看磁盘上的新版本，请先把内存版本另存到新文件，再打开原路径。
- **一个文件含多个项目**时，工作区会导入整个合集。请分别选择项目并另存为不同文件。仅剩一个项目仍在使用原合集时，也不能用它覆盖合集。
- **找不到游戏数据**时，使用 `projects` 格式的工程仍能打开。通过「选择游戏数据」加载或选择工程对应的数据。旧版 egui 格式需要先激活与来源匹配的数据，再打开。
- **原生实验编辑器**用 `--project` 或「导入工程副本」打开独立副本，另存后才开始自动保存。启动参数未指定 `--dump` 时使用仓库中的原版数据。打开模组旧档前请提供匹配的 dump。

## 保存与冲突恢复

「保存项目」（Ctrl+S）写入当前项目。没有保存路径时，桌面版会先弹出另存对话框。「另存为…」（Ctrl+Shift+S）成功后，后续自动保存使用新路径。如果写盘时又修改了该项目，新路径仍会生效，晚到的保存回执不会把未写入的改动标成已保存。

**「保存并关闭」需要已有保存路径。** 新项目、合集成员和带导入警告的项目请先另存。写入失败或关闭前发现该项目仍有未保存的变化，项目会保持打开，请检查后重试。「不保存关闭」会放弃尚未保存的修改，已经自动写入磁盘的更改仍在。

| 遇到的情况 | 如何处理 |
| --- | --- |
| 出现「工程导入警告」 | 核对下文列出的价格或规划差异，用新文件名保存。项目仍关联这份原件时，自动保存会跳过它，另存到原路径也会被拒绝。关闭提示不会解除保护。 |
| 原文件已被外部修改或替换 | 普通保存、自动保存和保存后关闭会报告冲突。保留当前项目，另存到全新路径，再打开磁盘版本进行比较。程序不自动合并两份修改。 |
| 原文件被删除 | 路径仍空闲时保存可以重建文件。如果准备让原路径保持空闲，请先把项目另存到其他位置。 |
| 目标由其他打开的项目占用，或是已有的多项目合集 | 选择新的文件名。把一个项目另存到可识别的合集会被拒绝，哪怕该合集尚未打开。 |
| 准备主动替换磁盘上的单项目文件 | 先备份。显式「另存为…」允许替换已选中的未受保护单项目文件或普通非工程文件。任务到达队首后会记录所选内容。临时文件写好时若发现对方又改过目标，会取消替换。重选同一路径可能覆盖对方的最新版。 |

打开工程会向当前工作区追加项目。撤销和重做按工作区的编辑顺序执行，无法回滚已经写入磁盘的内容。撤销「保存并关闭」恢复项目后，应重新另存。旧路径仍可用于识别重复打开，不能据此继续自动写回。换到另一工作区后，即使项目编号和修订号完全相同，新项目也不会继承旧路径。工具应重新查询保存路径。

求解结果、界面选择、文件路径、撤销历史和导入警告均不随工程保存。实体句柄、会话组件、编辑凭据和工作区身份也不写入工程。固定的游戏数据标识 `context_id` 随项目保存，原型数据本身须另行提供。没有固定标识的项目跟随当前激活的数据。

## 文件能力声明与旧档

`factory-location` 用于原有星球字段无法表达的工厂默认地点。`project-processes` 记录工程级生产扩展的提供者、修订与输入，例如[太空探索物流](../plugins/space-exploration/README.md)的势力星图和班次。文件不嵌入插件代码或机器本地路径。缺少对应扩展时应恢复插件和匹配的原型，保留原文件。

此页说明 Factorio 工程。保存时由[文件边界](../crates/metatorio-factorio-project/src/document/format.rs)扫描本次导出的非空 `projects`，写出所需语义的并集。同一工作区单独保存两个项目时，文件头可能不同。例如下面的文件头表示项目有工厂覆盖和插件记录。

```json
{"schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories","scoped-settings","extension-records"]}}
```

这是头部示意，完整工程还需要 `projects`。保留 `schema_version` 这个旧键是为了让期待整数的已发行读取器明确失败。当前非空工程使用有序的统一生产表，至少写入 `ordered-scopes` 和 `unified-factories`。读取规则见[通用文件契约](../crates/metatorio-games/src/document/requirements.rs)。

| 必需能力 | 触发条件 |
| --- | --- |
| `ordered-scopes` | 按项目中的表顺序保存，读取旧格式时处理两个 ID 空间的冲突 |
| `unified-factories` | 用相同记录表达继承默认地点与显式选址的活动、外供和订单 |
| `inventory-sites` | 具名站点、指定轨道、自定义地点或显式连接清单 |
| `resource-keys` | 里程碑或库存项引用有命名空间、版本的扩展资源 |
| `prototype-milestones` | 里程碑直接指定原型身份 |
| `fuel-category-sets` | 库存引用燃料分类集合 |
| `scoped-settings` | 任一工厂显式覆盖内置字段。即使数值等于项目值也要保留覆盖语义 |
| `extension-records` | 项目或工厂的分析设置、行注解，包括未安装插件留下的记录 |
| `inactive-zero-terms` | 目标表达式中保留系数为零的项，其资源不参与计算 |
| `launch-selection` | 行包含发射选择 |
| `process-keys` | 使用由提供者和修订识别的生产工作点 |
| `parameterized-processes` | 无设备的工作点、绑定物品或对端的工作点 |
| `process-measures` | 预算中按工作点计量 |
| `process-filters` | 对工作点设定了非空的规划筛选 |
| `gross-item-flow` | 项目或任一工厂的物品吞吐费大于零，按本地活动总输入和总输出件数计费 |

- 错误的游戏、未知或重复的要求、正文缺少必要声明都会阻止打开。认识但已不再使用的声明可读，下次保存自动去掉。停用行和暂未生效的显式设置也属于用户数据。
- 数字格式只导入已发布的 1、2。缺字段的现代旧档按 2 处理。**实验分支的数字 3 至 9 全部拒绝**，没有串行升级器。不要改数字、删除文件头或删约束绕过检查。
- 格式 1 保留已知历史默认值，无法表达的逐机制规划配置和锁温约束会报错。旧版 egui 顶层 `proj` 与 `factories` 由旧导入器转换，同一机制的多条实例分别成为工作行。
- 有迁移警告时先核对，再另存到新文件。旧工程的正吞吐费会按原数值保留，并提示计入所有本地活动及返还物。原来使用这项费用的最优方案有可能改变。
- 文件能力描述读者必须理解的业务语义。它不代替实际加载的原型、生产插件、分析器或算法版本。仍需在匹配的数据集上校验和求解。

`inspection_settings` 使用带版本的键和 JSON 文本值。例如 `{"inspection_settings":{"example.top@1":"12"}}` 里的 `"12"` 是表示数字 12 的字符串。缺少对应插件时保留该字段原文。嵌入的文本仍需是有效 JSON，重复键会报错。安装插件后会按字段类型和规则检查。详见[项目默认值、工厂覆盖与分析设置](settings-scopes.md)。

遇到不支持的能力或数字格式、未识别的约束字段、未知的内置覆盖项、重复 JSON 键或空项目集合时，导入会失败。请保留原件，用支持该格式的版本打开或在副本上按报错字段核对来源。成功离线读取只能证明文件可解析，原型和实际约束仍要在匹配的游戏数据下验证。

旧版 egui 工程可以保留尚未选择设备或物品的草稿。已提供的物品和实体引用必须符合历史格式。畸形的引用、插件数组或嵌套插件塔配置会中止导入，并提示错误位置。先前有些无效配置会变成空槽，导致另存后无法恢复。旧版允许省略的默认字段仍按来源版本处理。

### 外供价格

同一张表内，同一有效地点、同一组结算维度、同一资源只有一个外供价格。继承的地点也参与查重。物品品质不同、流体温区不同或热量温度不同，可分别定价，温区相交也不合并。历史上未指定温度的 `Heat` 与 `HeatSupply` 视为同一外供。

导入工作区时，重复外供保留第一行的位置和工作区 ID，使用最后一行的价格，沿用旧版求解时实际生效的值。例如同一工厂依次给电力定价 1、2、3，迁移后只有第一行，价格为 3。即使价格相同也会合并。每个项目最多列出 32 条明细，并报告合并总数。请核对后另存。

日常编辑时，重复添加会返回 `existing_external_input` 并保持原价。批量改价用 `external-input` 下的 `set-prices`，一次提交整组新增或修改。提交的单价必须是非负有限数，同一批次不能给同一资源提交不同价格。

例如把默认地点的电力单价设为 3，可发送工厂动作 `{"external-input":{"set-prices":{"prices":[{"resource":{"location":null,"flow":"Electricity"},"penalty":3}]}}}`。指定共享太空库存时，将 `resource.location` 改成 `{"kind":"space"}`。这里的 `resource` 是[编辑命令](../crates/metatorio-runtime/src/message.rs)的字段名，工程里的外供记录仍通过 `flow` 保存资源。

### 目标表达式

同一条表达式内每个资源只能出现一次。旧文件里的重复项保留首项身份与最后生效的系数，列出冲突项并阻止自动覆盖。零系数项留在编辑器，恢复非零后重新参与计算。两条不同的直接目标仍可同时对同一资源提出需求。

### 主品质、规划偏好与燃料

- 旧工程把主品质放在各工厂上时，如果项目主品质仍为默认的 `normal`，沿用第一厂的非空主品质作为项目默认。其他工厂的不同选择保存在本地覆盖中，保存时将按实际字段声明 `scoped-settings`。
- 旧 egui 配方和采矿模板分别保存备选数量、机器偏好、枚举插件和插件塔。各字段首次明确声明的值成为项目默认，其他工厂的差异转为本地覆盖。同一厂有多份相互冲突的声明时，每项使用本厂第一份声明并列出冲突字段。请对照原档确认，另存件只包含选定的值。
- 旧 egui 的数字品质是从 `normal` 沿 `next` 的**数组下标**。原版传奇是下标 4，原型 `level` 为 5。缺少所需品质、下标越界或链断裂时，按错误中的字段重新检查匹配的游戏数据。旧档没有保存完整品质链，同样长度但顺序不同的模组链无法自动辨别。旧版产能设置按原值迁移，不据此倒推无限科技等级。
- 旧式指定燃料的第二个数可能是物品品质下标，也可能是流体温度，需要对应设备的能源类型来判定。无法保留的液体燃料锁温、含实例的未知机制会阻止导入。请回到来源版本检查该设备或约束，避免直接删除限制后继续计算。

## 用 MCP 打开、另存与撤销

无头服务通过 MCP `dispatch` 的 `open-project` 消息打开工作区文件，路径按服务进程所在机器解释。GUI 的文件启动参数只适用于桌面版。下面两段都是 `dispatch` 的参数。

```json
{
  "message": {
    "scope": "application",
    "action": { "open-project": { "path": "D:\\工程\\我的工厂.metatorio" } }
  }
}
```

检查工具错误和返回的 `errors`、`diagnostics`。打开操作由宿主执行，不能仅凭 `changed` 或 `created` 判断文件结果。用 `get_planning_state` 查询实际项目 ID，再只传 `project` 读取该项目的 `edit_guard` 和可能存在的 `import_notices`。大集合需要分页。已有打开项目可能复用，导入副本则可能重新分配所有 ID。

```json
{
  "message": {
    "scope": "application",
    "action": {
      "save-project-as": { "project": 1, "path": "D:\\工程\\我的工厂-副本.metatorio" }
    }
  }
}
```

把示例中的 `1` 换为实际项目 ID。交互式工具应把用户查看项目时取得的 `edit_guard` 原样放入保存和关闭请求的 `expected`，与 `message` 同级。后续可用 `{"message":{"scope":"application","action":{"save-project":{"project":1}}}}` 保存到已绑定路径。没有路径时会明确报错。关闭项目用 `close-project`，传入 `project` 和 `decision`，其值为 `"save"`、`"discard"` 或 `"cancel"`。

撤销或重做前，先用 MCP `get_planning_state({})` 核对共享历史，再把同次返回的 `history_cursor` 放入 `dispatch.expected`，例如 `dispatch({message: {scope: 'history', action: 'undo'}, expected: index.history_cursor})`。凭据包含工作区 `session` 和 `revision`，与项目的 `edit_guard` 不同。省略游标会操作提交时的栈顶。Tauri 的 `dispatch_desktop` 要求提供游标。详见[并发与任务](runtime-concurrency.md)。

## Rust 工具如何选择入口

| 目标 | 入口与边界 |
| --- | --- |
| 校验外部文件 | 用 [`ProjectImport::read(path)` 或 `ProjectImport::parse(text)`](../crates/metatorio-runtime/src/solve/files.rs) 直接读取原文。先转成 `serde_json::Value` 会丢失重复键证据，`import_document_value` 仅供已有解析结果的调用者使用 |
| 只读取现代文档 | `parsed.into_document()` 保留文件 ID，不向会话追加项目，也不执行会话中的外供合并。旧版 egui 工程需要用来源数据转换 |
| 追加到工作区 | `runtime.import_project_file(parsed)` 接收解析结果。`runtime.load_document_file(path)` 合并读取和导入两步。已有可信 `AppDocument` 时按值传入 `runtime.import_projects(document)`，便于直接改写独占的行数据。这些调用不绑定保存路径 |
| 查询和编辑 | `runtime.state()` 只提供只读借用。单次读取用 `read_project`、`read_scope`，跨编辑用 `read_snapshot()`。原来调用 `runtime.state.dispatch`、`undo`、`redo` 的代码移到 `runtime.dispatch`、`runtime.undo`、`runtime.redo`，以便处理与游戏数据有关的校验。延迟提交用 `runtime.dispatch_checked(&guard, message)` |
| 挂载另一工作区 | `runtime.replace_workspace(next)?` 接收已准备的 `RuntimeState` 及其历史，保留当前宿主安装的游戏数据、激活选择和分析字段注册。绑定校验失败时保留原工作区。成功后应丢弃所有旧凭据，按新工作区重新查询 |

[导入](../crates/metatorio-runtime/src/state/ids.rs)会尽量保留可用的正整数 ID，上限为 `9_007_199_254_740_991`。零、重复、与活动记录冲突或超出安全整数范围的文件 ID 会重分配。复制仍在使用的同号项目时，整棵子树都会分配新 ID。同一批导入作为一次历史编辑。不要依靠旧 ID 或数组下标追踪刚导入的记录。`Runtime::from_document` 用于受信任的内存数据，不能代替文件解析和会话导入。

直接调用 `runtime.dispatch` 处理 `open-project` 或 `save-project` 只会得到待执行的命令。自建宿主须处理 `DispatchResult.commands`，包括关闭前的保存和失败处理。简单的离线工具可直接使用上表的文件接口。

[旧版迁移接口](../crates/metatorio-runtime/src/migrate.rs)允许调用方提供明确的历史品质顺序。没有顺序和游戏数据时只可确定下标 0，已有名称的品质无需数字转换。桌面和 MCP 打开旧 egui 文件时仍要求激活游戏数据。

### 导出副本和写回

用 `let frame = runtime.state().read_snapshot()` 固定文档，放开宿主锁后再生成文件。下面的函数只向新路径写入一个项目，已有同名文件时失败，也不改变编辑器的保存状态。

```rust
use metatorio_runtime::{state::read::ReadSnapshot, stage_document_file, ProjectId};
use std::{error::Error, path::Path};

fn export_copy(
    frame: &ReadSnapshot,
    project: ProjectId,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let document = frame.document_for_save(project)?;
    stage_document_file(&document, path)?.persist_noclobber(path)?;
    Ok(())
}
```

- 导出整个非空工作区时，可把 `frame.export_document()` 交给 `stage_document_file` 或 `write_document_file`，两者都会按实际内容重新计算文件能力。空项目列表会在写入前被拒绝。外部工具若已解码 v2 的工厂品质字段，写入时会在副本上迁移。混用旧品质字段与新覆盖设置会报错。只要单个项目的传输对象时用 `frame.export_project(id)`。
- `write_document_file` 和 `runtime.save_document_file(project, path)` 允许替换目标，后者成功时还会标记项目已保存。直接调用这些接口不会执行宿主的路径归属、合集和外部修改检查。`runtime.mark_saved(project)` 与 `runtime.mark_unsaved(project)` 只改内存标记。自建异步写入器要在发布前复核工作区与目标文件，再核对写入的项目版本后更新保存状态。
- [宿主文件队列](../crates/metatorio-factorio-host/src/app/project_io.rs)串行处理打开、保存和路径切换。排队前记录工作区和项目实体的代次，到达队首后才固定要写出的内容。先在目标目录生成并刷新临时文件，核对磁盘和当前路径的归属，再替换文件并更新绑定。关闭后撤销恢复的项目有新代次，旧写入不能复活。自动保存和另存为都复核字节数和内容指纹，能发现同长度、同时间戳的改写。检查与替换之间仍有很短的并发窗口，请避免多个进程同时编辑一份文件。
- [桌面启动请求](../crates/metatorio-factorio-tauri/src/project_files.rs)用 `OpenRequests` 暂存文件路径，前端初始化后在 [`openProjectPath`](../metatorio-app/src/lib/runtime/store.svelte.ts) 串行处理。GUI 和 MCP 都使用宿主的 `open_project_file`，按规范路径复用已打开的项目。

## 验证入口

以下命令在仓库根目录运行，覆盖[文件解析与编号](../crates/metatorio-runtime/tests/project_files.rs)、[能力声明与迁移](../crates/metatorio-runtime/tests/scoped_project_files.rs)、[外供价格](../crates/metatorio-runtime/tests/external_prices.rs)和[保存并发与冲突](../crates/metatorio-factorio-host/src/app/project_io/tests.rs)。[旧版品质与燃料](../crates/metatorio-runtime/src/migrate/legacy_tests.rs)另有迁移测试。[界面测试](../metatorio-app/tests/project-files-browser.cjs)需安装前端依赖、Playwright 和 Chromium，使用模拟 IPC 检查批量打开、选择保持和缺失上下文提示。Windows 安装包的文件关联需单独验证。

```sh
cargo test --locked -p metatorio-runtime --test project_files --test scoped_project_files --test external_prices
cargo test --locked -p metatorio-factorio-host --lib app::project_io::tests
pnpm --dir metatorio-app test:project-files-browser
```
