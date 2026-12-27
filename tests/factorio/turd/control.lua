-- TEST MOD ONLY. Replace this token in a private copy and benchmark a NEW map.
local base = "LOCAL_DUMP_ID"
if #base ~= 16 or not base:match("^%x+$") then return end

local wiki = "pywiki_turd_page"
local reversal = require("reversal")
local check_blueprints = false -- injected by turd.py only for exported blueprints
local cycles = nil -- optional steady-state run
local cases = {"unresearched", "unselected", "path1", "path2", "path3", "path4",
               "extra-drones", "latent", "reset", "conflict-nc", "conflict-respiratory", "conflict-late"}
local function sorted(map)
    local keys = {}
    for k in pairs(map) do keys[#keys + 1] = k end
    table.sort(keys)
    return keys
end

local function setup()
    -- Py materializes lazy choices when asked for recipe substitutions.
    remote.call("fp-integration-pyalienlife", "recipe_substitutions", game.forces.player.index)
    local upgrades = remote.call(wiki, "get_tech_upgrades")
    local defaults, paths = {}, {{}, {}, {}, {}}
    for master, upgrade in pairs(upgrades) do
        local options = sorted(upgrade.sub_techs)
        -- Avoid simultaneous shared unlocks of alcl3/fungicide with guar's guarpulse.
        if master == "tuuphra-upgrade" then options[1], options[2] = options[2], options[1] end
        for i, option in ipairs(options) do
            if option ~= "extra-drones" then paths[i][master] = option end
            for _, e in ipairs(upgrade.sub_techs[option].effects) do
                if e.type == "recipe-replacement" then
                    defaults[e.old], defaults[e.new] = true, false
                elseif e.type == "unlock-recipe" then
                    defaults[e.recipe] = e.also_unlocked_by_techs == true
                end
            end
        end
    end
    storage.paths, storage.defaults = paths, defaults
    storage.masters, storage.recipes = sorted(upgrades), sorted(defaults)
    for _, name in ipairs(cases) do
        local f = game.create_force(name)
        if name ~= "unresearched" then
            for _, master in ipairs(storage.masters) do f.technologies[master].researched = true end
        end
    end
end

local function click(f, master, choice)
    remote.call(wiki, "new_turd", {
        skip_gui=true, player={force=f, name="test", color={r=1,g=1,b=1}},
        master_tech_name=master, sub_tech_name=choice
    })
end

local function choose()
    for _, name in ipairs(cases) do
        local f = game.forces[name]
        if name ~= "unresearched" then
            -- Supply a controlled baseline, including recipes with independent tech unlocks.
            for recipe, enabled in pairs(storage.defaults) do
                if name == "latent" then enabled = recipe == "full-render-vrauks" end
                if name == "conflict-late" and recipe == "numal" then enabled = false end
                f.recipes[recipe].enabled = enabled
            end
            local path = storage.paths[tonumber(name:match("^path(%d)$"))]
            if path then
                for _, master in ipairs(storage.masters) do
                    if path[master] then click(f, master, path[master]) end
                end
            elseif name == "extra-drones" then
                click(f, "bhoddos-upgrade", "extra-drones")
            elseif name == "latent" then
                click(f, "slaughterhouse-upgrade", "lard-machine")
            elseif name == "reset" then
                click(f, "incubator-upgrade", "gs")
                storage.before_reset = remote.call(wiki, "get_turd_selection", f.index, "incubator-upgrade")
                assert(storage.before_reset == "gs")
            elseif name:match("^conflict%-") then
                if name ~= "conflict-respiratory" then click(f, "numal-upgrade", "nc") end
                click(f, "creature-chamber-upgrade", "respiratory")
                if name == "conflict-respiratory" then click(f, "numal-upgrade", "nc") end
            end
        end
    end
end

local function place()
    local surface = game.surfaces[1]
    local function farm(x, force)
        local entity = assert(surface.create_entity{
            name="fawogae-plantation-mk02", position={x,0}, force=force, raise_built=true
        })
        entity.set_recipe("fawogae-1")
        assert(entity.get_recipe().name == "fawogae-1")
        assert(entity.get_module_inventory().insert{name="fawogae",count=1} == 1)
        return entity
    end
    storage.baseline, storage.acidosis = farm(-12, "unselected"), farm(12, "path1")
    -- Py may destroy the original during the raised event. Inspect the replacement later.
    surface.create_entity{name="generator-1", position={0,0}, force="path1", raise_built=true}
end

local function observe(farm)
    local beacons = {}
    for _, b in pairs(farm.get_beacons() or {}) do
        local inventory = b.get_module_inventory()
        beacons[#beacons + 1] = {name=b.name, module=inventory[1].name, count=inventory[1].count}
    end
    return {speed=farm.crafting_speed, beacons=beacons}
end

-- Read the script flag directly. Lack of power, a recipe or ingredients can
-- also stop production, so entity.status / active would not isolate Py here.
local function signal(receiver)
    if receiver.name == "assembling-machine-1" or receiver.name == "assembling-machine-2"
       or receiver.name == "electric-furnace" or receiver.name == "ground-borer" then
        -- A machine without a beacon effect receiver may expose no list at all.
        -- Count real towers separately so nil cannot masquerade as a failed setup.
        local ok, list = pcall(function() return receiver.get_beacons() end)
        return {
            placed=receiver.surface.count_entities_filtered{
                position=receiver.position, radius=16, name="beacon-AM1-FM1"
            },
            received=ok and (list and #list or "nil") or ("error: " .. tostring(list)),
            disabled=receiver.disabled_by_script
        }
    end
    local towers = {}
    for _, b in pairs(receiver.get_beacons() or {}) do towers[#towers+1] = b.name end
    table.sort(towers)
    return {beacons=towers, disabled=receiver.disabled_by_script}
end

local function place_probes()
    -- The largest tested beacon has a 64-tile range. Use 96-tile spacing
    -- away from the existing force fixtures and verify actual coverage.
    local surface = game.create_surface("turd-probes", {
        width=384, height=384, default_enable_all_autoplace_controls=false
    })
    surface.generate_with_lab_tiles = true
    surface.request_to_generate_chunks({0,0}, 6)
    surface.force_generate_chunk_requests()
    local function build(name, x, y)
        return assert(surface.create_entity{
            name=name, position={x,y}, force="unselected", raise_built=true
        }, name)
    end
    storage.probes = {}
    storage.interference = {future=settings.startup["future-beacons"].value, cases={}}
    for i, probe in ipairs{
        {"same", "beacon-AM1-FM1"}, {"am", "beacon-AM1-FM2"},
        {"fm", "beacon-AM2-FM1"}, {"different", "beacon-AM2-FM2"},
        {"exempt", "beacon-AM1-FM1"}, {"reverse", "beacon-AM1-FM1"},
        {"no-effects", "beacon-AM1-FM1"}, {"empty-effects", "beacon-AM1-FM1"},
        {"default-effects", "beacon-AM1-FM1"}, {"no-slots", "beacon-AM1-FM1"}
    } do
        local key, other = probe[1], probe[2]
        local x, y = ((i-1) % 4 - 1.5) * 96, (math.floor((i-1)/4) - 1) * 96
        local receiver, record = nil, {}
        if key == "exempt" then
            receiver = build("fawogae-plantation-mk01", x, y)
        elseif key == "no-effects" then
            receiver = build("assembling-machine-1", x+0.5, y+0.5)
        elseif key == "empty-effects" then
            receiver = build("assembling-machine-2", x+0.5, y+0.5)
        elseif key == "default-effects" then
            receiver = build("electric-furnace", x+0.5, y+0.5)
        elseif key == "no-slots" then
            receiver = build("ground-borer", x+0.5, y+0.5)
        elseif key ~= "reverse" then
            receiver = build("compost-plant-mk01", x+0.5, y+0.5)
        end
        build("beacon-AM1-FM1", x-10.5, y+0.5)
        if receiver then record.first = signal(receiver) end
        local second = build(other, x+10.5, y+0.5)
        -- Receiver construction and beacon construction use different Py event filters.
        if not receiver then receiver = build("compost-plant-mk01", x+0.5, y+0.5) end
        record.receiver = receiver.name
        local proto = receiver.prototype
        record.effects = proto.allowed_effects
        record.slots = proto.module_inventory_size
        record.receives = proto.effect_receiver and proto.effect_receiver.uses_beacon_effects
        storage.interference.cases[key] = record
        storage.probes[key] = {receiver=receiver, second=second}
    end

    -- Build the same ordinary blueprint for two forces. The raised event may
    -- invalidate the returned ghost, so inspect the world after Py finishes.
    local inventory = game.create_inventory(1)
    local bp = inventory[1]
    bp.set_stack{name="blueprint", count=1}
    assert(bp.valid_for_read)
    bp.set_blueprint_entities{{entity_number=1, name="generator-1", position={0.5,0.5}}}
    for i, force in ipairs{"unselected", "path1"} do
        bp.build_blueprint{surface=surface, force=force, position={(i-1)*96,68},
                           skip_fog_of_war=true, raise_built=true}
    end
    inventory.destroy()
end

local function remove_second()
    for key, pair in pairs(storage.probes) do
        storage.interference.cases[key].both = signal(pair.receiver)
        pair.second.destroy{raise_destroy=true}
    end
end

local function finish()
    local placement = {baseline=observe(storage.baseline), acidosis=observe(storage.acidosis)}
    local generators = game.surfaces[1].find_entities_filtered{force="path1",type="burner-generator"}
    assert(#generators == 1)
    placement.generator = generators[1].name
    for key, pair in pairs(storage.probes) do
        storage.interference.cases[key].after = signal(pair.receiver)
    end
    local ghosts = {}
    for _, force in ipairs{"unselected", "path1"} do
        local names = {}
        for _, ghost in pairs(game.surfaces["turd-probes"].find_entities_filtered{
            type="entity-ghost", force=force
        }) do names[#names + 1] = ghost.ghost_name end
        ghosts[force] = names
    end
    local oracle = {recipes=storage.recipes, cases={}, placement=placement,
                    interference=storage.interference, blueprint_ghosts=ghosts}
    local none = remote.call(wiki, "get_not_selected_constant")
    for _, name in ipairs(cases) do
        local f = game.forces[name]
        local state = {selected={}, researched={}}
        for _, master in ipairs(storage.masters) do
            if f.technologies[master].researched then state.researched[#state.researched + 1] = master end
            local value = remote.call(wiki, "get_turd_selection", f.index, master)
            if value and value ~= none then state.selected[master] = value end
        end
        if name == "reset" then state.before_reset = storage.before_reset end
        local enabled = {}
        for i, recipe in ipairs(storage.recipes) do
            local r = f.recipes[recipe]
            enabled[i] = not r and "-" or r.enabled and "1" or "0"
        end
        state.enabled = table.concat(enabled)
        oracle.cases[name] = state
        local result = remote.call("metatorio-export", "collect_capture_v1", base,
                                   "integration", name, {"metatorio-py-turd"})
        assert(result.json and not result.error, name .. ": " .. tostring(result.error))
        if name == "unselected" then
            -- A headless world has no player translator, but real Lua
            -- remote calls must carry all translation requests losslessly.
            local data = helpers.json_to_table(result.json).providers[1]
            local requests = remote.call("metatorio-capture:metatorio-py-turd",
                                         "translations_v1", data.payload)
            local n = 0
            for _, key in pairs(requests) do
                assert(type(key[1]) == "string" and key[1]:find("^technology%-"))
                n = n + 1
            end
            assert(requests["name/gs"][1] == "technology-name.gs")
            oracle.translations = n
        end
        helpers.write_file("turd/" .. name .. ".json", result.json, false)
    end
    if check_blueprints then
        oracle.blueprints = check_blueprints(game.forces.path1, game.surfaces["turd-probes"], cycles)
    end
    helpers.write_file("turd/oracle.json", helpers.table_to_json(oracle), false)
end

script.on_event(defines.events.on_tick, function(event)
    local tick = event.tick
    if tick == 1 then setup()
    elseif tick == 2 then choose()
    elseif tick == 3 then
        game.forces.reset.technologies["turd-partial-respec-1"].researched = true
        game.forces["conflict-late"].technologies["numal-mk01"].researched = true
        place()
        place_probes()
    elseif tick == 4 then
        remove_second()
    elseif tick == 5 then
        click(game.forces.reset, "incubator-upgrade", "gs")
    elseif tick == 7 then finish() end
    reversal(tick, base, click)
    if cycles and tick > 7 then
        local report = cycles.tick()
        if report then helpers.write_file("turd/cycles.json", helpers.table_to_json(report), false) end
    end
end)
