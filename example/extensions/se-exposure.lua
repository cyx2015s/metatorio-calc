-- Inspect the same five purchases as the optional SE indicator. Compare
-- each site separately. The point's item cost does not include soft limits.
local point, api, definition = ...
-- A misplaced location or quality predicate must not broaden the purchase list.
local function record(value, allowed)
    assert(api.kind(value) == "object", "需要指标对象")
    for _, key in ipairs(api.keys(value)) do
        assert(allowed[key], "未知指标字段 " .. key)
    end
end
local function text(value)
    return type(value) == "string" and value:find("%S")
end
record(definition, {version=true, id=true, label=true, unit=true, assumptions=true, terms=true})
assert(definition.version == 1 and definition.unit == "件/s", "需要物品外供指标")
assert(text(definition.id) and definition.id:match("^[^:%s%c]+:[^%s%c]+$") and
       text(definition.label), "需要指标 ID 和显示名")
assert(api.kind(definition.assumptions) == "array", "需要指标假设列表")
for _, note in ipairs(definition.assumptions) do
    assert(type(note) == "string", "指标假设必须为文本")
end
assert(api.kind(definition.terms) == "array" and #definition.terms > 0, "需要非空计量项列表")
local wanted = {}
for _, term in ipairs(definition.terms) do
    record(term, {measure=true, factor=true, location=true})
    assert(term.factor == 1 and (term.location == nil or term.location == api.null),
           "只接受无地点、权重为一的物品项")
    record(term.measure, {supply=true})
    record(term.measure.supply, {Item=true})
    local item = term.measure.supply.Item
    record(item, {id=true, quality=true})
    assert(text(item.id) and text(item.quality), "需要物品 ID 和品质")
    local variants = wanted[item.id] or {}
    assert(not variants[item.quality], "重复物品项")
    variants[item.quality] = {amount=0}
    wanted[item.id] = variants
end

-- The solver already separates addresses. These names are only for display.
local function contract(key)
    return key.namespace .. " · " .. key.id .. " · v" .. key.revision
end
local function address(resource)
    local site, parts = resource.location, {}
    if site == api.null then
        parts[1] = "本厂"
    elseif site.kind == "planet" then
        parts[1] = "星球 " .. site.name
    elseif site.kind == "space" then
        parts[1] = site.orbit and (site.orbit .. " 轨道") or "太空"
    elseif site.kind == "custom" then
        parts[1] = contract(site.id)
    else
        error("无法识别采购地点")
    end
    if site ~= api.null and site.site then parts[2] = site.site end
    for _, value in ipairs(resource.dimensions or {}) do
        parts[#parts + 1] = contract(value.axis) .. "=" .. value.member
    end
    return table.concat(parts, " / ")
end

local total, cost, largest, count, label = 0, 0, 0, 0
for i = 1, point.supply_count do
    local purchase = point.supply(i)
    local flow = purchase.resource.flow
    local item = type(flow) == "table" and flow.Item
    if item and wanted[item.id] and wanted[item.id][item.quality] and purchase.amount > 0 then
        if #(purchase.resource.dimensions or {}) == 0 then
            local plain = wanted[item.id][item.quality]
            plain.amount = plain.amount + purchase.amount
        end
        total = total + purchase.amount
        cost = cost + purchase.cost
        count = count + 1
        if purchase.amount >= largest then
            local name = item.id .. " · " .. item.quality .. " · " .. address(purchase.resource)
            if purchase.amount > largest or name < label then
                label = name
                largest = purchase.amount
            end
        end
    end
end
if count == 0 then return end

api.fact("采购合计", total, definition.unit)
api.fact("实际采购成本", cost, "成本单位")
api.fact("物品与库存地址组合", count, "项")
api.fact("最大单项占比", 100 * (largest / total), "%")
api.note("最大单项为 " .. label .. "。同一物品按地点和通道分开统计。")
api.note("按实际外供量计算，采购成本不含预算罚金。")
-- An unqualified supply term excludes other settlement dimensions.
-- Keep this breakdown separate from exposure across all addresses.
for _, term in ipairs(definition.terms) do
    local item = term.measure.supply.Item
    local plain = wanted[item.id][item.quality].amount
    if plain > 0 then
        api.note(item.id .. " · " .. item.quality .. " · 无附加维度 " .. tostring(plain) .. " " .. definition.unit)
    end
end
