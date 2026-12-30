-- Keep each drill's collection chest and the water output isolated.
local function setup()
    local f = game.forces.player
    f.unlock_quality("uncommon")
    f.unlock_quality("rare")
    local surface = game.create_surface("lab", {width=64, height=64, default_enable_all_autoplace_controls=false})
    surface.generate_with_lab_tiles = true
    surface.request_to_generate_chunks({0,0}, 1)
    surface.force_generate_chunk_requests()
    local function place(name, x, y)
        return assert(surface.create_entity{name=name, position={x+0.5, (y or 0)+0.5}, force=f})
    end
    local out = {mods=script.active_mods, start=game.tick, qualities={}, gears={}, decay={}, water={}}
    storage.out = out
    for _, name in ipairs{"normal","uncommon","rare"} do
        local q = prototypes.quality[name]
        out.qualities[name] = {
            next=q.next and q.next.name, unlocked=f.is_quality_unlocked(name),
            next_probability=q.next_probability, chain_probability=q.chain_probability,
            previous_probability=q.previous_probability, previous_chain_probability=q.previous_chain_probability,
            spoil_ticks_multiplier=q.spoil_ticks_multiplier
        }
    end

    storage.gears = {}
    for _, row in ipairs{{"lab-up", "normal", -10},{"lab-down", "rare", -4}} do
        local machine = place(row[1], row[3])
        machine.set_recipe("lab-gear", row[2])
        local input = machine.get_inventory(defines.inventory.crafter_input)
        assert(input.insert{name="iron-plate", quality=row[2], count=8} == 8)
        local recipe, quality = machine.get_recipe()
        out.gears[row[1]] = {recipe=recipe.name, quality=quality.name, effects=machine.effects}
        storage.gears[row[1]] = machine
    end

    storage.pairs = {}
    for i, id in ipairs{"a", "b"} do
        local x = (i-1.5)*16
        local crafter = place("lab-up", x, 10)
        crafter.set_recipe("lab-craft-"..id)
        assert(crafter.get_inventory(defines.inventory.crafter_input).insert{name="copper-plate", count=8} == 8)
        local ore = assert(surface.create_entity{name="lab-ore-"..id, position={x+0.5,20.5}, amount=8})
        local drill = place("lab-drill", x, 20)
        local chest = assert(surface.create_entity{name="steel-chest", position=drill.drop_position, force=f})
        storage.pairs[id] = {crafter=crafter, ore=ore, drill=drill, chest=chest}
    end

    local inv = place("steel-chest", 10).get_inventory(defines.inventory.chest)
    storage.box = inv
    for _, name in ipairs{"lab-fixed", "lab-scaled"} do
        local proto = prototypes.item[name]
        for _, quality in ipairs{"normal", "uncommon", "rare", "legendary"} do
            local stack = inv[#out.decay + 1]
            assert(stack.set_stack{name=name, quality=quality, count=1})
            out.decay[#out.decay+1] = {
                name=name, quality=quality, affects=proto.quality_affects_spoil_ticks,
                ticks=proto.get_spoil_ticks(quality), due=stack.spoil_tick
            }
        end
    end

    local m = place("lab-fluid", 3)
    m.set_recipe("lab-water")
    assert(m.get_inventory(defines.inventory.crafter_input).insert{name="iron-plate", count=100} == 100)
    -- Offset the bonus so ordinary and extra yields are measurable on different ticks.
    m.bonus_progress = 0.75
    storage.water = m
    out.productivity = m.productivity_bonus
    out.product = m.get_recipe().products[1]
end

script.on_event(defines.events.on_tick, function(event)
    if event.tick == 1 then setup() end
    if not storage.out then return end
    local out = storage.out
    for i, row in ipairs(out.decay) do
        local stack = storage.box[i]
        if not row.changed and stack.valid_for_read and stack.name ~= row.name then
            row.changed, row.into, row.result_quality = event.tick, stack.name, stack.quality.name
        end
    end
    local m = storage.water
    local water = m.get_fluid_count("water")
    out.water[#out.water+1] = {
        tick=event.tick, base=m.crafting_progress, bonus=m.bonus_progress,
        finished=m.products_finished, amount=water
    }
    if water > 0 then m.clear_fluid_inside() end
    if event.tick == 256 then
        out.pairs = {}
        for id, pair in pairs(storage.pairs) do
            assert(not pair.ore.valid and pair.crafter.effects.quality == 1 and pair.drill.effects.quality == 1)
            out.pairs[id] = {
                crafted=pair.crafter.get_output_inventory().get_contents(),
                mined=pair.chest.get_inventory(defines.inventory.chest).get_contents()
            }
        end
        for name, unit in pairs(storage.gears) do
            out.gears[name].products_finished = unit.products_finished
            out.gears[name].results = unit.get_output_inventory().get_contents()
        end
        helpers.write_file("products.json", helpers.table_to_json(out), false)
        storage.out = nil
    end
end)
