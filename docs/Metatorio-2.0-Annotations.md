# 在设备行上保存复核记录

第三方 Rust 工具可以在普通工厂和宇宙工厂的机制行上保存显示用信息，链接同项目的其他行。工具未安装时，宿主仍能复制设备、维护引用和保存原有载荷。设备复核标记不参与可行性、报价、求解或蓝图校验。

## 跑一次复核

在仓库根目录执行以下命令。

```sh
cargo run --locked -p metatorio-runtime --no-default-features --features microlp --example row_review
```

[示例](../crates/metatorio-runtime/examples/row_review.rs) 把热电厂的蒸汽机与宇宙工厂的锅炉关联，在临时目录保存工程并重开，然后更换主机并撤销。三次报告依次显示机型一致、需要重新复核、机型一致。加上 `-- 工程路径.metatorio` 可只读查看已有的同类复核记录。需要游戏数据迁移的旧工程请先用计算器打开并另存。

## 工具如何接入

1. 为自己的可序列化类型实现 `metatorio_runtime::state::DisplayAnnotation`，声明版本化键，如 `equipment.review@1`。字段变化不兼容时请启用新版本键。建议使用严格反序列化，载荷只保存工具自己的值。
2. 从 `runtime.state().read_snapshot()` 获取帧。用 `scope(project, target)` 和 `row_entity(index)` 取得当时的实体，调用 `frame.row_annotation::<Review>(row)` 读取。可通过 `frame.world().get::<RowAnnotations>(row)` 的 `keys()` 枚举未知工具的键。
3. 调用 `runtime.set_row_annotation(&frame, row, Some(RowAnnotation { value, links }))` 提交，或传入 `None` 删除本键。宿主应像处理其他编辑一样处理返回的 `DispatchResult` 及其保存请求。脱离宿主的工具可对 `RuntimeState` 做同样的操作，再显式保存。
4. 编辑期间换了工作区或发布了新修订，请重新读取后再确认。修改记录形成一步历史，更新项目脏状态并保护相关行，过期的规划、清理和前沿方案无法直接回写。纯数值求解的输入版本保持不变。IPC 使用完整文档更新，当前写入入口是 Rust API。

## 数据与身份

以下是项目级 `row_annotations` 数组中的一条记录。示例键的载荷同时保存受检机型和品质，显示时应与当前值核对。

```json
{
  "kind": "display",
  "owner": {"target": {"factory": 2}, "mechanic": 3, "occurrence": 0},
  "key": "equipment.review@1",
  "json": "{\"ticket\":\"EQ-721\",\"inspected\":{\"id\":\"steam-engine\",\"quality\":\"normal\"}}",
  "links": [{"target": {"universe": 4}, "mechanic": 5, "occurrence": 0}]
}
```

- 保存时有记录才要求 `schema_version` 至少为 5。删除最后一条后按其余字段选择 v2、v3 或 v4。多项目文件使用所需最高版本。旧文件的设置迁移见[工程文件](project-files.md)。
- 文件地址只在当前项目内有效。`occurrence` 从 0 开始，只对同一工厂内同号机制计数。导入和复制时由宿主重新定位。实时帧中按实体引用，工具必须将跨行关系放入 `links`，不要在 `json` 中私藏实体号、文件 ID 或排序下标。
- 复制时，复制范围内的引用跟随副本，范围外的引用仍指向原行。目标消失时对应位置为 `null`，撤销删除会恢复指向新一代实体的引用。所有者被删除时其标记一并删除。重新规划保留命中原实体的记录，新建行不会继承相似设备的标记。
- 宿主只接受显式的 `display`，会拒绝未知影响类型、重复键、无效 JSON、悬空文件地址和有歧义的工厂身份。未解码的 `json` 字符串原样保留。宿主无法判断工具是否把约束伪装成文字，数值约束须使用实际的建模接口。临时高亮等无需持久化的状态仍可用 `SessionComponent`。

[回归测试](../crates/metatorio-runtime/tests/row_annotations.rs) 覆盖重复行号、导入、复制、撤销、缺插件、过期写入和文件保护。启用 HiGHS 还会检查两类工厂的规划发布。

```sh
cargo test --locked -p metatorio-runtime --no-default-features --features highs --test row_annotations
```
