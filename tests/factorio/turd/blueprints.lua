-- Test mod only. The private blueprint_data module returns the manifest
-- as JSON, augmented with each file's blueprint string in row.blueprint.
local manifest = require("blueprint_data")

local function pad(surface, x)
    -- The existing 384 x 384 lab has radio probes through y=96 and the
    -- two comparison ghosts at y=68. Leave all of those untouched.
    local center = {x=x, y=172}
    local area = {{x-32,154},{x+32,190}}
    surface.request_to_generate_chunks(center, 1)
    surface.force_generate_chunk_requests()
    assert(surface.count_entities_filtered{area=area} == 0, "test pad is occupied")
    local tiles = {}
    for dy = 154,189 do
        for dx = x-32,x+31 do
            tiles[#tiles+1] = {name="lab-dark-1", position={dx,dy}}
        end
    end
    surface.set_tiles(tiles, true, false, false, false)
    return center, area
end

local function unlock(force, row, recipe)
    if recipe.enabled then return end
    -- The Rust fixture assumes ordinary technologies available. Never
    -- override a retired recipe or a TURD choice just to make it build.
    local tech = row.unlock_technology and force.technologies[row.unlock_technology]
    assert(tech, "recipe disabled: " .. row.recipe)
    for _, effect in pairs(tech.prototype.effects) do
        if effect.type == "unlock-recipe" and effect.recipe == row.recipe then
            recipe.enabled = true
            return
        end
    end
    error(row.unlock_technology .. " does not unlock " .. row.recipe)
end

local function compare(expected, actual, what)
    for name, amount in pairs(expected) do
        local observed = actual[name]
        assert(observed and math.abs(observed - amount) <= math.abs(amount) * 1e-6,
               what .. " " .. name .. ": expected " .. amount .. ", got " .. tostring(observed))
    end
    for name in pairs(actual) do assert(expected[name], what .. ": unexpected " .. name) end
end

local function inspect(row, entities, stage, result)
    local target
    local counts = {}
    for _, e in pairs(entities) do
        local name = stage == "ghost" and e.ghost_name or e.name
        counts[name] = (counts[name] or 0) + 1
        if name == row.machine then target = e end
    end
    local record = {total=#entities, counts=counts}
    result[stage] = record
    assert(#entities == row.entity_count, stage .. " entity count mismatch")
    compare(row.counts, counts, stage)
    assert(target, stage .. ": missing " .. row.machine)
    -- Factorio may translate the whole blueprint. Compare every entity
    -- relative to the crafter, including inserter and belt directions.
    record.layout = {}
    for _, e in pairs(entities) do
        local name = stage == "ghost" and e.ghost_name or e.name
        local quality = stage == "import" and (e.quality or "normal") or e.quality.name
        local dx, dy = e.position.x - target.position.x, e.position.y - target.position.y
        record.layout[#record.layout+1] = string.format("%s/%s[%g,%g]:%d", name, quality, dx, dy,
                                                        e.direction or defines.direction.north)
    end
    table.sort(record.layout)
    for index, shape in ipairs(record.layout) do
        local expected = result.import.layout[index]
        assert(expected == shape, stage .. ": " .. shape .. " vs " .. tostring(expected))
    end
    if stage == "import" then
        record.recipe = target.recipe
        record.quality = target.quality or "normal"
        record.recipe_quality = target.recipe_quality or "normal"
    else
        local recipe, quality = target.get_recipe()
        record.recipe = recipe and recipe.name
        record.quality = target.quality.name
        record.recipe_quality = quality and quality.name
    end
    assert(record.recipe == row.recipe, stage .. ": recipe " .. tostring(record.recipe))
    assert(record.quality == "normal" and record.recipe_quality == "normal", stage .. ": quality mismatch")
    return target
end

local function utility(unit, expected, stats)
    -- Normal-quality assemblers. Energy usage and drain are joules per
    -- tick. Script effects modify active power, never idle drain.
    local proto = unit.prototype
    local watts = proto.energy_usage * 60 * (1 + stats.consumption)
    if expected.unit == "W" then
        local source = assert(proto.electric_energy_source_prototype)
        assert(expected.name == "electricity")
        stats.watts = watts + source.drain * 60
        compare({electricity=expected.amount}, {electricity=stats.watts}, "W")
    else
        assert(expected.unit == "items/s")
        local burner = assert(proto.burner_prototype)
        local fuel = assert(prototypes.item[expected.name])
        local compatible = false
        for _, category in pairs(fuel.fuel_categories or {}) do
            if burner.fuel_categories[category] then compatible = true end
        end
        assert(compatible and fuel.fuel_value > 0 and not fuel.burnt_result, "invalid test fuel")
        stats.fuel = {[expected.name]=watts / (burner.effectivity * fuel.fuel_value)}
        compare({[expected.name]=expected.amount}, stats.fuel, "fuel/s")
    end
end

local function process(row, unit, result)
    -- Compare effective idle-machine properties, not wall-clock output.
    -- All three pinned recipes have one deterministic item result and no
    -- catalysts, recycling, quality promotion or probabilistic rounding.
    local recipe = unit.get_recipe()
    local cycles = unit.crafting_speed / recipe.energy
    local stats = {
        speed=unit.crafting_speed, productivity=unit.productivity_bonus,
        consumption=unit.consumption_bonus, disabled=unit.disabled_by_script,
        inputs={}, outputs={}, towers={}
    }
    result.process = stats
    assert(not stats.disabled, "disabled by script")
    local slots = unit.get_module_inventory()
    assert(not slots or slots.is_empty(), "unexpected player module")
    for _, b in pairs(unit.get_beacons() or {}) do
        local inv = b.get_module_inventory()
        local m = inv and inv[1]
        local present = m and m.valid_for_read
        stats.towers[#stats.towers+1] = {
            name=b.name, module=present and m.name or "", count=present and m.count or 0
        }
    end
    if row.hidden_beacon then
        local tower = stats.towers[1]
        assert(#stats.towers == 1 and tower.name == row.hidden_beacon
               and tower.module == row.hidden_module and tower.count == 1, "script tower mismatch")
    else
        assert(#stats.towers == 0, "unexpected beacon coverage")
    end
    for _, ingredient in pairs(recipe.ingredients) do
        stats.inputs[ingredient.name] = ingredient.amount * cycles
    end
    for _, product in pairs(recipe.products) do
        stats.outputs[product.name] = product.amount * cycles * (1 + stats.productivity)
    end
    compare(row.expected_inputs, stats.inputs, "input/s")
    compare(row.expected_outputs, stats.outputs, "output/s")
    utility(unit, row.utility, stats)
end

local function build(row, force, surface, i, stack, result)
    local center, area = pad(surface, (i-2)*112)
    local function ghosts()
        return surface.find_entities_filtered{area=area, type="entity-ghost", force=force}
    end
    result.import_code = stack.import_stack(row.blueprint)
    assert(result.import_code == 0 and stack.valid_for_read and stack.is_blueprint, "blueprint import failed")
    inspect(row, stack.get_blueprint_entities(), "import", result)
    stack.build_blueprint{
        surface=surface, force=force, position=center, direction=defines.direction.north,
        build_mode=defines.build_mode.normal, skip_fog_of_war=true, raise_built=true
    }
    -- Py can replace ghosts or invalidate revival handles while handling
    -- the raised event. Read back the actual entities in this isolated pad.
    local pending = ghosts()
    local machine = inspect(row, pending, "ghost", result)
    for _, item in pairs(machine.ghost_prototype.items_to_place_this or {}) do
        if item.name == row.placing_item and item.count == 1 then result.placing_item = item.name end
    end
    assert(result.placing_item, "wrong construction item")
    for _, ghost in pairs(pending) do
        if ghost.valid then ghost.revive{raise_revive=true} end
    end
    assert(#ghosts() == 0, "unrevived ghosts")
    local placed, hidden = {}, 0
    for _, entity in pairs(surface.find_entities_filtered{area=area, force=force}) do
        if entity.name == row.hidden_beacon then hidden = hidden + 1
        else placed[#placed+1] = entity end
    end
    assert(hidden == (row.hidden_beacon and 1 or 0), "script tower count mismatch")
    local unit = inspect(row, placed, "built", result)
    process(row, unit, result)
    return {unit=unit, placed=placed, row=row, initially_enabled=result.initially_enabled}
end

return function(force, surface, cycles)
    assert(surface.name == "turd-probes" and force.name == "path1")
    local rows = assert(helpers.json_to_table(manifest))
    assert(#rows == 3)
    local report, jobs = {passed=true, cases={}}, {}
    for i, row in ipairs(rows) do
        assert(row.force == force.name and not report.cases[row.recipe])
        local recipe = assert(force.recipes[row.recipe], row.recipe)
        local result = {machine=row.machine, initially_enabled=recipe.enabled}
        report.cases[row.recipe] = result
        local inventory = game.create_inventory(1)
        local ok, job = pcall(function()
            unlock(force, row, recipe)
            return build(row, force, surface, i, inventory[1], result)
        end)
        inventory.destroy()
        result.passed = ok
        if ok then jobs[#jobs+1] = job
        else
            report.passed = false
            result.error = tostring(job)
        end
    end
    if cycles and report.passed then
        cycles.start(jobs)
    else
        for name, result in pairs(report.cases) do
            local recipe = force.recipes[name]
            if recipe.enabled ~= result.initially_enabled then recipe.enabled = result.initially_enabled end
        end
    end
    return report
end
