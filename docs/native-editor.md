# 原生编辑器与桌面端对照

## 先运行

[独立桌面程序](../crates/metatorio-native/src/main.rs)使用 eframe、egui 和 wgpu，egui 用于无窗口测试，eframe、窗口及文件对话框在开启 `desktop` 时编入。需要仓库的 nightly 工具链、可用的图形驱动与 HiGHS 构建环境。打开 PowerShell，在工作区根目录执行。

```powershell
$env:CMAKE_GENERATOR = 'Ninja'
cargo build --locked --release -p metatorio-native --features desktop
& .\target\release\metatorio-native.exe
```

不带参数时先打开游戏选择页。可以在同一个窗口依次打开 Factorio、戴森球计划和黄铜混料，使用「＋ 打开」回到选择页。只打开戴森球计划时无需提供 Factorio 数据。若要直接看冶炼与星际运输示例，可在仓库根目录运行 `.\target\release\metatorio-native.exe --dump .\assets\data-raw-dump.json`。

关窗后可换下面一种启动方式。使用自己的工程时请传入该工程使用的原型数据，示例路径按实际情况替换。`--context-id` 可选，使用内容 ID 时会检查是否匹配。旧工程有自定义别名，只有明确知道来源相同时才应手填别名。

```powershell
& .\target\release\metatorio-native.exe --rows 10000
& .\target\release\metatorio-native.exe --project .\my-project.metatorio --dump .\data-raw-dump.json
$env:METATORIO_LUA_ADAPTERS = (Resolve-Path .\example\extensions\twin-mill\adapter.json).Path
& .\target\release\metatorio-native.exe --processes
```

- **生产工程** 左边选普通或宇宙工厂，中间搜索与启停，右边检查单位负荷的输入输出、可用温度和插件或净流。可展开查看目标、核查设备、撤销、重做并请求后台重算。列表用稳定行 ID 维持选择。草稿过期会要求核对。按 Enter 的同一帧发生冲突也不允许旧值写入。
- **换机与改配方** 在已选行上搜索新配方、矿物或设备。预览会说明将移除多少插件、哪些字段会清空、保留项中有哪些冲突。确认后按原凭据提交。换成不同地点、行被删除后又撤销或目录重新安装时，应重新核对。普通和宇宙工厂的试算与正式桌面、MCP 调用同一个 Rust 入口，不执行整厂求解。
- **更换物品和流体** 在本地生产行使用「更换物品」或「更换流体」。种植行会保留当前种子的品质，切换种子无需重新指定。锅炉和流体发电机按入口过滤，固体燃料发电机没有工作流体。目录中没有当前选项时仍可放弃草稿或选择其他值。见[真实 egui 帧回归](../crates/metatorio-factorio-native/tests/workbench/production.rs)。
- **工厂设置** 进入「当前工厂」或「项目默认」。试着把品质上限复制到本地，保持里程碑跟随项目，再切到另一工厂核对。可单项或全部恢复跟随。详见[设置作用域](settings-scopes.md)。
- **扩展试算台** 在生产工程内可用，也可用 `--processes` 独立运行，不加载 Factorio 数据。启动示例为黄铜。展开假设并接受近似后求解，成本应为 625。选择「载入模型」可换游戏，读取[双电网矿磨](lua-adapters.md)。分别试[朝向与镜像](../crates/metatorio-foundry/fixtures/brass-oriented.json)、[恢复工程包](activity-projects.md)和[联合试算](factory-exchange.md)。联合试算须从已打开普通工厂的会话进入。
- **文件** 「打开工程」接管可安全覆写的单项目文件，「导入工程副本」保留原件。受保护的旧文件需另存。原生文档和 Factorio 工程共用同一条标签栏、保存状态、关闭确认和退出检查。工厂订单与外供可以点选数值再应用。产线试算台的 `.mactivity` 输入单独保存。

这版用于验证大型编辑、状态一致性和加载器。正式桌面的完整机制编辑、网络图、文件关联和全套分析尚未迁移。原生窗口没有承诺与现有 Tauri 应用相同的安装体验。

## 测量口径

先定对照标准。一次修改按用户能感知的三个阶段记录。前两个阶段包括提交到权威文档、界面应用状态与生成下一帧。第三个阶段是后台求解完成。绘制过程须可响应操作，不能等待求解。单独报告 JSON 字节、文档差量构造、浏览器对象协调和 egui 构帧耗时。浏览器模拟 IPC、无窗口构帧、真实桌面呈现是三种不同的测量。

- 同一台机器，固定 32 行与 10,000 行，温度、启停、插件、撤销、重做各 24 次，丢弃最初 4 次，报告中位数和第 95 百分位。记录冷启和稳态，另测无变化读取和强制全量。开发构建只用于寻找瓶颈。
- 暂用 16.7 ms 作为持续交互的每帧预算，50 ms 作为本地编辑至界面更新的 P95 预算，100 ms 作为万行离散操作的上限。来自本轮工程判断，未做用户研究。列表在屏外有大量条目时，实际挂载、布局和命令生成应主要随可视数量增长。
- 同一个命令在任一入口应给出相同的文档、历史、流量和成本。错误回执覆盖新值、异步求解跨作用域发布、因界面回收而丢失输入或正在编辑另一行时写错对象，均视为功能失败。保留精确的空值、温度、品质和历史语义。
- 在有数据支持且交互一致性通过后，才扩大独立面板或编辑器的迁移范围。桌面替换还需实际测试各平台中文输入法、键盘导航、无障碍、图形编辑、长任务、文件关联及升级安装。单次微基准不足以决定迁移。

## 一次实际测量

Windows，Intel Core Ultra 7 155H，Intel Arc Graphics，Vulkan，Rust 1.103.0-nightly（bd0fb336e），release，普通工厂，默认 HiGHS。以下为本机样本，不能外推成其他机器的帧率。采样期间有其他回归任务，另一次运行的尾延迟会有波动。每格是中位数 / P95，单位 ms。

| 10,000 行的操作 | Rust 提交、快照与生成绘制数据 | 原生首帧至 GPU 读回 | 原生含新解与预览帧 | Web 合并列表差量 | 强制全量回传 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 温度 | 0.98 / 1.47 | 8.50 / 11.05 | 77.37 / 88.26 | 9.6 / 11.1 | 27.4 / 78.1 |
| 启停 | 1.47 / 1.95 | 7.92 / 10.83 | 80.74 / 94.31 | 9.5 / 11.4 | 27.3 / 30.7 |
| 插件 | 1.01 / 1.35 | 7.60 / 9.59 | 75.88 / 88.82 | 14.7 / 17.4 | 33.2 / 40.2 |
| 撤销 | 1.04 / 1.23 | 7.69 / 9.18 | 74.98 / 90.69 | 16.5 / 22.3 | 33.9 / 36.4 |
| 重做 | 1.04 / 1.31 | 7.05 / 9.34 | 77.56 / 87.92 | 16.6 / 17.9 | 33.4 / 38.8 |

| 32 行的操作 | 原生首帧至 GPU 读回 | 原生含新解与预览帧 | Web 合并列表差量 | 强制全量回传 |
| --- | ---: | ---: | ---: | ---: |
| 温度 | 4.07 / 5.51 | 9.48 / 15.06 | 4.2 / 4.9 | 4.9 / 6.5 |
| 启停 | 3.89 / 5.19 | 9.74 / 13.58 | 5.4 / 6.8 | 5.8 / 7.7 |
| 插件 | 3.97 / 6.21 | 9.16 / 14.21 | 5.7 / 7.0 | 5.9 / 8.3 |
| 撤销 | 4.30 / 5.83 | 9.95 / 15.24 | 6.2 / 7.4 | 5.5 / 6.9 |
| 重做 | 4.15 / 6.71 | 9.54 / 12.98 | 5.2 / 8.0 | 5.6 / 6.7 |

- [无窗口 CPU 测试](../crates/metatorio-factorio-native/examples/editor_benchmark.rs)分开记命令、快照和 egui 构帧。32 行、万行第一次生成绘制数据分别约 16.6、18.2 ms，均只显示首屏 15 行。它不驱动系统事件循环，也不提交 GPU。
- [渲染与后台计算](../crates/metatorio-factorio-native/tests/offscreen/measure.rs)从发命令开始，等待修订，同时要求可见区域小于 24 行和过滤结果正确。1280×800 真实 wgpu 离屏纹理，等待队列完成和 CPU 可读。第二个时间从同一开始时刻累计，包含后台求解、单位预览与显示结果，不能与首帧相加。SE 工程副本 2,372 行，加载工程和原型约 421 ms，首帧 13.8 ms，带结果 54.8 ms，成本 1,340,023.545919775。无窗口合成器、显示器与键鼠延迟。
- [浏览器回放](../metatorio-app/tests/document-sync-browser.cjs)使用 [Rust 生成的输入及回执](../crates/metatorio-factorio-native/examples/document_replay.rs)，在 Chromium 生产构建里模拟 IPC，包括 JSON 编解码、状态更新、Svelte tick 和读取布局，未计真实 WebView、Rust 求解或最终像素。将两个界面用时相除没有端到端意义。万行列表关闭合并时，差量回传下温度 23.7 / 27.6 ms，插件 46.3 / 50.4 ms，撤销 48.9 / 54.3 ms，后两项超过预设的 P95。搜索仍有百毫秒量级样本。
- 原生与 Web 的普通工厂都保留正确性断言。真实输入法、文件对话框、窗口缩放、平台无障碍与多显示器行为没有实测。曾有一次离屏测试生成八张完整图后进程以访问异常结束。同一二进制后续 12 次不写图及 4 次写图均正常退出，本次重编后的两类测试也正常。尚不能确定原因，不能宣布已解决。

第二次独立测量使用更新后的代码，三项 GPU 测试均通过。万行首帧 P95 为 8.58–12.47 ms，带解 69.97–75.28 ms。SE 工程与游戏载入 390 ms，首帧 10.24 ms，带解 43.22 ms。供对比的逐项记录见[实施报告](Metatorio-2.0-Implementation.md)。早期访问异常的根因仍未知。

## Windows 桌面集成检查

[WebView2 冒烟测试](../metatorio-app/tests/desktop-smoke.cjs)需要本机安装 WebView2 和可用的 Playwright 模块。前端构建通过后，用另一份随机应用 ID 生成隐藏的 Tauri release 程序，每次启动都使用新 WebView2 目录、临时回环调试端口和 `--no-mcp`。它会在 `target/webview-smoke` 下构建，使用中文名工程副本，结束后保留该次构建与副本。测试在独立的随机应用数据目录里创建一个两百字节左右的游戏上下文，退出时只移除这两份测试文件和空目录。它从不启动正式应用。需要复用已编译的依赖时，可显式设置 `CARGO_BUILD_BUILD_DIR`。不要与同一个编译目录上的其他构建并行。

```powershell
Set-Location metatorio-app
pnpm test:desktop
```

本机 WebView2 159.0.4402.78 通过了两次启动的流程。第一次从命令行打开[采购工程](../example/extensions/purchases/sample.metatorio)，核对 Lua 前沿检查器的 2 件/s、成本 14、1 项、100% 和地点。逐项复制四个设置、修改时间继承、撤销重做、保存到原副本。检查带负零的目录下载、含特殊字符的动态报价字段，验证 51 → 53 → 51 的解和未改动的另一条报价。再选 Lua 订单，修改电网并撤销，成本分别为 30、26、30。捕获真实打包命令返回的 1,646 字节，不写入用户下载目录。第二次将生产加载器改为不存在的清单，保留独立的分析插件，核对普通工程四个覆盖项、恢复的分钟显示、扩展故障提示、禁止原生恢复和冻结复算成本 30。没有给 IPC 配置模拟响应。按钮由 DOM 触发，这里不测指针命中、Windows 下载框或帧延迟。接入真实数据后，早期测试在撤销已显示、前一个命令仍未释放按钮时立刻断言重做可用，曾失败一次。现在等待控件可用，再验证操作确实生效。添加动态报价和负零测试前，相同测试二进制曾连续通过 10 轮共 20 次启动。

后续在隔离目录中加入真实 Py 改选和报价检查。WebView2 从未选状态改为 `incubator-upgrade=gs`，所得副本与命令行一致。报价分页验证了 6,435 种装填的两个窗口，分别含 4,096 和 2,339 项。详情见 [Py 接入报告](Metatorio-2.0-Py-TURD.md)。

## 复现

在根目录执行。显卡测量需要可用的 Vulkan 或其他 wgpu 后端，真实工程测试需另备匹配的数据。截图输出目录需事先存在。

```powershell
cargo test --locked --release -p metatorio-native -p metatorio-game-native -p metatorio-factorio-native -p metatorio-activity-native --features desktop --lib --tests
# 可选。使用本机安装的戴森球计划和仓库的 Factorio dump 驱动同一个窗口
$env:METATORIO_DSP_ROOT = 'D:\Steam\steamapps\common\Dyson Sphere Program'
cargo test --locked --release -p metatorio-native --features desktop --test workspace -- --ignored
# 不链接 Factorio 的独立发行版
cargo build --locked --release -p metatorio-native --no-default-features --features desktop,dsp-tools,dsp-logistics,highs
cargo run --locked --release -p metatorio-factorio-native --features desktop --example editor_benchmark
$env:METATORIO_CAPTURE_DIR = (New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))).FullName
cargo test --locked --release -p metatorio-factorio-native --features desktop --test offscreen -- render_project_delivery_and_extension --ignored --nocapture
cargo test --locked --release -p metatorio-factorio-native --features desktop --test offscreen -- editing_while_solving_and_filtering --ignored --nocapture
$env:METATORIO_NATIVE_PROJECT = (Resolve-Path .\current-factory.metatorio).Path
$env:METATORIO_NATIVE_DUMP = (Resolve-Path .\data-raw-dump.json).Path
cargo test --locked --release -p metatorio-factorio-native --features desktop --test offscreen -- render_saved_factory --ignored --nocapture
```

浏览器需要安装前端依赖和有 Chromium 的 Playwright。`PLAYWRIGHT_MODULE` 也可指向已有驱动的模块目录。命令使用独立文件夹保存回执，避免 Windows PowerShell 重编码模型原文。

```powershell
cargo build --locked --release -p metatorio-factorio-native --features desktop --example document_replay
$env:SYNC_HOST_DIR = (New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))).FullName
foreach ($n in 32,10000) {
    Start-Process -FilePath (Resolve-Path .\target\release\examples\document_replay.exe).Path -WindowStyle Hidden -Wait -ArgumentList "$n" -RedirectStandardOutput "$env:SYNC_HOST_DIR\rows-$n.json"
}
$env:SYNC_FIXTURES = "$env:SYNC_HOST_DIR\rows-32.json,$env:SYNC_HOST_DIR\rows-10000.json"
$env:SYNC_MODE = 'production'
$env:SYNC_SEARCH = '1'
$env:SYNC_OUT = "$env:SYNC_HOST_DIR\samples.json"
Set-Location metatorio-app
node tests/document-sync-browser.cjs
```
