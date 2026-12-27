-- Calculator-side adapter. A fresh VM receives one force, never a game
-- handle. No array position has semantic meaning in this protocol.
local input, api = ...
local p = input.payload
local keys, array = api.keys, api.array
local masters = p.masters
local none = "@none"
assert(input.version == "0.1.0" and p.mods.pyalienlife == "3.1.9" and p.mods.pycoalprocessing == "3.1.9",
       "只核对过采集器 0.1.0、PyAlienLife 3.1.9 和 PyCoalProcessing 3.1.9，请核对版本")
assert(p.hidden_beacon == "hidden-beacon-turd", "未知的脚本塔")
assert(#keys(masters) > 0, "采集记录中没有升级定义")

local function push(t, v) t[#t+1] = v end

-- Optional strings are presentation data only. Keep the exact game ID
-- visible and searchable even when a translation is missing or ambiguous.
local function translated(key)
    local s = input.labels and input.labels[key]
    if not s then return "" end
    return (s:gsub("%[/?font[^%]]*%]", ""):gsub("%[/?color[^%]]*%]", ""):gsub("%s+", " "))
end

local function title(id)
    local name = translated("name/" .. id)
    return name ~= "" and (name .. " · " .. id) or id
end

local function same_members(left, right)
    for _, k in ipairs(keys(left)) do if not right[k] then return false end end
    for _, k in ipairs(keys(right)) do if not left[k] then return false end end
    return true
end

local function strict(record, allowed, where)
    for _, k in ipairs(keys(record)) do
        assert(allowed[k], where .. " 包含尚未支持的字段 " .. k)
    end
end

local function check_map(actual, expected, where)
    for _, k in ipairs(keys(actual)) do
        if type(actual[k]) == "table" then
            assert(expected[k], where .. " 多出 " .. k)
            check_map(actual[k], expected[k], where .. "/" .. k)
        else
            assert(actual[k] == expected[k], where .. " 与游戏状态不符 " .. k)
        end
    end
    for _, k in ipairs(keys(expected)) do assert(actual[k] ~= nil, where .. " 缺少 " .. k) end
end

local function check_fp(channel, expected, field)
    local answer = p.fp[channel]
    assert(answer.version == 1, "未知 FP 接口版本 " .. channel)
    check_map(answer[field or "substitutions"], expected, channel)
end

-- Py's ordinary transmitters can stop a receiver, even with no modules
-- installed. The script-owned TURD tower occupies no AM/FM channel.
local radio = p.interference
assert(radio and type(radio.separate) == "boolean", "缺少 AM/FM 设定，请重新采集")
local broadcast, towers = {}, {}
for am=1,5 do
    for fm=1,5 do
        local left, right = "AM" .. am, "FM" .. fm
        for _, prefix in ipairs({"beacon-", "diet-beacon-"}) do
            local name = prefix .. left .. "-" .. right
            towers[name] = true
            local channels = array()
            if radio.separate then
                channels[1], channels[2] = left, right
            else
                channels[1] = left .. "-" .. right
            end
            broadcast[name] = channels
        end
    end
end
check_map(radio.towers, towers, "AM/FM 插件塔")
local exempt = keys(radio.exempt)
for _, name in ipairs(exempt) do assert(radio.exempt[name] == true, "无效的频道豁免 " .. name) end
local ignored = keys(radio.ignored)
for _, name in ipairs(ignored) do assert(radio.ignored[name] == true, "无效的插件塔接收状态 " .. name) end

-- Build the complete closed sets, including siblings and still-locked
-- recipes. A second master may want a different replacement of the same
-- recipe, or unlock a recipe that another master already supplies.
local recipes, machines, unlocks = {}, {}, {}
local recipe_names, module_names, machine_names = {}, {}, {}
local function group(groups, e, owner)
    local siblings = groups[e.old] or {}
    assert(not siblings[e.new] and e.old ~= e.new, "重复或循环替换 " .. e.old)
    siblings[e.new] = owner
    groups[e.old] = siblings
end

local function recipe(name)
    local state = p.recipes[name]
    assert(state and state.exists and type(state.enabled) == "boolean", "缺少势力配方 " .. name)
    recipe_names[name] = true
end

local function machine(name)
    assert(p.machines[name] == true, "缺少设备 " .. name)
    machine_names[name] = true
end

local function other_unlock(effect, id)
    assert(effect.also_unlocked_by_techs == nil or type(effect.also_unlocked_by_techs) == "boolean",
        "未知解锁条件 " .. id)
    return effect.also_unlocked_by_techs and "（游戏内重置升级时不撤回授权）" or ""
end

local function describe(tech, id, effect)
    if effect.type == "recipe-replacement" then
        strict(effect, {type=true, old=true, new=true, also_unlocked_by_techs=true}, id)
        recipe(effect.old)
        recipe(effect.new)
        group(recipes, effect, tech)
        return effect.old .. " → " .. effect.new .. other_unlock(effect, id)
    elseif effect.type == "machine-replacement" then
        strict(effect, {type=true, old=true, new=true}, id)
        machine(effect.old)
        machine(effect.new)
        group(machines, effect, {master=tech, choice=id})
        return "设备 " .. effect.old .. " → " .. effect.new
    elseif effect.type == "unlock-recipe" then
        strict(effect, {type=true, recipe=true, also_unlocked_by_techs=true}, id)
        recipe(effect.recipe)
        unlocks[effect.recipe] = true
        return "解锁 " .. effect.recipe .. other_unlock(effect, id)
    elseif effect.type == "module-effects" then
        strict(effect, {type=true, modules=true}, id)
        local lines = {}
        for _, name in ipairs(keys(masters[tech].entities)) do
            local mod = effect.modules[name]
            assert(mod and not mod.missing and p.turd_modules[mod.name], "缺少脚本插件 " .. id .. "/" .. name)
            strict(mod, {name=true, effects=true}, mod.name)
            local tier = masters[tech].entities[name]
            local generic = id .. "-module"
            assert(mod.name == generic or mod.name == generic .. "-mk0" .. tier, "脚本插件层级不符 " .. mod.name)
            module_names[mod.name] = true
            local terms = {}
            for _, key in ipairs(keys(mod.effects)) do
                local label = ({consumption="耗能", speed="速度", productivity="产能", pollution="污染", quality="品质"})[key]
                assert(label and type(mod.effects[key]) == "number", "未知插件效果 " .. key)
                push(terms, label .. string.format("%+.6g%%", 100 * mod.effects[key]))
            end
            push(lines, name .. "  " .. table.concat(terms, "  "))
        end
        assert(#lines > 0 and #lines == #keys(effect.modules), "效果设备集合不符 " .. id)
        return table.concat(lines, "\n")
    end
    error("未知效果 " .. tostring(effect.type))
end

-- Choices belong to this captured force. A planning assumption must be
-- visible and recorded even when the corresponding technology is locked.
local fields = array()
local scope = array()
push(scope, {value="force", label="使用势力中的实际解锁状态",
    detail="只固定 TURD 涉及的配方。改选时保留原配方的解锁进度，仍受工程自己的限制。"})
push(scope, {value="research", label="假设已研究全部升级及其基础配方",
    detail="用于未来规划。只将 TURD 各替换组视为已有基础配方，其他普通科技和原料仍由工程控制。"})
push(fields, {id="@scope", label="研究进度", value="force", options=scope})
local risk = array()
push(risk, {value="strict", label="拒绝未建模的随机事件"})
push(risk, {value="survival", label="仅估算存活设备的稳态产量（近似）",
    detail="忽略 extra-drones 的爆炸、停产与重建。不表示长期有效产能。"})
push(fields, {id="@risk", label="脚本事件", value="strict", options=risk})

local captured = {}
for _, name in ipairs(keys(masters)) do
    local t = masters[name]
    strict(t, {exists=true, researched=true, reported=true, selected=true, entities=true, choices=true}, name)
    assert(t.exists == true and type(t.researched) == "boolean" and type(t.reported) == "boolean",
        "缺少科技 " .. name)
    assert(t.selected == false or (t.reported and t.choices[t.selected]), "未知的存档选择 " .. name)
    assert(#keys(t.choices) > 0, "没有升级选项 " .. name)
    for _, entity in ipairs(keys(t.entities)) do
        local tier = t.entities[entity]
        assert(type(tier) == "number" and tier >= 1 and tier%1 == 0, "无效的设备层级 " .. entity)
        machine(entity)
    end
    local options = array()
    push(options, {value=none, label="未选择"})
    for _, id in ipairs(keys(t.choices)) do
        local lines = {}
        local detail = translated("detail/" .. id)
        if detail ~= "" then push(lines, detail .. "\n") end
        assert(api.kind(t.choices[id]) == "array" and #t.choices[id] > 0, "无效果的升级 " .. id)
        for _, effect in ipairs(t.choices[id]) do
            push(lines, describe(name, id, effect))
        end
        push(options, {value=id, label=title(id), detail=table.concat(lines, "\n")})
    end
    captured[name] = t.selected or none
    push(fields, {id=name, label=title(name), value=captured[name], options=options,
        help=(t.researched and "已研究" or "未研究") .. " · " .. (#options-1) .. " 个选项"})
end
assert(#keys(p.recipes) == #keys(recipe_names), "配方目录不完整")
check_map(p.machines, machine_names, "设备目录")
check_map(p.turd_modules, module_names, "脚本插件目录")

-- A normal radio group cannot encode the order of independent masters.
-- Only expose precedence for groups with genuinely competing owners.
for _, old in ipairs(keys(recipes)) do
    local owners = {}
    for _, alt in ipairs(keys(recipes[old])) do owners[recipes[old][alt]] = true end
    if #keys(owners) > 1 then
        local options = array()
        push(options, {value="@observed", label="沿用采集结果"})
        for _, alt in ipairs(keys(recipes[old])) do
            push(options, {value=alt, label=alt, detail="假设 " .. recipes[old][alt] .. " 的替换先生效"})
        end
        push(fields, {id="@first/" .. old, label=old .. " · 替换顺序", value="@observed", options=options,
            help="只在多个已选升级争用同一已解锁配方时生效。"})
    end
end

-- false is sticky: two possible sources can never become a single owner
-- just because another effect is processed later.
local function claim(owners, target, master)
    if owners[target] == nil then owners[target] = master or false
    elseif owners[target] ~= master then owners[target] = false end
end

local function collect(values)
    local state = {recipes={}, machines={}, unlocks={}, modules={}, generic={}, effects={}, module_owners={}}
    for _, name in ipairs(keys(masters)) do
        local id = values[name]
        if id ~= none then
            for _, e in ipairs(masters[name].choices[id]) do
                if e.type == "recipe-replacement" then
                    local targets = state.recipes[e.old] or {}
                    targets[e.new] = e
                    state.recipes[e.old] = targets
                elseif e.type == "machine-replacement" then
                    assert(not state.machines[e.old], "多个选择争用同一设备 " .. e.old)
                    state.machines[e.old] = e.new
                elseif e.type == "unlock-recipe" then
                    local u = state.unlocks[e.recipe] or {}
                    u.also = u.also or e.also_unlocked_by_techs
                    claim(u, "owner", name)
                    state.unlocks[e.recipe] = u
                elseif e.type == "module-effects" then
                    for _, entity in ipairs(keys(e.modules)) do
                        assert(not state.modules[entity], "多个效果争用同一隐藏塔 " .. entity)
                        state.modules[entity] = e.modules[entity]
                        state.module_owners[entity] = name
                        state.generic[entity] = id .. "-module"
                        state.effects[entity] = e.modules[entity].effects
                    end
                end
            end
        end
    end
    return state
end

local function substitutions(groups, selected)
    local map = {}
    for _, old in ipairs(keys(groups)) do
        local active = selected[old] or old
        if active ~= old then map[old] = active end
        for _, alt in ipairs(keys(groups[old])) do
            if active ~= alt then map[alt] = active end
        end
    end
    return map
end

-- FP reports *one* representative even when every variant is locked, or
-- when a mod also enables an alternative independently. Validate its answer
-- but retain the force's actual enabled set, including those two cases.
local previous = collect(captured)
check_map(p.unlocked_modules, previous.generic, "已授予的插件")
-- Reversing and re-researching a technology in Py 3.1.9 can clear the
-- choice while retaining its actual machine replacements. A new build
-- follows this map, including the old tier. Never infer a selection, its
-- unlocks or its module effects from the existence of the machine alone.
local residual, observed = {}, {}
for _, old in ipairs(keys(previous.machines)) do observed[old] = previous.machines[old] end
for _, old in ipairs(keys(p.machine_replacements)) do
    local new = p.machine_replacements[old]
    if not previous.machines[old] then
        local producer = machines[old] and machines[old][new]
        assert(producer and captured[producer.master] == none and masters[producer.master].reported,
            "在用设备与升级选择不符 " .. old)
        local owner = producer.master
        assert(not residual[owner] or residual[owner] == producer.choice, "设备残留了不同升级 " .. owner)
        residual[owner] = producer.choice
    end
end
for _, owner in ipairs(keys(residual)) do
    for _, e in ipairs(masters[owner].choices[residual[owner]]) do
        if e.type == "machine-replacement" then observed[e.old] = e.new end
    end
end
check_map(p.machine_replacements, observed, "在用设备")
check_fp("machine_substitutions", substitutions(machines, observed))
check_fp("machine_effects", previous.effects, "effects")
local shown = {}
for _, old in ipairs(keys(recipes)) do
    local winner = p.fp.recipe_substitutions.substitutions[old]
    if winner then
        assert(recipes[old][winner] and p.recipes[winner].enabled, "FP 配方与势力矛盾 " .. old)
        shown[old] = winner
    else
        for _, alt in ipairs(keys(recipes[old])) do
            assert(not p.recipes[alt].enabled, "FP 未报告已启用的替代配方 " .. alt)
        end
    end
end
check_fp("recipe_substitutions", substitutions(recipes, shown))

local function emit(map)
    local list = array()
    for _, from in ipairs(keys(map)) do push(list, {from=from, to=map[from]}) end
    return list
end

-- A reversal flag describes Py's click handler. It is not a list of
-- technology effects. Only the original catalog can answer that question.
-- Leaving a recipe alone retains the project's normal technology gate;
-- explicitly disabling it removes it even under "all accessible".
local function ordinary_unlock(name, result, replacement)
    assert(api.lookup, "研究试算需要支持查询原始配方的宿主。")
    local recipe = api.lookup("recipe", name)
    assert(recipe ~= api.null, "找不到升级涉及的原配方 " .. name)
    -- Some alternatives are initially enabled, then disabled by Py itself.
    -- The observed set takes precedence if there is no independent route.
    if replacement and #recipe.technologies == 0 and #recipe.fixed_machines == 0 then return false end
    if recipe.enabled or #recipe.fixed_machines > 0 then
        push(result.blocked, name .. " 存在初始或固定设备授权，无法从未启用的势力状态推断普通研究路径。")
        return false
    end
    for _, tech in ipairs(recipe.technologies) do
        if not tech.enabled or tech.hidden then
            push(result.blocked, name .. " 的研究路径包含隐藏或停用科技 " .. tech.name .. "，需要额外的脚本授权信息。")
            return false
        end
    end
    return #recipe.technologies > 0
end

-- Resolve a group atomically. In particular, NEVER interpret the order of
-- two selected records as their original in-game click/research order.
local function resolve_recipes(values, desired, result, out, owners)
    local plan = values["@scope"] == "research"
    local dormant, ambiguous, ordinary = 0, {}, {}
    for _, old in ipairs(keys(recipes)) do
        local members, enabled = {old}, {}
        if p.recipes[old].enabled then enabled[old] = true end
        for _, alt in ipairs(keys(recipes[old])) do
            push(members, alt)
            if p.recipes[alt].enabled then enabled[alt] = true end
        end
        local before, after = previous.recipes[old] or {}, desired.recipes[old] or {}
        local targets = keys(after)
        local changed = not same_members(before, after)
        local locked = #keys(enabled) == 0
        -- Different options of one master can affect disjoint groups. Undo
        -- only the replacements that have actually been deselected. Keep
        -- independently enabled siblings (e.g. zipir1-pyvoid-hatchery).
        if locked and plan then enabled[old] = true end
        if changed then
            -- Py skips reversal for a replacement also unlocked by tech.
            -- Do not re-enable its original or revoke the force's grant.
            for _, alt in ipairs(keys(before)) do
                if not after[alt] and enabled[alt] and not before[alt].also_unlocked_by_techs then
                    enabled[alt], enabled[old] = nil, true
                end
            end
        end
        local applied
        if #targets > 1 and (plan or not locked) then
            local first = values["@first/" .. old]
            if first ~= "@observed" and after[first] then
                enabled[old] = nil
                for _, alt in ipairs(targets) do
                    if alt ~= first and enabled[alt] and after[alt].also_unlocked_by_techs then
                        push(result.blocked, old .. " 的替代配方 " .. alt ..
                            " 已启用且重置升级时保留授权，指定替换顺序无法确定其停用条件。")
                    end
                    enabled[alt] = nil
                end
                enabled[first] = true
                applied = first
                if not plan then out.choice = "scenario" end
                push(result.notes, old .. " 采用假设的替换顺序，优先使用 " .. first)
            elseif changed or locked then
                push(result.blocked, old .. " 有多条替换，结果取决于选择或研究顺序。请在「" .. old .. " · 替换顺序」选定优先配方。")
            else
                push(ambiguous, old)
            end
        elseif #targets == 1 and (changed or (locked and plan)) and enabled[old] then
            enabled[old], enabled[targets[1]] = nil, true
            if not p.recipes[targets[1]].enabled then applied = targets[1] end
        elseif #targets == 1 and not locked and not enabled[targets[1]] then
            push(result.notes, old .. " 的选择与实际启用配方不同，保留势力状态。")
        end

        -- A compatibility mod may also grant a replacement independently.
        -- It can then coexist with the group winner. Redirecting this name
        -- would make the original technology point to a retired recipe.
        local conditional = {}
        if plan then
            for _, alt in ipairs(keys(recipes[old])) do
                if not enabled[alt] and ordinary_unlock(alt, result, true) then
                    conditional[alt] = true
                    push(ordinary, alt)
                end
            end
        end
        local active = keys(enabled)
        if #active == 1 then
            local current = active[1]
            -- An explicit replacement or the force's sole matching selection.
            -- Never infer the winner of competing selections from FP alone.
            if current == applied or (#targets == 1 and before[current] and after[current] and
                    not after[current].also_unlocked_by_techs) then
                claim(owners, current, recipes[old][current])
            end
            push(out.enabled_recipes, current)
            for _, member in ipairs(members) do
                if current ~= member and not conditional[member] then
                    push(out.recipe_substitutions, {from=member, to=current})
                end
            end
        else
            -- No representative exists for a locked group. If multiple
            -- recipes really are enabled, offer all of them as in the game.
            if #active == 0 then
                dormant = dormant + 1
            else
                push(result.notes, old .. " 同时启用多个配方，按实际状态保留 " .. table.concat(active, "、"))
            end
            for _, member in ipairs(members) do
                if not conditional[member] then
                    push(enabled[member] and out.enabled_recipes or out.disabled_recipes, member)
                end
            end
        end
    end
    if dormant > 0 then
        push(result.notes, dormant .. " 组配方尚未解锁，升级选择不会越过原配方的研究进度。")
    end
    if #ambiguous > 0 then
        push(result.notes, "多个升级争用同一配方，按采集时实际启用状态保留 " .. table.concat(ambiguous, "、"))
    end
    for _, name in ipairs(keys(unlocks)) do
        local enabled = p.recipes[name].enabled
        local before, after = previous.unlocks[name], desired.unlocks[name]
        if after and (not before or plan) then
            enabled = true
        elseif before and not after and not before.also then
            enabled = false
        end
        -- An already-enabled recipe without this selection, a shared
        -- unlock or an ordinary technology can all explain the force bit.
        if enabled and after and after.owner and not after.also and
           (not p.recipes[name].enabled or (before and before.owner == after.owner and
            not before.also and captured[after.owner] == values[after.owner])) then
            claim(owners, name, after.owner)
        end
        if plan and not enabled and ordinary_unlock(name, result, false) then
            push(ordinary, name)
        else
            push(enabled and out.enabled_recipes or out.disabled_recipes, name)
        end
    end
    if #ordinary > 0 then
        push(result.notes, "以下配方仍需工程的普通科技解锁：" .. table.concat(ordinary, "、"))
    end
end

-- Partition only the final rules. All edges to the same target travel with
-- its enablement, including inactive siblings. The generic choices record
-- retains force defaults, reversals, dormant groups and global restrictions.
local function publish(values, desired, result, out, owners)
    local equipment, rows = {}, {}
    for _, old in ipairs(keys(machines)) do
        local target = desired.machines[old] or old
        local effect = machines[old][target]
        claim(equipment, target, effect and values[effect.master] == effect.choice and effect.master)
    end
    local function partition(field, sources, key)
        local entries = out[field]
        out[field] = array()
        for _, entry in ipairs(entries) do
            local master = sources[key and entry[key] or entry]
            local row = out
            if master and master ~= out.source then
                row = rows[master] or {source=master, choice=values[master]}
                rows[master] = row
                row[field] = row[field] or array()
            end
            push(row[field], entry)
        end
    end
    partition("recipe_substitutions", owners, "to")
    partition("enabled_recipes", owners)
    partition("machine_replacements", equipment, "to")
    partition("scripted_beacons", desired.module_owners, "machine")
    push(result.selections, out)
    for _, master in ipairs(keys(rows)) do push(result.selections, rows[master]) end
end

return fields, function(values)
    local result = {notes=array(), blocked=array(), selections=array()}
    local mode = radio.separate and "AM 或 FM 重复" or "AM 和 FM 同时重复"
    push(result.notes, mode .. "时按停机处理。采用 Py 内置的频道豁免名单，游戏接口无法查询其他 Mod 对名单的动态修改。")
    local changed = 0
    for _, name in ipairs(keys(masters)) do
        local selected = values[name]
        if selected ~= captured[name] then
            changed = changed + 1
            if not masters[name].researched and values["@scope"] == "force" then
                push(result.blocked, name .. " 尚未研究。请改用假设研究模式，或恢复该组选择。")
            end
        end
        if captured[name] ~= none and not masters[name].researched then
            push(result.notes, name .. " 当前未研究，势力仍保留 " .. captured[name] .. "。")
        end
        if residual[name] then
            push(result.notes, name .. " 未选，但游戏仍在应用 " .. residual[name] .. " 的设备替换。保留实测设备和配方状态。")
            if selected ~= captured[name] then
                push(result.blocked, name .. " 有残留设备替换，无法推断改选时哪些旧效果会清除。请在存档副本中处理后重新采集。")
            end
        end
        if name == "bhoddos-upgrade" and selected == "extra-drones" then
            if values["@risk"] == "strict" then
                push(result.blocked, "extra-drones 还会触发随机爆炸。要单独估算存活设备，请显式选择近似模式。")
            else
                push(result.notes, "近似 · extra-drones 只计算存活设备的稳态流量。未计爆炸、停产、修复和重建。")
            end
        elseif name == "creature-chamber-upgrade" and selected == "cc" then
            push(result.notes, "cc 计算生产配方，不模拟生物移动、生命、物品标签和挖掘事件。")
        elseif name == "auog-upgrade" and selected == "glowing-mushrooms" then
            push(result.notes, "发电机按新建设备计算。存量发电机可能没有被游戏脚本替换，请在游戏中核查。")
        end
    end

    local plan = values["@scope"] == "research"
    if plan then
        push(result.notes, "假设已研究全部 TURD 及各组的普通基础配方，不会改变游戏存档或工程的其他科技。")
    end
    if changed > 0 then
        push(result.notes, "假设改选 " .. changed .. " 组，不检查游戏内的重置次数，也不写回游戏。")
    end
    local desired = collect(values)
    for _, old in ipairs(keys(observed)) do
        if not previous.machines[old] then desired.machines[old] = observed[old] end
    end
    local out = {
        source="choices", choice=plan and "research" or (changed>0 and "scenario" or "force"),
        enabled_recipes=array(), disabled_recipes=array(), recipe_substitutions=array(),
        machine_replacements=emit(substitutions(machines, desired.machines)),
        reserved_modules=keys(p.turd_modules), reserved_beacons=array(), scripted_beacons=array(),
        beacon_channels={channels=broadcast, exempt=exempt}, disable_beacons=ignored
    }
    local owners = {}
    resolve_recipes(values, desired, result, out, owners)
    push(out.reserved_beacons, p.hidden_beacon)
    for _, entity in ipairs(keys(desired.modules)) do
        local module = desired.modules[entity]
        push(out.scripted_beacons, {machine=entity, module=module.name,
            beacon=p.hidden_beacon, observed=module.effects})
    end
    if #result.blocked == 0 then publish(values, desired, result, out, owners) end
    return result
end
