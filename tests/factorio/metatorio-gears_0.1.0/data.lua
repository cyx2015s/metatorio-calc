local function gear(name, iron)
    return {
        type = "recipe", name = name, enabled = false, energy_required = 1,
        ingredients = {{type = "item", name = "iron-plate", amount = iron}},
        results = {{type = "item", name = "iron-gear-wheel", amount = 2}}
    }
end
data:extend({gear("metatorio-dense", 3), gear("metatorio-coarse", 6)})
