# 生产模型工程包（.mactivity）

要让另一台机器复算，同时保留原生编辑能力，使用生产模型工程包。它是一份 UTF-8 JSON 文件，分别保存原文和完整活动目录。文件里没有供宿主安装的插件、可执行入口、路径、已求得的解或对近似的授权。

| 文件 | 缺少原加载器时能做什么 | 保留什么 |
| --- | --- | --- |
| 游戏自己的输入，如 `order.json` | 保存原文件，等待相应加载器 | 作者定义的全部属性 |
| 通用活动目录 `--freeze` | 预览，确认假设后独立求解，符合要求时还可参与[联合试算](factory-exchange.md) | 已编译的全部净系数、候选、成本、约束、单位和假设 |
| 生产模型工程包 `--pack` | 检查、取回原文、按冻结目录复算 | 同时保留前两项和独立版本标识 |
| Factorio 工程 `.metatorio` | 见[工程文件与恢复](project-files.md) | 项目、工厂、设置及上下文绑定 |

该包只含当前这一个生产文档的已校验版本。安装清单、宿主缓存、撤销栈、未应用的草稿、产线与工厂的端口映射都要单独保存。没有将现有 Factorio 存档迁移到新格式。

## 不安装扩展，直接打开一个工程

[织带订单](../example/extensions/weaving.mactivity)由安装了[独立织带加载器](../crates/metatorio-activity-io/examples/weaving.rs)的另一份程序保存。当前应用没有这个加载器。打开该文件时应报告缺少加载器，仍可取回原文 `ribbon 8`。选择冻结目录复算，1 号织机生产 3 米、2 号生产 5 米，每小时总成本 13。原生编辑要等匹配的加载器恢复后才能进行。

```sh
./target/release/metatorio-headless activities example/extensions/weaving.mactivity --unpack source
./target/release/metatorio-headless activities example/extensions/weaving.mactivity --from-project frozen
```

[版本回归](../crates/metatorio-headless/tests/activities/project.rs)直接读取这份文件。修改格式或指纹算法时，请保留这个旧样本并显式处理版本差异。

## 命令行往返

下例使用 Bash。Windows 也可以在安装 Git 的终端执行。若用 Windows PowerShell 5 处理原生文件，注意它可能在重定向时改变编码或追加换行。要求逐字节恢复时，用保留字节的文件重定向或原生编辑器保存。

```bash
cargo build --release --locked -p metatorio-headless
cli=target/release/metatorio-headless
d=example/extensions/twin-mill
out=$(mktemp -d)
export METATORIO_LUA_ADAPTERS="$PWD/$d/adapter.json"

"$cli" activities "$d/order.json" --loader twin-mill --preview
"$cli" activities "$d/order.json" --loader twin-mill --pack > "$out/line.mactivity"
"$cli" activities "$out/line.mactivity" --unpack recovery
"$cli" activities "$out/line.mactivity" --from-project native --export

unset METATORIO_LUA_ADAPTERS
"$cli" activities "$out/line.mactivity" --unpack source > "$out/native.json"
cmp "$out/native.json" "$d/order.json"
"$cli" activities "$out/line.mactivity" --unpack catalog > "$out/frozen.json"
"$cli" activities "$out/line.mactivity" --from-project frozen --preview
"$cli" activities "$out/line.mactivity" --from-project frozen
```

Web 界面「下载活动目录」与「下载工程包」都由 Rust 按原文和预览版本产生。如果此时编译结果已经改变，操作会失败。请直接保存文件字节，用通用 JSON 库解析后重新输出可能改变 `-0.0` 的符号，导致重放的版本无法对应。已经按冻结模式打开的工程可直接取回检查过的目录或原包。

原生输入可以是加载器定义的 UTF-8 文本。例如[织带订单](../example/extensions/weaving.mactivity)的原文是 `ribbon 8`。Web 在下载原文或原生副本时，若内容满足 JSON 语法则建议 `.json`，否则建议 `.txt`。只为这个名称判断忽略单个前导 BOM。文件名不会保留原路径或任意扩展名。比如只写数字的原生格式也会得到 `.json` 后缀，请按原来的加载器打开。工程包保存和冻结回放都不做这项语法判断。

绑定已核对的预览时，在 `--pack` 后附上 `--expect-revision` 和第一条命令输出的 `revision`。两种求解方式的默认矿磨成本应均为 30。冻结重放不能产生需要原始几何、脚本回调的原生清单。若使用近似档，先看预览，再决定是否传 `--allow-approximate`。解包只输出数据，没有自动执行恢复操作。

## 版本和确认

打开文件首先做只读检查。宿主通过编译内置的通用活动格式，核对完整矩阵的 `revision`，再查询安装状态。这一步不运行文件指名的加载器。只有用户主动选择原生恢复时，才按以下条件执行已安装的适配器。

| `state` | 检查结果 | 可选动作 |
| --- | --- | --- |
| `matching` | 加载器 ID 和声明的实现版本吻合 | 可请求按原生文档重新编译，必须再次核对 `revision` |
| `missing` | 此处没有可查询的适配器 | 取回原文、冻结目录，或安装已有可信版本后再试 |
| `changed` | 同 ID 的适配器版本已变 | 使用冻结目录对照，手动把原稿作为另一份输入迁移 |
| `unpinned` | 适配器或文件没有声明版本 | 可读回原稿、冻结复算。无法确认原生规则相同 |

清单配置损坏时仍可执行 `--unpack source`、`--unpack catalog` 和 `--from-project frozen`，这些路径不读取环境指定的 Lua 文件。仅检查 `--unpack recovery` 时会查询已安装版本。GUI 未能装配加载器时仍可取回原稿、用内置 `catalog` 复算并另存原包。明确选择冻结目录还可以[与已有工厂试算](factory-exchange.md)。加载器发现与原生调用继续报告配置错误。

[文件代码](../crates/metatorio-activity-io/src/project.rs)把三个容易混淆的问题分开处理。

1. `adapter_revision` 标识解释输入、编辑和导出的规则版本。Lua 使用 API 标识、清单和脚本文本，包含空白差异。Rust 加载器通过 `Loader::with_revision` 主动声明版本，修改格式、导出器、编辑器或依赖表时由维护者更新。它不能自动检测漏改的 Rust 声明或未登记的外部数据库。
2. `revision` 标识求解用的模型。它包含假设、单位、顺序、约束类型和右端值、每个活动的 ID、成本和全部合并后的系数。未选中列也参与。不同原文经过同一数学化简可以得到相同值。例如只改矿磨订单的 `notes.owner` 会改变导出结果，但不改变最优配比。
3. `checksum` 把加载器、实现版本、原生输入全文和数学指纹关联在一起。保留传入的 UTF-8 字符串，包括前导 BOM、换行和超过 JavaScript 安全整数的原生数字字面量。编辑器提交参数时可能按自己定义的规则重新编码原生文档，保存的是本次确认的副本。不要先用通用 JSON 树改写原文。

上述标识都用来发现意外变化，**没有认证文件来源或作者的能力**。不可信文件的发送者也可重建检查值。不要因为标识匹配就安装代码。近似授权、预算、活动清单与工厂的关联以及原生导出均不随文件自动生效。

## 维护和反例

- 适配器只需注册自身的版本和先前的加载、编辑、导出逻辑。宿主负责通用的打开、检查、归档、冻结和复算。
- [核心文件测试](../crates/metatorio-activity-io/src/project/tests.rs)刻意改动源文件中无关优化的字段，改动未选中列、单位和假设，检查错误原文及声明版本。相同数学模型允许对应不同原文。
- [独立命令测试](../crates/metatorio-headless/tests/activities/project.rs)覆盖脚本变更、缺失与配置失效。MCP 使用 [pack_activity_project 和 inspect_activity_project](mcp-design.md) 以文本收发，不代用户写磁盘。
- 打包、读取和回传完整目录的开销随所有活动及系数增长。这里还没有大文件流式存储或多个宿主并发写入的合并协议。
