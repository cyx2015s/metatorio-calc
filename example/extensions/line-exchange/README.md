# 工厂与外接轧机联合试算

订单是每秒 10 块普通铁板。[工厂](factory.metatorio)使用[最小原型数据](dump.json)里的电动组装机。[外接轧机](press.lua)有独立的应力限制，Lua 只定义轧机的生产活动。两边从工厂统一采购普通铁矿石和电力。设备成本、购入成本和应力限制进入同一个连续线性规划。

此处的配方、功率与价格是为了手算而设计的示例值。只读试算沿用所选工厂中已启用的设备、严格供给和求解后端，保留原工程。

## 直接运行

在仓库根目录使用 Bash。若已构建无界面程序，可直接指定 `cli`。只有 `with_press` 启动的子进程会加载此示例的本地 Lua 清单。

```bash
cargo build --locked -p metatorio-headless --no-default-features --features microlp
cli=target/debug/metatorio-headless
d=example/extensions/line-exchange
joint=(exchange "$d/factory.metatorio" --dump "$d/dump.json" --ports "$d/ports.json")
with_press() {
  METATORIO_LUA_ADAPTERS="$PWD/$d/adapter.json" "$cli" "$@"
}

with_press "${joint[@]}" --loader line-exchange --model "$d/line.json"
```

本例只有项目 1、工厂 2。文件含多项时，用 `--project 1 --factory 2` 指明 ID。示例没有固定上下文，使用显式提供的 dump。已绑定的项目需要匹配的上下文。

## 核算结果

设工厂设备和轧机的连续负载分别为 `x`、`y`。每台每秒用一份矿产一块板。矿价为 2，电价为 0.25/W。

| 路线 | 单台成本 | 功率 | 应力 | 计入采购后的边际成本 |
| --- | ---: | ---: | ---: | ---: |
| 工厂设备 3 | 4（2×2 格） | 4 W | 0 | 7 |
| 轧机 roll | 1 | 8 W | 2 SU | 5 |

`x + y = 10` 且 `2y ≤ 12`。最小化 `7x + 5y = 70 − 2y` 得 **x = 4、y = 6，report.cost = 58**。工厂共购入 10 份矿/秒、64 W，采购成本分别为 20、16。两组设备成本为 16、6。

[端口](ports.json)显式关联物品及品质或电力。每个端口可在 `flow` 旁指定 `location` 和 `dimensions`，本例都省略，使用工厂默认地点的无维度库存。每个端口在脚本中是独立的零等式。工厂向轧机送 6 份矿/秒和 48 W，轧机向工厂交付 6 块板/秒。读 `report.ports` 看交换量，`report.rows` 中这三行计入交换后净值为零，应力行总量为 12 SU。单独运行 `activities` 时端口封闭，没有工厂订单，轧机负载为零。

## 冻结与反例

冻结只保存编译后的外部模型、单位和假设。第二个进程不加载 Lua，使用默认 `catalog` 重新联合求解，结果仍为 58。

```bash
with_press activities "$d/line.json" --loader line-exchange --freeze |
  METATORIO_LUA_ADAPTERS= "$cli" "${joint[@]}" --model -
```

可将 `activities --preview` 输出的 `revision` 传给 `exchange --expect-revision`，以拒绝已变化的外部模型。这个值不含工厂、原型或端口。复现时请一并保留这三份输入。`--model` 和 `--ports` 最多一项可传 `-` 读取标准输入。

以下命令只改传入管道的参数。[原始参数](line.json)保持不变。应力上限降至 11 时，轧机只能运行 5.5 台，成本升至 59。单台成本改为 4 时，轧机边际成本为 8，工厂设备独立完成订单，成本为 70。

```bash
adjust() {
  with_press activities "$d/line.json" --loader line-exchange --set "$1"
}
adjust /capacity=11 | with_press "${joint[@]}" --loader line-exchange --model -
adjust /unit_cost=4 | with_press "${joint[@]}" --loader line-exchange --model -
```

若驱动改为半周期 16 W，脚本只能按平均 8 W 估算，无法验证瞬时供电。下面第一条联合试算应以 `[approximation-not-authorized]` 退出。第二条显式接受近似，返回成本 58，并保留 `model.assumptions`。

```bash
adjust /mode=average | with_press "${joint[@]}" --loader line-exchange --model -
adjust /mode=average | with_press "${joint[@]}" --loader line-exchange --model - --allow-approximate
```
