-- A read-only snapshot of one force. Selecting, resetting and reapplying
-- upgrades are Py operations and must never be triggered by a capture.
local wiki = "pywiki_turd_page"
local fp = "fp-integration-pyalienlife"
local beacon = "hidden-beacon-turd"
local subgroup = "py-alienlife-turd-modules"
local channels = require("channels")

local function id(value, where)
    assert(type(value) == "string" and value ~= "", "invalid Py name in " .. where)
    return value
end

local function names(values, where)
    local result = {}
    for key, value in pairs(values) do result[id(key, where)] = id(value, where) end
    return result
end

local coefficients = {speed=true, productivity=true, consumption=true, pollution=true, quality=true}
local fields = {
    ["module-effects"]=coefficients,
    ["unlock-recipe"]={recipe=true, also_unlocked_by_techs=true},
    ["recipe-replacement"]={old=true, new=true, also_unlocked_by_techs=true},
    ["machine-replacement"]={old=true, new=true}
}

-- Never silently discard a condition added by another mod or a Py patch.
local function check_effect(e, path)
    local allowed = assert(fields[e.type], "unsupported TURD effect " .. path .. ": " .. tostring(e.type))
    for key, value in pairs(e) do
        if key ~= "type" then
            assert(allowed[key], "unsupported " .. e.type .. " field " .. tostring(key) .. " in " .. path)
            if allowed == coefficients then
                assert(type(value) == "number" and math.abs(value) < math.huge,
                       "invalid " .. key .. " in " .. path)
            elseif key == "also_unlocked_by_techs" then
                assert(type(value) == "boolean", "invalid unlock condition " .. path)
            end
        end
    end
end

local function effects(values, where)
    local result = {}
    for key, value in pairs(values) do
        assert(coefficients[key] and type(value) == "number" and math.abs(value) < math.huge,
               "unsupported module effect " .. tostring(key) .. " on " .. where)
        result[key] = value
    end
    return result
end

local function integration(channel, index)
    local data = remote.call(fp, channel, index)
    assert(type(data) == "table" and data.version == 1, "unsupported Py " .. channel .. " version")
    if channel == "machine_effects" then
        local by_machine = {}
        for machine, values in pairs(data.effects) do
            by_machine[id(machine, channel)] = effects(values, machine)
        end
        return {version=1, effects=by_machine}
    end
    return {version=1, substitutions=names(data.substitutions, channel)}
end

-- Mirror Py's create_hidden_beacon and turd_module_effects. Farm buildings
-- have separate tier modules. The authored adjustment is NOT the final bonus.
local function modules(choice, entities, known)
    local generic = choice .. "-module"
    local result = {}
    for entity, tier in pairs(entities) do
        local name = prototypes.item[generic] and generic or generic .. "-mk0" .. tier
        local item = prototypes.item[name]
        if item then
            assert(item.type == "module" and item.subgroup.name == subgroup,
                   "unexpected Py module prototype " .. name)
            known[name] = true
            result[entity] = {name=name, effects=effects(item.module_effects, name)}
        else
            result[entity] = {name=name, missing=true}
        end
    end
    return result
end

local function capture(request)
    assert(game and game.tick == request.tick, "Py capture requires the current game tick")
    local force = assert(game.forces[request.force], "unknown force " .. tostring(request.force))
    local index = force.index
    -- This query asks Py to materialize lazy effect functions before a
    -- definition table crosses the remote interface (which cannot carry code).
    local substitutions = integration("recipe_substitutions", index)
    local upgrades = remote.call(wiki, "get_tech_upgrades")
    local selections = remote.call(wiki, "get_turd_selections", index)
    local unselected = remote.call(wiki, "get_not_selected_constant")
    local result = {
        mods=names(script.active_mods, "active_mods"),
        interference=channels(),
        masters={}, recipes={}, machines={}, hidden_beacon=beacon, turd_modules={},
        unlocked_modules=names(remote.call(wiki, "get_unlocked_modules", index), "unlocked_modules"),
        machine_replacements=names(remote.call(wiki, "get_machine_replacements", index), "machine_replacements"),
        fp={
            recipe_substitutions=substitutions,
            machine_substitutions=integration("machine_substitutions", index),
            machine_effects=integration("machine_effects", index)
        }
    }
    assert(next(upgrades) and type(unselected) == "number", "invalid Py TURD definitions")
    assert(prototypes.entity[beacon] and prototypes.entity[beacon].type == "beacon", "missing " .. beacon)
    for name, item in pairs(prototypes.item) do
        if item.type == "module" and item.subgroup.name == subgroup then result.turd_modules[name] = true end
    end

    local function machine(name)
        result.machines[id(name, "machine")] = prototypes.entity[name] ~= nil
    end
    local function recipe(name)
        id(name, "recipe")
        if result.recipes[name] then return end
        local current = force.recipes[name]
        result.recipes[name] = {exists=current ~= nil, enabled=current and current.enabled or false}
    end
    for master, choice in pairs(selections) do
        assert(upgrades[master], "unknown saved TURD master " .. tostring(master))
        assert(choice == unselected or upgrades[master].sub_techs[choice],
               "unknown saved TURD choice " .. master .. "/" .. tostring(choice))
    end
    for master, upgrade in pairs(upgrades) do
        assert(id(master, "master") == upgrade.master_tech.name, "inconsistent TURD master " .. master)
        local tech, selected = force.technologies[master], selections[master]
        local entry = {
            exists=tech ~= nil, researched=tech and tech.researched or false,
            reported=selected ~= nil, selected=selected ~= unselected and selected or false,
            entities={}, choices={}
        }
        for entity, tier in pairs(upgrade.affected_entities) do
            machine(entity)
            assert(type(tier) == "number" and tier >= 1 and tier % 1 == 0, "invalid Py tier " .. entity)
            entry.entities[entity] = tier
        end
        for choice, sub in pairs(upgrade.sub_techs) do
            local path = master .. "/" .. id(choice, master)
            assert(choice == sub.name, "inconsistent TURD choice " .. path)
            local list, count = {}, 0
            for i, e in pairs(sub.effects) do
                assert(type(i) == "number" and i >= 1 and i % 1 == 0, "invalid effect index " .. path)
                count = count + 1
                check_effect(e, path)
                if e.type == "module-effects" then
                    list[i] = {type=e.type, modules=modules(choice, entry.entities, result.turd_modules)}
                elseif e.type == "unlock-recipe" then
                    recipe(e.recipe)
                    list[i] = {type=e.type, recipe=e.recipe}
                else
                    local remember = e.type == "recipe-replacement" and recipe or machine
                    remember(e.old)
                    remember(e.new)
                    list[i] = {type=e.type, old=e.old, new=e.new}
                end
                list[i].also_unlocked_by_techs = e.also_unlocked_by_techs
            end
            for i = 1, count do assert(list[i], "sparse effects " .. path) end
            entry.choices[choice] = list
        end
        result.masters[master] = entry
    end
    return result
end

-- Sub-upgrades are locale entries, not technology prototypes. Request their
-- labels from the player's game without inventing prototype IDs in the host.
local function translations(payload)
    local result = {}
    for master, tech in pairs(payload.masters) do
        result["name/" .. master] = {"technology-name." .. master}
        for name in pairs(tech.choices) do
            result["name/" .. name] = {"technology-name." .. name}
            result["detail/" .. name] = {"technology-description." .. name}
        end
    end
    return result
end

remote.add_interface("metatorio-capture:metatorio-py-turd", {
    capture_v1=capture, translations_v1=translations
})
