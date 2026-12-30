-- Vanilla has zero downgrade probability. Give negative rolls a measurable
-- effect, without changing the vanilla upgrade probabilities.
for _, name in ipairs{"uncommon", "rare", "epic"} do
    data.raw.quality[name].previous_probability = 1
end

-- Keep vanilla iron smelting unchanged. Each variant has a private category
-- so its automatic furnace can never fall back to a different recipe.
local function variant(name, fields, selectable)
    local r = table.deepcopy(data.raw.recipe["iron-plate"])
    r.name, r.categories, r.can_set_quality = name, {name}, selectable
    for field, value in pairs(fields) do r.ingredients[1][field] = value end
    data:extend{{type="recipe-category", name=r.name}, r}
    return r
end

-- Include explicit values that do not change the ingredient's quality
-- anywhere in the chain, and a second ingredient without a bound.
variant("lab-shift-0", {quality_change=0})
variant("lab-shift-1", {quality_change=1})
variant("lab-min", {quality_min="rare"})
variant("lab-max", {quality_max="rare"})
variant("lab-bottom", {quality_min="normal"})
variant("lab-top", {quality_max="legendary"})
variant("lab-range", {quality_min="normal", quality_max="legendary"})
local mixed = variant("lab-mixed", {quality_min="normal"})
mixed.ingredients[2] = {type="item", name="copper-ore", amount=1, quality_change=0}

variant("lab-normal", {}, false)
variant("lab-fixed", {quality_min="rare", quality_max="rare"})
variant("lab-select", {quality_min="rare", quality_max="rare"}, true)
for _, case in ipairs{"iron-plate", "lab-normal", "lab-fixed", "lab-select"} do
    local category = case == "iron-plate" and "smelting" or case
    for _, base in ipairs{data.raw["assembling-machine"]["assembling-machine-2"],
                           data.raw.furnace["electric-furnace"]} do
        local m = table.deepcopy(base)
        m.name, m.crafting_categories = case.."-"..m.type, {category}
        m.minable, m.next_upgrade, m.fast_replaceable_group = nil, nil, nil
        m.energy_source, m.crafting_speed = {type="void"}, 4
        data:extend{m}
        if case == "iron-plate" then
            local bonus = table.deepcopy(m)
            bonus.name = "lab-roll-"..m.type
            bonus.effect_receiver = {base_effect={quality=1}}
            data:extend{bonus}
        end
    end
end
