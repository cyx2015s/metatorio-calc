# Metatorio 2.0 的 World 文档与历史

本轮检查点，2026-12-27。架构背景见[原决策草案](Metatorio-2.0-Technical-Decisions.md)、[前期实施报告](Metatorio-2.0-Implementation.md)和 [Py TURD 接入](Metatorio-2.0-Py-TURD.md)。本轮分支为 `codex/metatorio-2-architecture`，未推送。

## 存储和写入

旧写路径先构造 AppDocument，再同步到 World。只有 World 持有的组件无法从文件视图还原，历史也需要保存或重放另一份行数据。现在 `Edit` 直接写入已提交 World 的写时复制分支。校验失败丢弃分支及暂存的 ID 和通知。成功才发布。历史 128 个位置包含当前位置，保存 World 检查点和少量元数据。撤销不回退会话代次，也不复活已经失效的句柄。

- `80430175`、`6ef25814` 在 MIT 许可的 CECS 本地副本实现分页共享、独立分支身份和引用重映射。文档的稠密值页为 64 项，稀疏索引页为 256 项。原型目录可使用连续列，减少只读查询开销。首次写共享列仍有页表复制成本。
- `f5ee97d9` 翻转事务与历史，普通工厂和宇宙工厂共用流表编辑。存档 ID、显示顺序、实体身份和求解代次各自独立。文件与 IPC 需要时才导出 AppDocument。仍有旧调用者读取派生的项目或工厂视图，部分批量操作会临时展开一张表。
- `f2a115bb`、`ef5a79bd`、`437cd352` 为第三方开放受版本保护的会话组件写入，并直接复制工厂、宇宙工厂和机制实体。组内引用随副本重映射，组外引用不变。文件键按原顺序重发。用例见 [world_extensions.rs](../crates/metatorio-runtime/tests/world_extensions.rs)。
- `52ee2c5e` 在宿主锁内捕获同一版 World 与目录，工作线程提取目标作用域和有效设置。数值缓存弱引用目录。求解和列生成继续使用冻结输入。原生界面可持有 ReadSnapshot，现有 Tauri 同步保留。

## 插件边界

Rust 宿主可以定义 SessionComponent，通过 RuntimeState::edit_components 批量改动。组件必须具有值语义。引用实体时实现 remap，共享内部可变对象不受 CoW 隔离。临时标注可撤销，不改变文件脏标志和优化输入。需跨重启保存的设置走注册字段和工程格式。Lua 依旧在目录构建阶段产生受检规则，不能通过临时组件绕过数值验证。未引入 CECS 的其余实验模块。

## 已验证与反例

1. 独立 ECS 优化构建含压力用例共 21 项通过。直接写入、扩展组件和复制子树先后跑过定向回归。五项外部扩展集成测试通过，覆盖实际写入后的失败回滚、旧快照、跨工作区、独立克隆、分组复制和复活重键。
2. 同用 microlp 的公开接口回放，`dbb9e029` 与 `f5ee97d9`、`437cd352` 的 1,146 步 JSONL 逐字节相同。含 56 个失败步骤、589 次历史聚焦和 2,298 条命令。最初混用后端造成默认字段差异，换成同后端后修正了继承变化抢焦点、旧重复键重排的版本保护、单行回写位置和历史回执顺序。回放不执行宿主命令，不能替代求解回归。
3. `b7f12761` 增加 `document_bench --world`。本机以 437cd352 的运行时代码做一次 release 观测，10,000 行和 127 步下固定只读帧约 58 至 115 ns。纯值修改后连续撤销平均约 3.3 µs，撤销删除单行后继续撤销约 75 µs，整厂约 4.47 ms。重键后重复扫描仍明显。这是单次观测，不是性能保证。
4. 最后的后台任务补丁在隔离基线上通过运行时 43 项、宿主 46 项及单独的预览基准。合入本分支后的检查因关机收尾而中止，不能当作已通过。新增 Windows WebView 报价测试只做了 Node 语法检查。

## 下次继续

先检查后台任务整合，随后跑完整工作区、真实 Py、绑定与 UI 回归。对照历史压力场景时，必须保留跨分支、换代和扩展链接测试。再清理剩余冷路径的整份导出，尤其文件保存和上下文引用检查。模块逐槽校验、流表非法值防护、重复 ID 重排通知和重键优化均应独立验证、独立提交。Py 报告中旧的满槽端点说明也需更新。

```powershell
$env:CMAKE_GENERATOR = 'Ninja'
cargo check --locked --offline -p metatorio-runtime -p metatorio-shell --no-default-features --features microlp,specta,highs --tests --examples
cargo test --locked --workspace --no-fail-fast
cargo run --release -p metatorio-runtime --example document_bench --no-default-features --features microlp -- 10000 127 --world
pnpm --dir metatorio-app bindings:check
pnpm --dir metatorio-app check
```
