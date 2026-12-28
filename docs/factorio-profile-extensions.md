# 为一个 Factorio Mod 写可编辑的势力扩展

从[最小的齿轮生产许可](../example/extensions/recipe-permit)开始。它只读取当前势力一条配方的许可。玩家可以保留采集值，也可以改选并另存计算副本。[炼油调参](../example/extensions/refinery-lab)演示带单位的数值字段和单选混排。[Py 的 60 组升级](../example/extensions/py-turd)走同一个入口。示例均不要求重新编译 Rust 或在前端登记选项。

如果已经知道最终规则并且无需编辑，也可沿用[旧版静态接口](factorio-profiles.md)。若目标是另一个游戏的原生生产模型，参见[架构实施报告](Metatorio-2.0-Implementation.md)的加载器和生产活动部分。本页专门处理有现成 Factorio 原型的势力差异。

## 1. 在游戏里保留事实

安装[导出桥](../example/extensions/factorio-bridge)，在自己的伴随 Mod 中声明依赖并注册一个接口。接口后缀、Mod 名、计算器清单的 `id` 必须相同。游戏和计算器两侧的脚本在不同进程运行。

```lua
remote.add_interface("metatorio-capture:" .. script.mod_name, {
    capture_v1 = function(request)
        local force = assert(game.forces[request.force])
        local recipe = assert(force.recipes["iron-gear-wheel"])
        return {recipe=recipe.name, enabled=recipe.enabled}
    end
})
```

请求中有 `force`、`tick`、`save` 和 `base_context`。返回一个非空 JSON 对象。请保留尚未研究、已研究未选、已选但基础配方仍锁定等区别，必要时把选择定义和势力的实际结果都带回。不能无损编码或不支持的状态应报错。不要返回函数、游戏对象或文件路径作为代码。

在游戏控制台执行 `/metatorio-capture 原始数据ID 存档标签 metatorio-permit`。也可在「游戏数据」的原始数据下生成命令。列出此游戏内所有采集提供者，名称间用空格分隔。漏装、漏列、重复都会使本次采集失败。桥会在同一 tick 调用各提供者并排序。程序调用使用 `remote.call("metatorio-export", "collect_capture_v1", base, save, force, ids)`，读取返回值的 `json` 或 `error`，不会写文件。

如需翻译，另提供 `translations_v1(payload)`，返回从稳定键到 Factorio 本地化字符串的映射。仅玩家命令尝试异步翻译。失败、超限或超时可回落到 ID，玩家离线则取消。相同的键只需在当前提供者内唯一。翻译不应用作计算分支、资源 ID 或取值。采集文件含势力、标签、Mod 数据等明文，分享前先审阅。

## 2. 在计算器里安装可信的代码

[清单](../example/extensions/recipe-permit/profile.json)与 Lua 文件放在同一个目录。使用版本 1、种类 `factorio-profile`。计算器在启动时读取本地清单，采集文件不能自行安装脚本。先退出所有 Metatorio 桌面实例，已运行的实例不会重读新进程的环境变量。在 Windows 仓库根目录运行以下命令。

```powershell
$dir = Resolve-Path example/extensions/recipe-permit
$env:METATORIO_LUA_PROFILES = (Join-Path $dir 'profile.json')
.\target\release\metatorio-app.exe
```

如果还要同时启用 Py，在游戏中保留一份导出桥并启用两份伴随 Mod。退出桌面实例后，用平台路径分隔符连接两份可信清单的绝对路径，直接启动程序。分发包里的 `start-py-turd.cmd` 只传入 Py 清单。

```powershell
$profiles = Resolve-Path -LiteralPath '.\example\extensions\recipe-permit\profile.json', '.\example\extensions\py-turd\profile.json' -ErrorAction Stop
$env:METATORIO_LUA_PROFILES = $profiles.Path -join [IO.Path]::PathSeparator
.\target\release\metatorio-app.exe
```

此时游戏命令末尾应同时列出 `metatorio-permit` 和 `metatorio-py-turd`。修改脚本后退出再开。命令行可以为单次操作重复指定 `--compiler 路径`，它会代替环境变量中的清单集合。原生编辑器使用 `metatorio-native --dump 原型文件 --capture 采集文件`。

### 返回表单与编译函数

见[可运行的示例](../example/extensions/recipe-permit/profile.lua)。`local input, api = ...` 取得自己的输入和容器工具。输入含 `version`（伴随 Mod 版本）、`payload`、可选 `labels`、`force`、`save`、`revision` 和 `base_context`。不提供其他扩展的原始片段或游戏进程句柄。

- 返回两个值。第一个是字段数组，第二个是接收完整选择对象的函数。声明表单时只依赖原始输入。一次改选只改变选择，不增删字段。
- 每个字段给出 `id`、`label` 和采集值 `value`，可有 `help`。字段类型由采集值决定。
  - 字符串表示单选。必须提供 `options` 数组，每个选项有字符串 `value`、`label`，可有 `detail`。采集值必须是其中一个选项。
  - 数字表示数值输入。必须提供非空 `unit`，可给出数值下界 `min` 和上界 `max`，包括端点。不能再提供 `options`。扩展负责单位换算，也可在 `help` 中解释范围。示例见[炼油脚本](../example/extensions/refinery-lab/profile.lua)。
- 编辑消息统一用字符串传入字段值。数字不带单位，可用科学计数法。宿主校验采集值、重放值和编辑后的值，编译函数得到 Lua 数字。拒绝非有限值、下溢到零的非零数字文本，以及无法经由双精度往返的整数文本。小数按双精度处理。脚本仍需自行检查后续运算。表格、画布和脚本自定义控件未开放。
- 选择对象按脚本内的字段 ID 索引。对外字段 ID 为 `提供者/字段`。重复修改和未声明字段均拒绝。把冲突处理、替换顺序和近似同意显式建成字段，避免依赖列表顺序。
- 函数返回一个对象。必有 `selections` 数组，每项有 `source`、`choice` 和下表的规则。宿主会给 `source` 加上提供者前缀。`notes` 可记录需要随副本保存的假设。`blocked` 非空时只给预览，不允许生成副本。不可修复的输入错误直接 `error(...)`。
- 可选扩展在当前方案中不提供规则时，显式返回 `{inactive=true, selections=api.array()}`。仍可提供 `notes`，不得同时贡献规则或阻止原因。表单和编译器版本会随其他扩展的有效规则一起保存，重开后可以再启用。若所有扩展均停用，只能预览和改选，不能生成空副本。
- 数组用 `api.array()` 或 `api.array{...}`。普通表是字符串键对象。用 `ipairs(api.keys(map))` 按键排序遍历，数组用 `ipairs`。用 `api.null` 表示 JSON 空值，`api.kind(v)` 区分数组、对象和空值。带洞的数组、未知契约字段、不可表示的数字会失败。业务自定义的 `payload` 仍由作者检查。

### 读取其他扩展的有效选择

[兼容插件示例](../example/extensions/permit-power)在清单中声明 `"reads": ["metatorio-permit/permission"]`，在编译函数里用 `api.lookup("choice", "metatorio-permit/permission")` 读取本次的有效选择。单选返回字符串，数值输入返回数字。读到的值已经过宿主校验，包含同一次提交的改选。上游返回 `inactive` 仍可提供字段。声明表单时不能查询其他扩展的选择。

依赖按完整字段名授权，不能经由上游读取未声明的字段。重复声明、缺少清单、依赖环会阻止装配。没有采集对应的提供者或没有声明所需字段时，依赖它的方案会报错。安装兼容插件不会自动把它加入旧记录。新方案仍需在采集时列出所有参与方。重放还会校验清单和脚本版本。

### 只读查询原始配方

字段声明与编译函数都可调用 `api.lookup("recipe", name)`。传入真实配方名，不需要给扩展复制一整份原型。不存在时返回 `api.null`。成功时得到独立的 Lua 表，修改它不会影响宿主、下次调用或其他扩展。

```lua
local r = api.lookup("recipe", input.payload.recipe)
assert(r ~= api.null, "原始配方不存在")
local routes = {}
for _, tech in ipairs(r.technologies) do
    if tech.enabled and not tech.hidden then
        routes[#routes + 1] = tech.name
    end
end
```

- `enabled` 是原型的初始启用位。`technologies` 列出提供 `unlock-recipe` 的科技，含 `name`、`enabled`、`hidden`。`fixed_machines` 是使用这条固定配方的设备名数组。两份数组按原型名排序，同名科技只列一次。
- 科技的初始标志与势力是否已研究是两个事实。玩家安装的其他脚本也可能改动权限。要重现当前状态，仍需从伴随 Mod 读取实际启用位。要保留基础科技依赖时，**不给配方写启停规则**。`enabled_recipes` 会越过原型初始锁，`disabled_recipes` 会将配方从当前副本退役，即使项目开启全部可达也不可选。
- 表名、键均须为非空字符串。原型查询目前只公开 `recipe`。请求未知表、派生目录或无法核对身份的原始数据会失败。每个脚本单独计量查询参数和结果，合计预算 16 MiB，另计每次调用的固定开销。预览在首次查询配方时才需要解析原型。同一轮核对旧选择和改选使用同一份只读目录。
- [Py 适配器](../example/extensions/py-turd/profile.lua)里 `ordinary_unlock` 调用了这个接口。是否授权由该脚本判断。宿主没有 Py 名称表，也不会在定价时再次调用 Lua。旧版宿主没有这个函数。依赖它的场景应明确报告最低能力，不能把缺少查询接口当作没有解锁条件。

## 3. 输出已有原型上的操作

| 第 2 版选择字段 | 语义与边界 |
| --- | --- |
| `recipe_substitutions` | 一组 `{from,to}`。退役原配方并记录修复目标。单独指定替换不会打开目标的科技锁。多个来源可以指向同一终点，链和环须在脚本中先消解。 |
| `enabled_recipes` / `disabled_recipes` | 名称数组。前者授予许可，后者从本次生产目录退役。仍需考虑使用者的里程碑、科技、地点和规划偏好。锁住的一组可以全部退役，不要为方便预览杜撰替换目标。 |
| `machine_replacements` | 一组 `{from,to}`。支持已校验的组装机、炉、火箭井和燃烧发电机等现有类别。原建造物品仍是原物品，放置结果改为生效设备。保留现有工程里过期的行并给出修复提示。 |
| `machine_base_effects` | 制造机的 `machine`、最终基础 `speed` 或 `consumption`。不能用来冒充会受接收器、配方和上限影响的插件塔。 |
| `reserved_modules` / `reserved_beacons` | 脚本专用原型名称数组。即使本次未选对应升级，也应阻止玩家或规划器将它们当普通设备使用。 |
| `scripted_beacons` | 每台设备至多一个私有塔，含 `machine`、`module`、`beacon` 和可选的实测 `observed`。真实效果从原型解析。要求实现能证明覆盖、无外部供能和效果等假设。多接收者、随位置变化的塔不能冒充私有塔。 |
| `beacon_channels` | `channels` 把塔名映到互斥频道数组。`exempt` 是豁免设备名数组。不同策略的同名频道彼此独立。数量按实际覆盖该机的塔计算，包含空塔。 |
| `disable_beacons` | 本次实际不接收塔效果的设备名。零插件槽与不能接收塔是两个条件。 |

`recipe_replacements` 是第 1 版耦合替换和解锁的字段。第 2 版不允许使用它。提供者按声明的字段依赖顺序求值，后执行的提供者没有覆盖权。互相修改同一目标时，先在组合适配器里解决冲突，再输出一份一致的最终规则。

## 4. 验证、发布和重放

```powershell
$cli = '.\target\release\metatorio-headless.exe'
& $cli profile $base --capture $capture
& $cli profile $base --capture $capture --set metatorio-permit/permission=no --output .\denied.json
& $cli profile .\denied.json
```

`$base` 与 `$capture` 分别指向原始数据和游戏采集文件。`--capture -` 可从标准输入读取。只需冻结规则用 `--rules-only`，再用 `profile 原始数据 --rules 冻结规则 --output 新文件` 离线生成。只有真正生成副本时才全面检查引用和原型。预览成功不保证可发布。

MCP 用 `list_contexts` 看原始数据、已安装的 `profile_compilers` 和副本。调用 `preview_profile` 时给出以下参数。原始采集需以 UTF-8 字符串传入。重新编辑时改用 `source_context` 指定已登记的副本 ID，二者互斥。

```json
{
  "input": {
    "base_context": "0123456789abcdef",
    "source_context": "abcdef0123456789",
    "changes": [{"id":"metatorio-permit/permission", "value":"no"}]
  },
  "query": "gear",
  "limit": 10
}
```

预览返回 `fields`、`blocked`、`notes` 和 `rules_revision`。无阻止原因时，把相同的 `input` 以及 `expected_revision` 传给 `publish_profile`，后者必须等于本次预览的 `rules_revision`。搜索或分页不会改变整个方案。发布只登记新上下文，项目绑定仍经已有的版本保护和撤销历史。

重新编辑需要原始数据和完全相同的清单与脚本字节。宿主先复算旧版本并比较所有选择，再应用新值。已生成的数据副本可以在没有 Lua 的环境中使用。内容指纹防止配错文件和意外改动，不能证明来源可信。

## 开发边界

只有显式信任的本地代码才应安装。每次调用有独立 Lua 状态，内存上限 64 MiB，每 4,096 条指令检查取消和预算，约 6,700 万条 Lua 指令。宿主限制清单与脚本各 1 MiB，采集或重放输入 16 MiB。这些限制不保证原生库调用的墙钟时间。没有文件、网络、随机数、动态加载、游戏对象或求解器回调。新机制若超出现有规则，请返回具体阻止原因，并附能复现的新语义和实测对照。不要悄悄把它写成近似的基础速度。
