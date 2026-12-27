# 锅炉温度和品质联测

在仓库根目录运行，指定游戏程序和此前不存在的输出目录。只启用游戏自带 base、quality、recycler 和这里的测试 Mod。复用 [sandbox.py](../sandbox.py) 生成隔离的配置、Mod 列表和 50 × 50 存档。不会读取玩家的 Mod 列表、存档或启动设置。

```powershell
$work = Join-Path $env:TEMP ("metatorio-boilers-" + [guid]::NewGuid())
python -B tests/factorio/boiler.py --factorio 'D:\异星工厂\Factorio_2.1\bin\x64\factorio.exe' --work $work
python -B tests/factorio/boiler.py --existing $work
$env:METATORIO_BOILER_RUN = $work
cargo test -p metatorio-core --test boiler_meter -- --ignored
```

第二条 Python 命令只读先前结果。它检查 `main/write-data/script-output/boiler.json` 和三组独立的原型载入失败日志。Python 需要开启断言。已验证版本为 Factorio 2.1.28，build 88205。

## 验证范围

- 37 个实例使用独立液箱，不接管网。分管模式每 tick 恢复 100 单位进液，读出进液实际减少量和出液实际增加量后清空出口。分别读取第 2、3、31、201 tick，避免把首帧充液、燃料切换或库存不足看成工作能力。燃煤组单独核对第 2 与第 3 tick 的剩余燃料能量差。
- 测试功率 3.70125 MW，普通进出液比热容均为 2.1 kJ/(单位·°C)，目标 250°C。普通品质 15、100、125、200°C 进液时每秒分别流出 7.5、11.75、14.1、35.25。入口达到或超过目标时无产出。200°C 下稀有和传奇品质分别达到 56.4、88.125，功率也按相同比例增加。出口比热容减半，出液量翻倍。更换入口液体后仍核对两边数量。
- 热水原型 `low` 最高 150°C。入口无过滤、出口固定为 `hot` 时可以用 125°C 的 `low` 升温到 250°C。两端都无过滤时，输出仍是 `low`，只升到 150°C。若固定出口为 `low`，或只固定入口且出口跟随 `low`，250°C 目标导致原型加载失败。
- 箱内模式一次注入 10 单位液体。按输入温度、时间和每台功率验证热量增量和封顶。一组工作温区为 100–200°C，99°C 不起动，100°C 和 199°C 都能加热到 200°C，201°C 不变。另一组入口上限 30°C，15°C 加热到 30°C 后停止。分管模式的入口上限 200°C 仍允许输出 250°C。

Rust 测试读取同一次导出的原型。分管模式直接比对稳态的耗液与产出。箱内模式比较最终温度和按展开列反推的首刻升温量。无产出时要求展开不生成生产列。

这是引擎级的独立物理对照。功率和热容取自 Py 样本，但测试不加载 Py 脚本。箱内加热的瞬态测量不能证明特定管网能稳定维持任意出口温度。没有验证连接吞吐、启动库存、昼夜行为或 Rust 候选完整性。
