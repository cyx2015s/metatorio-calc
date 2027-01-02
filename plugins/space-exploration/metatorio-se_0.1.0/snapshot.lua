-- Read SE's public, detached export once. Parent links in this interface
-- are indices. Preserve them even when the parent has not been explored.
local navigation = require("__metatorio-se__.links")

local function channels(surface, force)
    if not surface then return end
    local ids, seen = {}, {}
    for _, chest in pairs(surface.find_entities_filtered{name="se-linked-container", force=force}) do
        local id = chest.link_id
        if not seen[id] then
            seen[id] = true
            ids[#ids+1] = id
        end
    end
    table.sort(ids)
    if #ids > 0 then return ids end
end

local function se(method, params)
    return remote.call("space-exploration", method, params)
end

-- Only report enabled resource controls. A principal resource is map
-- decoration on some stops. It is never evidence of a deposit on its own.
local function deposits(z)
    local result, seen = {}, {}
    for key, control in pairs(z.controls or {}) do
        local name = type(key) == "string" and key or key.name
        local resource = prototypes.entity[name]
        if resource and resource.type == "resource" and (control.size or 1) > 0
          and (control.richness or 1) > 0 and (control.frequency or 1) > 0 and not seen[name] then
            result[#result+1] = name
            seen[name] = true
        end
    end
    table.sort(result)
    if #result > 0 then return result end
end

-- SE freezes some orbits at twilight and compensates on the surface.
-- Export effective insolation, not the raw multiplier at that twilight.
local function sunlight(z, body, star)
    if z.type == "anomaly" then return 0 end
    local light = star.type == "star" and 1.6*(body.star_gravity_well or 0)/(star.star_gravity_well+1) or 0
    local attenuated = light * (1 - (body.radius or 0)/100000)
    if z.radius then return z.is_homeworld and 1 or attenuated end
    if body.type == "star" then return 10*light + 0.01 end
    if z.type == "asteroid-belt" then return 2.5*light + 0.01 end
    return 5*attenuated + 0.01
end

return function(force, all)
    local known = se("get_known_zones", {force_name = force.name})
    assert(known, "SE has no discovery record for this force")
    local index, stars, zones, visible = {}, {}, {}, {}
    for _, z in pairs(se("get_zone_index")) do
        index[z.index] = z
        if z.type == "star" then stars[#stars+1] = z end
    end
    local function nearest(pos)
        local closest, distance = nil, math.huge
        for _, star in ipairs(stars) do
            local p = star.stellar_position
            local d = (pos.x - p.x)^2 + (pos.y - p.y)^2
            if d < distance then closest, distance = star.index, d end
        end
        return closest
    end
    for _, z in pairs(index) do
        local orbit = z.type == "orbit"
        local seen = known[z.index] or (orbit and known[z.parent_index])
        if z.type ~= "star" and (all or seen) then
            visible[z.index] = true
            local body = orbit and index[z.parent_index] or z
            local host = body
            while host.parent_index do host = index[host.parent_index] end
            local pos = host.stellar_position
            local gravity = body.planet_gravity_well or 0
            if orbit and body.type ~= "star" then
                gravity = gravity - (body.type == "planet" and 1 or 0.5)
            end
            if z.type == "anomaly" then pos = {x = 0, y = 0} end
            assert(pos, "Zone without coordinates: " .. z.name)
            local surface = z.surface_index and game.get_surface(z.surface_index)
            local water = z.controls and z.controls.water
            zones[#zones+1] = {
                deposits = deposits(z), solar = sunlight(z, body, host),
                day_ticks = z.ticks_per_day, water = not not (z.radius and water and (water.size or 0) > 0),
                id = z.index, name = z.name, kind = z.type, parent = z.parent_index,
                star = host.type == "star" and host.index or nil,
                nearest = z.type == "asteroid-field" and nearest(pos) or nil,
                x = pos.x, y = pos.y, star_well = body.star_gravity_well or 0,
                planet_well = gravity, radius = z.radius, discovered = not not seen,
                surface = surface and surface.index or nil, home = z.is_homeworld or nil,
                resource = z.primary_resource, links = channels(surface, force)
            }
        end
    end
    local hops = navigation(index, stars, visible)
    for _, z in ipairs(zones) do z.jumps = hops[z.id] end
    table.sort(zones, function(a, b) return a.id < b.id end)
    assert(#zones > 0, "No SE zones available for this force")
    local data = {force = force}
    return {
        version = 1, se = script.active_mods["space-exploration"], force = force.name,
        seed = game.get_surface(1).map_gen_settings.seed, tick = game.tick, zones = zones,
        rocket = {
            cargo_loss = se("get_cargo_loss", data),
            survivability_loss = se("get_survivability_loss", data),
            reusability = se("get_reusability", data)
        }
    }
end
