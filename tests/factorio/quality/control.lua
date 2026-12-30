-- Setting an assembler through Lua does not exercise a player's GUI.
-- The furnace, in contrast, has to select a recipe from its actual input.
local function new_force(name)
    local force = game.create_force(name)
    -- Unlike the initial player force, new forces may start without normal.
    force.unlock_quality("normal")
    return force
end

local function progress(force)
    return {
        technology=force.technologies["quality-module"].researched,
        uncommon=force.is_quality_unlocked("uncommon"),
        rare=force.is_quality_unlocked("rare"),
        roll=prototypes.quality.normal.get_roll_chances(1, force)
    }
end

local function quality_gaps()
    local force = game.forces.player
    local function observe()
        local row = {}
        for _, name in ipairs{"normal", "uncommon", "rare", "epic"} do
            local quality = prototypes.quality[name]
            row[name] = {unlocked=force.is_quality_unlocked(name),
                         up=quality.get_roll_chances(1, force),
                         down=quality.get_roll_chances(-1, force)}
        end
        return row
    end
    for _, name in ipairs{"uncommon", "rare", "epic"} do force.unlock_quality(name) end
    local result = {through_epic=observe()}
    force.lock_quality("uncommon")
    result.without_uncommon = observe()
    force.unlock_quality("uncommon")
    force.lock_quality("rare")
    result.without_rare = observe()
    return result
end

local function place(force, id, recipe, grade, feed, machine_quality)
    local surface = game.surfaces["lab"]
    for _, kind in ipairs{"assembling-machine", "furnace"} do
        local i = #storage.rows
        local machine = assert(surface.create_entity{
            name=(id == "roll" and "lab-roll" or recipe).."-"..kind,
            force=force, quality=machine_quality or "normal",
            position={i%8*6-20.5, math.floor(i/8)*6-20.5}
        })
        assert(force.recipes[recipe].enabled)
        local row = {id=id, recipe=recipe, force=force.name, kind=kind, machine=machine.quality.name,
                     can_set=prototypes.recipe[recipe].can_set_quality, feed=feed}
        if kind == "assembling-machine" then
            row.requested = grade
            machine.set_recipe(recipe, grade)
        end
        table.insert(storage.rows, {machine=machine, row=row})
    end
end

local function setup()
    local surface = game.create_surface("lab", {width=128, height=128, default_enable_all_autoplace_controls=false})
    surface.generate_with_lab_tiles = true
    surface.request_to_generate_chunks({0,0}, 2)
    surface.force_generate_chunk_requests()
    storage.rows = {}
    storage.out = {mods=script.active_mods, forces={}, results={}, gaps=quality_gaps(), selectable={}}
    for _, id in ipairs{"parameter-0", "sulfur", "lab-shift-0", "lab-shift-1", "lab-min",
                        "lab-max", "lab-bottom", "lab-top", "lab-range", "lab-mixed"} do
        storage.out.selectable[id] = prototypes.recipe[id].can_set_quality
    end
    for _, id in ipairs{"fresh", "studied"} do
        local force = new_force(id)
        if id == "studied" then force.technologies["quality-module"].researched = true end
        storage.out.forces[id] = progress(force)
        place(force, "plain", "iron-plate", "normal", "normal")
        place(force, "roll", "iron-plate", "normal", "normal")
        place(force, "rare", "iron-plate", "rare", "rare")
        place(force, "device", "iron-plate", "normal", "normal", "rare")
        place(force, "normal-only", "lab-normal", "normal", "normal")
        place(force, "forced", "lab-normal", "rare", "rare")
        place(force, "fixed", "lab-fixed", "normal", "rare")
        place(force, "override", "lab-select", "rare", "rare")
    end

    -- Lock a grade *after* configuring an assembler. Feed it and a newly
    -- configured one after the change. A furnace only sees the actual ore.
    local revoked = new_force("revoked")
    revoked.technologies["quality-module"].researched = true
    assert(revoked.is_quality_unlocked("rare"))
    place(revoked, "retained", "iron-plate", "rare", "rare")
    revoked.lock_quality("rare")
    storage.out.forces.revoked = progress(revoked)
    place(revoked, "rare", "iron-plate", "rare", "rare")
    place(revoked, "roll", "iron-plate", "normal", "normal")
    for _, trial in ipairs(storage.rows) do
        local input = trial.machine.get_inventory(defines.inventory.crafter_input)
        trial.row.inserted = input.insert{name="iron-ore", quality=trial.row.feed, count=1}
    end
end

script.on_event(defines.events.on_tick, function(event)
    if event.tick == 1 then setup() end
    if event.tick == 10 then
        for _, trial in ipairs(storage.rows) do
            local recipe, quality = trial.machine.get_recipe()
            if recipe then
                trial.row.selected = recipe.name
                trial.row.grade = quality.name
                trial.row.nominal_input = recipe.prototype.get_ingredient_quality(1, quality).name
                trial.row.nominal_output = recipe.prototype.get_product_quality(1, quality).name
                if trial.machine.result_quality then trial.row.chosen = trial.machine.result_quality.name end
            end
        end
    elseif event.tick == 100 then
        for _, trial in ipairs(storage.rows) do
            local m, r = trial.machine, trial.row
            r.finished = m.products_finished
            r.outputs = m.get_output_inventory().get_contents()
            table.insert(storage.out.results, r)
        end
        helpers.write_file("quality.json", helpers.table_to_json(storage.out), false)
    end
end)
