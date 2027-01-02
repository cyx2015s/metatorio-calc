-- Normal capsule navigation is a graph, not a distance threshold. Build it
-- on the complete system *before* hiding undiscovered stops. Otherwise a
-- missing moon would allow a jump over it. Never export a hidden neighbour.
local function navigation(index, stars, visible)
    local routes, gateways = {}, {}
    local function one(a, b)
        if a and b and visible[a] and visible[b] then
            local list = routes[a] or {}
            routes[a] = list
            list[#list+1] = b
        end
    end
    local function both(a, b)
        one(a, b)
        one(b, a)
    end
    for _, star in ipairs(stars) do
        local previous = star.orbit_index
        for _, id in ipairs(star.child_indexes or {}) do
            local body = index[id]
            local outer = body.orbit_index or id
            if body.orbit_index then both(id, body.orbit_index) end
            for _, satellite in ipairs(body.child_indexes or {}) do
                local stop = index[satellite].orbit_index or satellite
                both(satellite, index[satellite].orbit_index)
                both(outer, stop)
                outer = stop
            end
            both(previous, outer)
            previous = outer
        end
        if previous then
            local stop = index[previous]
            local body = stop.type == "orbit" and index[stop.parent_index] or stop
            local depth = body.planet_gravity_well or 0
            if body.type == "planet" then depth = depth - 1 end
            if body.type == "moon" then depth = depth - 0.5 end
            gateways[#gateways+1] = {
                id = previous, pos = star.stellar_position,
                depth = (body.star_gravity_well or 0)*500 + depth*100
            }
        end
    end
    for _, z in pairs(index) do
        if z.type == "asteroid-field" then
            gateways[#gateways+1] = {id = z.index, pos = z.stellar_position, depth = 0}
        end
    end
    for _, z in pairs(index) do
        if z.type == "anomaly" then
            for _, gateway in ipairs(gateways) do one(z.index, gateway.id) end
        end
    end
    -- Only the four cheapest interstellar hops are offered. Origin depth
    -- adds the same offset to every candidate and drops out of this ranking.
    for _, a in ipairs(gateways) do
        if visible[a.id] then
            local choices = {}
            for _, b in ipairs(gateways) do
                if a ~= b then
                    local d = math.sqrt((a.pos.x - b.pos.x)^2 + (a.pos.y - b.pos.y)^2)
                    choices[#choices+1] = {id = b.id, cost = 400*d + b.depth}
                end
            end
            table.sort(choices, function(l,r) return l.cost < r.cost end)
            for i=1, math.min(4, #choices) do one(a.id, choices[i].id) end
        end
    end
    for _, ids in pairs(routes) do table.sort(ids) end
    return routes
end

return navigation
