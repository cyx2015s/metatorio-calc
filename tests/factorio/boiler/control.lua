-- No pipes. Reset the separate boxes each tick so neither throttles the result.
-- In-place cases instead heat a known inventory without adding or removing fluid.
local cases = {}
local function sample(kind, temperatures, quality, fluid)
    for _,t in ipairs(temperatures) do
        cases[#cases + 1] = {
            name=kind, start=t, quality=quality or "normal", fluid=fluid or "cold"
        }
    end
end
sample("separate", {15,100,125,200,249,250,300})
sample("separate", {200}, "rare")
sample("ratio", {200})
sample("open", {200})
sample("open", {200}, "rare")
sample("open", {125}, nil, "low")
sample("unfiltered-hot", {200})
sample("unfiltered-hot", {200}, nil, "dilute")
sample("unfiltered-hot", {125}, nil, "low")
sample("unfiltered-dilute", {200})
sample("burner", {15,200})
sample("burner", {200}, "rare")
sample("burner", {200}, "legendary")
sample("separate-limited", {15,99,100,200,201})
sample("inside", {15,490})
sample("inside", {15}, "rare")
sample("inside-limited", {15,30,31,200})
sample("inside-window", {99,100,199,200,201})

local entities = {}
local function fill(b,c)
    local amount = c.inside and 10 or 100
    local n = b.set_fluid(1, {name="lab-"..c.fluid, amount=amount, temperature=c.start})
    assert(n==amount, c.name)
end

script.on_event(defines.events.on_tick, function(e)
    local t = e.tick
    if t == 0 then return end
    if t == 1 then
        local s = game.surfaces[1]
        local tiles = {}
        for y=-24,24 do for x=-24,24 do
            tiles[#tiles+1] = {name="grass-1", position={x,y}}
        end end
        s.set_tiles(tiles)
        for i,c in ipairs(cases) do
            local pos = {-20+(i-1)%7*6, -20+math.floor((i-1)/7)*6}
            local b = s.create_entity{name="lab-"..c.name, position=pos, quality=c.quality, force="player"}
            assert(b and b.valid, c.name)
            if c.name == "burner" then
                assert(b.get_fuel_inventory().insert{name="coal",count=50} == 50)
            end
            c.inside = c.name:find("inside",1,true) ~= nil
            c.steps = {}
            fill(b,c)
            entities[i] = b
        end
        return
    end
    for i,c in ipairs(cases) do
        local b = entities[i]
        if t==2 or t==3 or t==31 or t==201 then
            local a = b.get_fluid(1)
            local out = not c.inside and b.get_fluid(2)
            c.steps[#c.steps+1] = {
                tick=t, status=b.status, tin=a.temperature, amount=a.amount,
                produced=out and out.amount or 0,
                tout=out and out.temperature or nil, product=out and out.name or nil,
                energy=b.burner and b.burner.remaining_burning_fuel
            }
        end
        if not c.inside then
            b.clear_fluid(2)
            fill(b,c)
        end
    end
    if t==201 then helpers.write_file("boiler.json", helpers.table_to_json(cases)) end
end)
