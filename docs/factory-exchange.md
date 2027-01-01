# 把外部产线与普通工厂一起试算

[示例轧机](../example/extensions/line-exchange/README.md)有自己的生产规则、电力需求和应力网络。工厂已有组装机、矿石、电力采购价和铁板订单。两边要在同一个问题里竞争，单独先解轧机再把某个产量塞入工厂会丢失最优解。

这是一次**只读试算**。可以使用已安装的加载器或冻结的活动目录。不要求 Factorio 认识应力，不会向工程添加机器，不改动文件、撤销历史或已发布的普通求解结果。结果也不构成可直接导出的蓝图。

`exchange` 与[离线分析](lua-inspectors.md)共用工程加载与原型身份核对。如果旧档含重复价格或需要迁移，检查输出中可选的 `import_notices`。加载器组损坏时，使用内置 `catalog` 和此前已冻结的活动文件仍可试算。外部模型没有预先冻结时需要先修复加载器。

## 用四份输入复现

在仓库根目录打开 PowerShell。清单属于可信的本地代码，建议在单独的会话中运行。终端以外启动的程序需要在启动前设置同样的环境变量。

```powershell
cargo build --release --locked -p metatorio-headless
$d = (Resolve-Path 'example/extensions/line-exchange').Path
$cli = (Resolve-Path 'target/release/metatorio-headless.exe').Path
$env:METATORIO_LUA_ADAPTERS = "$d/adapter.json"
& $cli activities "$d/line.json" --loader line-exchange --preview
& $cli exchange "$d/factory.metatorio" --dump "$d/dump.json" --model "$d/line.json" --loader line-exchange --ports "$d/ports.json"
```

- `factory.metatorio` 是普通工厂工程。多项目或多工厂的文件可传 `--project 1 --factory 2` 指定文件中的 ID。先按项目和工厂类型唯一匹配，再分配会话编号。同类重号导致歧义时拒绝运行。跨类型冲突若导致选中对象改号，`import_notices` 会包含 `remapped-scope`。
- `dump.json` 是这个练习用的原型子集，采用简化的配方和功率。示例工程未绑定上下文。已绑定工程必须提供与绑定匹配的数据。
- `line.json` 是加载器的原生输入。可把上一步的 `revision` 作为 `--expect-revision` 传入。改变某个未选中活动的成本也会触发过期错误。
- `ports.json` 由用户指定要连接的行、资源和方向。数据自身不能靠同名隐式取得工厂资源。

需要离线复算时，先用 `activities --freeze` 输出完整的外部矩阵，再用默认 `catalog` 加载该文件。请同时保留工程、原型和端口文件。[Bash 示例](../example/extensions/line-exchange/README.md)演示了两个独立进程之间的传递和三组反例。声明了近似时，冻结后仍需在求解时明确授权。

## 两个界面

**原生程序**使用同一终端运行以下命令。

```powershell
cargo build --release --locked -p metatorio-native --features desktop
& target/release/metatorio-native.exe --project "$d/factory.metatorio" --dump "$d/dump.json"
```

选择普通工厂，打开「扩展试算台」，点「载入模型」，选择 `line-exchange`，粘贴 `line.json` 并「校验并载入」。在「工厂联合试算」里用「选择端口文件…」打开 `ports.json`，核对方向，再点「联合求解」。报告可复制。

**Tauri 桌面**在「游戏数据 → 导入原型 JSON…」选 `dump.json`。普通 dump 会切换全局上下文，原来已经绑定的项目仍用原数据。请在独立的示例工程操作，必要时手动指定该上下文。打开 `factory.metatorio` 后选择普通工厂，在「外部生产模型…」选 `line-exchange` 并用「选择模型…」打开 `line.json`，再展开「工厂联合试算」选择 `ports.json`，点「开始联合试算」。界面没有加入清单或运行任意脚本的入口。

两个入口都先预览，近似需单独确认。切换文档、工厂或原型后应重新核对端口。长任务以启动时的工厂快照求解，提交和回传均有过期检查。切换到另一工厂再切回、撤销回原数值，也不能采用先前的答复。

## 接口如何保留守恒

对每个端口添加一个非负的交换变量 `t`。正号表示向该侧供给。

| 方向 | 工厂流量 | 活动行加项 | 这条活动行中其他列的净系数 |
| --- | ---: | ---: | --- |
| `from-factory` | −t | +t | 全部小于零 |
| `to-factory` | +t | −t | 全部大于零 |

端口必须指向外部模型里已声明的 `equal 0` 行，有同向非零系数。最优交换量本身可以为零。某个活动行、某个工厂资源各自最多使用一次。若本地还要循环使用同种物品，请另建内部行，在边界增加明确的交付活动。否则用交换净值计算投入或产出指标会低估毛流量。

只允许有明确品质的物品 `item/s` 和电力 `W`。物品及品质必须在工厂上下文可验证。成本使用工厂的 `factory-cost` 口径，换算由适配器负责。同名单位只能检查声明，不能证明经济假设合理。重复键、位置数组、未知字段、空端口、漏写品质、反向、混向、私有上限行或不一致单位都拒绝。约束行无需接入即可生效。当前没有流体温度、热量、行星、轨道或多工厂交换协议。

联合求解沿用普通工厂的目标及表达式、已启用的手工机制、外供价格、严格消耗开关、硬软预算及求解后端。需要严格供给和有效目标。电力和资源净流包含端口，机器数只计工厂侧真实设备。应力等外部约束保留在私有行。没有自动规划、不进行列生成、不把外部导出器套到联合解上。

## 核对报告

默认订单 10 板/s。工厂机器负载为 `x`，轧机为 `y`。最优点满足 `x+y=10`，`2y≤12`。成本为 `7x+5y`。代入 `x=4`、`y=6` 得 58。看 `report.ports` 应为 6 矿/s、48 W、6 板/s，工厂采购合计 10 矿/s 和 64 W。应力上限改为 11 时得 59，轧机单价改为 4 时得 70。给原工厂加用电硬上限 56 W 和总设备数 5、超额单价 3 的软上限，会得到 `x=6`、`y=4`，含罚金 3 的总成本 65。

`report.rows` 包含交换后全部外部约束的实值、残差及违反量，`max_violation` 只汇总这些行。`report.activities` 只列被选中的活动。`row_units` 和 `activity_units` 分别按报告中的行、活动顺序排列。`report.revision` 是工厂文档版本，外层 `revision` 是活动模型指纹。`context_id` 标识使用的原型。MCP 的 `analyze_exchange` 支持分页和取消，见 [MCP 指南](mcp-design.md)。

[加载器](../crates/metatorio-activity-io/src/loaders.rs)直接交付校验后的稀疏程序。[宿主](../crates/metatorio-factorio-host/src/app/analysis/exchange.rs)检查身份、单位和授权。[运行时](../crates/metatorio-runtime/src/analysis/exchange.rs)把列装进同一个求解问题，按原始流量复核。新增外部产线若能由这些端口表达，只需提供加载器和数据。新增端口种类还需要定义可验证的物理与指标口径。
