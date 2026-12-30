# 交错机排与有限信标列

## 从玩家布局提取规则

观察本地蓝图册中的电炉列和中期电路，以及公开的[直插商场](https://factorio.menzies.io/prints/-OQhN9vTkGzBD3uIp-lw)、[The Science Book](https://factorio.menzies.io/prints/-O5tYoVnbCXQNShamF6Y?page=46) 和 [Microfactories](https://factorio.menzies.io/prints/-OEYpgwrnR1zCwk_r2JF)，有两个值得重复利用的位置。

- 地下带口可以同时做运输端点和机械臂的取放点。相邻机器错开两格，一台用侧面，下一台用端面。输入、输出各有一条沿机排延伸的直线，交替从机器下方穿过。无信标时整个截面只需机器宽度加两格。两种原料可以在厂内靠侧载分占两条车道，外部仍各有独立入口。
- 信标列两端没有无限平铺的邻居。例如蓝图册里一条 11×57 的 17 炉机排，中段每炉吃 8 个信标，两端各吃 6 个。若所有炉都用中段的速度来计算总产能，会高估实际产出。若硬性补齐两端，又会浪费空间。

[交错布局](../crates/metatorio-blueprint/src/dense/chain/stagger.rs)只读机器、机械臂、带速、地下跨度和离散信标效果。当前候选针对至少两台机器、单一工序、一或两种物品输入、一种物品输出。外侧通道要能跨过机器和臂位，双料共用一只输入臂要分别计入抓取时间，出料按单侧带速检查。流体、直接吐料、易腐、催化回流和混合配方炉由已有布局处理。

## 信标怎么放

设 `p(y)` 是顶边在 `y` 之前的信标数。高度为 `t` 的信标在 `c` 列中有三个约束。

1. 前缀单调，每格可以增加零个或多个信标。
2. 任意高 `t` 的区间内，`p(y+t) - p(y) ≤ c`。按顶边顺序轮流分配给各列，同列的信标就不会重叠。
3. 某台机器可见的信标顶边区间为 `[l,r)`，其实际覆盖数为 `p(r) - p(l)`。上下界只取自连续可行的一段离散效果。短半径无法打到错开一侧的机器时，分两列独立求解。

[有限列求解](../crates/metatorio-blueprint/src/dense/chain/columns.rs)用[整数差分约束](../crates/metatorio-blueprint/src/dense/constraints.rs)同时最小化前缀。在指定列数、长度和各台覆盖区间下，最后一个前缀就是所需的最少信标数。这个结论限于固定几何，整厂搜索仍是启发式。

另试裁掉两头伸出的信标，逐台重算实际覆盖。若第 i 台的等效生产速度是规划单机的 `rᵢ` 倍，要求每个倍率都经过物料比例校验，且 `Σrᵢ` 至少等于规划连续机数。整条无分叉机排按 `rᵢ / Σrᵢ` 分配原有物料向量。相同覆盖的相邻机器合并记录，按最快的一台定机械臂，最后仍做全厂校验。固定信标和额外机器上限继续生效。

## 专项回归

下表使用 v1.7.2 与首次加入交错候选的内核，保持同一自动规划输入。表中面积为含接驳、供电和合带的生产区外框，不含沙盒。为了保留有辨识力的例子，选了下面 35 例入库。它们是专项样本，不能外推为所有工厂的平均收益。

| 配置 | 变小 / 总数 | 之前合计 | 之后合计 | 最低持续实收 |
| --- | ---: | ---: | ---: | ---: |
| [普通带](blueprint-vanilla-stagger-matrix.json) | 6 / 9 | 2610 | 2128 | 100.00% |
| [四层堆叠](blueprint-vanilla-stagger-stacked-matrix.json) | 7 / 7 | 5506 | 3416 | 100.00% |
| [太空探索常规与紧凑信标](blueprint-se-stagger-matrix.json) | 6 / 11 | 2637 | 2354 | 100.00% |
| [太空探索工业炉](blueprint-se-stagger-industrial-matrix.json) | 1 / 8 | 3617 | 3597 | 99.44% |

例如每秒 55.5 铜板的 `z4-copper-plate` 从 53×21 压到 8×74，实体从 254 减至 155，电炉从 17 增至 23。这是面积优先的取舍。限制额外机器数或场地高度时，可能仍选原排法。另有每秒 16 石砖的 `se-stone-brick-3`，机数保持 10 台，面积从 360 降至 240。

复测示例使用 Factorio 2.1.25，预填上限 32400 tick，预热 64800 tick，两个 36000 tick 窗口和 72000 tick 持续段。切换到 SE 矩阵时附加 `--lab-surface --mod-directory <mods>`，使用装有太空探索与依赖的目录。

```sh
cargo +nightly run --release -p metatorio-blueprint-plugin --bin factorio_verify -- --matrix docs/blueprint-vanilla-stagger-stacked-matrix.json --factorio-exe <factorio> --out-dir <output> --diagnose --prefill-timeout-ticks 32400 --warmup-ticks 64800 --window-ticks 36000 --sustain-ticks 72000
```
