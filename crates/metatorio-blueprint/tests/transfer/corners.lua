-- Load into a copy of the logistics fixture. Exercise unrelated
-- machine shapes, short fields and different numbers of ingredients.
local function material(k, n)
  return {type = "item", name = k, amount = n or 1}
end
local function recipe(tag, suffix, time, inputs)
  local id = tag .. "-" .. suffix
  data:extend({
    clone("item", "iron-gear-wheel", id),
    {type = "recipe", name = id, categories = {tag}, enabled = true,
     auto_recycle = false, energy_required = time, ingredients = inputs,
     results = {material(id)}}
  })
  return material(id)
end
local slow = {"copper-cable", "coal", "stone-brick", "radar", "concrete",
              "steel-plate", "sulfur", "battery", "stone", "plastic-bar"}
local function cell(tag, w, h, n, amount, time)
  data:extend({{type = "recipe-category", name = tag}})
  local a = placeable("assembling-machine", "assembling-machine-3", tag .. "-mill", w, h)
  a.fluid_boxes = nil
  a.crafting_categories = {tag}
  a.crafting_speed = 1
  a.module_slots = 0
  local one = recipe(tag, "foil", 0.75, {material("copper-plate", 2)})
  local two = recipe(tag, "rim", 1, {material("iron-plate"), material("stone")})
  local parts = {one, material("iron-plate", amount), two, material("copper-plate", amount)}
  for i = 1, n - 4 do
    table.insert(parts, material(slow[i]))
  end
  recipe(tag, "panel", time, parts)
end
cell("rho-narrow", 2, 4, 8, 12, 2)
cell("rho-flat", 4, 3, 10, 15, 2)
cell("rho-large", 5, 4, 12, 18, 2.5)
local function tower(id, w, h, r)
  local t = placeable("beacon", "beacon", id, w, h)
  t.supply_area_distance = r
  t.profile = {1, 0.6, 0.47, 0.39, 0.36, 0.28, 0.26, 0.23}
end
tower("rho-close", 2, 2, 1)
tower("rho-offset", 3, 2, 2)
