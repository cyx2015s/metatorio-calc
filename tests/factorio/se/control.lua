-- Isolated, headless scenario. Nothing here is packaged with the companion.
local snapshot = require("__metatorio-se__.snapshot")
local function save(file, value)
    helpers.write_file(file..".json", helpers.table_to_json(value), false)
end

-- The two test containers deliberately share a known channel. Verify that
-- they really share items, then export the connection via the public reader.
local function link(force, ground)
    local zone = remote.call("space-exploration", "get_zone_from_surface_index", {surface_index=ground.index})
    local orbit = remote.call("space-exploration", "zone_get_make_surface", {zone_index=zone.orbit_index})
    local function endpoint(surface)
        local chest = surface.create_entity{name="se-linked-container", position={5,5}, force=force}
        chest.link_id = 263
        return chest
    end
    local a, b = endpoint(ground), endpoint(orbit)
    assert(a.insert{name="iron-plate",count=10} == 10 and b.get_item_count("iron-plate") == 10)
    save("linked",snapshot(force,false))
end

-- Charge the individual devices once, with no grid. A full second of
-- steady use gives the working draw including implicit prototype drain.
script.on_nth_tick(1, function(event)
    if event.tick == 1 then
        local ground, force = game.get_surface(1), game.forces.player
        save("known", snapshot(force, false))
        save("all", snapshot(force, true))
        link(force,ground)
        storage.devices = {}
        for i,name in ipairs({"se-energy-transmitter-emitter", "se-energy-transmitter-injector-reactor"}) do
            local e = ground.create_entity{name=name, position={20*i,25}, force=force}
            e.energy = e.electric_buffer_size
            storage.devices[name] = e
        end
    elseif event.tick == 61 then
        local joules = {}
        for name,e in pairs(storage.devices) do joules[name] = e.electric_buffer_size-e.energy end
        save("beam",joules)
        script.finish_test(true)
    end
end)
