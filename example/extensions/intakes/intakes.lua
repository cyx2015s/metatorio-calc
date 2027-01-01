local api = ...
local modes = api.array()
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
return modes
