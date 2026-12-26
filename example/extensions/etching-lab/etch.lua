local order, api = ...
local function check_keys(object, allowed)
    assert(api.kind(object) == "object", "需要对象")
    for _, key in ipairs(api.keys(object)) do
        assert(allowed[key], "不支持原生字段 " .. key)
    end
end
check_keys(order, {schema=true, boards=true, chloride=true, route=true, ["Fe/Cl"]=true})
assert(order.schema == 1, "要求 schema=1")
local bath = order["Fe/Cl"]
check_keys(bath, {throughput=true, supply=true, assay=true, offers=true})
assert(order.boards > 0, "订单必须是正数")
assert(bath.throughput >= 0, "再生容量不能为负")
assert(order.chloride >= 0, "排放限额不能为负")
-- 兼容清单可保留已废弃的选项供用户修复，但它不能推导成自动选择。
if order.route == "retired" then
    api.model("credit/s", "unsupported", "旧工艺已停用，请重新选择可用路线")
    return
end
assert(order.route == "hybrid" or order.route == "dry" or order.route == "etch", "未知路线")
assert(bath.supply == "sealed" or bath.supply == "tank", "未知补液方式")
assert(bath.assay == "ideal" or bath.assay == "batch" or bath.assay == "measured", "未知测定方式")

-- Choice 列表由清单检查。追加报价来自不定长的原生供应商表。
local offers = bath.offers
if offers == nil then offers = {} end
assert(api.kind(offers) == "object", "供应商报价必须是对象")
local suppliers = api.keys(offers)
for _, supplier in ipairs(suppliers) do
    assert(supplier ~= "" and type(offers[supplier]) == "number" and offers[supplier] > 0,
        "报价必须为正数：" .. supplier)
end
if bath.assay == "batch" then
    api.model("credit/s", "unsupported", "未定义首批投料和库存状态，无法模拟分批启停")
    return
end
local recovery = 0.75
if bath.assay == "ideal" then
    recovery = 1
    api.model("credit/s", "approximate", "假设再生剂回收无损且已有循环液，不检查初装")
else
    api.model("credit/s", "exact", "连续稳态。再生率 75%，初始库存充足，氯排放合并计量")
end
api.row("boards", "board/s", "=", order.boards)
api.row("Fe3+/fresh", "mol/s", "=", 0)
api.row("Fe2+/spent", "mol/s", "=", 0)
api.row("regen/capacity", "mol/s", "<=", bath.throughput)
api.row("chloride", "g/s", "<=", order.chloride)
if order.route ~= "dry" then
    api.activity("etch", "board/s", 1, "boards", 1, "Fe3+/fresh", -1, "Fe2+/spent", 1)
end
if order.route ~= "etch" then api.activity("dry", "board/s", 7, "boards", 1) end
if bath.supply == "tank" then
    api.activity("buy", "mol/s", 2, "Fe3+/fresh", 1)
    for _, supplier in ipairs(suppliers) do
        api.activity("contract/" .. supplier, "mol/s", offers[supplier], "Fe3+/fresh", 1)
    end
end
api.activity("regen", "mol/s", 1, "Fe2+/spent", -1, "Fe3+/fresh", recovery,
    "regen/capacity", 1, "chloride", 1)
api.activity("neutralize", "mol/s", 1, "Fe2+/spent", -1, "chloride", 3)

return function(plan)
    local a = plan.amounts
    local bought = a.buy or 0
    for _, supplier in ipairs(suppliers) do
        bought = bought + (a["contract/" .. supplier] or 0)
    end
    return {
        cost=plan.cost,
        wet=a.etch or 0, dry=a.dry or 0, bought=bought,
        recycled=(a.regen or 0) * recovery, neutralized=a.neutralize or 0,
        discharge=plan.totals.chloride,
        remaining=order.chloride - plan.totals.chloride
    }
end
