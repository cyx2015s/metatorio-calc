# 废蚀刻液再生与氯排放

这个虚构游戏的插件由独立子代理只看 Lua API 1 文档和命令行帮助编写。复核脚本随后增加了失效选项的修复测试。数据和排放量不用于真实化工设计。

从仓库根目录运行 PowerShell。复核脚本只用 Python 标准库，每次离线请求都显式选择本地清单或移除相关变量。命令不依赖安装的游戏、应用数据和服务器。

```powershell
cargo build --locked --release -p metatorio-headless
$d = Resolve-Path 'example/extensions/etching-lab'
$cli = Resolve-Path 'target/release/metatorio-headless.exe'
python -B "$d/verify.py" --cli $cli
```

## 手算

需求 12 片/s，湿式蚀刻 x 与干式加工 y 每片成本分别为 1 和 7。蚀刻每片消耗 1 mol 新鲜蚀刻液，生成 1 mol 废液。新鲜液可购入，单价 2。每摩尔废液必须再生或中和，处理成本均为 1。再生率为 75%，忽略启动过程，初装充足。两条处理线共享排放上限。

- 设每秒再生 r、每秒中和 n。板材守恒给出 x + y = 12，废液守恒给出 x = r + n。新液购买量为 x − 0.75r。
- 再生塔上限 r ≤ 4。氯排放 r + 3n ≤ 13 g/s。目标为 84 − 4.5r − 3n。每克额度用在再生上节约更多，故先取 r = 4，剩余额度可用 n = 3。
- 因此蚀刻 7、干式 5、购入 4、排放 13，成本 57。强制全湿式时最少排放为 4 + 3 × 8 = 28，不可行。禁购新液时不能凭再生凭空补液，全部干式，成本 84。

| 操作 | 蚀刻 | 干式 | 购入 | 排放 | 最小成本 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 默认 | 7 | 5 | 4 | 13 | 57 |
| 塔容量与排放上限改为 7、19 | 11 | 1 | 5.75 | 19 | 40.5 |
| 禁止购买 | 0 | 12 | 0 | 0 | 84 |
| 禁止购买并接受无损再生近似 | 4 | 8 | 0 | 4 | 64 |
| 追加 128 家高价供应商与 1 家 0.5 的供应商 | 7 | 5 | 4 | 13 | 51 |

最后一项的报价来自脚本临时生成的原生输入 `Fe/Cl.offers`。本次 HiGHS 列生成只提交 134 列中的 6 列，定价 3 轮。提交数受算法实现影响，测试核对完整模型、行值和解。全量和列生成在原生与卸载插件后的冻结目录上分别复算。程序还检查未用报价变动使旧预览失效、批量修改失败不输出半成品、近似重新授权、原文逐字节恢复、缺插件和旧版恢复。

## 手工试用

在独立 PowerShell 会话中接着执行。无损往返以 `verify.py` 直接传输 UTF-8 字节的结果为准。

```powershell
$env:METATORIO_LUA_ADAPTERS = Join-Path $d 'adapter.json'
$env:METATORIO_LUA_INSPECTORS = $null
$src = Join-Path $d 'order.json'
& $cli activities $src --loader etching-lab --fields
& $cli activities $src --loader etching-lab --preview
& $cli activities $src --loader etching-lab --solver highs --export=attached
& $cli activities $src --loader etching-lab --column-generation --export
& $cli activities $src --loader etching-lab --set /Fe~1Cl/throughput=7 --set /chloride=19 |
  & $cli activities - --loader etching-lab --column-generation --export
$frozen = & $cli activities $src --loader etching-lab --freeze
$env:METATORIO_LUA_ADAPTERS = $null
$frozen | & $cli activities - --column-generation
```

## 让同一字段声明适用于任意数量的报价

在上个例子后重新启用适配器。打开 [order-quotes.json](order-quotes.json)，在两套桌面界面中选择「退蚀液闭环」。求解成本为 51，把名称 `a/b~c` 的报价从 0.5 改为 1，成本为 53。相似名称 `a~1b~0c` 的报价应始终为 3。撤销上一步会恢复成本 51。命令行同样可以尝试。

```powershell
$env:METATORIO_LUA_ADAPTERS = Join-Path $d 'adapter.json'
$q = Join-Path $d 'order-quotes.json'
& $cli activities $q --loader etching-lab --fields
& $cli activities $q --loader etching-lab --set '/Fe~1Cl/offers/a~1b~0c=1' |
  & $cli activities - --loader etching-lab --column-generation --export
```

[字段协议](../../../docs/lua-adapters.md)说明如何根据原生键生成同类数值框或选项框。签入的示例清单已经声明 `per_key`。默认订单的 `offers` 是空对象，可以用编辑器以外的工具追加报价。

## 作者应留意的边界

1. 参数清单用 `path`，而 `--fields` 响应里的标识叫 `id`。JSON Pointer 中真实键名里的斜杠要写作 `~1`。清单的 `kind` 用字符串，返回的 `kind` 用对象。
2. 原生输入的 `offers` 是按供应商名称组织的对象。去掉 `per_key` 那条声明后仍可求解，但报价不会出现在字段表中。验证脚本对照两种清单。不能以字段表相同推断模型相同，应核对完整预览和 `revision`。
3. 清单删除旧选项后，`--fields` 仍返回原字符串，选项表不再包含它。用户可以显式改成 `dry`。仅改排放上限、再次选择旧值或直接预览都会被拒绝。脚本末段还测试另一种兼容做法，保留 `retired` 选项并由 Lua 拒绝该工艺。清单变更仍会令旧工程包的原生加载器版本不匹配，需要先解包原文再迁移。
