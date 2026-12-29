# Foundry 车间布局插件

在工作区根目录可独立运行以下命令。示例仅装入 Foundry 游戏契约和本插件，无需 Factorio、蓝图桌面界面或 Foundry 的默认导出与定价服务。

```sh
cargo run -p metatorio-foundry-layout --features highs --example blueprint -- games
cargo run -p metatorio-foundry-layout --features highs --example blueprint -- game foundry crates/metatorio-foundry/fixtures/brass-oriented.json --capability blueprint --input '{"allow_approximate":true,"max_width":100}'
cargo test -p metatorio-foundry-layout --features highs
```

`install` 注册 `foundry/blueprint` 命令和 `rows` 排布算法。宿主可以只用 `install_service` 注册命令，再向同一 App 添加自己的算法。已安装 `rows` 时也能追加其他实现并按提供者 ID 选择。命令参数的 JSON Schema 供通用游戏工具表单使用。

```rust
use ecs_app::App;
use metatorio_foundry_layout::{Blueprint, Planner, install_service};
use metatorio_games::Provider;
use std::sync::Arc;

fn install_my_layout(app: &mut App, arrange: Arc<Planner>) {
    install_service(app);
    app.provide::<Provider>(
        Provider::new::<Blueprint>("mine", "我的布局", "按车间约束排布", arrange).preferred(),
    );
}
```

默认命令在文档上执行一次有限 LP，返回求解前提和布局。已有列生成结果时，可直接调用 `from_solution(&allocation.solution(), site, &rows)`。编辑位置后用 `verify(&allocation.solution(), site, grids)` 重新核对。两种接口都复用同一个原生解。算法只提交网格，验收端从原生解还原设备数量、方向、端口、负荷和交付。

## 读取布局

- `grids` 中的 `machine` 指向同名 `mixers` 模板。网格原点在左上，向右和向下为正。第 `(i,j)` 台设备的左上格为 `origin + (i * cell[0], j * cell[1]) + offset`。下标从零起，分别小于 `columns` 和 `rows`。再加端口的 `tile` 或 `exterior` 得到内格或相邻接入格。朝向已计入坐标。
- 进出口两侧各留一整条接入带，设备和接入带均不可重叠。占地与预留格合计分别以十进制字符串返回。宽高以原点为基准，含网格间的空地。场地 `max_width` 与 `max_height` 均可省略。只给高度时沿列填充。放不下说明此次排布失败，其他排法仍可能可行。
- `count = ceil(equivalents)`，每台设备以相同占空比 `utilization` 工作，各装一把工具。`continuous_cost` 是原连续解的成本。每台设备的端口量是非负的每秒速率，按原生输入栈进料，输出在多个出口间平分。燃料独立供应。相同物料和变体的多路原料与燃料只记一次采购。验收按相对误差 `1e-7` 核对交付、采购和运行应力，无绝对流量截断。
- `networks.used` 为按负荷计算的应力，`installed` 为整机同时满载的应力。后者超限会提示，设置 `require_installed_stress` 后会拒绝当前方案。以示例工程每秒 100.1 件为例，连续解的两种机型分别需要 501.5 台和 124.625 台，运行应力为 1000。上取整后满载应力为 1002。改用 503 台和 124 台可提供足够产能，满载应力仅为 999。插件不会自行替换原求解方案。
- 每种机型最多两个网格，验收按网格扫描矩形，时间为 `O(G log G)`，空间为 `O(G)`，不展开单台清单。数量与坐标使用检查溢出的 64 位无符号整数。布局覆盖设备与端口接入格，未验证配线、输送速度或逐刻调度。燃料遵循游戏的稳态平均规则。
