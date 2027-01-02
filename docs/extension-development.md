# 扩展开发指南

从希望改变的结果选择入口。主计算器的工程 World 保存已提交的编辑，原型目录发布后供物理计算和规划复用。直接对照[可运行的示例](../example/extensions/README.md)。

| 目的 | 入口 | 验收 |
| --- | --- | --- |
| 调整已有配方、设备或存档选择 | [规则副本](factorio-profile-extensions.md) | 在相同原始数据上重放，比较新旧目录，切换项目后验证 |
| 增加设备、端口或参数化生产 | [分拣机](../example/extensions/sorter/README.md)、[地格](../example/extensions/intakes/README.md) | 手动编辑、正反向推荐、自动规划、回写和重新求解使用相同的物理量 |
| 提供地点与物流 | [跨站示例](../example/extensions/se-logistics/README.md) | 保留端口的完整地址，比较全枚举和列生成，验证资源不会跨站抵消 |
| 给规划增加指标或上限 | [线性指标](../example/extensions/README.md)、[工厂分析](factory-analysis.md) | 检查预算绑定的活动、单位和地点，确认收紧预算能改变可行集 |
| 读取已完成方案 | [Lua 检查器](lua-inspectors.md) | 桌面、MCP 和离线命令按同一方案核对统计 |

只加载自己信任的脚本。规则编译或加载时解析声明，计算热路径使用冻结的 Rust 数据。脚本不能凭空获得存档中的星系、势力科技或动态状态。需要这些信息时，显式导入来源并保留无法表达的限制。

应用装配见 [bundle](../crates/metatorio-bundle/src/lib.rs) 和 [Factorio 目录](../crates/metatorio-factorio-catalog/src/lib.rs)。改动 IPC 后重新生成绑定，按[仓库说明](../AGENTS.md)检查。曾用于检验边界的独立游戏、活动交换格式和原生桌面保存在 Git 的 `e7e3d1b3`，不再是产品入口。
