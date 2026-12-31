-- Install just two templates. The project supplies directed pipes and
-- operating temperatures. A change of supplier never changes a process id.
local api = ...
local steam = api.lookup("fluid", "steam")
local water = api.lookup("fluid", "water")
if steam == api.null or water == api.null or steam.heat_capacity <= 0 then
    return api.array()
end
local low = math.max(165, steam.default_temperature)
local high = math.min(500, steam.max_temperature)
if low > high or high <= steam.default_temperature then return api.array() end

local function key(id)
    return {namespace="condenser", revision=1, id=id}
end
local function station(id, title)
    return {id=key(id), class=key("station"), title=title}
end
local function vapor(rate, endpoint)
    return {kind="fluid", name="steam", rate=rate, ["end"]=endpoint,
            temperature=api.array{low, high}, track_temperature=true}
end

local line = key("pipe")
local cold = water.default_temperature
return api.array{
    {inventory={
        places=api.array{station("A", "供汽站"), station("B", "中继站"), station("C", "回收站")},
        relations=api.array{{id=line, title="单向蒸汽管线",
                            from_class=key("station"), to_class=key("station")}},
        dimensions=api.array{{axis=key("circuit"), member="reserve"}}
    }},
    {id="transfer", title="保温输汽", connection=line, base_cost=1,
     ports=api.array{vapor(-1, "host"), vapor(1, "peer")}},
    {id="condense", title="冷凝回收", required_site={kind="custom", id=key("C")}, base_cost=3,
     ports=api.array{
         vapor(-1, "host"),
         {kind="fluid", name="water", temperature=api.array{cold, cold}, rate=1},
         {kind="resource", resource=key("recovered"), rate=steam.heat_capacity,
          per_degree_from=steam.default_temperature}
     }}
}
