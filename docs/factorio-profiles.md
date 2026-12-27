# 给一个存档创建独立的 Factorio 规则副本

本文介绍静态规则接口。要在计算器中改选、预览或重新发布，请读[可编辑势力扩展](factorio-profile-extensions.md)。使用 Py 请看[安装与试算步骤](../example/extensions/py-turd/README.md)。

适用于已经知道最终选择、配方替换关系、制造设备基础速度或能耗的情形。游戏内的伴随 Mod 或外部工具负责解析选择。计算器把这些值应用到一份独立的原型副本，随后使用原有 Factorio 计算、规划和蓝图逻辑。没有执行存档中的脚本。

[炼油规则](../example/extensions/oil-profile.json)是一个便于核算的假设场景。原始数据来自仓库的 [Factorio dump](../assets/data-raw-dump.json)。示例指定 player 势力改用高等原油处理，炼油厂基础速度加成 25%，基础能耗加成 30%。这些选择由示例作者给定，并非 Py 的真实效果。

## 游戏内采集

[Factorio 2.1 伴随 Mod](../example/extensions/factorio-bridge/)可从明确列出的游戏内提供者取得选择。由作者解析 Mod 间优先级，给出已经生效的最终规则。在同一刻核对势力配方的启用状态，无法准确说明时不生成可应用的局部结果。计算器不知道游戏内未注册的效果，仍需作者确认覆盖范围。可以先运行[两势力实机回放](../tests/factorio/profiles.py)。

## 桌面操作

1. 在游戏数据列表核对原始上下文 ID。示例需要 `003847031bc6add9`。也可先在终端用下方命令检查原始文件。仅游戏版本相同不保证兼容。
2. 选择该行的「导入规则…」，打开规则 JSON。导入在后台校验来源、冲突和有效原型，原始上下文、全局激活项和当前项目保持不变。
3. 展开副本的说明，核对来源、存档、势力、采集版本和选择。打开需要改动的项目，点副本的「应用」。如果没有当前项目，「应用」会显式切换全局默认。
4. 运行设备检查或求解，处理旧配方及固定配方不兼容的设备。切换绑定可撤销。要对比两套设置，可以让两个项目分别绑定基础数据和副本。

**可复现性**　工程保存的是上下文 ID。跨机器复现应同时保留生成的完整 dump，或保留原始 dump 和规则。缓存重启会优先恢复原始数据，规则副本只能由用户主动指定或由已绑定的工程按需读取。不要删除还要用于撤销或复现的缓存。重命名不改变 ID。

## 离线生成

在仓库根目录运行。命令只写指定的新文件，不覆盖已有文件，不启动应用服务。原生编辑器的 `--dump` 接受同一份副本。以下命令使用默认 Cargo 目标目录。

```powershell
cargo build --locked -p metatorio-headless
$cli = ".\target\debug\metatorio-headless.exe"
$base = "assets/data-raw-dump.json"
$dir = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
$out = Join-Path $dir.FullName "refinery.json"
& $cli profile $base
& $cli profile $base --rules example/extensions/oil-profile.json --output $out
& $cli profile $out
```

最后两步应给出相同的 `context_id`、选择与基础 ID。原始 dump 按字节计算 ID，空格、换行或重新序列化也会改变它。规则对象和独立贡献在生成副本时规范排序，调换独立来源的顺序不改变结果。

## 版本 1 的规则

| 字段 | 约定 |
| --- | --- |
| `version` | 整数 1 |
| `base_context` | 原始 dump 的 16 位十六进制上下文 ID |
| `save`、`force`、`revision` | 非空字符串。由采集方标识存档、势力与这次确定的选择版本 |
| `selections` | 非空数组。每项有唯一的 `source`、非空的 `choice` 和至少一种实际生效的贡献 |
| `recipe_replacements` | 数组。每项为 `{"from":"原配方","to":"最终配方"}`。必须是已有配方。原配方退出有效列表，目标原型的 `enabled` 设为真 |
| `machine_base_effects` | 数组。每项指定 `machine`，以及 `speed`、`consumption` 中的至少一个。填写 `effect_receiver.base_effect` 中**最终的加成分数**。例如默认值已为 0.10 而希望最终值为 0.25，应写 0.25 |

- 支持组装机、炉子、火箭发射井所属的制造原型。未声明字段按原数据保留。不同来源可分别拥有同一机器的速度和能耗。冲突应由了解整套 Mod 的采集方解出最终值。
- 同源多选、重复声明同一配方或字段、链式替换、自引用、环、无效设备、未知规则字段、重复键和规则叠加都报错。同一个最终配方可替代多个旧配方。改变选择时始终从原始数据重新生成。
- 选择只决定上述字段。科技进度、里程碑和品质上限继续使用[项目及工厂设置](settings-scopes.md)。固定配方、手选旧配方、已启用的旧行和依赖被替换配方的线性预算会给出诊断。停用旧行可以留作草稿。若选择保留已有机制，不能让已失效的启用行悄悄从模型中消失。
- 启用的替代配方仍遵守设备能力、流体、表面、环境和其他可达性约束。旧配方的历史记录和产能设置不会自动搬给名字不同的新配方。原配方原型保留在 `__metatorio_profile.retired` 中供物品重量推断使用，不能因此增加温度候选、获得免费来源或重新参加规划。

## 核验与边界

在仓库数据中，高等原油处理每次用 100 原油和 50 水，产出 25 重油、45 轻油、55 石油气。单次 5 秒。比较同一条高等配方，原厂每秒 0.2 次，副本每秒 0.25 次。[实机耗电对照](../tests/factorio/power/README.md)确认待机项固定。运行功率 420 kW 和 546 kW 各加 14 kW，单台分别为 434 kW、560 kW。四台副本设备达到每秒一次。见[真实数据测试](../crates/metatorio-runtime/tests/real_profile.rs)、[规划与草稿测试](../crates/metatorio-runtime/tests/profile.rs)、[蓝图身份测试](../crates/metatorio-blueprint/src/tests/contracts/profile.rs)。

原始输入的来源 ID、规则版本和完整副本的缓存 ID 用于判断文件是否错配。它们不认证作者身份。原生蓝图计划额外核对规则版本，直接操作底层 `Value` 的调用方仍要保证非规则字段未被自行修改，而且求解、提取和设备数据同源。使用规则副本、缺少原生产计划的裸蓝图只能做部分检查。

[Py 的 TURD 互操作代码](https://github.com/pyanodon/pyalienlife/blob/f8a059b9f64a3f9b41ab76538fa41be807bcfc06/scripts/turd/turd.lua#L886-L996)是需求来源之一。桥接协议仍然缺少真实 Py 采集提供者、设备替换、隐藏插件塔、脚本事件、实时科技同步或 K2SE 兼容逻辑。一个选择若有这些未表达的影响，采集方应拒绝发布不完整规则。可独立建成稳态线性活动的机制也可以尝试[外部产线联合试算](factory-exchange.md)，按假设与能力分别授权。
