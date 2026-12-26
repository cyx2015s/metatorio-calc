-- The host passes data, never Lua source from the opened order.
local p, api = ...
local function record(value, allowed)
    assert(api.kind(value) == "object", "需要对象")
    for _, key in ipairs(api.keys(value)) do
        assert(allowed[key], "未知规则字段 " .. key)
    end
end
local function number(x, zero)
    assert(type(x) == "number" and (x > 0 or (zero and x == 0)), "数值须为正或允许的零")
    return x
end
local function item(id)
    assert(type(id) == "string" and #id > 0, "缺少物品 ID")
    return "item/" .. id
end

record(p, {schema=true, ticks_per_second=true, ore=true, target=true, water_mB_s=true,
           treatment=true, grids=true, mills=true, notes=true})
assert(p.schema == 1, "需要第 1 版订单")
record(p.target, {item=true, per_second=true})
record(p.grids, {red=true, blue=true})
record(p.mills, {dry=true, wet=true})
local ticks = number(p.ticks_per_second)
local ore, dust = item(p.ore), item(p.target.item)
local mode = p.treatment
if mode == "batch" then
    api.model("点", "unsupported", "本模型不能验证分批启动的时序或初始库存。")
    return
elseif mode == "recover" then
    api.model("点", "approximate", "按平均值回收一半耗水，忽略过滤周期和储罐容量。")
else
    assert(mode == "once" or mode == "dry-only", "未知工艺")
    api.model("点", "exact", "稳态连续模型，每个周期将一份矿石磨成一份铁粉。")
end

api.row(ore, "份/s", "=", 0)
api.row(dust, "份/s", "=", number(p.target.per_second))
api.row("water", "mB/s", "<=", number(p.water_mB_s, true))
for _, id in ipairs({"red", "blue"}) do
    api.row("grid/" .. id, "FE/t", "<=", number(p.grids[id], true))
end
api.activity("quarry", "份/s", 1, ore, 1)

for _, id in ipairs({"dry", "wet"}) do
    local m = p.mills[id]
    record(m, {grid=true, ticks=true, FE_t=true, mB=true, cost=true})
    assert(p.grids[m.grid], "设备没有接入已知电网")
    local rate = ticks / number(m.ticks)
    local water = rate * number(m.mB, true)
    local power = number(m.FE_t)
    local price = number(m.cost)
    if mode ~= "dry-only" or id == "dry" then
        -- Two contributions to a single row. Rust aggregates both for
        -- preview, feasibility, pricing, full LP and the final report.
        local refund = mode == "recover" and water / 2 or 0
        api.activity(id, "台", price, ore, -rate, dust, rate,
                     "grid/" .. m.grid, power, "water", water, "water", -refund)
    end
end

-- Optional. Only called after a successful solve and a request to export.
return function(plan)
    local machines = api.array()
    for _, id in ipairs({"dry", "wet"}) do
        if plan.amounts[id] then
            machines[#machines + 1] = {
                variant = id, grid = p.mills[id].grid,
                equivalent = plan.amounts[id], ticks = p.mills[id].ticks
            }
        end
    end
    return {
        schema = 1, item = p.target.item, ore = p.ore, treatment = mode,
        machines = machines, water_mB_s = plan.totals.water, points = plan.cost,
        method = plan.method, notes = p.notes
    }
end
