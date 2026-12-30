-- Measure the crafters on a fresh surface, with real fuel or electricity.
-- Feed and empty inventories directly to isolate production from logistics.
local cycles = {}
local warmup = 300

local function unlock(force, recipe, tech_name)
    if recipe.enabled then return end
    -- The offline project assumes ordinary research. Never override a TURD
    -- decision. Only allow the specified technology's own unlock effect.
    local tech = tech_name and force.technologies[tech_name]
    assert(tech, "recipe disabled: " .. recipe.name)
    for _, effect in pairs(tech.prototype.effects) do
        if effect.type == "unlock-recipe" and effect.recipe == recipe.name then
            recipe.enabled = true
            return
        end
    end
    error(tech_name .. " does not unlock " .. recipe.name)
end

local function prepare(force, surface, x, line)
    local recipe = assert(force.recipes[line.recipe], line.recipe)
    local enabled = recipe.enabled
    unlock(force, recipe, line.unlock)
    -- Raise the actual placement event for the ordinary item. Py can
    -- destroy the original entity, so look up the resulting machine.
    local position = {x, 0}
    surface.create_entity{
        name=prototypes.item[line.place].place_result.name, position=position, force=force, raise_built=true
    }
    local machines = surface.find_entities_filtered{
        position=position, radius=1, type="assembling-machine", force=force
    }
    assert(#machines == 1, "expected one machine for " .. line.place)
    local unit = machines[1]
    unit.set_recipe(line.recipe)
    local ingredient, product = recipe.ingredients[1], recipe.products[1]
    assert(#recipe.ingredients == 1 and ingredient.type == "item", "expected one item input")
    assert(#recipe.products == 1 and product.type == "item", "expected one item output")
    local report = {machine=unit.name, ingredient=ingredient.name, product=product.name}
    local job = {
        unit=unit, recipe=recipe, initially_enabled=enabled, duration=line.seconds * 60,
        collected=0, report=report
    }
    local inventory = unit.get_inventory(defines.inventory.crafter_input)
    local n = prototypes.item[ingredient.name].stack_size
    assert(inventory.insert{name=ingredient.name, count=n} == n, "cannot seed " .. ingredient.name)
    if line.fuel then
        assert(unit.get_fuel_inventory().insert{name=line.fuel, count=1} == 1, "cannot seed fuel")
        report.fuel_value = prototypes.item[line.fuel].fuel_value
    else
        job.pole = assert(surface.create_entity{name="substation", position={x+8,0}, force=force})
        local supply = assert(surface.create_entity{
            name="electric-energy-interface", position={x+12,0}, force=force
        })
        supply.power_usage = 0
        supply.power_production = 100000000 / 60
        supply.electric_buffer_size = 100000000
        supply.energy = supply.electric_buffer_size
    end
    return job
end

local function sample(job, observe)
    local unit = job.unit
    local recipe, quality = unit.get_recipe()
    assert(recipe and recipe.name == job.recipe.name and recipe.enabled and not unit.disabled_by_script,
           "inactive recipe: " .. job.recipe.name)
    assert(unit.quality.name == "normal" and quality.name == "normal", "unexpected quality")
    local slots = unit.get_module_inventory()
    assert(not slots or slots.is_empty(), "unexpected player module")
    local state = observe(unit)
    state.tick, state.progress, state.bonus = game.tick, unit.crafting_progress, unit.bonus_progress
    state.productivity, state.consumption = unit.productivity_bonus, unit.consumption_bonus
    local items = unit.force.get_item_production_statistics(unit.surface)
    state.consumed = items.get_output_count{name=job.report.ingredient, quality="normal"}
    state.produced = items.get_input_count{name=job.report.product, quality="normal"}
    state.collected = job.collected
    if job.pole then
        assert(unit.is_connected_to_electric_network(), "no test power")
        -- Electric statistics count consumption on the input side.
        local grid = job.pole.electric_network_statistics
        state.joules = grid.get_input_count{name=unit.name, quality=unit.quality.name}
        state.buffer = unit.energy
    else
        state.fuel = unit.burner.currently_burning.name.name
        state.remaining = unit.burner.remaining_burning_fuel
    end
    return state
end

function cycles.start(force, lines)
    local surface = game.create_surface("turd-cycles", {
        width=192, height=192, default_enable_all_autoplace_controls=false
    })
    surface.generate_with_lab_tiles = true
    surface.request_to_generate_chunks({0,0}, 3)
    surface.force_generate_chunk_requests()
    local run = {tick=game.tick, jobs={}, report={force=force.name, cases={}}}
    for i, line in ipairs(lines) do
        local job = prepare(force, surface, (i-2)*48, line)
        run.jobs[i] = job
        run.report.cases[line.recipe] = job.report
    end
    storage.cycles = run
end

function cycles.tick(observe)
    local run = storage.cycles
    if not run then return end
    local elapsed = game.tick - run.tick
    if elapsed % 30 ~= 0 then return end
    local pending = false
    for _, job in ipairs(run.jobs) do
        if not job.report.after then
            local inventory = job.unit.get_output_inventory()
            job.collected = job.collected + inventory.remove{name=job.report.product, count=100, quality="normal"}
            if elapsed == warmup then job.report.before = sample(job, observe) end
            if elapsed == warmup + job.duration then
                job.report.after = sample(job, observe)
                if not job.initially_enabled then job.recipe.enabled = false end
            else
                pending = true
            end
        end
    end
    if pending then return end
    storage.cycles = nil
    return run.report
end

return cycles
