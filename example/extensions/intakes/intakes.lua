local api = ...
local modes = api.array()

-- A driven container can compete for a machine slot on the same shore.
-- It has no native pumping speed and no power draw.
local well = api.lookup("entity", "brine-well")
local marsh = api.lookup("tile", "marsh")
if well ~= api.null and well.type == "container" and marsh ~= api.null and marsh.fluid == "brine" then
  modes[#modes + 1] = {
    id="well", title="风力卤水井", machine="brine-well", watts=0, required_tile="marsh",
    ports=api.array{{kind="fluid", name="brine", temperature=api.array{25,25}, rate=12}}
  }
end

if api.lookup("entity", "intake") == api.null then return modes end

-- The filter cuts the attainable throughput in half. The pump still
-- draws its full working load. No list of tiles or fluid grades here.
if api.lookup("item", "sand") ~= api.null then
    modes[#modes + 1] = {
        id="screen", title="细筛抽取", machine="intake", watts=0,
        tile_output={pumping=0.5},
        ports=api.array{{kind="item", name="sand", rate=1}}
    }
end

-- A second operating point uses only ordinary local process ports.
local site = api.lookup("tile", "deepwater")
if site ~= api.null and site.fluid == "water" and api.lookup("item", "pebble") ~= api.null then
    modes[#modes + 1] = {
        id="dredge", title="深水采砾", machine="intake", watts=0, required_tile="deepwater",
        ports=api.array{
            {kind="fluid", name="water", temperature=api.array{15,15}, rate=20},
            {kind="item", name="pebble", rate=1}
        }
    }
end
-- A process on the same pump can also use an actual project connection
-- and keep the grade of a working fluid. Neither the shore, the second
-- station nor the operating temperature is part of the template key.
local steam=api.lookup("fluid","steam")
if steam ~= api.null and steam.default_temperature <= 165 and steam.max_temperature >= 500 then
    local line = {namespace="intakes", revision=1, id="line"}
    modes[#modes + 1] = {
        inventory={relations=api.array{{id=line, title="采集站输汽管线"}}}
    }
    local function port(endpoint, rate)
        return {kind="fluid", name="steam", ["end"]=endpoint, rate=rate,
                temperature=api.array{165,500}, track_temperature=true}
    end
    modes[#modes + 1] = {
        id="vapor-lift", title="联动抽取与输汽", machine="intake", watts=0,
        tile_output={pumping=0.5}, connection=line,
        ports=api.array{port("host",-1),port("peer",1)}
    }
end
return modes
