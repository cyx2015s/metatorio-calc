-- Optional presentation data for player commands only. Keep the exact snapshot
-- until delivery, never revisit a provider's force or capture after this tick.
local M = {}
local events = defines.events
local max_players, max_requests = 8, 2048
local max_snapshot, max_labels, max_label = 4 * 1024 * 1024, 1024 * 1024, 16384

local function write(player, path, json)
    helpers.write_file(path, json, false, player.index)
    player.print("Metatorio: script-output/" .. path)
end

local function labelled(job)
    local snapshot = helpers.json_to_table(job.json)
    for i, labels in pairs(job.labels) do snapshot.providers[i].labels = labels end
    return helpers.table_to_json(snapshot)
end

local listen
local function finish(index, cancel)
    local jobs = storage.translations
    local job = jobs and jobs[index]
    if not job then return end
    jobs[index] = nil
    if not next(jobs) then
        storage.translations = nil
        listen(false)
    end
    if cancel then return end
    local player = game.get_player(index)
    if not player or not player.connected or player.name ~= job.owner then return end
    if next(job.labels) and player.locale == job.locale then
        local ok, json = pcall(labelled, job)
        if ok and json then return write(player, job.path, json) end
    end
    write(player, job.path, job.json)
end

local function translated(event)
    local jobs = storage.translations
    local job = jobs and jobs[event.player_index]
    local key = job and job.waiting[event.id]
    if not key then return end
    if event.tick >= job.deadline then return finish(event.player_index) end
    job.waiting[event.id] = nil
    job.left = job.left - 1
    local value = event.result
    if event.translated and #value <= max_label and #value <= job.space and value:find("%S") then
        job.labels[key.provider] = job.labels[key.provider] or {}
        job.labels[key.provider][key.name] = value
        job.space = job.space - #value
    end
    if job.left == 0 then finish(event.player_index) end
end

local function expire(event)
    for index, job in pairs(storage.translations) do
        if event.tick >= job.deadline then finish(index) end
    end
end

local function cancel(event) finish(event.player_index, true) end

-- Conditional handlers must be restored on load, including multiplayer joins.
listen = function(active)
    script.on_event(events.on_string_translated, active and translated or nil)
    script.on_event({events.on_player_left_game, events.on_player_removed}, active and cancel or nil)
    script.on_nth_tick(60, active and expire or nil)
end
script.on_load(function() if storage.translations then listen(true) end end)

local function request(player, job, i, name, payload)
    local map = remote.call(name, "translations_v1", payload)
    local strings, keys = {}, {}
    for key, value in pairs(map) do
        if job.budget == 0 then break end
        job.budget = job.budget - 1
        if type(key) == "string" and #key <= 256 and key:find("%S") and not key:find("%c") then
            keys[#keys + 1], strings[#strings + 1] = key, value
        end
    end
    if #keys == 0 then return end
    local ids = player.request_translations(strings)
    if #ids ~= #keys then return end
    for n, id in ipairs(ids) do
        job.waiting[id] = {provider = i, name = keys[n]}
        job.left = job.left + 1
    end
end

function M.busy(index)
    return storage.translations and storage.translations[index] ~= nil
end

function M.export(player, path, json, prefix)
    local jobs = storage.translations
    if not prefix or #json > max_snapshot or (jobs and table_size(jobs) >= max_players) then
        return write(player, path, json)
    end
    local job = {json = json, owner = player.name, locale = player.locale, path = path,
                 deadline = game.tick + 600, waiting = {}, left = 0, budget = max_requests,
                 space = max_labels, labels = {}}
    local interfaces = remote.interfaces
    for i, provider in ipairs(helpers.json_to_table(json).providers) do
        if job.budget == 0 then break end
        local name = prefix .. provider.id
        if interfaces[name] and interfaces[name].translations_v1 then
            -- A bad optional provider or invalid LocalisedString must not
            -- suppress another provider's translations or the capture itself.
            pcall(request, player, job, i, name, provider.payload)
        end
    end
    if job.left == 0 then return write(player, path, json) end
    if not jobs then
        jobs = {}
        storage.translations = jobs
        listen(true)
    end
    jobs[player.index] = job
    player.print("Metatorio: translating capture...")
end

return M
