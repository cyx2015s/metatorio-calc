-- Scheduled one-way service. Prices, temperature limits and throughputs
-- belong to this example. Actual links and liquid grades come from the game.
local api = ...
local function contract(id)
    return {namespace="barge", revision=1, id=id}
end

local places, docks = api.array(), {}
local function wharf(body)
    if docks[body] then return docks[body] end
    local anchor
    if api.lookup("planet", body) ~= api.null then
        anchor = {kind="planet", name=body}
    elseif api.lookup("space-location", body) ~= api.null then
        anchor = {kind="space", orbit=body}
    else
        return nil
    end
    local id = {namespace="barge.wharf", revision=1, id=body}
    places[#places+1] = {id=id, class=contract("wharf"), title=body.." 码头", requires=anchor}
    docks[body] = {kind="custom", id=id}
    return docks[body]
end

local modes = api.array{{inventory={places=places}}}
local tank = api.lookup("entity", "storage-tank")
local function service(link, cargo, degrees, express)
    local from, to = wharf(link.from), wharf(link.to)
    if not from or not to then return end
    local tier = express and "express" or "regular"
    local grade = string.format("%.17g", degrees)
    local rate = express and 12 or 6
    local function port(amount, site)
        return {kind="fluid", name=cargo, temperature=api.array{degrees,degrees},
                rate=amount, location=site}
    end
    local mode = {
        id={line=link.id, from=link.from, to=link.to, fluid=cargo, temperature=degrees, service=tier},
        title="液货驳运", required_site=from,
        facets=api.array{
            {key="line", label="航线", value=link.id, text=link.from.." → "..link.to},
            {key="cargo", label="液货", value=cargo, text=cargo},
            {key="temperature", label="温度", value=grade, text=grade.." ℃"},
            {key="service", label="班次", value=tier, text=express and "加压快船" or "普通驳船"}
        },
        base_cost=link.length / 15000 * (express and 1 or 6),
        ports=api.array{port(-rate),port(rate,to)}
    }
    if express then
        mode.machine, mode.watts = "storage-tank", 0
        mode.ports[3] = {kind="resource", resource=contract("pressurant"), rate=-1}
    end
    modes[#modes+1] = mode
end

-- Filter the roster before pairing it with cargo. A line is not inferred
-- from the existence of two wharves. No implicit return trip is sold.
local lines, short = {}, {}
for _, link in ipairs(api.lookup("catalog", "space-connections")) do
    if link.from ~= link.to and link.length > 0 and link.length <= 100000 then
        lines[#lines+1] = link
        if link.length <= 15000 and tank ~= api.null and tank.type == "storage-tank" then
            short[#short+1] = link
        end
    end
end
for _, fluid in ipairs(api.lookup("catalog", "fluids")) do
    if fluid.auto_barrel and not fluid.parameter and not fluid.hidden then
        for _, t in ipairs(fluid.temperatures) do
            if t >= fluid.default_temperature and t <= fluid.max_temperature and t >= 0 and t <= 100 then
                for _, link in ipairs(lines) do service(link, fluid.id, t, false) end
                if t <= 25 then
                    for _, link in ipairs(short) do service(link, fluid.id, t, true) end
                end
            end
        end
    end
end
return modes
