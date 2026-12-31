-- A steady-state illustration, not rates measured in Space Exploration.
local api = ...
if api.lookup("item", "se-cargo") == api.null then return api.array() end

local function contract(id)
    return {namespace="se-logistics", id=id, revision=1}
end

local function station(id)
    return {kind="custom", id=contract(id)}
end

local function lane(name)
    return {axis=contract("channel"), member=name}
end

-- A warehouse can trade directly even in an installation without terminals.
local depot = {inventory={
    sites=api.array{contract("depot")},
    dimensions=api.array{lane("north"), lane("south")}
}}
if api.lookup("entity", "se-terminal") == api.null then return api.array{depot} end

local function cargo(rate, station_id, channel)
    local port = {kind="item", name="se-cargo", rate=rate}
    if station_id then port.location = station(station_id) end
    if channel then
        port.dimensions = api.array{lane(channel)}
    end
    return port
end

local function dispatch(id, title, load)
    return {
        id=id, title=title, machine="se-terminal", watts=0,
        required_site=station("orbit"),
        ports=api.array{
            cargo(-10 * load, "orbit"),
            cargo(6 * load, "depot", "north"),
            cargo(4 * load, "depot", "south")
        }
    }
end

return api.array{
    depot,
    {
        id="launch", title="地面发往轨道", machine="se-terminal", watts=0,
        required_site=station("ground"),
        -- An omitted location means the terminal's own inventory.
        ports=api.array{cargo(-10), cargo(10, "orbit")}
    },
    dispatch("dispatch-half", "轨道分发（半速）", 0.5),
    dispatch("dispatch", "轨道分发（全速）", 1)
}
