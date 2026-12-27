# Factorio 势力规则导出桥

可编辑扩展用 `/metatorio-capture` 保存游戏事实，交给计算器端本地脚本编译。见[开发指南](../../../docs/factorio-profile-extensions.md)、[最小示例](../recipe-permit)和 [Py TURD 的使用说明](../py-turd/README.md)。下文的静态接口仍可单独使用。

这是一个可单独安装的 Factorio 2.1 伴随 Mod。计算器沿用[规则副本](../../../docs/factorio-profiles.md)的 JSON 和导入入口。增加一个提供者只需在游戏侧注册，不必为它增加 Rust 命令。桥本身没有假设玩家使用了某个 Mod，也没有实现 Py 或 SE 的全套逻辑。

## 使用

1. 在一个测试 Mod 组合里只安装本目录下的 `metatorio-export_0.1.0`，另装你信任的规则提供者。`tests/factorio` 下的模块只用于隔离测试，会改写测试势力的配方状态，**不要装进已有存档**。
2. 使用同一套游戏版本、Mod 和设置导出 `data-raw-dump.json`。用 `metatorio-headless profile data-raw-dump.json` 读取原始 `context_id`。不改动原文件。导出桥无法自行核对本机另一个文件的字节。
3. 在游戏控制台输入 `/metatorio-profile <原始上下文ID> <存档标签> <提供者Mod名1> [提供者Mod名2 ...]`。存档标签由使用者指定，命令参数以空白分开。需要提供所有已注册的名称，顺序不限。想确认某个本应安装的提供者没有缺失，应在命令中列出它。没有注册任何提供者时不会生成空规则。
4. 成功时在当前玩家的 `script-output/metatorio/profile-玩家编号-刻数.json` 得到规则。相同玩家同一刻再次成功会覆盖该文件，跨地图可能出现同名文件，请保留复算所需的副本。命令不写服务器路径。导出前应停止改选，确保各提供者的内部缓存已经稳定。
5. 在桌面游戏数据面板为相应原型「导入规则…」或使用 `metatorio-headless profile data-raw-dump.json --rules profile.json --output new-dump.json`。检查存档、势力、选择与冲突诊断。导出成功只表示收集到数据，**Rust 校验通过后才有可用副本**。新文件不会自动切换项目。

## 接入一个游戏侧提供者

在你自己的 Mod 或兼容 Mod 的 `control.lua` 用 `metatorio-profile:` 加 Mod 名声明一个接口。下例处理两个互斥配方，假定插件只影响这一项选择，且新配方已在数据阶段定义。可运行的最小提供者见[线缆实验](../../../tests/factorio/metatorio-wire_0.1.0/control.lua)。

```lua
remote.add_interface("metatorio-profile:" .. script.mod_name, {
    snapshot_v1 = function(q)
        local recipes = game.forces[q.force].recipes
        local a, b = recipes["old-recipe"], recipes["new-recipe"]
        if not a or not b or a.enabled == b.enabled then
            return {status="unsupported", reason="No unique active recipe"}
        end
        local old, new = a.enabled and b.name or a.name, a.enabled and a.name or b.name
        return {status="exact", selections={{
            source=script.mod_name .. ":process", choice=new,
            recipe_replacements={{from=old, to=new}}
        }}}
    end
})
```

- `q` 包含 `force`、`tick`、`save`、`base_context`。回调只读本势力已解析的最终状态。`revision` 记录基础版本、游戏刻、桥和提供者版本。存档标签、版本与原型 ID 只能帮助追查来源，无法验证作者身份或证明选项完整。
- `status="exact"` 要求非空的连续数组 `selections`。每个选择按[规则协议](../../../docs/factorio-profiles.md)给出独立的 `source`、`choice`、配方替换或机器基础效果。未声明的字段请省略。不要把隐藏塔效果直接当成机器基础属性。舍弃的信息会改变生产时，应返回 `status="unsupported"` 或 `status="approximate"` 并提供 `reason`。这两者都会阻止本次导出，协议 1 不允许给工厂静默应用近似。
- 明确要求一组提供者可防止装漏兼容插件。桥检查名称与接口、同刻调用、选择数组、原配方已禁用且目标已启用、JSON 往返。它不会自动判定两个 Mod 应当谁覆盖谁。重复来源、重复字段、链式替换、未知规则和原型身份由计算器统一检查。额外贡献不能只因读取顺序就消失。
- 其他游戏侧工具可调用 `remote.call("metatorio-export", "collect_v1", base_id, save_id, force_name, {"provider-a","provider-b"})`。成功返回 `{json=...}`，失败返回 `{error=...}`。此入口本身不写文件。没有自带定时轮询。所有提供者均为受信任的游戏代码，桥无法隔离提供者的副作用、阻止 Mod 撒谎或捕获引擎级错误。

## 实际游戏回放

从仓库根目录运行。需要本机安装游戏、Python 3.10 以上和仓库工具链。命令生成临时 `config.ini`、`write-data`、`mods` 和新地图。结果保留在 `target/factorio-profile-lab-*`。不读取玩家 Mod 列表或打开已有存档。

```powershell
cargo build --release --locked -p metatorio-headless
python -B tests/factorio/profiles.py --game 'D:\Games\Factorio\bin\x64\factorio.exe' --cli target/release/metatorio-headless.exe
```

[回放程序](../../../tests/factorio/profiles.py)在同一个基础 dump 和同一个 tick 内导出两个势力。每秒 6 齿轮，每次 1 秒产 2 件，组装机速度 0.75，因此都需要 4 台。两种变体分别消耗 3 和 6 铁板，实际解应为 9 和 18 铁板/秒。还要求二次导入身份不变、重排提供者不改变输出、旧行失效、十种错误请求在游戏侧被拒绝、两种完整但冲突或含未知字段的规则被 Rust 拒绝。自动化走远程接口，未模拟玩家实际输入控制台命令。
