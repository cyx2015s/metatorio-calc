-- Optional, isolated test after blueprints.lua. The crafters run on real
-- power/fuel. Directly load their inventories and collect the finished
-- items so these observations make no claims about belt throughput.
local cycles = {}
local warmup = 300

local function connect(pole)
    local position, surface = pole.position, pole.surface
    for dx = -2, 2 do
        for dy = -2, 2 do
            local spec = {
                name="electric-energy-interface", force=pole.force,
                position={math.floor(position.x)+dx,math.floor(position.y)+dy}
            }
            if surface.can_place_entity(spec) then
                local supply = assert(surface.create_entity(spec))
                supply.power_usage = 0
                supply.power_production = 100000000 / 60
                supply.electric_buffer_size = 100000000
                supply.energy = supply.electric_buffer_size
                return
            end
        end
    end
    error("no test power source location")
end

local function prepare(job)
    local row, unit = job.row, job.unit
    -- 16, 3 and 10 complete batches. The third interval also spans one
    -- full bonus cycle. All inputs and results here are deterministic.
    job.duration = row.recipe == "format-neuromorphic-chip" and 6000 or 7200
    job.input, job.input_rate = next(row.expected_inputs)
    job.output, job.output_rate = next(row.expected_outputs)
    job.collected = 0
    for _, entity in ipairs(job.placed) do
        if entity.type == "inserter" then entity.disabled_by_script = true end
        if entity.type == "electric-pole" then job.pole = entity end
    end
    local n = math.ceil(job.input_rate * job.duration / 60) + 2
    local inventory = unit.get_inventory(defines.inventory.crafter_input)
    assert(inventory.insert{name=job.input, count=n} == n, "cannot seed input")
    if row.utility.unit == "W" then connect(assert(job.pole))
    else
        assert(unit.get_fuel_inventory().insert{name=row.utility.name, count=1} == 1, "cannot seed fuel")
    end
    job.report.ticks = job.duration
end

local function sample(job)
    local unit = job.unit
    local items = unit.force.get_item_production_statistics(unit.surface)
    local recipe = unit.get_recipe()
    assert(recipe and recipe.name == job.row.recipe and not unit.disabled_by_script, "inactive recipe")
    local state = {
        tick=game.tick, progress=unit.crafting_progress, bonus=unit.bonus_progress,
        finished=unit.products_finished, collected=job.collected,
        consumed=items.get_output_count{name=job.input, quality="normal"},
        produced=items.get_input_count{name=job.output, quality="normal"}
    }
    if job.row.utility.unit == "W" then
        assert(unit.is_connected_to_electric_network(), "no test power")
        -- In electric statistics the input side is consumption. Use the
        -- machine's own key to exclude inserter drain and any other loads.
        local grid = job.pole.electric_network_statistics
        state.joules = grid.get_input_count{name=unit.name, quality=unit.quality.name}
        state.buffer = unit.energy
    else
        local burner = unit.burner
        assert(burner.currently_burning.name.name == job.row.utility.name, "unexpected fuel")
        state.remaining = burner.remaining_burning_fuel
    end
    return state
end

local function check(job)
    local report, utility = job.report, job.row.utility
    local a, b = report.before, report.after
    local seconds = job.duration / 60
    assert(b.tick - a.tick == job.duration, "incomplete time window")
    report.consumed = b.consumed - a.consumed
    report.produced = b.produced - a.produced
    report.collected = b.collected - a.collected
    report.input_per_second = report.consumed / seconds
    report.output_per_second = report.produced / seconds
    if utility.unit == "W" then
        report.watts = (b.joules - a.joules + a.buffer - b.buffer) / seconds
    else
        local energy = prototypes.item[utility.name].fuel_value
        report.fuel_per_second = (a.remaining - b.remaining) / energy / seconds
    end
    assert(math.abs(report.consumed - job.input_rate * seconds) < 1e-6, "input statistics")
    assert(math.abs(report.produced - job.output_rate * seconds) < 1e-6, "output statistics")
    assert(report.collected == report.produced, "output inventory")
    -- Allow at most two simulation ticks of phase and meter rounding.
    local tolerance = 2 / job.duration
    local progress = tolerance * report.consumed
    assert(math.abs(b.progress - a.progress) <= progress, "crafting phase drift")
    assert(math.abs(b.bonus - a.bonus) <= progress, "productivity phase drift")
    assert(math.abs((report.watts or report.fuel_per_second) / utility.amount - 1) <= tolerance,
           "utility rate")
end

local function fail(run, job, reason)
    job.report.error = tostring(reason)
    job.report.passed = false
    run.report.passed = false
end

function cycles.start(jobs)
    local run = {tick=game.tick, jobs=jobs, force=jobs[1].unit.force, report={passed=true, cases={}}}
    storage.blueprint_cycles = run
    for _, job in ipairs(jobs) do
        job.report = {}
        run.report.cases[job.row.recipe] = job.report
        local ok, reason = pcall(prepare, job)
        if not ok then fail(run, job, reason) end
    end
end

local function step(job, elapsed)
    local inventory = job.unit.get_output_inventory()
    job.collected = job.collected + inventory.remove{name=job.output, count=100, quality="normal"}
    if elapsed == warmup then job.report.before = sample(job)
    elseif elapsed == warmup + job.duration then
        job.report.after = sample(job)
        check(job)
        job.report.passed = true
    end
end

-- Call once per tick. On completion, publish the report once and undo
-- any temporary research assumption made by the static checks.
function cycles.tick()
    local run = storage.blueprint_cycles
    if not run then return end
    local elapsed = game.tick - run.tick
    if elapsed % 30 ~= 0 then return end
    local pending = false
    for _, job in ipairs(run.jobs) do
        if job.report.passed == nil then
            local ok, reason = pcall(step, job, elapsed)
            if not ok then fail(run, job, reason) end
            if job.report.passed == nil then pending = true end
        end
    end
    if pending then return end
    for _, job in ipairs(run.jobs) do
        local recipe = run.force.recipes[job.row.recipe]
        if recipe.enabled ~= job.initially_enabled then recipe.enabled = job.initially_enabled end
    end
    storage.blueprint_cycles = nil
    return run.report
end

return cycles
