-- A synchronous, opt-in snapshot. Installing the bridge never changes a
-- force or loads any code from a project. Providers own the game semantics.
local profile_prefix = "metatorio-profile:"
local capture_prefix = "metatorio-capture:"
local translations = require("translations")

local function text(value)
    return type(value) == "string" and value:find("%S") and not value:find("%c")
end

local function length(t, what)
    assert(type(t) == "table", what .. " must be a list")
    local count = 0
    for k in pairs(t) do
        assert(type(k) == "number" and k >= 1 and k % 1 == 0, what .. " must be a list")
        count = count + 1
    end
    for i = 1, count do assert(t[i] ~= nil, "gap in " .. what) end
    return count
end

-- Fail before encoding an ambiguous choice. The calculator also checks
-- the target prototypes, conflicts and supported fields against the dump.
local function append(result, response, id, force)
    assert(type(response) == "table", id .. " returned no profile")
    assert(response.status == "exact", id .. ": " .. tostring(response.reason or "incomplete profile"))
    for key in pairs(response) do
        assert(key == "status" or key == "selections", id .. ": unexpected field " .. tostring(key))
    end
    local n = length(response.selections, id .. ".selections")
    assert(n > 0, id .. " has no resolved choices")
    for i = 1, n do
        local selection = response.selections[i]
        assert(type(selection) == "table", "invalid selection for " .. id)
        if selection.recipe_replacements ~= nil then
            local list = selection.recipe_replacements
            for j = 1, length(list, "recipe_replacements") do
                local old, new = force.recipes[list[j].from], force.recipes[list[j].to]
                assert(old and new and not old.enabled and new.enabled,
                       id .. ": replacement disagrees with enabled recipes for " .. force.name)
            end
        end
        result[#result + 1] = selection
    end
end

local function retained(src, dst)
    if type(src) ~= "table" then
        assert(src == dst, "profile cannot be encoded without loss")
        return
    end
    assert(type(dst) == "table", "invalid JSON record")
    for k, v in pairs(src) do retained(v, dst[k]) end
end

local function snapshot(prefix, method, base, save, name, providers)
    assert(text(base) and #base == 16 and base:match("^%x+$"), "expected a 16-digit dump ID")
    assert(text(save) and text(name), "missing save or force")
    local force = game.forces[name]
    assert(force, "unknown force " .. name)
    local n = length(providers, "providers")
    assert(n > 0, "name each expected provider mod")
    local expected, interfaces, ids = {}, remote.interfaces, {}
    for i = 1, n do
        local id = providers[i]
        assert(text(id) and script.active_mods[id], "missing provider mod " .. tostring(id))
        assert(not expected[id], "duplicate provider " .. id)
        local interface = interfaces[prefix .. id]
        assert(interface and interface[method], "missing " .. method .. " for " .. id)
        expected[id], ids[i] = true, id
    end
    for key in pairs(interfaces) do
        if key:sub(1, #prefix) == prefix then
            assert(expected[key:sub(#prefix + 1)], "unlisted provider " .. key)
        end
    end
    table.sort(ids)
    local tick = game.tick
    local revisions = {"base@" .. script.active_mods.base, "tick=" .. tick,
                       "metatorio-export@" .. script.active_mods["metatorio-export"]}
    local profile = {version = 1, base_context = base:lower(), save = save, force = name}
    if prefix == profile_prefix then profile.selections = {} else profile.providers = {} end
    for _, id in ipairs(ids) do
        revisions[#revisions + 1] = id .. "@" .. script.active_mods[id]
        local reply = remote.call(prefix .. id, method, {
            force = name, tick = tick, save = save, base_context = profile.base_context
        })
        if profile.selections then
            append(profile.selections, reply, id, force)
        else
            -- Data only. The host independently chooses which compilers
            -- it trusts. A capture cannot supply a script or a file path.
            assert(type(reply) == "table" and next(reply), id .. ": empty capture")
            profile.providers[#profile.providers + 1] = {
                id = id, version = script.active_mods[id], payload = reply
            }
        end
    end
    profile.revision = table.concat(revisions, " ")
    local json = helpers.table_to_json(profile)
    retained(profile, helpers.json_to_table(json))
    return json
end

local function collect(...)
    local ok, result = pcall(snapshot, ...)
    if ok then return {json = result} end
    return {error = tostring(result)}
end

local function resolved(...)
    return collect(profile_prefix, "snapshot_v1", ...)
end

local function captured(...)
    return collect(capture_prefix, "capture_v1", ...)
end

remote.add_interface("metatorio-export", {collect_v1 = resolved, collect_capture_v1 = captured})

-- Only the local player issuing this command receives a file. No arbitrary
-- destination, server-side request or automatic per-tick publication.
local function export(event, method, kind)
    local player = event.player_index and game.get_player(event.player_index)
    if not player or not player.connected then return end
    if kind == "capture" and translations.busy(player.index) then
        player.print("Metatorio: a capture is already being translated.")
        return
    end
    local args = {}
    for word in (event.parameter or ""):gmatch("%S+") do args[#args + 1] = word end
    local base, save = table.remove(args, 1), table.remove(args, 1)
    local result = method(base, save, player.force.name, args)
    if result.error then player.print("Metatorio: " .. result.error) return end
    local path = "metatorio/" .. kind .. "-" .. player.index .. "-" .. game.tick .. ".json"
    translations.export(player, path, result.json, kind == "capture" and capture_prefix or nil)
end
local usage = "<dump-id> <save-id> <mod1> [mod2 ...]"
commands.add_command("metatorio-profile", usage, function(event) export(event, resolved, "profile") end)
commands.add_command("metatorio-capture", usage, function(event) export(event, captured, "capture") end)
