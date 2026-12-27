# 在 Metatorio 里使用 Py 的 T.U.R.D.

这个扩展从一个 Factorio 势力读取选择和解锁状态，在计算器里试算不同方案。它不向游戏写回选择。已实测 Factorio 2.1.28、PyAlienLife 3.1.9、PyCoalProcessing 3.1.9 和 PyPostProcessing 3.1.8。版本和脚本限制见[兼容性说明](compatibility.md)。

**先复制存档，并在副本中安装。** 新增 Mod 会触发其他 Mod 的配置迁移，PyPostProcessing 可能重置科技和配方后重新应用升级。采集器只查询信息。没有来源于 Py 的素材、原型数据或存档随本包分发。

## 从游戏读取一次

1. 把 `mods` 内的两个 ZIP 原样放进测试环境的 Mod 目录，启用 `metatorio-export` 和 `metatorio-py-turd`。开发时可直接使用仓库里这两个带版本号的同名目录，勿同时装两份。不要把仓库里的测试 Mod 放入游戏。
2. 先退出所有 Metatorio 桌面实例。只使用 Py 采集扩展时，在 Windows 包中双击 `start-py-turd.cmd`。还启用了别的采集扩展时，按下文「同时使用多个采集扩展」启动。打开「游戏数据」，加载**同一份** Factorio 可执行文件、Mod 组合和启动设置。也可以导入本机从同一环境导出的 `data-raw-dump.json`。展开**原始数据**下的「生成游戏采集命令」，填写存档标签，勾选游戏内所有采集扩展后复制。也可以记下该行的 16 位上下文 ID 手工输入。
3. 在游戏里打开存档副本，等配置迁移完成。切换到要采集的势力。用控制台执行下面这行，将尖括号及其中内容一起替换。存档标签由你命名，不能包含空格。若有多个采集提供者，在末尾把所有提供者的 Mod 名各列一次。

   ```text
   /metatorio-capture <16位上下文ID> py-lab metatorio-py-turd
   ```

4. 等游戏提示写出文件，保留 `script-output/metatorio/capture-玩家编号-刻数.json`。本地化文字获取失败时仍可用游戏 ID。采集时提供的上下文 ID 来自你指定的文件，游戏无法独立验证另一进程的原型数据。原型、启动设置或 Mod 组合改变后重新加载并采集。
5. 回到「游戏数据」，在原始数据旁点「读取采集…」。导入该文件，搜索升级名、选项 ID、配方或设备，核对选择、提示和假设。点「生成规则副本」后再选「应用」决定绑定范围。现有项目中的旧设备、配方可能需要修复，请在项目副本中复核诊断后重新规划。建造替换设备时仍使用原来的建造物品。
6. 从规则副本用「改选…」继续比较。恢复采集值可回到原选择。保留原始数据、采集文件以及对应版本的 `profile.json` 和 `profile.lua`。已生成的副本无需 Lua 也可求解。再次编辑会核对编译器和原始采集。更新脚本后请用原采集文件另建一份。

## 哪些选择需要留意

- 默认「使用势力中的实际解锁状态」只固定涉及升级的配方，其余科技、里程碑、机器和品质限制仍由项目或工厂决定。它不会读取整份科技树。改选是对未来新建产线的试算，不计算游戏重置成本。
- 「假设已研究」用于规划，放开升级及相关替换组的基础配方，工程里的其他限制仍有效。若多个升级同时争用 `numal` 或 `zungror` 且无法从存档判断顺序，需另选哪个替换优先。
- 「假设已研究」仍区分升级直接授予的配方和普通科技路径。例如未选 `acidosis` 时，`xeno-codex` 可以通过工程里的 `xeno` 科技解锁，`acid-gas-fawogae` 仍不可用。遇到隐藏科技等无法确认的授权，预览会指出具体配方。请用与此脚本配套的宿主，旧版缺少配方来源查询。
- 遇到 `extra-drones` 随机爆炸，默认拒绝生成。确实只想了解存活机器的静态产量时才选近似模式。爆炸、停产和重建不计入结果。
- 脚本专属插件和塔由游戏施加，不能当普通插件或蓝图实体装入。Py 频道冲突会使设备停机，计算器会拒绝该配置。旧发电机、其他 Mod 动态修改豁免等边界见[兼容性说明](compatibility.md)。

## 脚本或命令行

在解压目录打开 PowerShell。先把 `$base` 与 `$capture` 换成实际路径。环境变量只影响当前终端及其子进程。只加载你信任的本地清单。

```powershell
$env:METATORIO_LUA_PROFILES = (Resolve-Path .\profile.json).Path
$base = 'D:\lab\data-raw-dump.json'
$capture = 'D:\lab\capture-1-1234.json'
.\metatorio-headless.exe profile $base
.\metatorio-headless.exe profile $base --capture $capture
.\metatorio-headless.exe profile $base --capture $capture --output .\observed.json
.\metatorio-headless.exe profile $base --capture $capture --set metatorio-py-turd/incubator-upgrade=gs --output .\scenario.json
```

输出文件须为新文件。不带输出参数的采集预览返回字段、提示、阻止原因和可保存的规则。上例的 `gs` 需要相关科技已研究，或明确追加 `--set metatorio-py-turd/@scope=research`。可用 `--compiler .\profile.json` 代替环境变量。只要规则 JSON 时使用 `--rules-only`。输出的规则可传回 `--capture` 改选，或用 `--rules` 与原型一起离线生成副本。Windows 包也可执行 `.\metatorio-native.exe --dump $base --capture $capture` 试用 Rust 原生规则编辑器，另存后在主应用导入新原型文件。

## 同时使用多个采集扩展

`start-py-turd.cmd` 只向新进程传入 Py 清单，已运行的桌面实例不会重读环境变量。先退出所有 Metatorio 桌面实例，在解压目录打开 PowerShell。下面以另装的 `metatorio-permit` 为例，它没有随本包分发。把第二条路径替换为你信任的扩展清单，并确保测试存档中也启用了对应的伴随 Mod。

```powershell
$profiles = Resolve-Path -LiteralPath '.\profile.json', 'D:\mods\recipe-permit\profile.json' -ErrorAction Stop
$env:METATORIO_LUA_PROFILES = $profiles.Path -join [IO.Path]::PathSeparator
.\metatorio-app.exe
```

生成游戏命令时勾选两个提供者，命令末尾应同时列出 `metatorio-py-turd` 和 `metatorio-permit`。命令行和原生程序也可从这个终端启动。沿用上节命令时跳过只设置 Py 清单的那一行。若使用 `--compiler`，每份清单都需指定一次。

## 从源码打包

在仓库根目录执行 `python -B example/extensions/py-turd/package.py target/py-turd --zip`。增加 `--bin-dir target/release` 可包含本地已构建的三个 Windows 程序。目标目录和同名 ZIP 必须尚不存在。此脚本不安装 Mod，不修改系统环境变量。
