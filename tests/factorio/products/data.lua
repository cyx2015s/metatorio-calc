-- products.py supplies only the inputs in each sandbox.
local trial = require("conditions")
local q = data.raw.quality
q.normal.chain_probability, q.uncommon.chain_probability, q.rare.chain_probability = trial.start, trial.middle, 0
q.rare.previous_probability, q.uncommon.previous_probability = 1, 1
q.rare.previous_chain_probability, q.uncommon.previous_chain_probability = trial.start, trial.middle
q.rare.spoil_ticks_multiplier = 2
q.legendary.spoil_ticks_multiplier = 1.3

for _, name in ipairs{"lab-fixed", "lab-scaled"} do
    local item = table.deepcopy(data.raw.item["iron-plate"])
    item.name, item.spoil_ticks, item.spoil_result = name, 60, "copper-plate"
    if name == "lab-fixed" then item.quality_affects_spoil_ticks = false end
    data:extend{item}
end

local function machine(name, effect)
    local m = table.deepcopy(data.raw["assembling-machine"]["assembling-machine-2"])
    m.name = name
    m.minable, m.next_upgrade, m.fast_replaceable_group = nil, nil, nil
    m.energy_source = {type="void"}
    m.crafting_speed = 15  -- four ticks per one-second recipe
    m.effect_receiver = {base_effect=effect, quality_limits={low=-1, high=1}}
    data:extend{m}
end
machine("lab-up", {quality=1})
machine("lab-down", {quality=-1})
machine("lab-fluid", {productivity=1})

local drill = table.deepcopy(data.raw["mining-drill"]["electric-mining-drill"])
drill.name, drill.mining_speed = "lab-drill", 5
drill.minable, drill.next_upgrade, drill.fast_replaceable_group = nil, nil, nil
drill.energy_source = {type="void"}
drill.effect_receiver = {base_effect={quality=1}}
data:extend{drill}

-- Give a recipe and an ore the same outputs. Swap the flags between
-- item names on the second pair, keeping the rolled quality constant.
for _, id in ipairs{"a", "b"} do
    local results = {
        {type="item", name="iron-ore", amount=1, affected_by_quality=id=="a"},
        {type="item", name="copper-ore", amount=1, affected_by_quality=id=="b"},
        {type="item", name="stone", amount=1, affected_by_quality=id=="a", quality_change=1, quality_max="rare"},
        {type="item", name="coal", amount=1, affected_by_quality=id=="b", quality_change=1, quality_max="rare"},
        {type="item", name="uranium-ore", amount=1, quality_min="rare"},
        {type="item", name="iron-plate", amount=1, quality_max="normal"}
    }
    local ore = table.deepcopy(data.raw.resource["iron-ore"])
    ore.name, ore.autoplace, ore.factoriopedia_simulation = "lab-ore-"..id, nil, nil
    ore.minable = {mining_time=1, results=table.deepcopy(results)}
    data:extend{ore, {
        type="recipe", name="lab-craft-"..id, enabled=true, energy_required=1,
        allow_quality=true, main_product="iron-ore",
        ingredients={{type="item", name="copper-plate", amount=1}}, results=results
    }}
end

data:extend{
    {type="recipe", name="lab-gear", enabled=true, energy_required=1, allow_quality=true,
     ingredients={{type="item", name="iron-plate", amount=1}},
     results={{type="item", name="iron-gear-wheel", amount=1}}},
    {type="recipe", name="lab-water", categories={"crafting-with-fluid"}, enabled=true,
     energy_required=1, allow_productivity=true, allow_quality=false,
     ingredients={{type="item", name="iron-plate", amount=1}},
     results={{type="fluid", name="water", amount_min=90, amount_max=100, ignored_by_productivity=trial.ignored}}}
}
