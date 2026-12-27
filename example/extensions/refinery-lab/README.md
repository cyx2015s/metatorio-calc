# 炼油调参实验

这是给 Mod 作者的最小混合表单。用一份模拟采集记录，比较更换配方和调整两项机器基础效果。无需 Factorio 存档或伴随 Mod。[编译脚本](profile.lua)只读取自己的输入。百分比换算和替换是否同时启用目标配方由脚本决定。

## 试用

从仓库根目录运行。示例 [capture.json](capture.json) 对应仓库内原型的 ID `003847031bc6add9`。输出路径请选新文件。

```powershell
cargo build --locked --release -p metatorio-headless
$cli = '.\target\release\metatorio-headless.exe'
$base = '.\assets\data-raw-dump.json'
$lab = '.\example\extensions\refinery-lab'
& $cli profile $base --compiler "$lab\profile.json" --capture "$lab\capture.json"
& $cli profile $base --compiler "$lab\profile.json" --capture "$lab\capture.json" `
  --set refinery-lab/recipe=advanced --set refinery-lab/speed=37.5 `
  --set refinery-lab/consumption=42 --output .\target\refinery-advanced.json
```

第一次输出三个字段。第二次生成的副本退役基础炼油配方，授予高等原油加工许可，将炼油厂基础效果中的速度和能耗分别设为 0.375 和 0.42。其他效果保留。基础效果是最终值，重复预览不会叠加。脚本通过新规则分别声明配方替换和启用。只设置 `recipe=advanced` 就能重现[静态示例](../oil-profile.json)的生产数据，副本的来源和可重放信息不同。

## 修改示例

- 标签、单位和范围在脚本的字段声明里。输入不带百分号。这里的 −80 到 100 是实验范围，两个端点都可选。
- 输入 `101` 试试。宿主会给出字段名和上界，不能拿上次成功的结果发布。即使覆盖了这项，超界的原始采集也会被拒绝。
- 换原型时根据 `profile 原始文件` 的实际输出重新采集。其他数据集未必有相同的配方和炼油厂。
- [扩展指南](../../../docs/factorio-profile-extensions.md)介绍 Web、原生界面、MCP 入口和脚本版本校验。游戏实际状态、已载入工程和原始文件都不会被这个脚本改写。
