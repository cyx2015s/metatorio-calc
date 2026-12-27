-- From the repository root: lua -E tests/factorio/translations.lua
-- Exercise the real bridge without a game. JSON tokens model value semantics,
-- not the engine's encoding (the Factorio integration tests exercise that).
local mod = "example/extensions/factorio-bridge/metatorio-export_0.1.0/"
package.path = mod .. "?.lua;" .. package.path
local records, writes = {}, {}
local function copy(x)
    if type(x) ~= "table" then return x end
    local out = {}
    for k, v in pairs(x) do out[k] = copy(v) end
    return out
end
function table_size(t)
    local n = 0
    for _ in pairs(t) do n = n + 1 end
    return n
end
helpers = {
    table_to_json = function(value)
        local token = "record-" .. table_size(records)
        if value.save == "huge" then token = token .. string.rep("x", 4 * 1024 * 1024) end
        records[token] = copy(value)
        return token
    end,
    json_to_table = function(token) return copy(assert(records[token])) end,
    write_file = function(path, token, append, index)
        assert(append == false and game.get_player(index).connected)
        local record = assert(records[token])
        local kind = record.providers and "capture" or "profile"
        local tick = record.revision:match("tick=(%d+)")
        assert(path == "metatorio/" .. kind .. "-" .. index .. "-" .. tick .. ".json", path)
        writes[#writes+1] = {player=index, data=record}
    end
}

local players = {}
game = {tick=60, forces={}, get_player=function(index) return players[index] end}
for i = 1, 9 do
    local force = {name="force-" .. i}
    game.forces[force.name] = force
    local player = {index=i, name="player-" .. i, connected=true, locale="zh-CN", force=force, sent={}}
    players[i] = player
    player.print = function() end
    player.request_translations = function(batch)
        local ids = {}
        for k, value in ipairs(batch) do
            if value[1] == "invalid" then error("malformed LocalisedString") end
            -- Different players can interleave. Give them overlapping IDs.
            ids[k] = #player.sent + 1
            player.sent[ids[k]] = value[1]
        end
        return ids
    end
end

local interfaces, captures, requests = {}, 0, 0
remote = {
    interfaces=interfaces,
    add_interface=function(name, methods) interfaces[name] = methods end,
    call=function(name, method, ...) return interfaces[name][method](...) end
}
local function provider(id)
    local methods = {}
    interfaces["metatorio-capture:" .. id] = methods
    methods.capture_v1 = function(req)
        captures = captures + 1
        return {provider=id, force=req.force, tick=req.tick}
    end
    return methods
end
local a, b = provider("a"), provider("b")
provider("legacy")
interfaces["metatorio-profile:a"] = {snapshot_v1=function()
    return {status="exact", selections={{source="a", choice="normal"}}}
end}

local handlers, command, on_load, timer
storage = {}
defines = {events={on_string_translated=1, on_player_left_game=2, on_player_removed=3}}
local function load_bridge()
    command, handlers, timer = {}, {}, nil
    script = {
        active_mods={base="2.1.28", ["metatorio-export"]="0.1.0", a="1", b="1", legacy="1"},
        on_load=function(fn) on_load = fn end,
        on_event=function(event, fn)
            for _, id in ipairs(type(event) == "table" and event or {event}) do handlers[id] = fn end
        end,
        on_nth_tick=function(interval, fn) assert(interval == 60) timer = fn end,
    }
    commands = {add_command=function(key, _, fn) command[key] = fn end}
    package.loaded.translations = nil
    dofile(mod .. "control.lua")
end
local function idle()
    assert(not timer and not next(handlers) and not storage.translations)
end
local base = "0123456789abcdef"
local function capture(i, save)
    command["metatorio-capture"]{player_index=i, parameter=base .. " " .. (save or "lab") .. " legacy b a"}
end
local function result(i, id, value, valid)
    handlers[1]{player_index=i, id=id, tick=game.tick, result=value, translated=valid ~= false}
end
local function reply(i, key, value, valid)
    for id = #players[i].sent, 1, -1 do
        if players[i].sent[id] == key then return result(i, id, value, valid) end
    end
    error("not requested: " .. key)
end
local function last(i)
    local w = writes[#writes]
    assert(w.player == i)
    return w.data.providers
end

load_bridge()
idle()
capture(nil)
assert(#writes == 0)
capture(1)
assert(#writes == 1 and not last(1)[1].labels)
idle()
a.translations_v1 = function(...)
    local payload = ...
    assert(select("#", ...) == 1 and payload.provider == "a")
    requests = requests + 1
    payload.force = "mutation must not change snapshot"
    return {["name/gs"]={"a.name"}, ["detail/gs"]={"a.description"}}
end
b.translations_v1 = function() return {["name/gs"]={"b.name"}} end

-- The public remote interfaces and resolved profile command remain synchronous.
local api = interfaces["metatorio-export"]
local raw = api.collect_capture_v1(base, "lab", "force-1", {"a","b","legacy"})
assert(not records[raw.json].providers[1].labels)
assert(records[api.collect_v1(base, "lab", "force-1", {"a"}).json].selections)
command["metatorio-profile"]{player_index=1, parameter=base .. " lab a"}
assert(not last(1) and #writes == 2 and requests == 0)
idle()

capture(1)
capture(2)
local count = captures
capture(1)
assert(captures == count and #writes == 2 and requests == 2)
reply(2, "b.name", "乙")
reply(2, "b.name", "duplicate")
reply(1, "a.name", "甲")
result(1, 99999, "unrelated")
-- On load Factorio permits handler restoration, but game is unavailable.
local saved = game
game, storage = nil, copy(storage)
load_bridge()
on_load()
game = saved
game.tick = 71
players[1].force = players[2].force
reply(2, "a.description", "unknown key", false)
reply(2, "a.name", "丙")
local p = last(2)
assert(p[1].labels["name/gs"] == "丙" and not p[1].labels["detail/gs"])
assert(p[2].labels["name/gs"] == "乙" and not p[3].labels and timer)
reply(1, "b.name", "   ")
reply(1, "a.description", "说明\n第二行")
p = last(1)
assert(p[1].labels["name/gs"] == "甲" and p[1].labels["detail/gs"] == "说明\n第二行")
assert(not p[2].labels and p[1].payload.force == "force-1" and p[1].payload.tick == 60)
assert(#writes == 4 and captures == count)
players[1].force = game.forces["force-1"]
idle()

game.tick = 120
capture(1)
reply(1, "a.name", "partial")
timer{tick=660}
assert(#writes == 4)
game.tick = 720
timer{tick=game.tick}
assert(#writes == 5 and last(1)[1].labels["name/gs"] == "partial")
idle()
capture(1)
capture(2)
handlers[2]{player_index=1}
result(1, #players[1].sent, "late")
handlers[3]{player_index=2}
idle()
capture(3)
players[3].connected = false
timer{tick=1320}
capture(3)
assert(#writes == 5)
idle()

-- Failed provider, engine error, excessive text and snapshot all degrade to IDs.
a.translations_v1 = function() error("bad provider") end
b.translations_v1 = function() return {test={"invalid"}} end
capture(1)
assert(#writes == 6 and not last(1)[1].labels)
idle()
b.translations_v1 = function() return {test={"valid"}} end
capture(1)
reply(1, "valid", "ok")
assert(not last(1)[1].labels and last(1)[2].labels.test == "ok")
capture(1)
reply(1, "valid", string.rep("x", 16385))
assert(not last(1)[2].labels)
capture(1, "huge")
assert(#writes == 9 and not last(1)[2].labels)
idle()

players[3].connected = true
for i = 1, 9 do capture(i) end
assert(#writes == 10 and not last(9)[2].labels)
for i = 1, 8 do handlers[2]{player_index=i} end
idle()
b.translations_v1 = function()
    local map = {}
    for i = 1, 2050 do map["option/" .. i] = {"name." .. i} end
    return map
end
local before = #players[1].sent
capture(1)
assert(#players[1].sent == before + 2048)
for id = before + 2048, before + 1, -1 do result(1, id, tostring(id)) end
assert(table_size(last(1)[2].labels) == 2048 and #writes == 11)
idle()

-- Do not deliver to a recycled player slot or a stale locale. A reply at the
-- deadline is too late even if the periodic timeout handler has not run.
a.translations_v1 = function() return "invalid map" end
b.translations_v1 = function() return {test={"valid"}} end
capture(4)
players[4].name = "new player"
reply(4, "valid", "stale")
assert(#writes == 11)
capture(4)
players[4].locale = "en"
reply(4, "valid", "stale locale")
assert(#writes == 12 and not last(4)[2].labels)
capture(4)
game.tick = game.tick + 600
reply(4, "valid", "expired")
assert(#writes == 13 and not last(4)[2].labels)
idle()

-- 65 individual values below or at the per-value cap exceed the total by one.
b.translations_v1 = function()
    local map = {}
    for i = 1, 65 do map["key" .. i] = {"item"} end
    return map
end
before = #players[1].sent
capture(1)
for id = before + 1, before + 65 do result(1, id, string.rep("x", 16384)) end
assert(table_size(last(1)[2].labels) == 64 and #writes == 14)
idle()
print("OK: synchronous capture, localized commands, concurrent callbacks, reload, timeout and limits")
