# CECS 装配代码的本地副本

上游为 [CECS 的 ecs-app](https://github.com/cyx2015s/cecs/tree/abead8bd4d52945176da6881024e746e081623e0/crates/ecs-app)，取自本机同一提交。仅带入 `src/lib.rs` 与 `src/order.rs`（含内联单元测试），不含 World、游戏示例、资源系统或依赖 `ecs` 的绘制测试。这里的清单去掉了开发依赖并禁用了发布。本目录及其后续修改按 [MIT 许可证](../../LICENSE) 分发。

Metatorio 的本地改动仅为 `Slots::unclaimed_names`。允许宿主在装配闭包返回前把未领取的提供项报告为可恢复的配置错误。保留原有 `try_finish` 和重复领取的语义。业务入口与扩展由工作区里的 crate 持有。
