local line, api = ...
local known = {version=true, mode=true, capacity=true, unit_cost=true}
assert(api.kind(line) == "object", "需要轧机参数对象")
for _, key in ipairs(api.keys(line)) do
    assert(known[key], "未知轧机参数 " .. key)
end
assert(line.version == 1, "需要第 1 版轧机参数")
assert(type(line.capacity) == "number" and line.capacity >= 0, "应力上限须为非负数")
assert(type(line.unit_cost) == "number" and line.unit_cost >= 0, "单台成本须为非负数")

if line.mode == "average" then
    api.model("factory-cost", "approximate", "半周期消耗 16 W，按平均 8 W 计算，未验证瞬时供电。")
else
    assert(line.mode == "exact", "未知驱动模式")
    api.model("factory-cost", "exact", "连续稳态，每台消耗 8 W 和 2 SU，每秒将一份矿轧成一块板。")
end

-- The three port balances remain closed until the host adds transfers.
api.row("ore", "item/s", "=", 0)
api.row("power", "W", "=", 0)
api.row("plate", "item/s", "=", 0)
api.row("stress", "SU", "<=", line.capacity)
api.activity("roll", "machine", line.unit_cost, "ore", -1, "power", -8, "plate", 1, "stress", 2)
