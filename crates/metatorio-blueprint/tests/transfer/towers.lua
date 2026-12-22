-- Experimental geometry fixtures, using the base game's prototypes.
local press = placeable("assembling-machine", "assembling-machine-3", "theta-press", 4, 3)
press.fluid_boxes = nil
press.crafting_categories = {"theta-stamping"}
press.crafting_speed = 1
press.module_slots = 0
data:extend({{type = "recipe-category", name = "theta-stamping"}})
local function stamping(id, time, inputs)
  local ingredients = {}
  for _, k in ipairs(inputs) do
    table.insert(ingredients, {type = "item", name = k, amount = 1})
  end
  data:extend({
    clone("item", "iron-gear-wheel", id),
    {type = "recipe", name = id, categories = {"theta-stamping"}, enabled = true,
     auto_recycle = false, energy_required = time, ingredients = ingredients,
     results = {{type = "item", name = id, amount = 1}}}
  })
end
stamping("theta-disc", 3, {"iron-plate"})
stamping("theta-joint", 5, {"theta-disc", "copper-plate"})
stamping("theta-dial", 9, {"theta-joint", "theta-disc"})
stamping("theta-plate", 7, {"theta-joint", "theta-disc", "steel-plate"})

local function emitter(id, w, h, radius)
  local v = placeable("beacon", "beacon", id, w, h)
  v.supply_area_distance = radius
  v.profile = {1, 0.75, 0.56, 0.46, 0.39, 0.33, 0.29, 0.27, 0.26, 0.24, 0.23, 0.22}
end
emitter("theta-thin", 2, 4, 4)
emitter("theta-wide", 5, 3, 5)
emitter("theta-low", 4, 2, 3)
