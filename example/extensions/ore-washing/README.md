# 洗矿与水回收

这个例子用外部 Lua 生成一组连续生产活动。Metatorio 只读取 UTF-8 JSON，保留脚本定义的标识和单位。该子命令在本地预览或求解后退出，不启动 MCP，不读取工程，不执行脚本。

在仓库根目录构建后即可用 [washing.json](washing.json) 试算，无需安装 Lua。

```sh
cargo build --locked -p metatorio-headless
./target/debug/metatorio-headless activities example/extensions/ore-washing/washing.json --preview
./target/debug/metatorio-headless activities example/extensions/ore-washing/washing.json
```

若安装了 Lua 5.2+，可在外部运行你信任的 [washing.lua](washing.lua)。两个可选参数分别控制共享驱动功率上限（kW）和回水回收率，默认值为 9 和 0.75。文件名 `-` 表示从标准输入读取。

```sh
lua example/extensions/ore-washing/washing.lua 9 0.75 | ./target/debug/metatorio-headless activities - --column-generation
lua example/extensions/ore-washing/washing.lua 16 | ./target/debug/metatorio-headless activities - --solver microlp
```

运行 `cargo test --locked -p metatorio-headless --test activities external_lua -- --ignored` 可用本机 Lua 核对示例文件，并检查改变回收率后的解。

## 手算核对

目标为每小时至少 6 吨精矿。湿法产量为 x，干法产量为 y，单位均为 t/h。湿法每吨使用 1.5 m³ 洗矿水和 0.5 m³ 冲洗水，送回 1 m³ 待处理水。干法每吨仅使用 0.5 m³ 冲洗水。全部回水必须处理，默认每立方米回收 0.75 m³。

- 采矿量为 x + 2y，外部抽水量为 1.25x + 0.5y，回水处理量为 x。
- 生产和回收共用驱动设备，功率为 2.5x + y，默认上限 9 kW。
- 每小时总成本为 2(x + 2y) + (1.25x + 0.5y) + x + 2y + 0.25x = 4.5x + 6.5y。两种路线成本均为正，最优解刚好满足 6 t/h。湿法便宜，在功率约束内尽量采用湿法。

| 上限 (kW) | 湿法 (t/h) | 干法 (t/h) | 最小成本 (credits/h) |
| --- | --- | --- | --- |
| 5 | — | — | 不可行 |
| 6 | 0 | 6 | 39 |
| 9 | 2 | 4 | 35 |
| 16 | 6 | 0 | 27 |

## 编写新的输入

以示例为模板。版本 `1` 的所有字段均为必填项。未知字段、重复标识、未声明的行引用、非有限数和会下溢为零的非零数都会报错。数值按双精度浮点数读取，单位是标签，换算和量纲检查由作者负责。

- `model` 声明模型 ID、总成本单位、适用性和假设。用 `exact` 表示在所列假设下可完整建模。用 `approximate` 时必须说明近似，可预览，求解需显式传入 `--allow-approximate`。遇到必须保留而无法表达的机制时，填 `unsupported` 并在 `assumptions` 说明原因，命令会拒绝预览和求解。此时可传空行和空活动列表。
- `rows` 每行给出稳定的 ID、单位和一个界限，`equal`、`at-least`、`at-most` 分别表示等于、至少、至多。没有隐式输入、丢弃或松弛。
- `activities` 每个活动有稳定的 ID、数量单位、单位成本和 `terms`。活动量为非负连续变量，目标为最小化总成本。每个 `rate` 乘以活动量后计入指定行，产出取正、消耗取负，共享容量用正数累计占用。重复引用同一行时按输入顺序加总，预览显示求解使用的净系数。

默认全量求解，`--solver` 可指定当前构建支持的 `highs`、`microlp`、`clarabel` 或 `soplex`。`--column-generation` 单独选择 HiGHS 列生成。成功时标准输出是一份 JSON。解中列出非零活动及其成本，每行的 `residual` 为实际值减去界限，`violation` 为超出允许区间的距离。16 kW 算例的功率残差为 −1 kW，违例为零。数据或求解失败时返回非零退出码，标准错误最后一行包含 JSON 诊断。

该接口一次载入有限活动集。列生成按需向求解器分批提交部分或全部活动，不负责枚举脚本尚未提供的路线。稳态净流不能证明启动库存、批次时序或整数设备可行性。这个例子不写回 Factorio 工程或生成蓝图。
