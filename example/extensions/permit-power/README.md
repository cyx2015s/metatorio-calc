# 让两份独立扩展联动

[配方许可](../recipe-permit/profile.lua)提供一个许可开关。本示例用第二个插件做假设实验。开启许可时，组装机 2 的基础能耗修正设为 +25%，作用于该型号的**所有配方**。关闭许可时沿用原型中的能耗修正。两个插件都不改变游戏存档。

本例跟随许可字段。游戏里的许可伴随 Mod 固定采集齿轮配方。如果自制记录把许可改为针对另一配方，能耗仍随该字段联动。需要只对特定配方生效的插件，应让上游在稳定的字段名或选项中明确指定配方身份。

## 离线复现

在仓库根目录用 PowerShell 运行。示例采集记录使用仓内原始数据 `003847031bc6add9`，许可初值为开启。

```powershell
cargo build --locked --release -p metatorio-headless
$cli = '.\target\release\metatorio-headless.exe'
$base = '.\assets\data-raw-dump.json'
$dir = '.\example\extensions\permit-power'
$compilers = @('--compiler', "$dir\profile.json", '--compiler', '.\example\extensions\recipe-permit\profile.json')
& $cli profile $base @compilers --capture "$dir\capture.json" --rules-only
& $cli profile $base @compilers --capture "$dir\capture.json" --set metatorio-permit/permission=no --set metatorio-gear-power/consumption=40 --rules-only
& $cli profile $base @compilers --capture "$dir\capture.json" --set metatorio-gear-power/consumption=40 --output .\target\gear-on.json
```

第一次返回两项规则，设备的 `consumption` 为 `0.25`。第二次只停用配方，保留用户输入的 40。最后一次用同一采集输入生成独立副本，基础修正为 `0.4`。输出路径必须尚不存在。也可把第二次输出原样保存为 UTF-8 JSON，改用该文件作为 `--capture` 并传 `--set metatorio-permit/permission=yes`。重放会核对两份清单、脚本和已存规则，恢复许可后仍使用 40。直接用 `--rules` 和 `--output` 物化冻结规则无需安装脚本。

## 作者接口

[清单](profile.json)的 `reads` 列出全部依赖字段。宿主按依赖顺序校验选择，同一个批次里的改选立即可见。[编译函数](profile.lua)用 `api.lookup("choice", "metatorio-permit/permission")` 读取一个字符串或数字。返回的是该字段的有效值。即使上游暂未贡献规则，也可以读取它的字段。不能访问上游原始数据、借用传递依赖，或在声明表单时读取其他扩展的选择。

省略任一必需的清单、采集来源或字段，或者产生依赖环、规则冲突，整次操作都会失败。声明依赖不赋予覆盖权。试着去掉第二个 `--compiler` 和它的路径即可检查缺失诊断。

实机采集可同时安装[导出桥](../factorio-bridge)、[配方许可伴随 Mod](../recipe-permit/metatorio-permit_0.1.0) 和 [本例伴随 Mod](metatorio-gear-power_0.1.0)。按[采集指南](../../../docs/factorio-profile-extensions.md)使用当前原始数据的指纹。只装这两个采集来源时执行 `/metatorio-capture 原始数据ID 存档标签 metatorio-permit metatorio-gear-power`，另有采集来源时也要全部列出。
