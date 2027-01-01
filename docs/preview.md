# Metatorio 2.0 架构预览 · Windows x64

直接打开 `metatorio-app.exe`。主界面使用 WebView2。点击「＋ 打开文档」可在同一工作区打开多个游戏。试用包没有安装程序或发布签名，版本字段仍沿用仓库的产品版本。

## 和正式版并用

- 预览版的应用 ID 是 `com.mirac.metatorio-planner-preview`，沿用此前的预览数据。运行新预览版前请关闭旧预览版。同 ID 的桌面程序会把打开请求交给已运行的实例。
- **请用工程副本试用。** 应用数据目录相互隔离，手动选择的工程文件仍是磁盘上的同一份。已绑定路径的 Factorio 工程可能自动写回。正式工程文件格式 1、2 和当前能力声明格式可读。实验数字格式 3 至 9 不支持。
- 不注册 `.metatorio` 文件关联，不接入正式版更新。主桌面默认不占用 MCP 端口 8765。如需测试本地 HTTP，可用 `.\metatorio-app.exe --mcp-port 8766` 启动新实例。
- `metatorio-native.exe` 是实验性的 Rust 原生编辑器。项目与游戏文档已合并到一个窗口。它和主桌面使用同一份**预览**工作区，请轮流打开，避免并发写入。
- `metatorio-headless.exe` 提供离线命令和 `game-stdio`。用 `.\metatorio-headless.exe games` 列出游戏。此试用包未启用命令行 HTTP 服务或命令行自更新。

## 戴森球计划

双击「打开戴森球计划.cmd」，或在桌面选择戴森球计划。选含 `DSPGAME_Data` 的本地原版安装目录。游戏数据由本机读取，试用包不附带商业游戏素材。

试把目标从铁块改为铜块、电磁矩阵或处理器，观察每秒需求、自动规划和余量。采纳方案后可以撤销、重做，再另存工程。也可从 PowerShell 打开示例。

```powershell
.\metatorio-app.exe --game dsp .\examples\dsp\iron.json
```

`examples\dsp` 下还提供规划、重氢和轨道采集器订单。制造采集器要用满电蓄电器。这个需求与采集器放置后的自供电分开计算。

## 其他试用场景

- 独立混料工艺用 `.\metatorio-app.exe --game foundry .\examples\foundry\brass-oriented.json` 打开。变更混料机数量或工艺参数后可比较不同工具的结果。
- `examples\catalog` 是独立生产表，`examples\twin-mill` 内有 Lua 加载器示例。原生编辑器的 `--processes` 可单独打开产线试算台。
- Factorio 的旧蓝图生成器已经移除。可以用下面的示例检查社区 Lua 扩展、设备限额和自动规划。工程含两张表，以下 PowerShell 7.3+ 命令选择表 2。只加载自己信任的脚本。

```powershell
$env:METATORIO_LUA_PROCESSES = (Resolve-Path .\examples\sorter\manifest.json).Path
.\metatorio-headless.exe game factorio .\examples\sorter\sample.metatorio --data .\examples\sorter\dump.json --capability plan --selection '{"scope":2}'
```

示例目标为每秒 6 个齿轮。应选 1 台高速分拣机、3 台静音分拣机和 3 台压力机，总成本 10。要在桌面使用该扩展，请先关闭正在运行的预览版，从同一 PowerShell 会话启动 `.\metatorio-app.exe --game factorio .\examples\sorter\sample.metatorio`，再选择同目录下的 `dump.json`。关闭 PowerShell 窗口即可结束本次环境设置。
