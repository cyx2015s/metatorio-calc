# 从求解负荷到 Factorio 蓝图

一座工厂需要每秒交付 3.4 个齿轮，其中 1 个直接外购。生产区该设计多大的出口？如果布局只承接制造，答案是 2.4 个/s。若要把外购齿轮也放到同一条带上交付，那是另一项物流要求。用全部目标重新推算制造负荷，会重复计算外购，也会把本来满足预算的解误判为不可行。

现在蓝图生成分三步。先按原求解行恢复实际生产需求，再由策略选择本次布置哪些设备、如何排布，最后由独立检查根据实际摆放验收。一次可以只生成发电区，也可以只生成耗电的生产区。两个结果应当描述同一笔电力交接，方向相反。

## 读懂结果

普通工厂的蓝图窗口列出宿主已启用的规划器。自动选择按安装顺序询问。显式选择或宿主指定默认项时，只允许这一项。规划器可以声明不适用。适用但布置失败会返回原因，搜索预算耗尽不代表原生产问题不可行。

| 标准规划器 | 本次布置 | 仍需自行处理 |
| --- | --- | --- |
| `factorio.dense` | 配方生产区及紧凑物流 | 其余机制、场外供需、启动库存及未验证的辅助负载 |
| `factorio.fluid-power` | 锅炉和发电机，包括固体燃料发电机 | 独立流体回路的外接管线、燃料装卸、外接热网 |
| `factorio.solar-array` | 面板、所需蓄电器和供电连接 | 接入实际用电负载及初始储能 |
| `factorio.aging-bank` | 待腐库存所需的实际容器 | 保持入料新鲜、按时取出产物、分拣和补料 |

**先看场外负载和未验证项，再看布局大小。** 局部静态通过可以与场外负载同时存在。Rust 调用方用 `GeneratedBlueprint::covers_all_activities()` 检查是否通过静态验证、没有遗留场外活动且没有未核实的布局影响。仍须按边界提供外部原料、电力等条件。此项不会测量逐帧吞吐、调度、库存延迟或在游戏中的实际生产。

例如传奇铁细菌的新鲜度按基础 60 秒、品质倍率 2.5 计算。维持 50 个/s 的稳定变质，需要约 7,500 个待腐物品。每组 50 个时，48 格钢箱需要 4 个，16 格木箱需要 10 个。求解给出库存量，容器取舍交给实现者。这个例子有可核对的容积和装填率，手工装卸仍会标作未验证。原型、科技或品质变化可能改变上述数字。

## 需求与位置

[ProductionDemand](../crates/metatorio-blueprint/src/demand.rs) 从[交付凭证](../crates/metatorio-factorio-output/src/lib.rs)借用完整解、活动、游戏状态、原型和物理表。运行时负责关联有序行、地表、目标与外供，并保留能按实际负荷复核预算的接口。布局器不需要编辑器或文件 DTO。蓝图标签单独取自快照的工厂名。跨地点运输和其他游戏的活动目录没有默认的 Factorio 放置语义，宇宙工厂也不能直接铺在一张平面图上。

- `rows()` 保留原始机制、稳定 ID、原求解量及燃料分配后剩余量。`activities()` 只列还有物理义务的活动。来源恰好全部分配的燃料转换行仍然可追溯。
- `ports()` 返回每秒总量，负为输入，正为输出。每项携带完整 `DualVar`。同一种催化剂的投入和返还分别保留，物品品质、流体温区、污染物名称均参与识别。
- `boundary(ids)` 按本次选中的稳定行号切分。区内分别报告毛投入 `input` 和毛产出 `output`，区外报告带符号净值 `offsite`，另列原目标 `goal` 与原求解净值 `solved`。省略值表示没有该项记录。原解可包含温度转换等虚拟列，不能据此直接创造设备连接。
- `boundary.transfers` 原样列出全厂求解用到的资源转换。两种不同布局会看到相同的转换。温区放宽只表示兼容，降温则另列每段释放的显热。选取实体时不会把转换量再次当作物料消耗。
- 目标的重复直接项按求解顺序累加。同一流可以被不同目标表达式引用多次，物流只承担一笔净值。表达式中同一个流出现两次、还原值不满足等式或无法解释外供差额时，拒绝把猜测当作可行布置。

物品燃料优先按原解的 `fuel_draws` 匹配，保留来源行、消费者、实际燃料、用量及功率。可分配的流体能源还要用具体燃料重展开，核对耗量、产物与温区。转换行只扣除已经分配的份额。假设 5 单位/s 的蒸汽有 4 单位/s 供机器使用，另 1 单位/s 满足独立供热目标，就只能将前 4 单位挂到机器入口。虚拟降温产生的热量没有对应物理装置时，会明确提示核对。多种供给无法可靠归属时，可能需要先指定实际燃料重新求解。

例如每秒 34 单位 500 °C 蒸汽降到 350 °C，交付其中 4 单位，余下 30 单位再降到 165 °C。两段分别释放 1.02 和 1.11 MW。即使中间温级没有净交付，前后两段仍可在资源转换表中查到。蒸汽机实际接管只需后段的 30 单位/s。布置蒸汽机不会自动配备降温和回收显热的设备。

## 同一需求可以有不同实现

[紧凑物料投影](../crates/metatorio-blueprint/src/extract/handoff.rs) 对每种物料令区内净值为 `s = output - input`，场外净值为 `r`。记 `x⁺ = max(x, 0)`。当前规则先满足区内消耗，然后分配净产出。

| 用途 | 当前策略分配的速率 |
| --- | --- |
| 区内入口 | `(-s)⁺` |
| 本区承担的正目标 | `t = min(goal⁺, s⁺)` |
| 送往场外 | `d = min(s⁺ - t, (-r)⁺)` |
| 仍需消纳 | `s⁺ - t - d` |

入口可能同时接收场外生产和外购。审核供应预算时还需扣除场外生产及负目标已提供的量，并考虑直接在场外完成的交付。严格消纳下没有出口的正余量会触发错误。紧凑布置中的各个搜索器都用这份交接表。单种流体用一个相容温区、回收留余量、选择传送带和排序工序，均属于这里的实现选择。

[独立设备投影](../crates/metatorio-blueprint/src/planner/activity.rs) 按来源列出设备、品质、占地和等效需求。每个实际实体只能分配一次，其负荷或装填率必须在 `(0, 1]` 内，同一需求下所有分配之和必须还原等效需求。可多放设备分摊负荷，受用户设置的额外设备上限约束。多块面板或多台发电机的汇总出力不能替代对每台设备的检查。

[流体回路检查](../crates/metatorio-blueprint/src/planner/utility/contacts.rs) 从实际坐标、朝向和原型管口重建连通分量。直连需要位置相邻、对向且符合供需方向。按实体负荷求和后，回路正值要有出口，负值要有入口，平衡时无需外接。展示的接管点是设备旁的空格，方向从设备朝外，尚未铺管。相同流体的多个温度可以分处不同回路。当前直连检查要求回路内流体标识精确相同，拒绝混温或无法证明的单向转送。

流体回路的 `extent` 以格为单位，包含连接设备和需要预留的接管点。独立设备区的接管信息在报告中提供，避免在需要接管的格子放置标注组合器。

太阳能布局按工厂的昼夜条件和平均电力负荷分配面板与蓄电器。除容量外还核对瞬时充放电限制。例如把供给预算上下限都设为 0.381 MW，目标设为 423,000 W。发电区只需承担剩余的 42,000 W。报告会列明其余 381,000 W 需要场外供给。发电机需要不同负载率时，报告会提示尚未验证电网能否实现这种调度。

## 布局改变生产条件时

配方、机器、品质和插件绑定在求解行上。同名配方可以属于不同配置。一行可拆到多个机组，同一炉子也可由多个模式共用。验收会按来源汇总各组当量，逐组检查物料毛投入、毛产出和实际设备。共享炉子的模式占用合计不能超过物理容量。

如果改变信标覆盖，需要额外提供每台接收机的实际覆盖数、相对产能和负荷。验收按实际配置重新展开，检查物耗和各产物倍率一致。相同配置、相同覆盖不能靠两个错误倍率取平均通过。覆盖不变时也要核对设备和装载。机器待机耗电按已安装整数台数计，信标按实际摆放数量计。结果中的 `effects.changes` 是布局相对原求解的带符号净流量差，电力为负表示多耗电。

例如连续解需要 1.6 台机器，装两台后即使工作量没变，每台待机功率为 5 kW 时仍会多用 2 kW。闭电工厂、带电力目标或相关预算的工厂需要重新检查这部分功率以及机械臂等辅助设备耗电。结果不会自动从场外补电、修改优化目标或改写工程。对不能证明仍满足的约束会列出未验证项。

## 通过游戏命令只读生成

桌面和离线调用都为所选普通工厂构造快照，随后共用求解、布局和验收入口。宿主启用 Factorio 的 `blueprint` 服务时，由[交接服务](../crates/metatorio-blueprint-plugin/src/ports.rs)从已安装的原型组件取得设备接口与库存。无需再解析一份 dump。项目的星球、地表、科技范围和物流选项只在本次调用生效。桌面缓存命中时仍会检查磁盘数据与已装载目录的身份。离线调用只使用本次提供的工程和原型，不补读桌面活动目录。

无头程序默认不带蓝图服务。编译启用 `blueprint` 后，可用 `games` 查看当前安装的实现和输入参数。下例选择普通工厂 2 的太阳能阵列，要求工程使用同一份原型数据，且解中确实有太阳能负荷。

```sh
cargo run -p metatorio-headless --features blueprint -- game factorio factory.metatorio \
  --data assets/data-raw-dump.json --selection '{"scope":{"factory":2}}' \
  --capability blueprint --provider factorio.solar-array --input '{"max_width":64}'
```

多个项目时，在 `--selection` 中加 `project` 数字 ID。省略 `--provider` 时采用宿主为命令指定的默认实现，多个实现没有默认值时需明确选择。不要在 `--input` 中再次传入 `planner`。命令会按当前工程和已启用的行重新求解，不自动规划、不写回。

响应的第一层 `result` 给出实际项目、作用域、上下文及可能的导入提示。`result.result` 包含蓝图报告。

- `blueprint_string` 可导入游戏。`boundary` 列出本地、场外和已分摊负荷的来源与流量，`installations` 列出本次独立设备分配。
- `verification_passed` 说明本次布置的静态核验结论。`covers_all_activities` 还要求没有待交接的场外生产活动。外购供给仍需自行落实。
- `warnings` 和 `assumptions` 说明未验证项与使用条件。例如同一工厂的太阳能区和待腐区各自布置时，两个结果都留有场外活动。[离线命令回归](../crates/metatorio-blueprint-plugin/src/tests.rs)展示了如何从同一只读会话取这两张图。

## 开发入口

[规划器接口](../crates/metatorio-blueprint/src/planner.rs) 和 [验收与导出](../crates/metatorio-blueprint/src/planner/host.rs) 都在 Factorio 蓝图包内。已有普通工厂求解快照的 Rust 调用方可以显式选择。

```rust
use metatorio_blueprint::{FluidPortRegistry, ProductionDemand, build_with_planners, standard_planners};

let (result, game) = snapshot.solve_with_environment()
    .map_err(|e| e.to_string())?;
let delivery = snapshot.delivery(&result, &game)?;
let ports = FluidPortRegistry::for_store(delivery.store);
let demand = ProductionDemand::from_solution(delivery, &ports)
    .map_err(|e| e.to_string())?;
let result = build_with_planners(
    &demand, options, &standard_planners(), Some("factorio.solar-array"),
)?;
```

[`SolveSnapshot::delivery`](../crates/metatorio-runtime/src/delivery.rs) 核对项目、工厂、文档版本、可达性与目录代次。不同工作区可能使用相同编号和版本，调用方仍须保证结果、游戏状态和物理表来自同一工作区的这次求解。调用 `demand.production_plan(options)` 可以先看物理需求，再用同一份数据选择布局。

已有完整 `SolveResult` 和独立工厂帧时，用 `frame.delivery(&result, store, game)`。跳过工作区检查的调用方自行保证这几者来自同一次求解。设备与负荷按身份配对，保留交易、温度转换和明确的场外活动。只有 `SolveStatus` 时无法从净平衡重建购买与返还的归属，不足以作为生产交付凭证。

[独立布局包](../crates/metatorio-blueprint/Cargo.toml)的正式依赖中没有工作区 runtime。与之分开的[宿主插件](../crates/metatorio-blueprint-plugin)负责安装、解的捕获、展示和命令行。开发测试仍可借用真实运行时组装输入。可对照[外部生产设备示例](../crates/metatorio-blueprint/tests/process_delivery.rs)和[命令行调用](../crates/metatorio-blueprint-plugin/src/bin/solved/mod.rs)。

自定义策略实现 `Planner`，以稳定 ID 和名称注册。返回 `Ok(None)` 表示不适用，返回 `Err` 表示布置失败。可以向上述调用传入自己的 `Arc<dyn Planner>` 列表。已选定的单个规划器可直接交给 `build_with_planner`，沿用同一验收。使用共享宿主时，在应用装配阶段调用 [metatorio_blueprint_plugin::register](../crates/metatorio-blueprint-plugin/src/lib.rs)，宿主负责筛选已启用的实现。

- `Proposal::material` 接受原物料计划的另一种布局。公开接口要求保留原覆盖。改变覆盖需要内置搜索器提供的额外复核信息。
- `Proposal::equipment` 接收独立设备的实体与来源配对，按同种设备均摊。`Proposal::assigned` 允许明确选择布置范围和逐台负荷。两者都由宿主重新核对数量、原型、位置、连接和场外剩余。
- 规划器只交付候选实体和负荷分配。若原型需要额外检查，宿主须在原型导入时安装可信的设备契约。没有可用实现的活动仍保留在场外边界。其他游戏可定义自己的能力和导出协议。

## 为独立设备增加物理契约

[外部插件示例](../crates/metatorio-blueprint/tests/equipment_contract.rs) 使用实际核反应堆与供热塔原型。它只参与测试，不会自动启用。按无邻居的条件，80 MW 需要两台 5×5 核反应堆，合计每秒消耗 0.01 枚铀燃料棒并排出等量乏燃料。两台紧贴时占地检查仍能通过，热口却会相接。若求解沿用默认的三个邻居，单台按 160 MW 计算，也不能用孤立设备交付。同一实现可放置没有邻接加成的 3×3 供热塔。

1. 在可信的原型导入步骤中，用 `CatalogBuilder::attach` 将 [EquipmentContract](../crates/metatorio-blueprint/src/planner/contract.rs) 挂到适用的设备原型。每个主体最多一个，语义改变时更换稳定 ID。这里仅支持每单位机械负载对应一台原有裸机的情形，有配方、插件或信标要求的行不能借此跳过相关检查。
2. 实现 `EquipmentCheck::source` 和 `placement`。前者可读实际机制、端口、原型和有效工程设置，核实求解前提。后者按已分配的实体重新检查负荷与几何。示例要求满载，按设备实际方向旋转热口，利用验收方的占地索引检查外侧及整个相邻边。
3. 布置策略另行实现 `Planner`，调用 `Proposal::assigned`。宿主依据原型解析检查器，在 `BlueprintActivity.contract` 保留标识。对导出后改过的布局调用 `verify_generated` 时须提供**原计划和同一原型目录**，缺少检查器或 ID 不符会拒绝。裸蓝图字符串不能恢复装机时的求解前提。

通过这类契约仅证明已核对的放置条件。宿主始终保留装卸、交接和运行控制等未验证提示。示例只排除蓝图内部的相邻设备，落地时还须检查周边环境、接入热网并实测吞吐。采矿资源位置、邻接收益和跨地点运输仍需各自的物理证据。

[物理验收测试](../crates/metatorio-blueprint/src/dense/operating_point/limits/physical.rs) 中的 `WoodenColumn` 用另一种箱子和布局实现待腐库存，`SharedStock` 提供逐台分配。运行定向测试用下列命令。

```sh
cargo test --offline -p metatorio-blueprint --no-default-features --features highs,specta --test equipment_contract
cargo test --offline -p metatorio-blueprint --no-default-features --features highs,specta --lib physical::
cargo test --offline -p metatorio-blueprint-plugin --no-default-features --features highs,specta --lib tests::
cargo test --offline -p metatorio-shell --no-default-features --features highs,specta,blueprint --lib app::catalog::tests::blueprint
```
