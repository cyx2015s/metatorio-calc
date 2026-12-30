# 项目默认值与工厂覆盖

## 等值写入与计算失效

用本地值覆盖整个字段，即使值和项目当前一致，也表示要独立保存。选择本地化同样如此。增量操作只在内容真正变化时才让工厂接管该列表。比如重复添加已有的机型、删除不在列表里的机型，或把机型移到原位，均保留继承关系，也不占一条撤销记录。

规划偏好会使旧的自动规划任务失效。只改备选数量或候选列表时，已有设备与订单的手工解仍然有效。若选择高品质设备导致继承者的实际品质上限提高，受影响的工厂会一起重新计算。正向编辑、撤销和重做使用相同的求解代次规则。

## 在一个项目里比较两个科技阶段

在同一个项目中沿用相同的游戏数据和里程碑，比较当前产线与研究完成后的宇宙工厂。为便于比较，请分别为两座工厂设好外供价格。

1. 在「项目默认」设置当前里程碑、无限科技等级、品质上限和机器偏好。原有工程不需要批量转换。未填写覆盖值的工厂自动跟随项目。
2. 选择实验工厂，在设置面板切到「当前工厂」。直接改无限科技等级会先复制当前生效的那份列表，再改其中的一项。里程碑仍然跟随项目。在这里改机器偏好也不会改动项目的机器偏好。
3. 如果只想实验厂使用更高品质，先在「管理继承」里勾选「品质上限」并点「复制当前值」。随后在实验厂添加高品质设备或目标。未独立设置的上限属于共享值，任何使用者要求更高品质都可能抬高共享值。
4. 在「当前工厂」勾选要回归项目的属性，点「恢复继承」。恢复会删除本地那份值。批量复制或恢复各算一次编辑，可整体撤销。再次复制已独立的字段不会覆盖本地值。

「项目默认／当前工厂」切换下一次编辑的写入位置。单纯切换视图不会转换任何字段。原生编辑器、Web 编辑器和 MCP 各自提供的操作共用 Runtime 的读写与历史规则。当前只支持项目和普通工厂、宇宙工厂两层。同一个宇宙中的各地点共用这一份设定。

## 如何划分

| 可以独立继承或覆盖的字段 | 边界 |
| --- | --- |
| 无视可达性、科技里程碑、无限科技等级 | 三项独立。里程碑整表包含强制解锁与强制禁用。无限科技是等级表，不会代替里程碑 |
| 忽略产能加成、采矿产能、配方产能 | 分开继承。关闭自动推算后，显式设置的产能和无限科技研究次数仍然生效 |
| 主品质、品质上限 | 主品质控制选择偏好，上限限制展开与候选范围。无视可达性开启时沿用允许全部品质的规则 |
| 保留已有机制、忽略表面条件、备选机器数量 | 保留与数量决定下一次候选搜索。忽略表面条件还影响可达性和已有机制的计算 |
| 机器偏好、枚举插件、枚举插件塔 | 三份独立的有序列表。空列表能屏蔽项目列表。整表复制后不会自动合入项目新添的条目 |
| 反应堆邻接数、轨道运输与流速成本、求解后端、时间刻度 | 四项独立。时间刻度改变界面的输入和显示单位，消息与求解中的速率仍按每秒表示 |

这 18 项是当前 [Factorio 内置字段](../crates/metatorio-runtime/src/settings/fields.rs)。项目名称和游戏数据绑定归项目所有。工厂各自保存名称、机制、地点、目标、表达式、外供价格、严格供需和预算。外供按资源身份去重，同一资源在两个工厂可以有不同价格。

每个字段由实现 `SettingField` 的标记类型 `F` 标识。World 为每个 `Setting<F>` 存一列，即使两个字段都存布尔值，也可以分别继承和更新。项目持有 `Own(value)`。工厂持有 `Own(value)` 或 `Inherit(project_entity)`，只允许指向所属项目。若来源失效，会返回错误。实体句柄只在相应的 World 中使用，工具和文件交换使用稳定的字段名和文档 ID。

工厂的 `overrides` 数组只保存本地内置字段。未列出某一项表示跟随项目。列出某一项表示独立，即使数值恰好相同。显式空值也能独立，例如 `{"field":"quality_limit","value":null}` 表示选用最低品质起点，`{"field":"milestones","value":[]}` 表示本厂有一张空的里程碑表。`mining_productivity` 为 `0` 时仍沿用游戏进度推算规则。

**品质上限有一个必须保留的下限。** 计算器会检查机制、设备、插件、插件塔、偏好、目标、表达式、外供和运输等引用。禁用行也可能被重新打开，因而仍计入。所需品质高于当前配置时，提高对应所有者的上限。向下设置不能令已有引用悄悄降级。旧文件可能只在计算时有隐式提升，读取和撤销不会为了显示生效值而重写原档。关闭「无视可达性」后再比较上限变化。

## 在 Rust 里读取同一帧

`Runtime::state()` 返回 `&RuntimeState`。只在当前借用里查看数据时可调用 `read_project(id)`、`read_scope(id, target)`。跨越编辑、交给后台任务或需要多次读取一致结果时，先取 [`ReadSnapshot`](../crates/metatorio-runtime/src/state/world/read.rs)。它通过写时复制保留读取时的文档 World 和修订号。下面的函数同时返回按继承关系读取的上限原值和本厂是否拥有该字段。

```rust
use metatorio_runtime::{
    settings::fields::QualityLimit, state::read::ReadScope, RuntimeError, SettingKey,
};

fn saved_limit(scope: ReadScope<'_>) -> Result<(Option<String>, bool), RuntimeError> {
    let value = scope.setting::<QualityLimit>()?.clone();
    let local = scope.local_fields().any(|k| k == SettingKey::of::<QualityLimit>());
    Ok((value, local))
}
```

用 `let frame = runtime.state().read_snapshot()` 取帧。若 `frame.scope(project, target)` 返回 `None`，项目或工厂已不存在。取到工厂后传给 `saved_limit`，`(None, true)` 表示工厂明确保存了空上限，`(None, false)` 表示该空值来自项目。读取项目默认值用 `frame.project(id)` 返回的 `ReadProject::setting::<QualityLimit>()`。不要从两个值是否相等推断继承关系。

| 要做的事 | 读取入口 |
| --- | --- |
| 离线检查继承 | `frame.resolved_settings(project, Some(target))` 合并项目和工厂。传 `None` 只取项目默认值 |
| 打开设置面板 | `frame.settings(project, target, defaults, store)` 同时返回 `saved_quality_limit`、`effective`、工厂内置字段的 `local_fields` 及两层分析设置。`defaults = true` 时读项目默认值，仍会核对选中的工厂 |
| 计算实际值 | `runtime.effective_settings(project, target)` 在有游戏数据时包含隐式品质下限，离线时只能合并设置。`runtime.effective_quality_limit(project, Some(target))` 缺少游戏数据时返回 `Ok(None)` |
| 后台计算 | 已固定对应原型时用 `frame.resolved_inputs(project, Some(target), &store)`。普通工厂和宇宙工厂的求解输入分别由 `runtime.solve_snapshot_inputs(project, factory)` 与 `runtime.universe_snapshot_inputs(project, universe)` 准备 |

文档帧不固定当前激活的游戏数据。`frame.is_current(runtime.state())` 检查工作区身份和文档修订号，无法单独判断游戏数据是否换过。需要提交的编辑应在打开表单时同时取得 `runtime.edit_guard(project)`，用 `runtime.dispatch_checked(&guard, message)` 提交。即使工作区更换前后项目编号和修订号相同，旧凭据也会失效。详见[并发与任务](runtime-concurrency.md)。

## 通过 MCP 读取和编辑

先用 `get_planning_state` 给出 `project` 查看项目默认值，再加 `factory` 或 `universe`。工厂查询的 `effective.settings` 和 `effective.planning` 给出合并结果，本地内置字段在 `factory_document.overrides` 或 `universe.overrides`。完全继承时可以省略 `overrides`。列表可能分页，不能把第一页当成完整覆盖表。单行 `mechanic` 与 `check_machines` 子查询有独立的响应格式。

普通工厂离线时只能按文档合并，无法推断隐含的最低品质。宇宙工厂查询需要加载已绑定的数据，绑定失效时可能先返回错误。

以下示例都是完整的 `AppMessage`。调用 `dispatch` 时把消息放在 `message`，把读到的 `edit_guard` 原样放在同级 `expected`。每次提交后重新读取，再准备下一次编辑。文中的编号和科技 ID 只作示例。

### 修改设置值

项目默认值和工厂覆盖共用 `scope: "settings"`。`target` 必须明确填写。项目默认值用 `null`，普通工厂用 `{"factory":2}`，宇宙工厂用 `{"universe":4}`。两种工厂的编号可以相同。

下面清空项目默认品质上限。第一个 `null` 指向项目，第二个 `null` 清空上限，省略任何一个都会被拒绝。已有品质引用可能抬高实际生效的上限。

```json
{
  "scope": "settings",
  "action": {
    "project": 1,
    "target": null,
    "action": { "set-value": { "field": "quality_limit", "value": null } }
  }
}
```

若把 `target` 改成 `{"factory":2}`，本厂就会独立保存空上限。要改回跟随项目，使用下文的 `inherit-settings`。

`set-value` 只接受内置目录中允许直接替换的字段。Rust 可用 `metatorio_runtime::SettingAction::replace::<metatorio_runtime::settings::fields::MiningProductivity>(0.5)` 设置采矿产能加成 50%。规划开关和备选机器数量也直接用 `set-value`，例如 `{"set-value":{"field":"alternative_count","value":2}}`。

里程碑、科技、配方产能和规划列表使用集合操作。下面只改宇宙工厂的一项科技等级。若它还在继承，运行时先复制当前列表再编辑这一项。

```json
{
  "scope": "settings",
  "action": {
    "project": 1,
    "target": { "universe": 4 },
    "action": { "set-infinite-tech-level": { "level": { "tech": "mining-productivity-3", "level": 5 } } }
  }
}
```

最内层动作也可用 `"set-default-milestones"` 恢复默认里程碑，或用 `{"planning":{"use-best-modules":{"quality":"normal"}}}` 按选定范围的可达性重选普通品质插件。涉及列表下标时，先读取同一范围的有效列表。

### 复制当前值或恢复继承

继承关系属于具体工厂，使用 `scope: "edit"`，`target` 必须指向一个普通或宇宙工厂。下面把两个字段一起独立到工厂 2。已经独立的字段保留原值。

```json
{
  "scope": "edit",
  "action": {
    "project": 1,
    "target": { "factory": 2 },
    "action": { "localize-settings": { "fields": ["quality_limit", "infinite_levels"] } }
  }
}
```

恢复继承时，将最内层动作换成 `{"inherit-settings":{"fields":["quality_limit","infinite_levels"]}}`。整组字段一起提交，也能一起撤销。

`scope: "project"` 只用于结构操作，包括项目改名、游戏数据绑定和工厂增删、克隆、排序。旧版工程继续通过文件导入迁移。旧版编辑消息、额外的 `set` 包装和专用标量动作均不再接受。

工厂的 `set` 只接受映射到单一设置的动作。删除工厂、重命名项目等操作会在变更前失败。恢复继承时还要检查相应项目值的版本。若收到 `stale-edit`，应重新读取并让使用者核对变化，再决定是否重试。即使编辑后又撤销到同一个值，旧凭据也可能已经过期。

## 给分析插件增加字段

针对展示行数、分组方式等只读分析参数，宿主可以按类型注册，内置的 18 项清单无需改动。下例展示一个有默认值和校验的字段。

```rust
use metatorio_runtime::{
    settings::{Definition, InspectionRegistry, SettingField, SettingImpact},
    Runtime, RuntimeError,
};

struct Top;
impl SettingField for Top {
    type Value = u64;
    const DEFINITION: Definition<u64> =
        Definition::new("example.top@1", "展示行数", SettingImpact::Display, || 5)
            .validate(|n| *n > 0);
}

fn new_runtime() -> Result<Runtime, RuntimeError> {
    let mut registry = InspectionRegistry::default();
    registry.register_with_presets::<Top>([("前 5 项", 5), ("前 20 项", 20)])?;
    Ok(Runtime::with_inspectors(registry))
}
```

[`InspectionRegistry`](../crates/metatorio-runtime/src/settings/inspection.rs) 只接收 `Display` 类型的扩展字段，拒绝重复注册或无法无损保存的默认值。名称用点分隔命名空间和字段名，每段可含 ASCII 字母、数字、`-`、`_`，在 `@` 后加无前导零的正整数版本，最大为 `u32::MAX`。字段语义发生不兼容变化时请用新键。影响求解、规划和可达性的参数需要相应的业务接入和失效规则，不能通过这条通道添加隐藏约束。

若不提供预设，可调用 `register::<Top>()`。预设与手动填写的值通过同一类型及保存检查。预设是快捷入口，仍可填写其他有效值。只有 `bool` 自动显示开关。`Option<bool>` 可以保存 `null`，继续使用带预设的 JSON 编辑器，避免丢失第三种状态。项目与两类工厂各自都能使用该控件。见[完整注册测试](../crates/metatorio-runtime/tests/inspection_settings.rs)。

`project.setting::<Top>()` 和 `scope.setting::<Top>()` 读取绑定后的值，包括继承值或注册默认值。`inspection_settings()` 只列出该层显式保存的项。`local_fields()` 专用于内置字段。MCP 的项目级 `inspection_catalog` 列出已安装字段，指定工厂后 `effective.inspection_settings` 返回已绑定的有效值。各层 `inspection_settings` 的值均为 **JSON 文本字符串**，跨 WebView 传递大整数时也无需先转为 JavaScript 的 `number`。

下面的消息要求宿主已注册上例的 `example.top@1`。项目默认值必须显式传 `target: null`，工厂使用 `{"factory":2}` 或 `{"universe":4}`。

```json
{
  "scope": "inspection",
  "action": {
    "project": 1,
    "target": null,
    "field": "example.top@1",
    "action": { "set": { "json": "12" } }
  }
}
```

最内层动作还可以是字符串 `"localize"` 或 `"reset"`。前者仅用于工厂，复制当前值。后者在工厂恢复继承，在项目恢复插件默认值。未安装对应版本时保留原始字符串，可用 `inspection_settings().raw(name)` 取回。缺插件时不能编辑该键，也不要用缺省值覆盖原稿。

可用 `runtime.attach_inspectors(&registry)` 给尚未绑定的运行时安装整套注册表。它会校验当前帧和可撤销、重做的历史帧，任一帧失败就保留原工作区。已安装的非空注册表只接受等价注册，不支持在运行中换成另一套。

## 独立宿主与验证

自建 World 时可在 `builtin_settings().clone()` 上调用 `register::<F>()`，再用同一份 `SettingRegistry` 的 `write_project`、`write_scope` 和 `parse_layer` 创建并解析扩展层。`Setting::<F>::resolve` 返回该字段值，`registry.resolve` 将扩展结果放入 `ResolvedSettings.extensions`。参见[独立应力字段示例](../crates/metatorio-runtime/tests/world_settings.rs)。自建注册表只对使用它的宿主生效。把自定义键直接写进标准工程的 `overrides` 会被拒绝。

- 内置字段的元数据、界面分组和可直接赋值的类型见[字段目录](../crates/metatorio-runtime/src/settings/fields.rs)。[注册表](../crates/metatorio-runtime/src/settings/registry.rs)负责组件读写、类型校验和投影。项目与工厂的消息共用[编辑逻辑](../crates/metatorio-runtime/src/state/settings.rs)。
- 审查新字段影响哪一类结果。仅影响候选时可以保留人工产线的数值解，但必须让旧计划失效。时间刻度无需重算，旧单位输入仍需拒绝。
- 保存时，工厂内置覆盖需要 `scoped-settings`，任一层显式分析设置需要 `extension-records`。写入器从正文重新推导声明，删除最后一项后会自动去掉不再需要的能力。详见[工程文件](project-files.md)。

浏览器用例需要已安装前端依赖、Playwright 和 Chromium。从仓库根目录可以检查[组件读写](../crates/metatorio-runtime/tests/world_settings.rs)、[插件与重绑](../crates/metatorio-runtime/tests/inspection_settings.rs)、[逐字段并发](../crates/metatorio-runtime/tests/settings_scopes.rs)、[品质与历史](../crates/metatorio-runtime/tests/quality_ceiling.rs)及 [Web 交互](../metatorio-app/tests/settings-scope-browser.cjs)。

```sh
cargo test --locked -p metatorio-runtime --test world_settings --test inspection_settings --test settings_scopes --test quality_ceiling
pnpm --dir metatorio-app test:settings-scope-browser
```
