-- The mod drives a passive basket next to a body of water. Reachable
-- terrain depends on the project, so leave that test to the planner.
local api = ...
local modes = api.array()
local basket = api.lookup("entity", "shore-basket")
if basket == api.null then return modes end
assert(basket.type == "container", "沿岸收集器应为脚本驱动的容器")

local function item(name, rate)
    return {kind="item", name=name, rate=rate}
end

local function gear(tile, id, name, ports)
    local site = api.lookup("tile", tile)
    if site == api.null or site.fluid ~= "water" then return end
    modes[#modes + 1] = {
        id=id, title="沿岸收集", machine="shore-basket", watts=0,
        required_tile=tile,
        facets=api.array{{key="gear", label="网具", value=id, text=name}},
        ports=ports
    }
end

-- Both tiles contain water. Neither the input nor the output is water.
gear("water", "rake", "采藻耙", api.array{item("algae", 2)})
gear("water", "trap", "鱼笼", api.array{item("algae", -1), item("raw-fish", 3)})
gear("deepwater", "dredge", "采珠网", api.array{item("pearl", 1)})
return modes
