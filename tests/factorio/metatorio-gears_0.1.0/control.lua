-- Isolated integration test ONLY. Run verify.py on a fresh map.
local base = require("fixture")
local mode
local variants = {"iron-gear-wheel", "metatorio-dense", "metatorio-coarse"}
local providers = {"metatorio-wire", "metatorio-gears"}

remote.add_interface("metatorio-profile:metatorio-gears", {
    snapshot_v1 = function(request)
        assert(request.tick == game.tick and request.base_context == base)
        local recipes = game.forces[request.force].recipes
        local active
        for _, name in ipairs(variants) do
            if recipes[name].enabled then
                if active then return {status = "unsupported", reason = "multiple gear recipes"} end
                active = name
            end
        end
        if not active then return {status = "unsupported", reason = "no enabled gear recipe"} end
        local replacements = {}
        for _, name in ipairs(variants) do
            if name ~= active then
                replacements[#replacements + 1] = {from = name, to = active}
            end
        end
        local selection = {source = "gears:method", choice = active, recipe_replacements = replacements}
        if mode == "conflict" then selection.source = "wire:drawing" end
        if mode == "unknown" then selection.unlock = "steam" end
        if mode == "wrong" then replacements[1].from = active end
        if mode == "gap" then replacements[2], replacements[3] = nil, replacements[2] end
        if mode == "estimated" then return {status = "approximate", reason = "startup inventory"} end
        return {status = "exact", selections = {selection}}
    end
})

local function set_recipe(force, selected)
    for _, name in ipairs(variants) do force.recipes[name].enabled = name == selected end
    force.recipes["copper-cable"].enabled = false
    force.recipes["metatorio-fine-wire"].enabled = true
end

local function query(force, mods)
    return remote.call("metatorio-export", "collect_v1", base, "isolated-test", force.name, mods or providers)
end

local function write(name, response)
    assert(response.json and not response.error, response.error)
    helpers.write_file("metatorio/" .. name .. ".json", response.json, false)
end

script.on_nth_tick(2, function(event)
    if event.tick ~= 2 then return end
    local a, b = game.forces.player, game.create_force("workshop")
    set_recipe(a, "metatorio-dense")
    set_recipe(b, "metatorio-coarse")
    -- The editable bridge and the legacy resolved bridge can coexist.
    -- Each has its own explicit set of expected provider interfaces.
    write("permit", remote.call("metatorio-export", "collect_capture_v1", base,
        "isolated-test", a.name, {"metatorio-permit"}))
    local player = query(a)
    write("player", player)
    write("workshop", query(b))
    assert(query(a, {"metatorio-gears", "metatorio-wire"}).json == player.json)

    -- A single provider's failure must not publish the remaining subset.
    local failures = {}
    local function reject(key, reply, why)
        assert(not reply.json and reply.error and reply.error:find(why, 1, true), tostring(reply.error))
        failures[key] = reply.error
    end
    reject("missing", query(a, {"missing-mod"}), "missing provider")
    reject("duplicate", query(a, {"metatorio-gears", "metatorio-gears"}), "duplicate provider")
    reject("omitted", query(a, {"metatorio-wire"}), "unlisted provider")
    reject("wrong_interface", query(a, {"base"}), "missing snapshot")
    mode = "estimated"
    reject(mode, query(a), "startup inventory")
    mode = "wrong"
    reject(mode, query(a), "disagrees")
    mode = "gap"
    reject(mode, query(a), "gap")
    mode = nil
    set_recipe(b, nil)
    reject("none", query(b), "no enabled")
    b.recipes[variants[1]].enabled = true
    b.recipes[variants[2]].enabled = true
    reject("ambiguous", query(b), "multiple gear")
    b.recipes[variants[1]].enabled = false
    b.recipes["metatorio-fine-wire"].enabled = false
    reject("wire", query(b), "wire choice")
    helpers.write_file("metatorio/rejections.json", helpers.table_to_json(failures), false)

    -- Preserve raw contributions for the calculator's authoritative checks.
    for _, bad in ipairs({"conflict", "unknown"}) do
        mode = bad
        write(bad, query(a))
    end
    mode = nil
    assert(query(a).json == player.json)
end)
