-- Optional probe for a fresh test save. Call reversal(tick, base, click)
-- after the matrix's own tick handler. No changes to its twelve forces.
local wiki, fp = "pywiki_turd_page", "fp-integration-pyalienlife"
local name, master, option = "turd-reversal", "bioreactor-upgrade", "aerators"
local folder = "turd/reversal/"

local function observe(stage, base)
    local force, surface = game.forces[name], game.surfaces[name]
    local state = {
        tick = game.tick,
        researched = force.technologies[master].researched,
        selected = remote.call(wiki, "get_turd_selection", force.index, master) or false,
        recipe = force.recipes["path-1-advanced-recipe"].enabled,
        machines = remote.call(wiki, "get_machine_replacements", force.index),
        fp = remote.call(fp, "machine_substitutions", force.index)
    }
    -- Py may invalidate the just-built entity. Read the final entity from
    -- the surface rather than inferring its identity from either remote API.
    local position = {-18.5 + 8 * (game.tick - 2), 0.5}
    surface.create_entity{
        name="bio-reactor-mk01", position=position, force=force, raise_built=true
    }
    local built = surface.find_entities_filtered{
        position=position, radius=1, type="assembling-machine", force=force
    }
    assert(#built == 1, stage .. ": expected one newly placed reactor")
    state.placed = built[1].name
    local result = remote.call("metatorio-export", "collect_capture_v1", base,
                               "integration", name, {"metatorio-py-turd"})
    if result.json then
        state.file = stage .. ".json"
        helpers.write_file(folder .. state.file, result.json, false)
    else
        state.error = tostring(result.error)
    end
    storage.reversal.stages[stage] = state
end

return function(tick, base, click)
    if tick == 1 then
        local surface = game.create_surface(name, {
            width=64, height=64, default_enable_all_autoplace_controls=false
        })
        surface.generate_with_lab_tiles = true
        surface.request_to_generate_chunks({0,0}, 1)
        surface.force_generate_chunk_requests()
        local force = game.create_force(name)
        force.technologies[master].researched = true
        force.technologies["turd-partial-respec-1"].researched = true
        storage.reversal = {master=master, option=option, stages={},
                            none=remote.call(wiki, "get_not_selected_constant")}
    elseif tick == 2 then
        click(game.forces[name], master, option)
        observe("selected", base)
        game.forces[name].technologies[master].researched = false
    elseif tick == 3 then
        observe("reversed", base)
        click(game.forces[name], master, option)
    elseif tick == 4 then
        observe("after-click", base)
        game.forces[name].technologies[master].researched = true
    elseif tick == 5 then
        observe("researched", base)
        click(game.forces[name], master, option)
    elseif tick == 6 then
        -- A successful reset here also checks that the earlier locked click
        -- wasn't blocked merely because this force had no reset allowance.
        observe("reselected", base)
        click(game.forces[name], master, option)
    elseif tick == 7 then
        observe("reset", base)
        helpers.write_file(folder .. "oracle.json", helpers.table_to_json(storage.reversal), false)
    end
end
