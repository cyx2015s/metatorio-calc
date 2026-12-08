# 蓝图后端已支持但前端尚未开放的选项与信息

本文记录 `metatorio-blueprint` 后端已经实现并验证、但目前尚未通过 `metatorio-shell` / Tauri IPC 暴露给前端 UI（`metatorio-app/src/lib/ui/SolvePanel.svelte`）的可调选项与诊断信息，便于后续分批补齐。

## 聚类分析与可选布局

普通工厂求解后，可在生产网络中打开「聚类分析」。分区从显式物料目标向上游归因，报告功能区成员、共享与边界机制、跨区运输当量、生产循环和建议拆分的产能份额。分析按物品品质区分物品，流体按名称汇总。

蓝图面板默认使用「旧版主总线」。选择「聚类优化主总线」后，生成器以功能区间的物流量为权重做二维块级摆位，用摆位结果初始化总线分支顺序，再通过现有布线器铺设同一工厂。两种布局均通过校核时，仅在候选的占地和「占地 × 最大管网跨度」均下降时采用候选。无管网时跨度按 1 格计。选择旧版并重新生成可恢复原有蓝图生成流程。

用同一台 Factorio 比较两种布局的建造和实测产量。

```sh
cargo run --release -p metatorio-blueprint --bin factorio_verify -- --out-dir target/factorio-verify-legacy
cargo run --release -p metatorio-blueprint --bin factorio_verify -- --cluster-layout --out-dir target/factorio-verify-clustered --compare target/factorio-verify-legacy/suite_report.json
```

---

## 1. 当前前端已开放的选项（基线）

目前 `SolvePanel.svelte` 蓝图弹窗仅通过 `generate_factory_blueprint` 暴露了 5 个参数：

| 前端控件 | IPC 参数 | 说明 |
|---|---|---|
| 传送带等级（写死 5 项） | `belt_tier` | `auto` / `yellow` / `red` / `blue` / `turbo` |
| 堆叠层数（写死 1..=4） | `stack_size` | 目标传送带堆叠层数 |
| 端口常量组合器标注 | `include_port_labels` | 在外部输入、目标与溢流口旁放置常量组合器标注 |
| 保持主总线笔直 | `keep_bus_straight` | 关闭 180° 折返折叠，仍保留段内自由布线 |
| 附带沙盒测试接口 | `include_sandbox_io` | 生成电力接口、永续箱+装卸机/堆叠臂与销毁口 |

---

## 2. 后端已完整支持、仅需接通 IPC 与前端 UI 的可调选项

下列选项均已存在于 `LayoutOptions`（`crates/metatorio-blueprint/src/layout.rs`）、`BeltSpec`（`bus_fabric.rs`）与 `LogisticsCatalog`（`catalog.rs`）中，且已有单元测试或 Factorio 2.1 实机验证覆盖。

### 2.1 电线杆类型选择（优先级：高）

- **后端字段 / 入口**：`LayoutOptions::{pole_name, pole_wire_reach, pole_supply_radius}`；`LayoutOptions::from_catalog(&catalog, belt_name, stack_size, pole_name)` 第 4 个参数。
- **后端能力**：
  - `LogisticsCatalog::from_store` 会结合当前工程的 `PrototypeStore` 与科技 `Accessibility`，自动列出全部已解锁的电线杆（`small-electric-pole`、`medium-electric-pole`、`big-electric-pole`、`substation` 以及模组电线杆）及其 `footprint`、`wire_reach`、`supply_radius`。
  - `layout.rs`、`compact.rs`、`verify.rs` 已完整支持 `1×1` 电线杆与 `2×2` 变电站（`substation`）的网格排布、折叠后供电补盲与连线校核（已通过 `test_substation_2x2_layout_and_verify` 与 `s23_substation_blue_science` 实机验证）。
- **当前缺失**：`crates/metatorio-shell/src/app.rs` 在调用 `LayoutOptions::from_catalog` 时将 `pole_name` 写死为 `None`，IPC 和前端未提供电线杆下拉选择。

### 2.2 模组 / 全部已解锁传送带系列动态选择（优先级：高）

- **后端字段 / 入口**：`LogisticsCatalog.belts: Vec<BeltFamily>`、`LayoutOptions.belt_spec: Option<BeltSpec>`。
- **后端能力**：
  - `LogisticsCatalog` 自动从原型库识别所有已解锁的 `(transport-belt, underground-belt, splitter)` 三元组（含 Py / K2 / SE 等模组传送带及其真实速率与地下带跨度）。
  - `app.rs` 的 `belt_proto_name` 映射实际已兼容传入自定义原型名（`Some(custom) => Some(custom)`）。
- **当前缺失**：前端 `<select>` 写死为原版 4 级 + `auto`，没有从后端拉取已解锁的 `belts` 列表，模组传送带在 UI 中无法选择。

### 2.3 动态堆叠层数上限（优先级：高）

- **后端字段 / 入口**：`LogisticsCatalog::max_achievable_belt_stack_size()`、`TechBonuses::max_belt_stack_size()`、`LayoutOptions.belt_stack_size`。
- **后端能力**：依据项目当前科技与已解锁机械臂的 `max_belt_stack_size` 自动推导真实可达上限（不限于原版 4 层，可适配模组）并在超出时生成降级提示。
- **当前缺失**：`app.rs` 写死了 `.clamp(1, 4)`，前端 `<input type="number">` 也写死了 `min="1" max="4"`，且未提示当前项目科技实际解锁的最大堆叠层数。

### 2.4 机械臂类型覆盖（优先级：中）

- **后端字段 / 入口**：
  - `LayoutOptions.inserter_name: String`（常规短臂，默认 `fast-inserter`）
  - `LayoutOptions.long_inserter_name: String`（长臂，默认 `long-handed-inserter`，支持模组 `reach = 2` 长臂）
  - `LayoutOptions.output_inserter_name: Option<String>`（堆叠输出专用臂，如 `stack-inserter` 或模组可堆叠臂）
  - `LogisticsCatalog.inserters: Vec<InserterSpec>`（含 `reach`、`bulk`、`max_belt_stack_size`、`hand_capacity`、`estimated_items_per_sec`）
- **后端能力**：支持按需指定基础短臂、长臂与堆叠输出臂，并按原型速度与手容量自动计算并行臂数量；高/低速分支会自动权衡是否启用堆叠臂以避免低速配方满手等待卡顿。
- **当前缺失**：目前完全由 `from_catalog` 自动选取，前端未提供“高级物流覆盖”折迭区让用户手动指定机械臂。

### 2.5 双排布局切换阈值（优先级：低）

- **后端字段 / 入口**：`LayoutOptions.double_row_threshold: usize`（默认 `2`）。
- **后端能力**：当单个配方分支的机器数 `>= double_row_threshold` 时启用对称双排布局（机器夹中间共享带/管），否则采用单排布局。调大可得到更窄的纵向单排，调小可更早双排压缩总长度。
- **当前缺失**：未暴露到 IPC 或前端。

### 2.6 总线单束最大并排车道数（优先级：低）

- **后端字段 / 入口**：`BeltSpec.max_bundle_lanes: Option<i32>`（`bus_fabric.rs`，当前由 `PoleSpec::max_bundle_lanes` 结合 `BusFabric` 上限 `<= 6` 自动决定）。
- **后端能力**：控制主总线每束紧密并排的传送带数量（束间留 1 格通道用于地下带跨跃与纵向电线杆桥接）。对于长距电线杆（如变电站或模组高配杆）或特定跨度地下带，该参数可调节总线高度与布线裕度的权衡。
- **当前缺失**：未暴露到 IPC 或前端。

---

## 3. 后端已产出、但前端尚未展示的报告与诊断信息

目前 `BlueprintExportResult`（`crates/metatorio-shell/src/app.rs`）只向前端传回了实体/机器/插件塔/电线杆数量、总线行列数、一段汇总字符串 `verification_summary` 与少量字符串 `warnings`。以下后端已经精确计算出的结构化信息尚未展示给用户：

| 后端数据来源 | 内容 | 前端展示价值 |
|---|---|---|
| `plan.cold_start_loops: Vec<ColdStartLoop>` | Tarjan SCC 检测出的自循环配方、循环物品/流体以及 `suggested_seed`（建议初始投料物） | **高**：导出 Gleba 农业、Kovarex 铀浓缩等需冷启动的蓝图时，直接提醒玩家“需要在指定入口手动投放初始种子/原料启动”，避免误以为蓝图故障 |
| `layout_report.bounding_box` 与 `layout_report.compaction` | 精确边界 `(min_x, min_y, max_x, max_y)`（宽×高、占地 tiles²）、`total_wires`、`folded: bool`（是否实际启用了 180° 折叠）及压缩前基准尺寸 | **高**：直观展示最终蓝图尺寸（如 `133×24`）和折叠收益，帮助玩家决定是否勾选“保持主总线笔直” |
| `plan.converted_terrain_mechanics` | 被自动转为总线接口的采矿/种植/抽水等机制列表（名称、数量、转出/转入速率） | **中**：目前只显示一条总数警告，展开明细可让玩家清楚哪些外部供给/回流接口需要自行接矿区或农田 |
| `plan.{external_items, external_fluids, target_outputs, overflow_items, overflow_fluids, terrain_demand_items, terrain_demand_fluids}` | 西侧输入、东侧目标/溢流/地形需求出口的逐项名称与每秒速率 | **中**：可在蓝图弹窗内附带一份简明 I/O 端口表，方便游戏中接驳 |
| `verification.{max_pipe_extent, pipeline_extent_exceeded, tile_collisions, unpowered_entities, invalid_inserters, unpaired_undergrounds, uncovered_beacons, beacon_count_mismatches}` | 结构化物理与拓扑校核明细（含 Factorio 2.1 管网 320 格上限统计） | **中**：目前仅在失败时输出前 8 条 `item_transport_errors`，其余异常仅有计数没有明细，补充展开列表便于定位 |

---

## 4. 建议的后续接入架构

1. **新增目录查询 IPC**：在 `metatorio-shell` / `src-tauri` 增加轻量只读命令（如 `get_blueprint_logistics_catalog(project, factory)`），返回当前工程/科技下可用的 `belts`、`poles`、`inserters`、`max_achievable_belt_stack_size`，前端弹窗打开时拉取一次即可动态渲染所有下拉框，彻底移除前端硬编码选项。
2. **结构化请求 DTO**：将 `generate_factory_blueprint` 不断增长的位置参数收敛为单一 `BlueprintGenerateOptions`（派生 `specta::Type`），与 `BlueprintExportResult` 一起通过 `pnpm bindings` 自动同步到 `bindings.ts`。
3. **补齐 MCP 工具入口**：`metatorio-shell/src/mcp.rs` 目前尚未暴露蓝图生成 tool，后续可直接复用 `metatorio_shell::app::generate_factory_blueprint`，让无头模式（`metatorio-headless`）与 AI Agent 共享同一套选项与输出。
4. **未来可提升为选项的内部策略参数（当前未放入 `LayoutOptions`）**：
   - `segment_router.rs` 中的“求解速度 vs 面积压缩”档位（如并行策略数、宽度二分收缩步数 / LNS 迭代预算）；若未来有超大型模组工厂生成耗时诉求，可抽象为 `fast / balanced / compact` 预设写入 `LayoutOptions`。

---

## 5. 相关代码入口

- `crates/metatorio-blueprint/src/layout.rs`：`LayoutOptions`、`LayoutOptions::from_catalog`、`LayoutReport`
- `crates/metatorio-blueprint/src/catalog.rs`：`LogisticsCatalog`、`BeltFamily`、`PoleSpec`、`InserterSpec`、`TechBonuses`
- `crates/metatorio-blueprint/src/bus_fabric.rs`：`BeltSpec`、`BusFabric`
- `crates/metatorio-blueprint/src/extract.rs`：`BusPlan`、`ColdStartLoop`、`ConvertedTerrainMechanic`
- `crates/metatorio-blueprint/src/compact.rs`：`CompactionReport`
- `crates/metatorio-blueprint/src/verify.rs`：`VerificationReport`
- `crates/metatorio-shell/src/app.rs`：`BlueprintExportResult`、`generate_factory_blueprint`
- `metatorio-app/src-tauri/src/lib.rs`、`metatorio-app/src-tauri/src/bindings.rs`：Tauri IPC 转发与导出
- `metatorio-app/src/lib/ui/SolvePanel.svelte`：前端蓝图生成弹窗 UI
