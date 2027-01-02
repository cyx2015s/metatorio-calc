# Metatorio 2.0 架构预览 · Windows x64

直接打开 `metatorio-app.exe`。主界面使用 WebView2。可在同一工作区打开多份 Factorio 工程。本包没有安装程序或发布签名，版本字段沿用仓库的产品版本。

## 和正式版并用

- 预览版的应用 ID 是 `com.mirac.metatorio-planner-preview`，沿用此前的预览数据。运行新预览版前请关闭旧预览版。同 ID 的桌面程序会把打开请求交给已运行的实例。
- **请用工程副本试用。** 应用数据目录相互隔离，手动选择的工程文件仍是磁盘上的同一份。已绑定路径的 Factorio 工程可能自动写回。正式工程文件格式 1、2 和当前能力声明格式可读。实验数字格式 3 至 9 不支持。
- 不注册 `.metatorio` 文件关联，不接入正式版更新。主桌面默认不占用 MCP 端口 8765。如需测试本地 HTTP，可用 `.\metatorio-app.exe --mcp-port 8766` 启动新实例。
- `metatorio-headless.exe` 提供离线命令和 `game-stdio`。用 `.\metatorio-headless.exe games` 列出游戏。此试用包未启用命令行 HTTP 服务或命令行自更新。

## 先试太空探索物流

1. 打开「扩展」。确认「太空探索物流」已启用。第一次使用时，未加载游戏数据或当前数据不匹配是正常状态。
2. **不需要游戏也能试**。在「数据」中导入 `examples\space-exploration\dump.json`，打开同目录 `sample.metatorio` 的副本。如有提示，把项目绑定到刚导入的数据。这个小目录用于演示，缺少正式游戏图标。
3. 第一座工厂默认在轨道，每秒要 1 件组件。它在地面采购 5 块铁板和 0.2 份投送舱，通过投送炮上行，在轨道组装。第二座工厂通过电梯向地面交付 100 MW 电力。两座工厂各自求解。
4. 点击生产表上方「太空探索物流」或运输行中的「编辑」。修改班次，检查两端收支。应用到项目后可由自动规划选用，也可以直接加入生产表。撤销和重做同时覆盖班次和新增行。
5. 使用自己的存档时，先导入相同模组组合的游戏原型。在「扩展」中点「导出伴随 Mod」，把导出的 ZIP 放进 Factorio 的 `mods` 目录，启用后在存档里执行 `/metatorio-se`，将 `script-output\metatorio-se.json` 导入物流面板。游戏版本与估算范围见同目录下的 `README.md`。

## 选择插件

从顶栏「扩展」添加 Lua 插件的 JSON 清单。选中清单只登记位置。确认来源可信后启用，再按面板提示保存工程并重启应用。文件与脚本应保留在原目录。停用插件会使引用它的项目暂时无法计算。恢复原选择并重启即可重新编译，不需要删除现有班次。

桌面偏好只在预览应用的数据目录里生效。命令行默认独立使用内置插件。要复用桌面选择，将 `METATORIO_PLUGINS_FILE` 指向插件面板所示的 `plugins.json` 绝对路径。环境变量指定的清单仍然有效，请避免重复登记。

## 试用 Lua 分拣机

用下面的示例检查社区 Lua 扩展、设备限额和自动规划。工程含两张表，以下 PowerShell 7.3+ 命令选择表 2。只加载自己信任的脚本。

```powershell
$env:METATORIO_LUA_PROCESSES = (Resolve-Path .\examples\sorter\manifest.json).Path
.\metatorio-headless.exe game factorio .\examples\sorter\sample.metatorio --data .\examples\sorter\dump.json --capability plan --selection '{"scope":2}'
```

示例目标为每秒 6 个齿轮。应选 1 台高速分拣机、3 台静音分拣机和 3 台压力机，总成本 10。在桌面可用「扩展 → 添加 Lua 清单」选择 `examples\sorter\manifest.json`，启用并重启。再加载同目录里的 `dump.json` 和 `sample.metatorio`。两种加载方式任选一种。
